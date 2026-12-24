// SPDX-License-Identifier: GPL-2.0-only
#define _GNU_SOURCE
#include <ctype.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <mtd/mtd-abi.h>
#include <mtd/ubi-user.h>
#include <signal.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

#define PEB_COUNT 2027
#define PEB_BYTES 262144
#define PAGE_BYTES 4096
#define VID_AT 2048
#define DATA_AT 4096
#define LEB_BYTES 258048
#define LAYOUT_ID 0x7fffefffu
#define NVOL 17
#define TABLE NVOL
#define MAX_LEBS 791
#define RECORD_BYTES 64
#define UNKNOWN UINT64_MAX

#define EXIT_PASS 0
#define EXIT_FAILED 1
#define EXIT_REFUSED 2
#define EXIT_OPEN 4

#define SCRUB_TRIES 5
#define MOVE_SECONDS 30
#define STAY_SECONDS 10
#define CUT_SECONDS_MAX 30
#define CUT_WRITES_MAX 400
#define BATCH 4
#define FEW_BLOCKS 4

#define SYSFS "/sys/class/ubi"
#define UBI_DEVICE "/dev/ubi0"
#define MTD_DEVICE "/dev/mtd7"
#define SLOT_FILE "/proc/device-tree/chosen/opendot,slot"

struct volume {
	const char *name;
	int lebs;
	int movable;
};

static const struct volume VOLUMES[NVOL] = {
	{ "uboot_a", 4, 0 },   { "uboot_b", 4, 0 },  { "tee1", 3, 0 },
	{ "tee2", 3, 0 },      { "idme_nand", 1, 0 }, { "persist", 20, 0 },
	{ "misc", 1, 0 },      { "boot_a", 53, 1 },  { "boot_b", 53, 1 },
	{ "system_a", 508, 1 }, { "system_b", 508, 1 }, { "cache", 20, 1 },
	{ "userdata", 791, 1 }, { "mcupm_a", 2, 0 }, { "mcupm_b", 2, 0 },
	{ "scp_a", 5, 0 },     { "scp_b", 5, 0 },
};

enum { V_UBOOT_B = 1, V_BOOT_A = 7, V_SYSTEM_A = 9, V_CACHE = 11, V_USERDATA = 12 };

struct block {
	int vol;
	int lnum;
	int copy;
	uint64_t ec;
	uint64_t sqnum;
	uint32_t data_size;
	uint32_t data_crc;
};

struct snap {
	int peb;
	uint64_t ec;
	uint64_t sqnum;
	uint8_t sha[32];
};

struct sha {
	uint32_t h[8];
	uint64_t length;
	uint8_t buf[64];
	size_t used;
};

static struct block blocks[PEB_COUNT];
static int map[NVOL + 1][MAX_LEBS];
static int mtd = -1;
static int ubi = -1;
static uint8_t leb_old[LEB_BYTES];
static uint8_t leb_new[LEB_BYTES];
static uint8_t leb_work[LEB_BYTES];
static volatile sig_atomic_t stopped;

static void on_signal(int sig)
{
	stopped = sig;
}

static void say(const char *fmt, ...) __attribute__((format(printf, 1, 2)));
static void say(const char *fmt, ...)
{
	va_list ap;

	va_start(ap, fmt);
	vprintf(fmt, ap);
	va_end(ap);
	putchar('\n');
	fflush(stdout);
}

static void refuse(const char *fmt, ...) __attribute__((format(printf, 1, 2), noreturn));
static void refuse(const char *fmt, ...)
{
	va_list ap;

	fputs("REFUSED: ", stderr);
	va_start(ap, fmt);
	vfprintf(stderr, fmt, ap);
	va_end(ap);
	fputc('\n', stderr);
	exit(EXIT_REFUSED);
}

static void fail(const char *fmt, ...) __attribute__((format(printf, 1, 2), noreturn));
static void fail(const char *fmt, ...)
{
	va_list ap;

	fputs("FAILED: ", stdout);
	va_start(ap, fmt);
	vprintf(fmt, ap);
	va_end(ap);
	putchar('\n');
	fflush(stdout);
	exit(EXIT_FAILED);
}

static void check_stop(void)
{
	if (stopped) {
		say("STOPPED by signal %d, nothing is verified", (int)stopped);
		exit(EXIT_OPEN);
	}
}

static uint64_t now_ns(void)
{
	struct timespec t;

	clock_gettime(CLOCK_MONOTONIC, &t);
	return (uint64_t)t.tv_sec * 1000000000u + (uint64_t)t.tv_nsec;
}

static void sleep_ms(long ms)
{
	struct timespec t = { ms / 1000, (ms % 1000) * 1000000 };

	nanosleep(&t, NULL);
}

static uint32_t crc_ubi(const uint8_t *data, size_t len)
{
	static uint32_t table[256];
	uint32_t c = 0xffffffffu;
	size_t i;
	int n, k;

	if (!table[1]) {
		for (n = 0; n < 256; n++) {
			uint32_t v = (uint32_t)n;

			for (k = 0; k < 8; k++)
				v = v & 1 ? (v >> 1) ^ 0xedb88320u : v >> 1;
			table[n] = v;
		}
	}
	for (i = 0; i < len; i++)
		c = table[(c ^ data[i]) & 0xff] ^ (c >> 8);
	return c;
}

static uint32_t ror(uint32_t v, int n)
{
	return (v >> n) | (v << (32 - n));
}

static void sha_block(struct sha *s, const uint8_t *p)
{
	static const uint32_t k[64] = {
		0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1,
		0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3,
		0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
		0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
		0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147,
		0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
		0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
		0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
		0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
		0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
		0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
	};
	uint32_t w[64], v[8];
	int i;

	for (i = 0; i < 16; i++)
		w[i] = (uint32_t)p[4 * i] << 24 | (uint32_t)p[4 * i + 1] << 16 |
		       (uint32_t)p[4 * i + 2] << 8 | p[4 * i + 3];
	for (i = 16; i < 64; i++)
		w[i] = w[i - 16] + w[i - 7] +
		       (ror(w[i - 15], 7) ^ ror(w[i - 15], 18) ^ (w[i - 15] >> 3)) +
		       (ror(w[i - 2], 17) ^ ror(w[i - 2], 19) ^ (w[i - 2] >> 10));
	memcpy(v, s->h, sizeof(v));
	for (i = 0; i < 64; i++) {
		uint32_t t1 = v[7] + (ror(v[4], 6) ^ ror(v[4], 11) ^ ror(v[4], 25)) +
			      ((v[4] & v[5]) ^ (~v[4] & v[6])) + k[i] + w[i];
		uint32_t t2 = (ror(v[0], 2) ^ ror(v[0], 13) ^ ror(v[0], 22)) +
			      ((v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]));

		memmove(v + 1, v, 7 * sizeof(v[0]));
		v[4] += t1;
		v[0] = t1 + t2;
	}
	for (i = 0; i < 8; i++)
		s->h[i] += v[i];
}

static void sha_init(struct sha *s)
{
	static const uint32_t h[8] = {
		0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
		0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
	};

	memcpy(s->h, h, sizeof(h));
	s->length = 0;
	s->used = 0;
}

static void sha_add(struct sha *s, const uint8_t *data, size_t len)
{
	s->length += len;
	while (len) {
		size_t n = sizeof(s->buf) - s->used;

		if (n > len)
			n = len;
		memcpy(s->buf + s->used, data, n);
		s->used += n;
		data += n;
		len -= n;
		if (s->used == sizeof(s->buf)) {
			sha_block(s, s->buf);
			s->used = 0;
		}
	}
}

static void sha_end(struct sha *s, uint8_t out[32])
{
	uint64_t bits = s->length * 8;
	uint8_t pad = 0x80, zero = 0, size[8];
	int i;

	sha_add(s, &pad, 1);
	while (s->used != 56)
		sha_add(s, &zero, 1);
	for (i = 0; i < 8; i++)
		size[i] = (uint8_t)(bits >> (56 - 8 * i));
	sha_add(s, size, 8);
	for (i = 0; i < 32; i++)
		out[i] = (uint8_t)(s->h[i / 4] >> (24 - 8 * (i % 4)));
}

static uint32_t be32(const uint8_t *p)
{
	return (uint32_t)p[0] << 24 | (uint32_t)p[1] << 16 | (uint32_t)p[2] << 8 | p[3];
}

static uint64_t be64(const uint8_t *p)
{
	return (uint64_t)be32(p) << 32 | be32(p + 4);
}

static uint32_t le32(const uint8_t *p)
{
	return (uint32_t)p[3] << 24 | (uint32_t)p[2] << 16 | (uint32_t)p[1] << 8 | p[0];
}

static uint32_t le16(const uint8_t *p)
{
	return (uint32_t)p[1] << 8 | p[0];
}

static int read_at(int fd, void *buf, size_t len, off_t at)
{
	uint8_t *p = buf;

	while (len) {
		ssize_t n = pread(fd, p, len, at);

		if (n < 0 && errno == EINTR)
			continue;
		if (n <= 0)
			return -1;
		p += n;
		len -= (size_t)n;
		at += n;
	}
	return 0;
}

static int read_text(const char *path, char *out, size_t size)
{
	int fd = open(path, O_RDONLY | O_CLOEXEC);
	ssize_t n;

	if (fd < 0)
		return -1;
	n = read(fd, out, size - 1);
	close(fd);
	if (n < 0)
		return -1;
	while (n && (out[n - 1] == '\n' || out[n - 1] == '\0'))
		n--;
	out[n] = '\0';
	return 0;
}

static long read_number(const char *path)
{
	char text[32], *end;
	long v;

	if (read_text(path, text, sizeof(text)) || !isdigit((unsigned char)text[0]))
		return -1;
	v = strtol(text, &end, 10);
	return *end ? -1 : v;
}

static void open_mtd(void)
{
	struct mtd_info_user info;

	mtd = open(MTD_DEVICE, O_RDONLY | O_CLOEXEC);
	if (mtd < 0)
		refuse("cannot open " MTD_DEVICE ": %s", strerror(errno));
	if (ioctl(mtd, MEMGETINFO, &info))
		refuse(MTD_DEVICE " is not an MTD device");
	if (info.size != (uint32_t)PEB_COUNT * PEB_BYTES || info.erasesize != PEB_BYTES ||
	    info.writesize != PAGE_BYTES)
		refuse(MTD_DEVICE " does not have the size of ubi0");
}

static int bad_block(int peb)
{
	long long at = (long long)peb * PEB_BYTES;

	return ioctl(mtd, MEMGETBADBLOCK, &at) == 1;
}

static void parse(int peb)
{
	struct block *b = &blocks[peb];
	uint8_t head[PAGE_BYTES];
	const uint8_t *vid = head + VID_AT;
	uint32_t id;
	int vol = -1;

	memset(b, 0, sizeof(*b));
	b->vol = -1;
	b->ec = UNKNOWN;
	if (bad_block(peb))
		return;
	if (read_at(mtd, head, sizeof(head), (off_t)peb * PEB_BYTES))
		fail("cannot read PEB %d: %s", peb, strerror(errno));
	if (!memcmp(head, "UBI#", 4) && head[4] == 1 && be32(head + 60) == crc_ubi(head, 60))
		b->ec = be64(head + 8);
	if (memcmp(vid, "UBI!", 4) || vid[4] != 1 || be32(vid + 60) != crc_ubi(vid, 60))
		return;
	id = be32(vid + 8);
	if (id < NVOL)
		vol = (int)id;
	else if (id == LAYOUT_ID)
		vol = TABLE;
	if (vol < 0 || be32(vid + 12) >= (vol == TABLE ? 2u : (uint32_t)VOLUMES[vol].lebs))
		return;
	b->vol = vol;
	b->lnum = (int)be32(vid + 12);
	b->copy = vid[6] != 0;
	b->data_size = be32(vid + 20);
	b->data_crc = be32(vid + 32);
	b->sqnum = be64(vid + 40);
}

static int data_good(int peb)
{
	const struct block *b = &blocks[peb];
	static uint8_t data[LEB_BYTES];

	if (!b->copy)
		return 1;
	if (b->data_size > LEB_BYTES)
		return 0;
	if (read_at(mtd, data, b->data_size, (off_t)peb * PEB_BYTES + DATA_AT))
		return 0;
	return crc_ubi(data, b->data_size) == b->data_crc;
}

static void scan(void)
{
	int peb, v, l;

	for (v = 0; v <= NVOL; v++)
		for (l = 0; l < MAX_LEBS; l++)
			map[v][l] = -1;
	for (peb = 0; peb < PEB_COUNT; peb++) {
		int *slot, newer, older;

		parse(peb);
		if (blocks[peb].vol < 0)
			continue;
		slot = &map[blocks[peb].vol][blocks[peb].lnum];
		if (*slot < 0) {
			*slot = peb;
			continue;
		}
		newer = blocks[peb].sqnum > blocks[*slot].sqnum ? peb : *slot;
		older = newer == peb ? *slot : peb;
		*slot = data_good(newer) ? newer : older;
	}
}

static int still_holds(int peb, int vol, int lnum, uint64_t sqnum)
{
	parse(peb);
	return blocks[peb].vol == vol && blocks[peb].lnum == lnum && blocks[peb].sqnum == sqnum;
}

static void read_leb(int vol, int lnum, uint8_t *out)
{
	int peb = map[vol][lnum];

	if (peb < 0) {
		memset(out, 0xff, LEB_BYTES);
		return;
	}
	if (read_at(mtd, out, LEB_BYTES, (off_t)peb * PEB_BYTES + DATA_AT))
		fail("cannot read PEB %d: %s", peb, strerror(errno));
}

static const char *volume_name(int vol)
{
	return vol == TABLE ? "table" : VOLUMES[vol].name;
}

static int volume_index(const char *name)
{
	int v;

	for (v = 0; v < NVOL; v++)
		if (!strcmp(name, VOLUMES[v].name))
			return v;
	return !strcmp(name, "table") ? TABLE : -1;
}

static int volume_lebs(int vol)
{
	return vol == TABLE ? 2 : VOLUMES[vol].lebs;
}

static int number(const char *text, int max)
{
	char *end;
	long v;

	if (!isdigit((unsigned char)text[0]))
		return -1;
	v = strtol(text, &end, 10);
	return *end || v > max ? -1 : (int)v;
}

static int has_word(const char *text, const char *word)
{
	size_t n = strlen(word);
	const char *p = text;

	while (*p) {
		size_t len = strcspn(p, " \n");

		if (len == n && !memcmp(p, word, n))
			return 1;
		p += len;
		p += strspn(p, " \n");
	}
	return 0;
}

static void require_guard(char *text, size_t size)
{
	char path[128], name[64];
	int v;

	if (read_text(SYSFS "/opendot_guard", text, size))
		refuse("this kernel has no write guard");
	if (strncmp(text, "cache", 5) || (text[5] && text[5] != ' '))
		refuse("the write guard says \"%s\"", text);
	if (read_number(SYSFS "/ubi0/mtd_num") != 7)
		refuse("ubi0 is not on mtd7");
	if (read_number(SYSFS "/ubi0/ro_mode") != 0)
		refuse("ubi0 is read-only or its state cannot be read");
	if (read_number(SYSFS "/ubi0/volumes_count") != NVOL)
		refuse("ubi0 does not have %d volumes", NVOL);
	for (v = 0; v < NVOL; v++) {
		snprintf(path, sizeof(path), SYSFS "/ubi0_%d/name", v);
		if (read_text(path, name, sizeof(name)) || strcmp(name, VOLUMES[v].name))
			refuse("volume %d is not %s", v, VOLUMES[v].name);
		snprintf(path, sizeof(path), SYSFS "/ubi0_%d/reserved_ebs", v);
		if (read_number(path) != VOLUMES[v].lebs)
			refuse("volume %s does not have %d LEBs", VOLUMES[v].name, VOLUMES[v].lebs);
		snprintf(path, sizeof(path), SYSFS "/ubi0_%d/usable_eb_size", v);
		if (read_number(path) != LEB_BYTES)
			refuse("volume %s does not have the LEB size %d", VOLUMES[v].name, LEB_BYTES);
	}
}

static void open_ubi(void)
{
	ubi = open(UBI_DEVICE, O_RDONLY | O_CLOEXEC);
	if (ubi < 0)
		refuse("cannot open " UBI_DEVICE ": %s", strerror(errno));
}

static int running_slot(void)
{
	char raw[8];
	int fd = open(SLOT_FILE, O_RDONLY | O_CLOEXEC);
	ssize_t n;

	if (fd < 0)
		refuse("/chosen does not name the running slot");
	n = read(fd, raw, sizeof(raw));
	close(fd);
	if (n != 2 || raw[1] || (raw[0] != 'a' && raw[0] != 'b'))
		refuse("/chosen does not name a valid slot");
	return raw[0] - 'a';
}

static int volume_open(int vol, int flags)
{
	char path[32];

	snprintf(path, sizeof(path), UBI_DEVICE "_%d", vol);
	return open(path, flags | O_CLOEXEC);
}

static int request(int peb, int vol, int lnum, uint64_t sqnum)
{
	int32_t pnum = peb;
	int tries;

	for (tries = 0;; tries++) {
		if (stopped)
			return EINTR;
		if (!still_holds(peb, vol, lnum, sqnum))
			return ESTALE;
		if (!ioctl(ubi, UBI_IOCSPEB, &pnum))
			return 0;
		if ((errno != EBUSY && errno != EAGAIN) || tries + 1 >= SCRUB_TRIES)
			return errno;
		sleep_ms(200);
	}
}

static void list_block(int vol, int lnum)
{
	int peb = map[vol][lnum];
	const struct block *b = peb < 0 ? NULL : &blocks[peb];

	if (!b)
		say("%s:%d unmapped", volume_name(vol), lnum);
	else if (b->ec == UNKNOWN)
		say("%s:%d PEB %d ec unknown seq %llu copy %d", volume_name(vol), lnum, peb,
		    (unsigned long long)b->sqnum, b->copy);
	else
		say("%s:%d PEB %d ec %llu seq %llu copy %d", volume_name(vol), lnum, peb,
		    (unsigned long long)b->ec, (unsigned long long)b->sqnum, b->copy);
}

static int cmd_list(const char *name)
{
	int v, l, one = -1;

	if (name) {
		one = volume_index(name);
		if (one < 0)
			refuse("unknown volume");
	}
	open_mtd();
	scan();
	if (name) {
		for (l = 0; l < volume_lebs(one); l++)
			list_block(one, l);
		return EXIT_PASS;
	}
	for (v = 0; v < NVOL; v++) {
		uint64_t low = UNKNOWN, high = 0, seq = 0;
		int mapped = 0;

		for (l = 0; l < VOLUMES[v].lebs; l++) {
			const struct block *b;

			if (map[v][l] < 0)
				continue;
			b = &blocks[map[v][l]];
			mapped++;
			if (b->sqnum > seq)
				seq = b->sqnum;
			if (b->ec == UNKNOWN)
				continue;
			if (b->ec < low)
				low = b->ec;
			if (b->ec > high)
				high = b->ec;
		}
		say("%2d %-9s %3d LEB, %3d mapped, ec %llu to %llu, highest seq %llu", v,
		    VOLUMES[v].name, VOLUMES[v].lebs, mapped,
		    (unsigned long long)(low == UNKNOWN ? 0 : low), (unsigned long long)high,
		    (unsigned long long)seq);
	}
	list_block(TABLE, 0);
	list_block(TABLE, 1);
	return EXIT_PASS;
}

static int cmd_move(const char *name, const char *leb)
{
	int vol = volume_index(name), lnum, from, to, err;
	uint64_t sqnum, deadline;
	char guard[64];

	if (vol < 0 || vol == TABLE || !VOLUMES[vol].movable)
		refuse("only boot_*, system_*, cache and userdata are moved");
	lnum = number(leb, VOLUMES[vol].lebs - 1);
	if (lnum < 0)
		refuse("%s has the LEBs 0 to %d", name, VOLUMES[vol].lebs - 1);
	require_guard(guard, sizeof(guard));
	open_mtd();
	open_ubi();
	scan();
	from = map[vol][lnum];
	if (from < 0)
		refuse("%s:%d is not mapped, nothing to move", name, lnum);
	sqnum = blocks[from].sqnum;
	read_leb(vol, lnum, leb_old);
	err = request(from, vol, lnum, sqnum);
	check_stop();
	if (err == ESTALE) {
		say("CHANGED, choose another block: %s:%d was rewritten before the request", name, lnum);
		return EXIT_OPEN;
	}
	if (err) {
		say("FAILED %s:%d PEB %d: the move request returned %s", name, lnum, from,
		    strerror(err));
		return EXIT_FAILED;
	}
	deadline = now_ns() + MOVE_SECONDS * 1000000000ull;
	for (;;) {
		check_stop();
		if (!still_holds(from, vol, lnum, sqnum)) {
			scan();
			to = map[vol][lnum];
			if (to != from)
				break;
		}
		if (now_ns() >= deadline) {
			say("FAILED %s:%d is still in PEB %d after %d s", name, lnum, from, MOVE_SECONDS);
			return EXIT_FAILED;
		}
		sleep_ms(200);
	}
	if (to >= 0)
		read_leb(vol, lnum, leb_new);
	if (to < 0 || memcmp(leb_old, leb_new, LEB_BYTES)) {
		if (vol == V_USERDATA) {
			say("CHANGED, choose another block: %s:%d has other contents now", name, lnum);
			return EXIT_OPEN;
		}
		say("FAILED %s:%d: %s after the move from PEB %d", name, lnum,
		    to < 0 ? "the block is not mapped" : "the contents differ", from);
		return EXIT_FAILED;
	}
	if (read_number(SYSFS "/ubi0/ro_mode") != 0)
		fail("ubi0 turned read-only");
	say("MOVED %s:%d PEB %d -> %d", name, lnum, from, to);
	return EXIT_PASS;
}

static int pinned_set(int vol)
{
	return vol == TABLE || !VOLUMES[vol].movable;
}

static void take(struct snap *s, int vol, int lnum)
{
	struct sha h;
	int peb = map[vol][lnum];

	memset(s, 0, sizeof(*s));
	s->peb = peb;
	if (peb >= 0) {
		s->ec = blocks[peb].ec;
		s->sqnum = blocks[peb].sqnum;
	}
	read_leb(vol, lnum, leb_work);
	sha_init(&h);
	sha_add(&h, leb_work, LEB_BYTES);
	sha_end(&h, s->sha);
}

static int same_snap(const struct snap *a, const struct snap *b, int vol, int lnum)
{
	const char *name = volume_name(vol);

	if (a->peb != b->peb)
		say("%s:%d moved from PEB %d to %d", name, lnum, a->peb, b->peb);
	else if (a->ec != b->ec)
		say("%s:%d: the erase counter of PEB %d changed", name, lnum, a->peb);
	else if (a->sqnum != b->sqnum)
		say("%s:%d: the sequence number changed", name, lnum);
	else if (memcmp(a->sha, b->sha, sizeof(a->sha)))
		say("%s:%d: the contents changed", name, lnum);
	else
		return 1;
	return 0;
}

static int cmd_stay(const char *name, const char *leb)
{
	static struct snap before[64], after;
	int vol = volume_index(name), lnum, v, l, n, peb, err, same = 1;
	char guard[64];
	uint64_t deadline;

	if (vol != V_UBOOT_B && vol != TABLE)
		refuse("only stay uboot_b LEB and stay table 0|1");
	lnum = number(leb, volume_lebs(vol) - 1);
	if (lnum < 0)
		refuse("%s has the LEBs 0 to %d", name, volume_lebs(vol) - 1);
	require_guard(guard, sizeof(guard));
	open_mtd();
	open_ubi();
	scan();
	peb = map[vol][lnum];
	if (peb < 0)
		refuse("%s:%d is not mapped", name, lnum);
	for (v = 0, n = 0; v <= NVOL; v++)
		if (pinned_set(v))
			for (l = 0; l < volume_lebs(v); l++)
				take(&before[n++], v, l);
	err = request(peb, vol, lnum, blocks[peb].sqnum);
	check_stop();
	if (err) {
		say("NOT TESTED %s:%d: the move request returned %s", name, lnum, strerror(err));
		return EXIT_OPEN;
	}
	deadline = now_ns() + STAY_SECONDS * 1000000000ull;
	while (now_ns() < deadline) {
		check_stop();
		sleep_ms(100);
	}
	scan();
	for (v = 0, n = 0; v <= NVOL; v++)
		if (pinned_set(v))
			for (l = 0; l < volume_lebs(v); l++) {
				take(&after, v, l);
				same &= same_snap(&before[n++], &after, v, l);
			}
	if (read_number(SYSFS "/ubi0/ro_mode") != 0)
		fail("ubi0 turned read-only");
	if (!same)
		fail("a protected block did not stay; the guard does not work");
	n = map[vol][lnum];
	say("STAYED %s:%d PEB %d ec %llu seq %llu", name, lnum, n,
	    (unsigned long long)blocks[n].ec, (unsigned long long)blocks[n].sqnum);
	return EXIT_PASS;
}

static long volume_flag(int vol, const char *what)
{
	char path[128];

	snprintf(path, sizeof(path), SYSFS "/ubi0_%d/%s", vol, what);
	return read_number(path);
}

static int cmd_refused(const char *name)
{
	int vol = volume_index(name), slot, l, first = -1, last = -1, fd, err, same = 1;
	struct snap table[2], ends[2], after;
	int64_t bytes = LEB_BYTES;
	char guard[64];

	if (vol < V_BOOT_A || vol > V_SYSTEM_A + 1)
		refuse("only boot_* and system_* of the inactive slot");
	require_guard(guard, sizeof(guard));
	slot = running_slot();
	if ((vol - V_BOOT_A) % 2 == slot)
		refuse("%s belongs to the running slot %c", name, 'a' + slot);
	if (!has_word(guard, name))
		refuse("the write guard does not list %s: \"%s\"", name, guard);
	open_mtd();
	scan();
	for (l = 0; l < VOLUMES[vol].lebs; l++) {
		if (map[vol][l] < 0)
			continue;
		if (first < 0)
			first = l;
		last = l;
	}
	if (first < 0)
		refuse("%s has no mapped block to compare", name);
	take(&table[0], TABLE, 0);
	take(&table[1], TABLE, 1);
	take(&ends[0], vol, first);
	take(&ends[1], vol, last);
	fd = volume_open(vol, O_RDWR);
	if (fd < 0)
		refuse("cannot open %s for writing: %s", name, strerror(errno));
	check_stop();
	if (!ioctl(fd, UBI_IOCVOLUP, &bytes)) {
		say("DANGER: the kernel ACCEPTED a volume update of %s.", name);
		say("The write guard does not work and %s is now damaged.", name);
		say("Do not cut the power, do not restart. Restore the volume first.");
		fail("volume update accepted");
	}
	err = errno;
	close(fd);
	if (err == EBUSY) {
		say("NOT TESTED %s: the volume is in use", name);
		return EXIT_OPEN;
	}
	if (err != EPERM)
		fail("the volume update of %s returned %s, not EPERM", name, strerror(err));
	say("the kernel answered EPERM to the volume update of %s", name);
	scan();
	take(&after, TABLE, 0);
	same &= same_snap(&table[0], &after, TABLE, 0);
	take(&after, TABLE, 1);
	same &= same_snap(&table[1], &after, TABLE, 1);
	take(&after, vol, first);
	same &= same_snap(&ends[0], &after, vol, first);
	take(&after, vol, last);
	same &= same_snap(&ends[1], &after, vol, last);
	if (volume_flag(vol, "upd_marker") != 0)
		fail("upd_marker of %s is not 0", name);
	if (volume_flag(vol, "corrupted") != 0)
		fail("%s is marked corrupted", name);
	if (!same)
		fail("a block changed although the update was refused");
	say("PASS %s: EPERM, upd_marker 0, corrupted 0, both table blocks and LEB %d and %d unchanged",
	    name, first, last);
	return EXIT_PASS;
}

static int record_valid(const uint8_t *r)
{
	uint32_t seq = le32(r + 8);
	int active = r[12];

	return le32(r) == 0x5242444fu && le16(r + 4) == 1 && le16(r + 6) == RECORD_BYTES &&
	       le32(r + 60) == (crc_ubi(r, 60) ^ 0xffffffffu) && seq != 0 && seq != 0xffffffffu &&
	       active < 2 && (r[13] & (1 << active)) && r[14] >= 1 && r[14] <= 7;
}

static int process_running(const char *comm)
{
	DIR *d = opendir("/proc");
	struct dirent *e;
	int found = 0;

	if (!d)
		refuse("cannot read /proc");
	while (!found && (e = readdir(d))) {
		char path[300], text[32];

		if (!isdigit((unsigned char)e->d_name[0]))
			continue;
		snprintf(path, sizeof(path), "/proc/%s/comm", e->d_name);
		found = !read_text(path, text, sizeof(text)) && !strcmp(text, comm);
	}
	closedir(d);
	return found;
}

static int read_copy(int fd, int lnum, uint8_t *out)
{
	return read_at(fd, out, LEB_BYTES, (off_t)lnum * LEB_BYTES);
}

static size_t used_bytes(const uint8_t *data)
{
	size_t n = LEB_BYTES;

	while (n > PAGE_BYTES && data[n - 1] == 0xff)
		n--;
	return (n + PAGE_BYTES - 1) / PAGE_BYTES * PAGE_BYTES;
}

static int leb_change(int fd, int lnum, const uint8_t *data, size_t len)
{
	struct ubi_leb_change_req req;

	memset(&req, 0, sizeof(req));
	req.lnum = lnum;
	req.bytes = (int32_t)len;
	req.dtype = 3;
	if (ioctl(fd, UBI_IOCEBCH, &req))
		return errno;
	while (len) {
		ssize_t n = write(fd, data, len);

		if (n < 0 && errno == EINTR)
			continue;
		if (n <= 0)
			return n < 0 ? errno : EIO;
		data += n;
		len -= (size_t)n;
	}
	return 0;
}

static int cmd_cut_cache(const char *text)
{
	static uint8_t copy[2][LEB_BYTES];
	int seconds = number(text, CUT_SECONDS_MAX), fd, err = 0, l, writes = 0, busy = 0;
	uint64_t start, end, report, in_write = 0, gap;
	size_t len[2];
	char guard[64];

	if (seconds < 1)
		refuse("SECONDS is 1 to %d", CUT_SECONDS_MAX);
	require_guard(guard, sizeof(guard));
	if (process_running("opendot-ubi-ins"))
		refuse("an update is being installed");
	fd = volume_open(V_CACHE, O_RDWR);
	if (fd < 0)
		refuse("cannot open cache for writing: %s", strerror(errno));
	for (l = 0; l < 2; l++) {
		if (read_copy(fd, l, copy[l]))
			refuse("cannot read record copy %d", l);
		if (!record_valid(copy[l]))
			refuse("record copy %d is not valid", l);
		len[l] = used_bytes(copy[l]);
	}
	if (memcmp(copy[0], copy[1], PAGE_BYTES))
		refuse("the two record copies differ");
	say("WAIT");
	gap = (uint64_t)seconds * 1000000000ull / CUT_WRITES_MAX;
	start = now_ns();
	end = start + (uint64_t)seconds * 1000000000ull;
	report = start + 1000000000ull;
	while (!stopped && writes < CUT_WRITES_MAX && now_ns() < end) {
		uint64_t due = start + (uint64_t)writes * gap, t = now_ns();

		if (t >= report) {
			say("%llu s: %d writes, a write was running %llu %% of the time",
			    (unsigned long long)((t - start) / 1000000000ull), writes,
			    (unsigned long long)(in_write * 100 / (t - start)));
			while (report <= t)
				report += 1000000000ull;
		}
		if (t < due) {
			uint64_t wait = (due < report ? due : report) - t;

			sleep_ms((long)(wait / 1000000) + 1);
			continue;
		}
		l = writes % 2;
		err = leb_change(fd, l, copy[l], len[l]);
		in_write += now_ns() - t;
		if (err == EBUSY && ++busy < 20) {
			sleep_ms(50);
			continue;
		}
		if (err)
			break;
		if (!writes++)
			say("CUT NOW");
	}
	end = now_ns();
	say("TOO LATE");
	if (err == EBUSY && !writes)
		refuse("cache is in use by another program, nothing was written");
	if (err == EBUSY) {
		say("NOT FINISHED: cache is in use by another program after %d writes", writes);
	} else if (err) {
		fail("write %d returned %s", writes + 1, strerror(err));
	}
	say("%d writes, a write was running %llu %% of %llu ms", writes,
	    (unsigned long long)(end > start ? in_write * 100 / (end - start) : 0),
	    (unsigned long long)((end - start) / 1000000));
	for (l = 0; l < 2; l++) {
		if (read_copy(fd, l, leb_new))
			fail("cannot read record copy %d back", l);
		if (memcmp(copy[l], leb_new, LEB_BYTES))
			fail("record copy %d is not what it was", l);
	}
	close(fd);
	if (read_number(SYSFS "/ubi0/ro_mode") != 0)
		fail("ubi0 turned read-only");
	if (stopped) {
		say("STOPPED by signal %d, both record copies are as before", (int)stopped);
		return EXIT_OPEN;
	}
	if (err || !writes)
		return EXIT_OPEN;
	say("PASS: both record copies are as before");
	return EXIT_PASS;
}

static void volume_sha(int vol, uint8_t out[32])
{
	int fd = volume_open(vol, O_RDONLY), l;
	struct sha h;

	if (fd < 0)
		refuse("cannot open %s: %s", VOLUMES[vol].name, strerror(errno));
	sha_init(&h);
	for (l = 0; l < VOLUMES[vol].lebs; l++) {
		check_stop();
		if (read_copy(fd, l, leb_work))
			fail("cannot read %s:%d: %s", VOLUMES[vol].name, l, strerror(errno));
		sha_add(&h, leb_work, LEB_BYTES);
	}
	sha_end(&h, out);
	close(fd);
}

struct queued {
	int lnum;
	int peb;
	int done;
	uint64_t sqnum;
};

static int cmd_cut_move(const char *text)
{
	static struct queued q[MAX_LEBS];
	static int todo[MAX_LEBS];
	int seconds = number(text, CUT_SECONDS_MAX), vol, mapped = 0, next = 0, queued = 0;
	int moved = 0, skipped = 0, cut_now = 0, late = 0, err = 0, i, l;
	uint64_t start, end, report, settle = 0;
	uint8_t before[32], after[32];
	char guard[64];

	if (seconds < 1)
		refuse("SECONDS is 1 to %d", CUT_SECONDS_MAX);
	require_guard(guard, sizeof(guard));
	vol = V_SYSTEM_A + running_slot();
	if (process_running("opendot-ubi-ins"))
		refuse("an update is being installed");
	open_mtd();
	open_ubi();
	scan();
	for (l = 0; l < VOLUMES[vol].lebs; l++)
		if (map[vol][l] >= 0)
			todo[mapped++] = l;
	if (mapped < 2 * FEW_BLOCKS)
		refuse("%s has only %d mapped blocks", VOLUMES[vol].name, mapped);
	say("WAIT");
	say("reading %s, %d blocks are mapped", VOLUMES[vol].name, mapped);
	volume_sha(vol, before);
	start = now_ns();
	end = start + (uint64_t)seconds * 1000000000ull;
	report = start + 1000000000ull;
	for (;;) {
		uint64_t t = now_ns();

		if (!late && (stopped || err || t >= end || mapped - skipped - moved < FEW_BLOCKS)) {
			say("TOO LATE");
			late = 1;
			settle = t + MOVE_SECONDS * 1000000000ull;
		}
		while (!late && !stopped && !err && next < mapped && queued - moved < BATCH &&
		       now_ns() < end) {
			struct queued *e = &q[queued];
			int peb = map[vol][todo[next]];

			e->lnum = todo[next++];
			e->peb = peb;
			e->sqnum = blocks[peb].sqnum;
			e->done = 0;
			err = request(peb, vol, e->lnum, e->sqnum);
			if (!err)
				queued++;
			else if (err == ESTALE) {
				err = 0;
				skipped++;
			}
		}
		for (i = 0; i < queued; i++) {
			if (q[i].done || still_holds(q[i].peb, vol, q[i].lnum, q[i].sqnum))
				continue;
			q[i].done = 1;
			moved++;
			if (!cut_now && !late) {
				say("CUT NOW");
				cut_now = 1;
			}
		}
		t = now_ns();
		if (!late && t >= report) {
			say("%llu s: moved %d, queued %d of %d",
			    (unsigned long long)((t - start) / 1000000000ull), moved, queued, mapped);
			while (report <= t)
				report += 1000000000ull;
		}
		if (late && (stopped || moved == queued || t >= settle))
			break;
		sleep_ms(20);
	}
	if (stopped) {
		say("STOPPED by signal %d after %d of %d queued moves, nothing is verified",
		    (int)stopped, moved, queued);
		return EXIT_OPEN;
	}
	say("moved %d of %d queued blocks in %llu ms, verifying", moved, queued,
	    (unsigned long long)((now_ns() - start) / 1000000));
	if (moved != queued)
		fail("%d queued blocks did not move within %d s", queued - moved, MOVE_SECONDS);
	if (err && err != EINTR)
		fail("a move request returned %s", strerror(err));
	scan();
	for (l = 0; l < queued; l++)
		if (map[vol][q[l].lnum] < 0 || map[vol][q[l].lnum] == q[l].peb)
			fail("%s:%d does not have a new PEB", VOLUMES[vol].name, q[l].lnum);
	volume_sha(vol, after);
	if (memcmp(before, after, sizeof(before)))
		fail("the contents of %s changed", VOLUMES[vol].name);
	if (read_number(SYSFS "/ubi0/ro_mode") != 0)
		fail("ubi0 turned read-only");
	if (!moved) {
		say("NOT TESTED: no block was moved");
		return EXIT_OPEN;
	}
	say("PASS: moved %d blocks of %s, SHA-256 unchanged", moved, VOLUMES[vol].name);
	return EXIT_PASS;
}

static int usage(void)
{
	fputs("usage: nand-check list [VOLUME]\n"
	      "       nand-check move VOLUME LEB\n"
	      "       nand-check stay uboot_b LEB | stay table 0|1\n"
	      "       nand-check refused VOLUME\n"
	      "       nand-check cut-cache SECONDS\n"
	      "       nand-check cut-move SECONDS\n",
	      stderr);
	return EXIT_REFUSED;
}

int main(int argc, char **argv)
{
	static const int signals[] = { SIGINT, SIGHUP, SIGTERM, SIGPIPE };
	struct sigaction sa;
	const char *cmd;
	size_t i;

	memset(&sa, 0, sizeof(sa));
	sa.sa_handler = on_signal;
	for (i = 0; i < sizeof(signals) / sizeof(signals[0]); i++)
		sigaction(signals[i], &sa, NULL);
	if (argc < 2)
		return usage();
	cmd = argv[1];
	if (!strcmp(cmd, "list") && argc <= 3)
		return cmd_list(argc == 3 ? argv[2] : NULL);
	if (!strcmp(cmd, "move") && argc == 4)
		return cmd_move(argv[2], argv[3]);
	if (!strcmp(cmd, "stay") && argc == 4)
		return cmd_stay(argv[2], argv[3]);
	if (!strcmp(cmd, "refused") && argc == 3)
		return cmd_refused(argv[2]);
	if (!strcmp(cmd, "cut-cache") && argc == 3)
		return cmd_cut_cache(argv[2]);
	if (!strcmp(cmd, "cut-move") && argc == 3)
		return cmd_cut_move(argv[2]);
	return usage();
}
