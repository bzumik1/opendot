// SPDX-License-Identifier: GPL-2.0-or-later

#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "opendot_diag.h"
#include "opendot_ol1.h"
#include "opendot_ram_image.h"

#define LINE 4096
#define MAX OD_OL1_IMAGE_MIN
#define CHUNK 3000
#define SA "0123456789abcdef"
#define SB "fedcba9876543210"
#define FIELDS "slot=b act=BOOT rec=2 fc=0 fit=ok"
#define ABC "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
#define ABC_LAST "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ac"
#define ZERO64 "0000000000000000000000000000000000000000000000000000000000000000"

static unsigned long checks;
static unsigned long failures;

#define CHECK(cond, ...)                                                   \
	do {                                                               \
		checks++;                                                  \
		if (!(cond)) {                                             \
			failures++;                                        \
			if (failures <= 20) {                              \
				fprintf(stderr, "%s:%d: ", __FILE__,       \
					__LINE__);                         \
				fprintf(stderr, __VA_ARGS__);              \
				fputc('\n', stderr);                       \
			}                                                  \
		}                                                          \
	} while (0)

static const uint32_t sha_k[64] = {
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

static uint32_t ror(uint32_t v, int n)
{
	return v >> n | v << (32 - n);
}

static void sha_block(uint32_t h[8], const uint8_t *p)
{
	uint32_t w[64];
	uint32_t s[8];
	int i;

	for (i = 0; i < 16; i++)
		w[i] = (uint32_t)p[4 * i] << 24 | (uint32_t)p[4 * i + 1] << 16 |
		       (uint32_t)p[4 * i + 2] << 8 | p[4 * i + 3];
	for (; i < 64; i++)
		w[i] = w[i - 16] + w[i - 7] +
		       (ror(w[i - 15], 7) ^ ror(w[i - 15], 18) ^ w[i - 15] >> 3) +
		       (ror(w[i - 2], 17) ^ ror(w[i - 2], 19) ^ w[i - 2] >> 10);
	memcpy(s, h, sizeof(s));
	for (i = 0; i < 64; i++) {
		uint32_t a = s[7] + sha_k[i] + w[i] +
			     (ror(s[4], 6) ^ ror(s[4], 11) ^ ror(s[4], 25)) +
			     ((s[4] & s[5]) ^ (~s[4] & s[6]));
		uint32_t b = (ror(s[0], 2) ^ ror(s[0], 13) ^ ror(s[0], 22)) +
			     ((s[0] & s[1]) ^ (s[0] & s[2]) ^ (s[1] & s[2]));

		memmove(s + 1, s, 7 * sizeof(s[0]));
		s[4] += a;
		s[0] = a + b;
	}
	for (i = 0; i < 8; i++)
		h[i] += s[i];
}

static void sha256(const uint8_t *data, size_t len, uint8_t out[32])
{
	uint32_t h[8] = { 0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
			  0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19 };
	uint8_t tail[128] = { 0 };
	size_t rest = len % 64;
	size_t size = rest < 56 ? 64 : 128;
	size_t i;

	for (i = 0; i + 64 <= len; i += 64)
		sha_block(h, data + i);
	if (rest)
		memcpy(tail, data + i, rest);
	tail[rest] = 0x80;
	for (i = 0; i < 8; i++)
		tail[size - 1 - i] = (uint8_t)((uint64_t)len * 8 >> (8 * i));
	for (i = 0; i < size; i += 64)
		sha_block(h, tail + i);
	for (i = 0; i < 32; i++)
		out[i] = (uint8_t)(h[i / 4] >> (24 - 8 * (i % 4)));
}

static void hex(char *out, const uint8_t *in, size_t len)
{
	size_t i;

	for (i = 0; i < len; i++)
		sprintf(out + 2 * i, "%02x", in[i]);
}

static uint32_t crc32_of(const char *text, size_t len)
{
	uint32_t crc = 0xffffffff;
	uint32_t table;
	size_t i;
	int bit;

	for (i = 0; i < len; i++) {
		table = (crc ^ (uint8_t)text[i]) & 0xff;
		for (bit = 0; bit < 8; bit++)
			table = table & 1 ? table >> 1 ^ 0xedb88320 : table >> 1;
		crc = table ^ crc >> 8;
	}

	return ~crc;
}

struct unit {
	struct od_ol1 o;
	uint8_t *image;
	char *lines;
	char answer[OD_OL1_ANSWER_SIZE + 1];
	unsigned int answers;
	unsigned int hashes;
	unsigned int boots;
	size_t boot_size;
	unsigned int dryruns;
	bool bootable;
	bool real;
	bool dryrun_ok;
	const char *fields;
	enum od_ol1_nand seen;
};

static void hook_sha256(void *ctx, const uint8_t *data, size_t len,
			uint8_t digest[OD_OL1_SHA256_LEN])
{
	((struct unit *)ctx)->hashes++;
	sha256(data, len, digest);
}

static void hook_send(void *ctx, const char *line, size_t len)
{
	struct unit *u = ctx;

	if (len > OD_OL1_ANSWER_SIZE)
		abort();
	memcpy(u->answer, line, len);
	u->answer[len] = '\0';
	u->answers++;
}

static bool hook_bootable(void *ctx, const uint8_t *image, size_t size)
{
	struct unit *u = ctx;

	if (image != u->image || !size)
		abort();
	u->boots++;
	u->boot_size = size;

	if (u->real) {
		uint64_t fit;

		return od_ram_image_fit(image, size, &fit);
	}

	return u->bootable;
}

static bool hook_dryrun(void *ctx, char *fields, size_t size)
{
	struct unit *u = ctx;

	u->dryruns++;
	u->seen = u->o.nand;
	if (strlen(u->fields) < size)
		strcpy(fields, u->fields);
	else
		memset(fields, 'x', size);

	return u->dryrun_ok;
}

static const struct od_ol1_ops ops = {
	.sha256 = hook_sha256,
	.send = hook_send,
	.bootable = hook_bootable,
	.dryrun = hook_dryrun,
};

static struct od_ol1_setup setup_of(struct unit *u)
{
	return (struct od_ol1_setup){
		.ops = &ops,
		.ctx = u,
		.build = "web-loader-test",
		.el = 3,
		.reset_ticks = 1000,
		.config_ticks = 2000,
		.starts = 7,
		.image = u->image,
		.max = MAX,
		.lines = u->lines,
		.lines_size = 2 * LINE,
		.line = LINE,
	};
}

static void start(struct unit *u)
{
	uint8_t *image = u->image;
	char *lines = u->lines;
	struct od_ol1_setup setup;

	memset(u, 0, sizeof(*u));
	u->image = image ? image : malloc(MAX);
	u->lines = lines ? lines : malloc(2 * LINE);
	if (!u->image || !u->lines)
		abort();
	u->bootable = true;
	u->dryrun_ok = true;
	u->fields = FIELDS;
	setup = setup_of(u);
	if (!od_ol1_init(&u->o, &setup))
		abort();
}

static void stop(struct unit *u)
{
	free(u->image);
	free(u->lines);
}

static void bytes(struct unit *u, const char *data, size_t len)
{
	uint8_t *copy = malloc(len ? len : 1);

	if (!copy)
		abort();
	memcpy(copy, data, len);
	u->answers = 0;
	u->answer[0] = '\0';
	od_ol1_input(&u->o, copy, len);
	free(copy);
}

static size_t seal(char *out, size_t size, const char *format, va_list ap)
{
	int len = vsnprintf(out, size, format, ap);

	if (len < 0 || (size_t)len + 11 > size)
		abort();

	return (size_t)(len + sprintf(out + len, " %08x\n",
				      crc32_of(out, (size_t)len)));
}

static const char *ask(struct unit *u, const char *format, ...)
{
	static char line[4 * LINE];
	va_list ap;
	size_t len;

	va_start(ap, format);
	len = seal(line, sizeof(line), format, ap);
	va_end(ap);
	bytes(u, line, len);

	return u->answer;
}

static bool is(struct unit *u, const char *format, ...)
{
	char want[OD_OL1_ANSWER_SIZE + 64];
	va_list ap;

	va_start(ap, format);
	seal(want, sizeof(want), format, ap);
	va_end(ap);

	return u->answers == 1 && !strcmp(u->answer, want);
}

static bool says(struct unit *u, const char *field)
{
	return u->answers == 1 && strstr(u->answer, field);
}

static void load_abc(struct unit *u, const char *session, unsigned int id)
{
	ask(u, "ol1 %s %u LOAD 3 %s", session, id, ABC);
	CHECK(is(u, "OL1 %s %u OK 0", session, id), "load: %s", u->answer);
	ask(u, "ol1 %s %u DATA 0 YWJj", session, id + 1);
	CHECK(is(u, "OL1 %s %u OK 3", session, id + 1), "data: %s", u->answer);
	ask(u, "ol1 %s %u CHECK", session, id + 2);
	CHECK(is(u, "OL1 %s %u OK " ABC, session, id + 2), "check: %s",
	      u->answer);
}

static void base64(char *out, const uint8_t *in, size_t len)
{
	static const char digits[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZ"
				     "abcdefghijklmnopqrstuvwxyz0123456789+/";
	size_t i;

	for (i = 0; i < len; i += 3) {
		uint32_t v = (uint32_t)in[i] << 16;

		if (i + 1 < len)
			v |= (uint32_t)in[i + 1] << 8;
		if (i + 2 < len)
			v |= in[i + 2];
		*out++ = digits[v >> 18];
		*out++ = digits[v >> 12 & 63];
		*out++ = i + 1 < len ? digits[v >> 6 & 63] : '=';
		*out++ = i + 2 < len ? digits[v & 63] : '=';
	}
	*out = '\0';
}

static const char *data(struct unit *u, unsigned int id, size_t offset,
			const uint8_t *in, size_t len)
{
	static char text[2 * LINE];

	if (len > CHUNK)
		abort();
	base64(text, in, len);

	return ask(u, "ol1 " SA " %u DATA %zu %s", id, offset, text);
}

static void hash_of(char *out, const uint8_t *in, size_t len)
{
	uint8_t digest[32];

	sha256(in, len, digest);
	hex(out, digest, sizeof(digest));
}

static uint8_t *pattern(size_t size, char *hash)
{
	uint8_t *image = malloc(size);
	uint32_t v = 1;
	size_t i;

	if (!image)
		abort();
	for (i = 0; i < size; i++) {
		v = v * 1664525 + 1013904223;
		image[i] = (uint8_t)(v >> 24);
	}
	hash_of(hash, image, size);

	return image;
}

static unsigned int load_image(struct unit *u, unsigned int id,
			       const uint8_t *image, size_t size,
			       const char *hash)
{
	size_t offset = 0;
	size_t len;

	ask(u, "ol1 " SA " %u LOAD %zu %s", id, size, hash);
	CHECK(is(u, "OL1 " SA " %u OK 0", id), "load %zu: %s", size, u->answer);
	id++;
	while (offset < size) {
		len = size - offset < CHUNK ? size - offset : CHUNK;
		data(u, id, offset, image + offset, len);
		offset += len;
		if (!is(u, "OL1 " SA " %u OK %zu", id, offset)) {
			CHECK(0, "data up to %zu of %zu: %s", offset, size,
			      u->answer);
			break;
		}
		id++;
	}

	return id;
}

static void test_vectors(struct unit *u)
{
	static const char hello[] = "ol1 " SA " 1 HELLO 60678acd\n";
	uint8_t digest[32];
	char text[65];

	sha256((const uint8_t *)"abc", 3, digest);
	hex(text, digest, 32);
	CHECK(!strcmp(text, ABC), "sha256 abc %s", text);
	sha256((const uint8_t *)"", 0, digest);
	hex(text, digest, 32);
	CHECK(!strcmp(text, "e3b0c44298fc1c149afbf4c8996fb924"
			    "27ae41e4649b934ca495991b7852b855"),
	      "sha256 empty %s", text);
	CHECK(crc32_of("123456789", 9) == 0xcbf43926, "crc32");

	start(u);
	bytes(u, hello, sizeof(hello) - 1);
	CHECK(u->answers == 1, "HELLO vector of zlib");
}

static void test_setup(struct unit *u)
{
	char longest[OD_OL1_BUILD_MAX + 2];
	struct od_ol1_setup setup;
	struct od_ol1 o;
	unsigned int el;

	start(u);
	for (el = 0; el < 5; el++) {
		setup = setup_of(u);
		setup.el = el;
		CHECK(od_ol1_init(&o, &setup) == (el == 3), "EL%u", el);
	}
	setup = setup_of(u);
	setup.max = OD_OL1_IMAGE_MIN - 1;
	CHECK(!od_ol1_init(&o, &setup), "small image buffer");
	setup = setup_of(u);
	setup.line = OD_OL1_LINE_MIN - 1;
	CHECK(!od_ol1_init(&o, &setup), "short line");
	setup = setup_of(u);
	setup.lines_size = LINE;
	CHECK(!od_ol1_init(&o, &setup), "room for one line");
	setup.lines_size = 2 * LINE - 1;
	CHECK(!od_ol1_init(&o, &setup), "one byte short of two lines");
	setup.lines_size = 2 * LINE;
	CHECK(od_ol1_init(&o, &setup), "room for two lines");
	setup.line = UINT32_MAX;
	CHECK(!od_ol1_init(&o, &setup), "a line longer than the buffer");
	setup = setup_of(u);
	setup.build = "a b";
	CHECK(!od_ol1_init(&o, &setup), "space in build");
	setup.build = "";
	CHECK(!od_ol1_init(&o, &setup), "empty build");
	memset(longest, 'x', sizeof(longest));
	longest[OD_OL1_BUILD_MAX + 1] = '\0';
	setup.build = longest;
	CHECK(!od_ol1_init(&o, &setup), "long build");
	longest[OD_OL1_BUILD_MAX] = '\0';
	CHECK(od_ol1_init(&o, &setup), "longest build");
}

static void test_boot_id(struct unit *u)
{
	struct od_ol1_setup setup;
	struct od_ol1 other;
	int i;

	start(u);
	CHECK(strlen(u->o.boot) == 32 &&
		      strspn(u->o.boot, "0123456789abcdef") == 32,
	      "boot %s", u->o.boot);
	setup = setup_of(u);
	CHECK(od_ol1_init(&other, &setup) && !strcmp(other.boot, u->o.boot),
	      "the same inputs");
	for (i = 0; i < 3; i++) {
		setup = setup_of(u);
		setup.reset_ticks += i == 0;
		setup.config_ticks += i == 1;
		setup.starts += i == 2;
		CHECK(od_ol1_init(&other, &setup) &&
			      strcmp(other.boot, u->o.boot),
		      "input %d does not change boot", i);
	}
}

static void hello(struct unit *u, const char *session, const char *state,
		  const char *nand, const char *dryrun)
{
	ask(u, "ol1 %s 1 HELLO", session);
	CHECK(is(u,
		 "OL1 %s 1 OK boot=%s product=cannoli build=web-loader-test "
		 "el=3 max=16777216 line=4096 state=%s nand=%s dryrun=%s",
		 session, u->o.boot, state, nand, dryrun),
	      "hello %s/%s/%s: %s", state, nand, dryrun, u->answer);
}

static void test_commands(struct unit *u)
{
	char first[OD_OL1_ANSWER_SIZE + 1];

	start(u);
	hello(u, SA, "empty", "untouched", "-");
	ask(u, "ol1 " SA " 2 CHECK");
	CHECK(is(u, "OL1 " SA " 2 ERR STATE"), "check empty: %s", u->answer);
	ask(u, "ol1 " SA " 3 DATA 0 YWJj");
	CHECK(is(u, "OL1 " SA " 3 ERR STATE"), "data empty: %s", u->answer);
	ask(u, "ol1 " SA " 4 BOOT " ABC);
	CHECK(is(u, "OL1 " SA " 4 ERR STATE"), "boot empty: %s", u->answer);
	load_abc(u, SA, 5);
	CHECK(!memcmp(u->image, "abc", 3), "image");
	ask(u, "ol1 " SA " 8 CHECK");
	CHECK(is(u, "OL1 " SA " 8 OK " ABC), "check again: %s", u->answer);
	ask(u, "ol1 " SA " 9 DATA 3 YWJj");
	CHECK(is(u, "OL1 " SA " 9 ERR STATE"), "data ready: %s", u->answer);
	ask(u, "ol1 " SA " 10 BOOT " ZERO64);
	CHECK(is(u, "OL1 " SA " 10 ERR HASH"), "other hash: %s", u->answer);
	CHECK(!u->boots && !od_ol1_boot_size(&u->o), "nothing booted");
	ask(u, "ol1 " SA " 11 BOOT " ABC);
	CHECK(is(u, "OL1 " SA " 11 OK"), "boot: %s", u->answer);
	CHECK(u->boots == 1 && od_ol1_boot_size(&u->o) == 3, "boot asked");
	CHECK(u->boot_size == 3, "bootable got %zu bytes", u->boot_size);
	strcpy(first, u->answer);
	ask(u, "ol1 " SA " 11 BOOT " ABC);
	CHECK(u->answers == 1 && !strcmp(first, u->answer) && u->boots == 1,
	      "repeated boot: %s", u->answer);
	ask(u, "ol1 " SA " 12 BOOT " ABC);
	CHECK(is(u, "OL1 " SA " 12 ERR STATE"), "second boot: %s", u->answer);
	ask(u, "ol1 " SA " 13 LOAD 3 " ABC);
	CHECK(is(u, "OL1 " SA " 13 ERR STATE"), "load booting: %s", u->answer);
	ask(u, "ol1 " SA " 14 DRYRUN");
	CHECK(is(u, "OL1 " SA " 14 ERR STATE") && !u->dryruns,
	      "dryrun booting: %s", u->answer);
	ask(u, "ol1 " SA " 15 CHECK");
	CHECK(is(u, "OL1 " SA " 15 ERR STATE") && od_ol1_boot_size(&u->o),
	      "check booting: %s", u->answer);
	ask(u, "ol1 " SA " 16 DATA 3 YWJj");
	CHECK(is(u, "OL1 " SA " 16 ERR STATE"), "data booting: %s", u->answer);
	hello(u, SB, "booting", "untouched", "-");
}

static void test_ready(struct unit *u)
{
	unsigned int hashes;

	start(u);
	hello(u, SA, "empty", "untouched", "-");
	load_abc(u, SA, 2);
	ask(u, "ol1 " SA " 5 LOAD 3 " ZERO64);
	CHECK(is(u, "OL1 " SA " 5 OK 0") && u->o.state == OD_OL1_LOADING,
	      "load ready: %s", u->answer);
	ask(u, "ol1 " SA " 6 BOOT " ZERO64);
	CHECK(is(u, "OL1 " SA " 6 ERR STATE") && !u->boots,
	      "boot of an image that never came: %s", u->answer);
	ask(u, "ol1 " SA " 7 BOOT " ABC);
	CHECK(is(u, "OL1 " SA " 7 ERR STATE") && !u->boots,
	      "boot of the replaced image: %s", u->answer);
	ask(u, "ol1 " SA " 8 CHECK");
	CHECK(is(u, "OL1 " SA " 8 ERR STATE"), "check of nothing: %s",
	      u->answer);

	load_abc(u, SA, 9);
	ask(u, "ol1 " SA " 12 LOAD 0 " ZERO64);
	CHECK(is(u, "OL1 " SA " 12 ERR SIZE"), "nothing: %s", u->answer);
	ask(u, "ol1 " SA " 13 LOAD 16777217 " ZERO64);
	CHECK(is(u, "OL1 " SA " 13 ERR SIZE"), "too large: %s", u->answer);
	ask(u, "ol1 " SA " 14 LOAD 3 x");
	CHECK(is(u, "OL1 " SA " 14 ERR ARGS"), "no hash: %s", u->answer);
	hashes = u->hashes;
	ask(u, "ol1 " SA " 15 CHECK");
	CHECK(is(u, "OL1 " SA " 15 OK " ABC) && u->hashes == hashes + 1,
	      "kept and hashed again: %s", u->answer);
	u->image[2] = 'd';
	ask(u, "ol1 " SA " 16 CHECK");
	CHECK(is(u, "OL1 " SA " 16 ERR HASH"), "changed in RAM: %s", u->answer);
	u->image[2] = 'c';
	ask(u, "ol1 " SA " 17 BOOT " ABC);
	CHECK(is(u, "OL1 " SA " 17 ERR STATE") && !u->boots,
	      "boot after a failed check: %s", u->answer);

	load_abc(u, SA, 18);
	ask(u, "ol1 " SA " 21 LOAD 0 " ZERO64);
	ask(u, "ol1 " SA " 22 BOOT " ABC);
	CHECK(is(u, "OL1 " SA " 22 OK") && u->boot_size == 3,
	      "boot after a refused load: %s", u->answer);

	start(u);
	hello(u, SA, "empty", "untouched", "-");
	ask(u, "ol1 " SA " 2 LOAD 3 " ABC);
	ask(u, "ol1 " SA " 3 DATA 0 YQ==");
	ask(u, "ol1 " SA " 4 LOAD 16777217 " ZERO64);
	CHECK(is(u, "OL1 " SA " 4 ERR SIZE"), "too large: %s", u->answer);
	ask(u, "ol1 " SA " 5 DATA 1 YmM=");
	CHECK(is(u, "OL1 " SA " 5 OK 3"), "loading goes on: %s", u->answer);
	ask(u, "ol1 " SA " 6 CHECK");
	CHECK(is(u, "OL1 " SA " 6 OK " ABC), "check: %s", u->answer);
}

static void test_every_digit(struct unit *u)
{
	char hash[] = ABC;
	unsigned int id = 2;
	size_t i;

	start(u);
	hello(u, SA, "empty", "untouched", "-");
	for (i = 0; i < 64; i++) {
		hash[i] = ABC[i] == '0' ? '1' : '0';
		ask(u, "ol1 " SA " %u LOAD 3 %s", id++, hash);
		ask(u, "ol1 " SA " %u DATA 0 YWJj", id++);
		ask(u, "ol1 " SA " %u CHECK", id);
		CHECK(is(u, "OL1 " SA " %u ERR HASH", id) &&
			      u->o.state == OD_OL1_FAILED,
		      "check, digit %zu: %s", i, u->answer);
		id++;
		hash[i] = ABC[i];
	}
	load_abc(u, SA, id);
	id += 3;
	for (i = 0; i < 64; i++) {
		hash[i] = ABC[i] == '0' ? '1' : '0';
		ask(u, "ol1 " SA " %u BOOT %s", id, hash);
		CHECK(is(u, "OL1 " SA " %u ERR HASH", id) && !u->boots,
		      "boot, digit %zu: %s", i, u->answer);
		id++;
		hash[i] = ABC[i];
	}
	ask(u, "ol1 " SA " %u BOOT " ABC_LAST, id);
	CHECK(is(u, "OL1 " SA " %u ERR HASH", id), "last digit: %s", u->answer);
	id++;
	ask(u, "ol1 " SA " %u BOOT " ABC, id);
	CHECK(is(u, "OL1 " SA " %u OK", id), "boot: %s", u->answer);
}

static void test_end_of_image(struct unit *u)
{
	static const size_t sizes[] = { 55,    56,    63,    64,    65,
					4095,  4096,  4097,  5000,  65535,
					65536, 65537, 70000, 200001 };
	char hash[65];
	uint8_t *image;
	unsigned int id = 2;
	size_t rest;
	size_t size;
	size_t i;

	start(u);
	hello(u, SA, "empty", "untouched", "-");
	for (i = 0; i < sizeof(sizes) / sizeof(sizes[0]); i++) {
		size = sizes[i];
		image = pattern(size, hash);

		image[size - 1] ^= 1;
		id = load_image(u, id, image, size, hash);
		ask(u, "ol1 " SA " %u CHECK", id);
		CHECK(is(u, "OL1 " SA " %u ERR HASH", id),
		      "%zu bytes, last one wrong: %s", size, u->answer);
		id++;
		image[size - 1] ^= 1;

		memset(u->image, 0x5a, size + 8);
		ask(u, "ol1 " SA " %u LOAD %zu %s", id, size, hash);
		id++;
		for (rest = size; rest > CHUNK - 1; rest -= CHUNK / 2, id++)
			data(u, id, size - rest, image + size - rest,
			     CHUNK / 2);
		CHECK(u->o.next == size - rest, "%zu bytes: next %u", size,
		      u->o.next);
		image = realloc(image, size + 1);
		if (!image)
			abort();
		image[size] = 0xa5;
		data(u, id, size - rest, image + size - rest, rest + 1);
		CHECK(is(u, "OL1 " SA " %u ERR SIZE", id) &&
			      u->o.next == size - rest &&
			      u->image[size] == 0x5a,
		      "%zu bytes and one more: %s", size, u->answer);
		id++;
		data(u, id, size - rest, image + size - rest, rest);
		CHECK(is(u, "OL1 " SA " %u OK %zu", id, size),
		      "%zu bytes, the rest: %s", size, u->answer);
		id++;
		data(u, id, size, image + size, 1);
		CHECK(is(u, "OL1 " SA " %u ERR SIZE", id) &&
			      u->image[size] == 0x5a,
		      "%zu bytes, one after the last: %s", size, u->answer);
		id++;
		ask(u, "ol1 " SA " %u CHECK", id);
		CHECK(is(u, "OL1 " SA " %u OK %s", id, hash),
		      "%zu bytes: %s", size, u->answer);
		id++;
		free(image);
	}
}

static void test_full_image(struct unit *u)
{
	char hash[65];
	uint8_t *image = pattern(MAX, hash);
	unsigned int id;

	start(u);
	hello(u, SA, "empty", "untouched", "-");
	id = load_image(u, 2, image, MAX, hash);
	CHECK(u->o.next == MAX && !memcmp(u->image, image, MAX),
	      "%u bytes arrived", u->o.next);
	data(u, id, MAX, image, 1);
	CHECK(is(u, "OL1 " SA " %u ERR SIZE", id), "one more: %s", u->answer);
	id++;
	ask(u, "ol1 " SA " %u CHECK", id);
	CHECK(is(u, "OL1 " SA " %u OK %s", id, hash), "check: %s", u->answer);
	id++;
	ask(u, "ol1 " SA " %u BOOT %s", id, hash);
	CHECK(is(u, "OL1 " SA " %u OK", id) && u->boot_size == MAX &&
		      od_ol1_boot_size(&u->o) == MAX,
	      "boot: %s", u->answer);
	free(image);
}

static void put32(uint8_t *out, uint32_t v, bool big)
{
	int i;

	for (i = 0; i < 4; i++)
		out[i] = (uint8_t)(v >> (big ? 24 - 8 * i : 8 * i));
}

static uint8_t *fit_image(size_t size, size_t page, char *hash)
{
	uint8_t *image = pattern(size, hash);

	if (page) {
		memset(image, 0, page);
		memcpy(image, OD_BOOTIMG_MAGIC, OD_BOOTIMG_MAGIC_LEN);
		put32(image + OD_BOOTIMG_KERNEL_SIZE_OFF,
		      (uint32_t)(size - page), false);
		put32(image + OD_BOOTIMG_PAGE_SIZE_OFF, (uint32_t)page, false);
	}
	memset(image + page, 0, OD_FDT_HEADER_SIZE);
	put32(image + page, OD_FDT_MAGIC, true);
	put32(image + page + 4, (uint32_t)(size - page), true);
	put32(image + page + 20, OD_FDT_VERSION, true);
	hash_of(hash, image, size);

	return image;
}

static void test_leftovers(struct unit *u)
{
	const size_t long_size = 9000;
	const size_t short_size = 5000;
	uint8_t *image;
	uint64_t fit;
	char hash[65];
	unsigned int id = 2;
	size_t page;

	start(u);
	u->real = true;
	hello(u, SA, "empty", "untouched", "-");
	for (page = 0; page <= 2048; page += 2048) {
		image = fit_image(long_size, page, hash);
		id = load_image(u, id, image, long_size, hash);
		ask(u, "ol1 " SA " %u CHECK", id);
		CHECK(is(u, "OL1 " SA " %u OK %s", id, hash),
		      "page %zu, long check: %s", page, u->answer);
		id++;
		CHECK(hook_bootable(u, u->image, long_size),
		      "page %zu, the long image", page);

		hash_of(hash, image, short_size);
		id = load_image(u, id, image, short_size, hash);
		ask(u, "ol1 " SA " %u CHECK", id);
		CHECK(is(u, "OL1 " SA " %u OK %s", id, hash),
		      "page %zu, short check: %s", page, u->answer);
		id++;
		CHECK(od_ram_image_fit(u->image, MAX, &fit) &&
			      fit == page,
		      "page %zu: the whole buffer hides the difference", page);
		ask(u, "ol1 " SA " %u BOOT %s", id, hash);
		CHECK(is(u, "OL1 " SA " %u ERR BOOT", id) &&
			      !od_ol1_boot_size(&u->o) &&
			      u->o.state == OD_OL1_FAILED,
		      "page %zu, short image with leftovers: %s", page,
		      u->answer);
		id++;

		id = load_image(u, id, image, short_size, hash);
		ask(u, "ol1 " SA " %u BOOT %s", id, hash);
		CHECK(is(u, "OL1 " SA " %u ERR STATE", id),
		      "page %zu, not checked: %s", page, u->answer);
		id++;
		free(image);
	}
	image = fit_image(long_size, 0, hash);
	id = load_image(u, id, image, long_size, hash);
	ask(u, "ol1 " SA " %u CHECK", id++);
	ask(u, "ol1 " SA " %u BOOT %s", id, hash);
	CHECK(is(u, "OL1 " SA " %u OK", id) &&
		      od_ol1_boot_size(&u->o) == long_size,
	      "whole image: %s", u->answer);
	free(image);
}

static void test_arguments(struct unit *u)
{
	static const struct {
		const char *command;
		const char *code;
	} table[] = {
		{ "LOAD", "ARGS" },
		{ "LOAD 3", "ARGS" },
		{ "LOAD 3 " ABC " 1", "ARGS" },
		{ "LOAD 03 " ABC, "ARGS" },
		{ "LOAD -3 " ABC, "ARGS" },
		{ "LOAD 0x3 " ABC, "ARGS" },
		{ "LOAD  " ABC, "ARGS" },
		{ "LOAD 3 BA7816BF8F01CFEA414140DE5DAE2223"
		  "B00361A396177A9CB410FF61F20015AD", "ARGS" },
		{ "LOAD 3 ba78", "ARGS" },
		{ "LOAD 0 " ABC, "SIZE" },
		{ "LOAD 16777217 " ABC, "SIZE" },
		{ "LOAD 4294967299 " ABC, "SIZE" },
		{ "LOAD 18446744073709551619 " ABC, "SIZE" },
		{ "LOAD 99999999999999999999999999 " ABC, "SIZE" },
		{ "DATA", "ARGS" },
		{ "DATA 0", "ARGS" },
		{ "DATA 00 YWJj", "ARGS" },
		{ "DATA 0 YWJj YWJj", "ARGS" },
		{ "DATA x YWJj", "ARGS" },
		{ "CHECK 1", "ARGS" },
		{ "CHECK ", "ARGS" },
		{ "BOOT", "ARGS" },
		{ "BOOT 1", "ARGS" },
		{ "BOOT " ABC " 1", "ARGS" },
		{ "DRYRUN 1", "ARGS" },
		{ "", "COMMAND" },
		{ "hello", "COMMAND" },
		{ "LOADS 3 " ABC, "COMMAND" },
		{ "WRITE 0 YWJj", "COMMAND" },
		{ "ERASE", "COMMAND" },
		{ "READ 0 16", "COMMAND" },
		{ "REBOOT", "COMMAND" },
		{ "HELLO", "ID" },
	};
	unsigned int id = 2;
	size_t i;

	start(u);
	hello(u, SA, "empty", "untouched", "-");
	for (i = 0; i < sizeof(table) / sizeof(table[0]); i++) {
		ask(u, "ol1 " SA " %u %s", id, table[i].command);
		CHECK(is(u, "OL1 " SA " %u ERR %s", id, table[i].code),
		      "'%s': %s", table[i].command, u->answer);
		if (strcmp(table[i].code, "ID"))
			id++;
	}
	CHECK(u->o.state == OD_OL1_EMPTY && !u->dryruns && u->hashes == 1,
	      "nothing carried out");
	ask(u, "ol1 " SA " %u LOAD 16777216 " ABC, id);
	CHECK(is(u, "OL1 " SA " %u OK 0", id), "largest: %s", u->answer);
}

static void test_data(struct unit *u)
{
	static const struct {
		const char *text;
		const char *code;
	} table[] = {
		{ "", "SIZE" },	       { "YWJjZA==", "SIZE" },
		{ "YWJjZGVm", "SIZE" }, { "YWJ", "DATA" },
		{ "YWJjY", "DATA" },    { "YW=j", "DATA" },
		{ "Y===", "DATA" },     { "====", "DATA" },
		{ "YWI", "DATA" },      { "YWJ=", "DATA" },
		{ "YX==", "DATA" },     { "YW-_", "DATA" },
		{ "YWJj====", "DATA" }, { "=WJj", "DATA" },
	};
	unsigned int id = 3;
	size_t i;

	start(u);
	hello(u, SA, "empty", "untouched", "-");
	memset(u->image, 0x5a, 16);
	ask(u, "ol1 " SA " 2 LOAD 3 " ABC);
	for (i = 0; i < sizeof(table) / sizeof(table[0]); i++, id++) {
		ask(u, "ol1 " SA " %u DATA 0 %s", id, table[i].text);
		CHECK(is(u, "OL1 " SA " %u ERR %s", id, table[i].code),
		      "'%s': %s", table[i].text, u->answer);
		CHECK(u->o.next == 0 && u->image[0] == 0x5a, "'%s' copied",
		      table[i].text);
	}
	ask(u, "ol1 " SA " %u DATA 1 YWJj", id);
	CHECK(is(u, "OL1 " SA " %u ERR OFFSET 0", id), "jump: %s", u->answer);
	id++;
	ask(u, "ol1 " SA " %u DATA 4294967296 YWJj", id);
	CHECK(is(u, "OL1 " SA " %u ERR OFFSET 0", id), "wrap: %s", u->answer);
	id++;
	ask(u, "ol1 " SA " %u DATA 0 YQ==", id);
	CHECK(is(u, "OL1 " SA " %u OK 1", id), "one byte: %s", u->answer);
	id++;
	ask(u, "ol1 " SA " %u CHECK", id);
	CHECK(is(u, "OL1 " SA " %u ERR STATE", id), "early: %s", u->answer);
	id++;
	ask(u, "ol1 " SA " %u DATA 0 YQ==", id);
	CHECK(is(u, "OL1 " SA " %u ERR OFFSET 1", id), "back: %s", u->answer);
	id++;
	ask(u, "ol1 " SA " %u DATA 1 Yg==", id);
	CHECK(is(u, "OL1 " SA " %u OK 2", id), "second byte: %s", u->answer);
	id++;
	ask(u, "ol1 " SA " %u CHECK", id);
	CHECK(is(u, "OL1 " SA " %u ERR STATE", id), "one missing: %s",
	      u->answer);
	id++;
	ask(u, "ol1 " SA " %u DATA 2 Yw==", id);
	CHECK(is(u, "OL1 " SA " %u OK 3", id), "last byte: %s", u->answer);
	id++;
	ask(u, "ol1 " SA " %u DATA 3 YQ==", id);
	CHECK(is(u, "OL1 " SA " %u ERR SIZE", id), "beyond: %s", u->answer);
	CHECK(!memcmp(u->image, "abc\x5a", 4), "image");
	id++;
	ask(u, "ol1 " SA " %u CHECK", id);
	CHECK(is(u, "OL1 " SA " %u OK " ABC, id), "check: %s", u->answer);
}

static void test_failed_image(struct unit *u)
{
	start(u);
	hello(u, SA, "empty", "untouched", "-");
	ask(u, "ol1 " SA " 2 LOAD 3 " ZERO64);
	ask(u, "ol1 " SA " 3 DATA 0 YWJj");
	ask(u, "ol1 " SA " 4 CHECK");
	CHECK(is(u, "OL1 " SA " 4 ERR HASH"), "check: %s", u->answer);
	ask(u, "ol1 " SA " 5 CHECK");
	CHECK(is(u, "OL1 " SA " 5 ERR STATE"), "again: %s", u->answer);
	ask(u, "ol1 " SA " 6 BOOT " ZERO64);
	CHECK(is(u, "OL1 " SA " 6 ERR STATE"), "boot: %s", u->answer);
	ask(u, "ol1 " SA " 7 DATA 3 YWJj");
	CHECK(is(u, "OL1 " SA " 7 ERR STATE"), "data: %s", u->answer);
	hello(u, SB, "failed", "untouched", "-");
	load_abc(u, SB, 2);
	u->bootable = false;
	ask(u, "ol1 " SB " 5 BOOT " ABC);
	CHECK(is(u, "OL1 " SB " 5 ERR BOOT") && !od_ol1_boot_size(&u->o),
	      "not bootable: %s", u->answer);
	ask(u, "ol1 " SB " 6 BOOT " ABC);
	CHECK(is(u, "OL1 " SB " 6 ERR STATE") && u->boots == 1,
	      "still not bootable: %s", u->answer);
	u->bootable = true;
	load_abc(u, SB, 7);
	ask(u, "ol1 " SB " 10 BOOT " ABC);
	CHECK(is(u, "OL1 " SB " 10 OK"), "boot after LOAD: %s", u->answer);
}

static void test_sessions(struct unit *u)
{
	char first[OD_OL1_ANSWER_SIZE + 1];

	start(u);
	ask(u, "ol1 " SA " 1 CHECK");
	CHECK(is(u, "OL1 " SA " 1 ERR SESSION"), "no session: %s", u->answer);
	ask(u, "ol1 " SA " 2 HELLO");
	CHECK(is(u, "OL1 " SA " 2 ERR ID"), "HELLO 2: %s", u->answer);
	ask(u, "ol1 " SA " 1 HELLO x");
	CHECK(is(u, "OL1 " SA " 1 ERR ARGS") && !u->o.open, "HELLO x: %s",
	      u->answer);
	hello(u, SA, "empty", "untouched", "-");
	hello(u, SA, "empty", "untouched", "-");
	ask(u, "ol1 " SA " 2 LOAD 3 " ABC);
	strcpy(first, u->answer);
	ask(u, "ol1 " SA " 3 DATA 0 YQ==");
	ask(u, "ol1 " SA " 3 DATA 0 YQ==");
	CHECK(is(u, "OL1 " SA " 3 OK 1") && u->o.next == 1, "repeated: %s",
	      u->answer);
	ask(u, "ol1 " SA " 3 DATA 0 Yg==");
	CHECK(is(u, "OL1 " SA " 3 ERR ID"), "other line: %s", u->answer);
	ask(u, "ol1 " SA " 3 DATA 0 YQ==");
	CHECK(is(u, "OL1 " SA " 3 OK 1"), "stored answer kept: %s", u->answer);
	ask(u, "ol1 " SA " 2 LOAD 3 " ABC);
	CHECK(is(u, "OL1 " SA " 2 ERR ID") && u->o.next == 1, "older: %s",
	      u->answer);
	ask(u, "ol1 " SA " 5 CHECK");
	CHECK(is(u, "OL1 " SA " 5 ERR ID"), "jump: %s", u->answer);
	ask(u, "ol1 " SA " 0 CHECK");
	CHECK(is(u, "OL1 " SA " 0 ERR ID"), "zero: %s", u->answer);
	ask(u, "ol1 " SA " 1 HELLO");
	CHECK(is(u, "OL1 " SA " 1 ERR ID"), "late HELLO: %s", u->answer);
	ask(u, "ol1 " SA " 4 CHECK");
	CHECK(is(u, "OL1 " SA " 4 ERR STATE"), "error: %s", u->answer);
	ask(u, "ol1 " SA " 4 CHECK");
	CHECK(is(u, "OL1 " SA " 4 ERR STATE"), "stored error: %s", u->answer);

	ask(u, "ol1 " SB " 5 CHECK");
	CHECK(is(u, "OL1 " SB " 5 ERR SESSION"), "other session: %s",
	      u->answer);
	ask(u, "ol1 " SA " 4 CHECK");
	CHECK(is(u, "OL1 " SA " 4 ERR STATE"),
	      "stored answer kept after ERR SESSION: %s", u->answer);
	ask(u, "ol1 " SB " 2 HELLO");
	CHECK(is(u, "OL1 " SB " 2 ERR ID"), "HELLO 2 while open: %s",
	      u->answer);
	ask(u, "ol1 " SB " 1 HELLO x");
	CHECK(is(u, "OL1 " SB " 1 ERR ARGS"), "HELLO x while open: %s",
	      u->answer);
	ask(u, "ol1 " SA " 4 CHECK");
	CHECK(is(u, "OL1 " SA " 4 ERR STATE"),
	      "stored answer kept after ERR ARGS: %s", u->answer);
	ask(u, "ol1 " SA " 5 DATA 1 Yg==");
	CHECK(is(u, "OL1 " SA " 5 OK 2"), "session and image kept: %s",
	      u->answer);

	hello(u, SB, "empty", "untouched", "-");
	ask(u, "ol1 " SA " 4 CHECK");
	CHECK(is(u, "OL1 " SA " 4 ERR SESSION"), "old session: %s", u->answer);
	ask(u, "ol1 " SA " 5 DATA 1 YmM=");
	CHECK(is(u, "OL1 " SA " 5 ERR SESSION"), "old data: %s", u->answer);
	load_abc(u, SB, 2);
	hello(u, SA, "ready:" ABC, "untouched", "-");
	ask(u, "ol1 " SA " 2 BOOT " ABC);
	CHECK(is(u, "OL1 " SA " 2 OK"), "ready kept: %s", u->answer);

	start(u);
	hello(u, SA, "empty", "untouched", "-");
	u->o.id = 4294967294U;
	ask(u, "ol1 " SA " 4294967295 CHECK");
	CHECK(is(u, "OL1 " SA " 4294967295 ERR STATE"), "last ID: %s",
	      u->answer);
	ask(u, "ol1 " SA " 0 CHECK");
	CHECK(is(u, "OL1 " SA " 0 ERR ID"), "after the last ID: %s", u->answer);
	hello(u, SB, "empty", "untouched", "-");
}

static void test_dryrun(struct unit *u)
{
	start(u);
	hello(u, SA, "empty", "untouched", "-");
	load_abc(u, SA, 2);
	ask(u, "ol1 " SA " 5 DRYRUN");
	CHECK(is(u, "OL1 " SA " 5 OK " FIELDS), "dryrun: %s", u->answer);
	CHECK(u->dryruns == 1 && u->seen == OD_OL1_NAND_BUSY, "busy");
	ask(u, "ol1 " SA " 5 DRYRUN");
	ask(u, "ol1 " SA " 6 DRYRUN");
	CHECK(is(u, "OL1 " SA " 6 OK " FIELDS) && u->dryruns == 1,
	      "stored: %s", u->answer);
	ask(u, "ol1 " SA " 7 BOOT " ABC);
	CHECK(is(u, "OL1 " SA " 7 ERR POWER") && !u->boots, "boot: %s",
	      u->answer);
	ask(u, "ol1 " SA " 8 LOAD 3 " ABC);
	CHECK(is(u, "OL1 " SA " 8 ERR POWER"), "load: %s", u->answer);
	hello(u, SB, "ready:" ABC, "read",
	      "slot=b,act=BOOT,rec=2,fc=0,fit=ok");
	ask(u, "ol1 " SB " 2 BOOT " ABC);
	CHECK(is(u, "OL1 " SB " 2 ERR POWER"), "boot later: %s", u->answer);
	ask(u, "ol1 " SB " 3 LOAD 3 " ABC);
	CHECK(is(u, "OL1 " SB " 3 ERR POWER"), "load later: %s", u->answer);
	ask(u, "ol1 " SB " 4 DRYRUN");
	CHECK(is(u, "OL1 " SB " 4 OK " FIELDS) && u->dryruns == 1,
	      "stored later: %s", u->answer);
}

static void test_dryrun_while_loading(struct unit *u)
{
	start(u);
	hello(u, SA, "empty", "untouched", "-");
	ask(u, "ol1 " SA " 2 LOAD 3 " ABC);
	ask(u, "ol1 " SA " 3 DATA 0 YQ==");
	ask(u, "ol1 " SA " 4 DRYRUN");
	CHECK(is(u, "OL1 " SA " 4 OK " FIELDS), "dryrun: %s", u->answer);
	ask(u, "ol1 " SA " 5 DATA 0 YWJj");
	CHECK(is(u, "OL1 " SA " 5 ERR OFFSET 1"), "offset: %s", u->answer);
	ask(u, "ol1 " SA " 6 DATA 1 YmM=");
	CHECK(is(u, "OL1 " SA " 6 OK 3"), "data: %s", u->answer);
	ask(u, "ol1 " SA " 7 CHECK");
	CHECK(is(u, "OL1 " SA " 7 OK " ABC), "check: %s", u->answer);
	ask(u, "ol1 " SA " 8 DATA 3 YWJj");
	CHECK(is(u, "OL1 " SA " 8 ERR STATE"), "data ready: %s", u->answer);
	ask(u, "ol1 " SA " 9 BOOT " ABC);
	CHECK(is(u, "OL1 " SA " 9 ERR POWER") && !u->boots, "boot: %s",
	      u->answer);

	start(u);
	hello(u, SA, "empty", "untouched", "-");
	ask(u, "ol1 " SA " 2 DRYRUN");
	ask(u, "ol1 " SA " 3 DATA 0 YWJj");
	CHECK(is(u, "OL1 " SA " 3 ERR STATE"), "data empty: %s", u->answer);
}

static void test_failed_dryrun(struct unit *u)
{
	static const char *const bad[] = { "", "a,b", "a\nb", "\xc3\xa9",
		"0123456789012345678901234567890123456789012345678901234567890123" };
	size_t i;

	for (i = 0; i <= sizeof(bad) / sizeof(bad[0]); i++) {
		start(u);
		if (i)
			u->fields = bad[i - 1];
		else
			u->dryrun_ok = false;
		hello(u, SA, "empty", "untouched", "-");
		ask(u, "ol1 " SA " 2 DRYRUN");
		CHECK(is(u, "OL1 " SA " 2 ERR POWER"), "failed %zu: %s", i,
		      u->answer);
		ask(u, "ol1 " SA " 3 DRYRUN");
		CHECK(is(u, "OL1 " SA " 3 ERR POWER") && u->dryruns == 1,
		      "not tried again: %s", u->answer);
		ask(u, "ol1 " SA " 4 LOAD 3 " ABC);
		CHECK(is(u, "OL1 " SA " 4 ERR POWER"), "load: %s", u->answer);
		ask(u, "ol1 " SA " 5 BOOT " ABC);
		CHECK(is(u, "OL1 " SA " 5 ERR POWER"), "boot: %s", u->answer);
		hello(u, SB, "empty", "read", "failed");
	}
}

static void test_framing(struct unit *u)
{
	static const char *const dropped[] = {
		"ol1 " SA " 1 HELLO 60678ace\n",
		"ol1 " SA " 1 HELLO 60678ACD\n",
		"ol1 " SA " 1 HELLO\n",
		"ol1 " SA " 1 HELLO 60678acd\r\n",
		"\n",
		" \n",
		"ol1 \n",
		"help\n",
		"\x03",
		"\x04",
		"\x1b[A\n",
	};
	static const char *const malformed[] = {
		"OL1 " SA " 1 HELLO",
		"ol1  " SA " 1 HELLO",
		"ol1 0123456789ABCDEF 1 HELLO",
		"ol1 0123456789abcde 1 HELLO",
		"ol1 " SA " 01 HELLO",
		"ol1 " SA " 4294967297 HELLO",
		"ol1 " SA " 1",
		"ol1 " SA,
		"ol2 " SA " 1 HELLO",
	};
	char line[128];
	size_t len;
	size_t i;

	start(u);
	for (i = 0; i < sizeof(dropped) / sizeof(dropped[0]); i++) {
		bytes(u, dropped[i], strlen(dropped[i]));
		CHECK(!u->answers, "'%s': %s", dropped[i], u->answer);
		bytes(u, "\0\n", 2);
		CHECK(!u->answers, "cleaning line: %s", u->answer);
	}
	for (i = 0; i < sizeof(malformed) / sizeof(malformed[0]); i++) {
		ask(u, "%s", malformed[i]);
		CHECK(!u->answers, "'%s': %s", malformed[i], u->answer);
	}

	sprintf(line, "ol1 " SA " 1 HELLO");
	len = strlen(line);
	sprintf(line + len, " %08x\n", crc32_of(line, len));
	len = strlen(line);
	for (i = 0; i < len; i++) {
		bytes(u, line, i);
		CHECK(!u->answers, "cut at %zu", i);
		bytes(u, "\0\n", 2);
		CHECK(!u->answers, "cut at %zu, cleaned", i);
		hello(u, i % 2 ? SA : SB, "empty", "untouched", "-");
	}
	hello(u, SB, "empty", "untouched", "-");
	for (i = 0; i < len; i++) {
		bytes(u, line + i, 1);
		CHECK(u->answers == (i == len - 1), "byte %zu", i);
	}
}

static void test_bytes(struct unit *u)
{
	unsigned int id = 2;
	char line[128];
	size_t len;
	int c;

	start(u);
	hello(u, SA, "empty", "untouched", "-");
	for (c = 0; c < 256; c++) {
		len = (size_t)sprintf(line, "ol1 " SA " %u Ax", id);
		line[len - 1] = (char)c;
		len += (size_t)sprintf(line + len, " %08x\n",
				       crc32_of(line, len));
		bytes(u, line, len);
		if (c < ' ' || c > '~') {
			CHECK(!u->answers, "byte %02x: %s", c, u->answer);
			bytes(u, "\0\n", 2);
			continue;
		}
		CHECK(is(u, "OL1 " SA " %u ERR COMMAND", id), "byte %02x: %s",
		      c, u->answer);
		id++;
	}
	CHECK(id == 2 + 95, "%u bytes accepted", id - 2);
}

static void test_half_line(struct unit *u)
{
	static const char half[] = "ol1 " SA " 3 DATA 0 YWJ";

	start(u);
	hello(u, SA, "empty", "untouched", "-");
	ask(u, "ol1 " SA " 2 LOAD 3 " ABC);
	bytes(u, half, sizeof(half) - 1);
	CHECK(!u->answers, "half: %s", u->answer);
	ask(u, "ol1 " SA " 3 DATA 0 YWJj");
	CHECK(!u->answers && u->o.next == 0, "glued to the half: %s",
	      u->answer);
	ask(u, "ol1 " SA " 3 DATA 0 YWJj");
	CHECK(is(u, "OL1 " SA " 3 OK 3"), "sent again: %s", u->answer);
	bytes(u, half, sizeof(half) - 1);
	bytes(u, "\0\n", 2);
	hello(u, SB, "empty", "untouched", "-");
}

static void test_long_lines(struct unit *u)
{
	static char data[2 * LINE];
	size_t room = LINE - strlen("ol1 " SA " 3 DATA 0  00000000\n");
	size_t full = room / 4 * 4;

	start(u);
	hello(u, SA, "empty", "untouched", "-");
	ask(u, "ol1 " SA " 2 LOAD 16777216 " ABC);
	memset(data, 'A', sizeof(data));
	data[full + 4] = '\0';
	ask(u, "ol1 " SA " 3 DATA 0 %s", data);
	CHECK(!u->answers && !u->o.next, "too long: %s", u->answer);
	data[full + 4] = 'A';
	data[full] = '\0';
	ask(u, "ol1 " SA " 3 DATA 0 %s", data);
	CHECK(is(u, "OL1 " SA " 3 OK %zu", full / 4 * 3), "full: %s",
	      u->answer);

	data[full] = 'A';
	data[LINE - strlen("ol1 " SA " 4  00000000\n")] = '\0';
	ask(u, "ol1 " SA " 4 %s", data);
	CHECK(is(u, "OL1 " SA " 4 ERR COMMAND"), "exactly full: %s",
	      u->answer);
	data[strlen(data)] = 'A';
	data[LINE + 1 - strlen("ol1 " SA " 5  00000000\n")] = '\0';
	ask(u, "ol1 " SA " 5 %s", data);
	CHECK(!u->answers, "one byte too long: %s", u->answer);
	ask(u, "ol1 " SA " 5 CHECK");
	CHECK(is(u, "OL1 " SA " 5 ERR STATE"), "after it: %s", u->answer);
}

static void test_exact_lines(struct unit *u)
{
	size_t sizes[] = { LINE, 2 * LINE - 1, 2 * LINE };
	struct od_ol1_setup setup;
	struct od_ol1 o;
	char line[LINE];
	unsigned int id;
	size_t i;

	start(u);
	setup = setup_of(u);
	for (i = 0; i < sizeof(sizes) / sizeof(sizes[0]); i++) {
		setup.lines = malloc(sizes[i]);
		setup.lines_size = sizes[i];
		if (!setup.lines)
			abort();
		memset(line, 'x', sizeof(line));
		line[LINE - 1] = '\n';
		if (od_ol1_init(&o, &setup)) {
			CHECK(sizes[i] == 2 * LINE, "%zu bytes", sizes[i]);
			for (id = 1; id < 4; id++) {
				char text[64];
				int len = snprintf(text, sizeof(text), "ol1 " SA " %u %s",
						   id, id == 1 ? "HELLO" : "CHECK");

				len += sprintf(text + len, " %08x\n",
					       crc32_of(text, (size_t)len));
				od_ol1_input(&o, (const uint8_t *)text, (size_t)len);
				CHECK(o.id == id, "request %u", id);
				od_ol1_input(&o, (const uint8_t *)line, sizeof(line));
			}
		} else {
			CHECK(sizes[i] != 2 * LINE, "%zu bytes", sizes[i]);
		}
		free(setup.lines);
	}
}

static void test_two_lines(struct unit *u)
{
	char text[256];
	size_t len;
	size_t one;

	start(u);
	len = (size_t)sprintf(text, "ol1 " SA " 1 HELLO");
	len += (size_t)sprintf(text + len, " %08x\n", crc32_of(text, len));
	one = len;
	len += (size_t)sprintf(text + len, "ol1 " SA " 2 CHECK");
	len += (size_t)sprintf(text + len, " %08x\n",
			       crc32_of(text + one, len - one));
	bytes(u, text, len);
	CHECK(u->answers == 2 && strstr(u->answer, " 2 ERR STATE "),
	      "two lines: %u %s", u->answers, u->answer);
}

static uint32_t random_state = 0x4f4c3131;

static uint32_t rnd(uint32_t below)
{
	random_state ^= random_state << 13;
	random_state ^= random_state >> 17;
	random_state ^= random_state << 5;

	return random_state % below;
}

static size_t random_line(struct unit *u, char *text, size_t size)
{
	static const char *const commands[] = { "HELLO", "LOAD", "DATA",
		"CHECK", "BOOT", "DRYRUN", "WRITE", "", "DATA", "DATA" };
	static const char *const hashes[] = { ABC, ABC, ABC_LAST, ZERO64 };
	static const char alphabet[] = "ABCDwxyz0189+/=-";
	const char *command = commands[rnd(10)];
	uint32_t id = u->o.id + (rnd(8) ? 1 : rnd(3));
	const char *session = rnd(12) ? SA : SB;
	size_t len;
	size_t n;

	if (u->o.state == OD_OL1_LOADING && u->o.next == u->o.size && rnd(2))
		command = "CHECK";
	else if (u->o.state == OD_OL1_READY && !rnd(4))
		command = "BOOT";
	if (!strcmp(command, "HELLO"))
		id = 1;
	else if (u->o.open && rnd(16))
		session = !memcmp(u->o.session, SA, 16) ? SA : SB;
	len = (size_t)sprintf(text, "ol1 %s %u %s", session, id, command);
	if (!strcmp(command, "LOAD")) {
		static const uint32_t sizes[] = { 0, 1,   3,   3,
						  3, 100, MAX, MAX + 1 };

		len += (size_t)sprintf(text + len, " %u %s", sizes[rnd(8)],
				       hashes[rnd(4)]);
	} else if (!strcmp(command, "DATA")) {
		len += (size_t)sprintf(text + len, " %u ",
				       rnd(8) ? u->o.next : rnd(2000));
		if (u->o.size == 3 && rnd(2)) {
			len += (size_t)sprintf(text + len, "YWJj");
		} else {
			n = rnd(6) ? 4 * rnd(20) : rnd(LINE + 40);
			while (n-- && len < size - 32)
				text[len++] = alphabet[rnd(rnd(4) ? 14 : 16)];
		}
	} else if (!strcmp(command, "BOOT")) {
		len += (size_t)sprintf(text + len, " %s",
				       hashes[rnd(4)]);
	}
	len += (size_t)sprintf(text + len, " %08x\n", crc32_of(text, len));

	return len;
}

static bool checked(const struct unit *u)
{
	uint8_t digest[32];
	char text[65];

	if (u->o.state != OD_OL1_READY && u->o.state != OD_OL1_BOOTING)
		return true;
	if (!u->o.size || u->o.next != u->o.size)
		return false;
	sha256(u->image, u->o.size, digest);
	hex(text, digest, sizeof(digest));

	return !memcmp(text, u->o.sha256, 64);
}

static void test_random(struct unit *u, unsigned int rounds)
{
	static char text[3 * LINE];
	unsigned int answers = 0;
	unsigned int ready = 0;
	unsigned int booted = 0;
	unsigned int read = 0;
	unsigned int i;

	start(u);
	for (i = 0; i < rounds; i++) {
		enum od_ol1_nand before = u->o.nand;
		size_t len = 0;
		size_t n;

		if (!rnd(400) || (od_ol1_boot_size(&u->o) && !rnd(4)) ||
		    (u->o.nand != OD_OL1_NAND_UNTOUCHED && !rnd(8))) {
			start(u);
			u->bootable = rnd(4);
			u->dryrun_ok = rnd(3);
			before = u->o.nand;
		}
		if (rnd(5)) {
			len = random_line(u, text, sizeof(text));
			if (!rnd(6))
				text[rnd((uint32_t)len)] = (char)rnd(256);
			if (!rnd(12))
				len = rnd((uint32_t)len + 1);
		} else {
			n = rnd(20) ? rnd(200) : rnd(sizeof(text));
			while (len < n)
				text[len++] = (char)rnd(256);
		}
		bytes(u, text, len);

		answers += u->answers;
		if (u->answers) {
			size_t size = strlen(u->answer);
			char crc[10];

			sprintf(crc, "%08x\n", crc32_of(u->answer, size - 10));
			if (size < 10 || memcmp(u->answer, "OL1 ", 4) ||
			    strcmp(u->answer + size - 9, crc))
				CHECK(0, "answer %s", u->answer);
		}
		if (u->o.fill >= LINE || u->o.next > u->o.size ||
		    u->o.size > MAX ||
		    (before == OD_OL1_NAND_READ &&
		     u->o.nand != OD_OL1_NAND_READ) ||
		    (od_ol1_boot_size(&u->o) &&
		     u->o.nand != OD_OL1_NAND_UNTOUCHED))
			CHECK(0, "round %u: broken state", i);
		if (!checked(u))
			CHECK(0, "round %u: ready without a checked image", i);
		ready += u->o.state == OD_OL1_READY;
		booted += od_ol1_boot_size(&u->o) != 0;
		read += u->o.nand == OD_OL1_NAND_READ;
		if (!(i % 1000)) {
			bytes(u, "\0\n", 2);
			ask(u, "ol1 %016x 1 HELLO", i + 1);
			CHECK(says(u, " 1 OK boot="), "HELLO in round %u: %s",
			      i, u->answer);
		}
	}
	CHECK(answers > rounds / 4 && ready && booted && read,
	      "too little reached: %u %u %u %u", answers, ready, booted, read);
	printf("test_opendot_ol1: %u random inputs, %u answers, rounds ready %u, booting %u, nand read %u\n",
	       rounds, answers, ready, booted, read);
}

static void test_longest_answer(struct unit *u)
{
	static const size_t over[] = { 1, 9, 10, 11, OD_OL1_ANSWER_SIZE };
	char build[2 * OD_OL1_ANSWER_SIZE];
	char want[4 * OD_OL1_ANSWER_SIZE];
	size_t base;
	size_t size;
	size_t i;

	start(u);
	u->o.setup.build = "";
	base = strlen(ask(u, "ol1 " SA " 1 HELLO"));
	CHECK(u->answers == 1 && base < OD_OL1_ANSWER_SIZE, "%zu bytes", base);
	for (i = 0; i <= sizeof(over) / sizeof(over[0]); i++) {
		size = OD_OL1_ANSWER_SIZE + (i ? over[i - 1] : 0);
		memset(build, 'x', size - base);
		build[size - base] = '\0';
		start(u);
		u->o.setup.build = build;
		ask(u, "ol1 " SA " 1 HELLO");
		snprintf(want, sizeof(want),
			 "OL1 " SA " 1 OK boot=%s product=cannoli build=%s "
			 "el=3 max=16777216 line=4096 state=empty "
			 "nand=untouched dryrun=-",
			 u->o.boot, build);
		sprintf(want + strlen(want), " %08x\n",
			crc32_of(want, strlen(want)));
		CHECK(strlen(want) == size, "%zu bytes", strlen(want));
		CHECK(u->answers == 1 &&
			      u->o.answer_len == OD_OL1_ANSWER_SIZE &&
			      !memcmp(u->answer, want, OD_OL1_ANSWER_SIZE),
		      "an answer of %zu bytes: %s", size, u->answer);
	}
}

int main(void)
{
	static struct unit u;

	test_vectors(&u);
	test_setup(&u);
	test_boot_id(&u);
	test_commands(&u);
	test_ready(&u);
	test_every_digit(&u);
	test_end_of_image(&u);
	test_full_image(&u);
	test_leftovers(&u);
	test_arguments(&u);
	test_data(&u);
	test_failed_image(&u);
	test_sessions(&u);
	test_dryrun(&u);
	test_dryrun_while_loading(&u);
	test_failed_dryrun(&u);
	test_framing(&u);
	test_bytes(&u);
	test_half_line(&u);
	test_long_lines(&u);
	test_exact_lines(&u);
	test_two_lines(&u);
	test_longest_answer(&u);
	test_random(&u, 100000);
	stop(&u);

	printf("test_opendot_ol1: %lu checks, %lu failures\n", checks,
	       failures);

	return failures ? EXIT_FAILURE : EXIT_SUCCESS;
}
