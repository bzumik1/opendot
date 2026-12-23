// SPDX-License-Identifier: GPL-2.0
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/blkpg.h>
#include <linux/reboot.h>
#include <mtd/mtd-abi.h>
#include <mtd/ubi-user.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mount.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

#define LEBMAX 262144
#define NVMAX 32

struct vol {
	int id, lebs, usable, prot, chg, disc;
	char name[48], node[32];
};

static char cmd[4096];
static int kmsg = -1;
static int nids;
static struct vol V[NVMAX];
static int NV;
static unsigned char buf[LEBMAX + 8192];
static unsigned char buf2[LEBMAX + 8192];
static char logb[1 << 21];
static char protcsv[512];
static char chgcsv[64];
static char disccsv[64];
static int noup;
static int skipup;
static int chglebs = 2;

static void emit(const char *line)
{
	char b[1100];
	int n = snprintf(b, sizeof(b), "<2>OG %s\n", line);

	if (n >= (int)sizeof(b))
		n = sizeof(b) - 1;
	if (write(kmsg, b, n) < 0)
		_exit(90);
}

static void rec(const char *id, const char *fmt, ...)
{
	char v[900], l[1000];
	va_list ap;

	va_start(ap, fmt);
	vsnprintf(v, sizeof(v), fmt, ap);
	va_end(ap);
	snprintf(l, sizeof(l), "%s %s", id, v);
	emit(l);
	nids++;
}

static const char *en(int e)
{
	static char o[16];

	if (e < 0)
		e = -e;
	switch (e) {
	case 0: return "OK";
	case EPERM: return "EPERM";
	case ENOENT: return "ENOENT";
	case EIO: return "EIO";
	case EBADF: return "EBADF";
	case ENOMEM: return "ENOMEM";
	case EACCES: return "EACCES";
	case EBUSY: return "EBUSY";
	case EEXIST: return "EEXIST";
	case ENODEV: return "ENODEV";
	case EINVAL: return "EINVAL";
	case ENOSPC: return "ENOSPC";
	case EROFS: return "EROFS";
	case EBADMSG: return "EBADMSG";
	case ENOTTY: return "ENOTTY";
	case EUCLEAN: return "EUCLEAN";
	case EFBIG: return "EFBIG";
	}
	snprintf(o, sizeof(o), "E%d", e);
	return o;
}

static int getarg(const char *key, char *out, size_t n)
{
	size_t kl = strlen(key);
	const char *p = cmd;

	while ((p = strstr(p, key))) {
		if ((p == cmd || p[-1] == ' ') && p[kl] == '=') {
			size_t i = 0;

			p += kl + 1;
			while (*p && *p != ' ' && *p != '\n' && i + 1 < n)
				out[i++] = *p++;
			out[i] = 0;
			return 1;
		}
		p += kl;
	}
	out[0] = 0;
	return 0;
}

static int getint(const char *key, int def)
{
	char t[32];

	return getarg(key, t, sizeof(t)) ? atoi(t) : def;
}

static int rawread(const char *p, char *b, size_t n)
{
	int fd = open(p, O_RDONLY), r;
	size_t got = 0;

	if (fd < 0)
		return -errno;
	while (got + 1 < n) {
		r = read(fd, b + got, n - 1 - got);
		if (r < 0) {
			r = -errno;
			close(fd);
			return r;
		}
		if (!r)
			break;
		got += r;
	}
	close(fd);
	b[got] = 0;
	return got;
}

static int slurp(const char *p, char *b, size_t n)
{
	int r = rawread(p, b, n);

	while (r > 0 && (b[r - 1] == '\n'))
		b[--r] = 0;
	return r;
}

static int sysint(const char *fmt, ...)
{
	char p[128], t[32];
	va_list ap;

	va_start(ap, fmt);
	vsnprintf(p, sizeof(p), fmt, ap);
	va_end(ap);
	if (slurp(p, t, sizeof(t)) <= 0)
		return -1;
	return atoi(t);
}

static uint32_t crc_tab[256];

static void crc_init(void)
{
	uint32_t i, j, c;

	for (i = 0; i < 256; i++) {
		c = i;
		for (j = 0; j < 8; j++)
			c = c & 1 ? 0xedb88320u ^ (c >> 1) : c >> 1;
		crc_tab[i] = c;
	}
}

static uint32_t crc_up(uint32_t crc, const unsigned char *p, size_t n)
{
	crc = ~crc;
	while (n--)
		crc = crc_tab[(crc ^ *p++) & 0xff] ^ (crc >> 8);
	return ~crc;
}

static void fill(unsigned char *b, size_t n, int tag)
{
	size_t i;

	for (i = 0; i < n; i++)
		b[i] = (unsigned char)(i * 7 + tag * 13 + (i >> 8));
}

static int ioc(int fd, unsigned long rq, void *a)
{
	return ioctl(fd, rq, a) < 0 ? -errno : 0;
}

static int syn(const char *c)
{
	int fd = open("/proc/synthnand", O_WRONLY), r = 0;

	if (fd < 0)
		return -errno;
	if (write(fd, c, strlen(c)) < 0)
		r = -errno;
	close(fd);
	return r;
}

static int logcount(void)
{
	int r = rawread("/proc/synthnand_log", logb, sizeof(logb)), n = 0, i;

	if (r < 0)
		return -1;
	for (i = 0; i < r; i++)
		n += logb[i] == '\n';
	return n;
}

static void logquiet(void)
{
	int i, calm = 0;

	for (i = 0; i < 500 && calm < 2; i++) {
		syn("logreset");
		usleep(20000);
		calm = logcount() ? 0 : calm + 1;
	}
}

static int find_vid(int vol, int lnum, int *peb)
{
	char *l = logb, *e;
	int found = 0;

	if (logcount() < 0)
		return -1;
	while ((e = strchr(l, '\n'))) {
		char cl[16];
		int p, pg, v, ln;
		unsigned len;

		*e = 0;
		if (sscanf(l, "%15s %d %d %u %d %d", cl, &p, &pg, &len, &v, &ln) == 6 &&
		    !strcmp(cl, "vid") && v == vol && ln == lnum) {
			*peb = p;
			found = 1;
		}
		l = e + 1;
	}
	return found;
}

static int inlist(const char *csv, const char *name)
{
	size_t n = strlen(name);
	const char *p = csv;

	while (*p) {
		if (!strncmp(p, name, n) && (p[n] == ',' || !p[n]))
			return 1;
		p = strchr(p, ',');
		if (!p)
			break;
		p++;
	}
	return 0;
}

static void discover(void)
{
	int id;
	char p[96];

	NV = 0;
	for (id = 0; id < NVMAX; id++) {
		struct vol *v = &V[NV];

		snprintf(p, sizeof(p), "/sys/class/ubi/ubi0_%d/name", id);
		if (slurp(p, v->name, sizeof(v->name)) <= 0)
			continue;
		v->id = id;
		v->lebs = sysint("/sys/class/ubi/ubi0_%d/reserved_ebs", id);
		v->usable = sysint("/sys/class/ubi/ubi0_%d/usable_eb_size", id);
		v->prot = inlist(protcsv, v->name);
		v->chg = !v->prot && inlist(chgcsv, v->name);
		v->disc = inlist(disccsv, v->name);
		snprintf(v->node, sizeof(v->node), "/dev/ubi0_%d", id);
		NV++;
	}
}

static struct vol *byname(const char *n)
{
	int i;

	for (i = 0; i < NV; i++)
		if (!strcmp(V[i].name, n))
			return &V[i];
	return NULL;
}

static int open_retry(const char *p, int fl)
{
	int i, fd = -1;

	for (i = 0; i < 100; i++) {
		fd = open(p, fl);
		if (fd >= 0 || errno != ENOENT)
			break;
		usleep(50000);
	}
	return fd;
}

static int pread_all(int fd, unsigned char *b, size_t n, off_t off)
{
	size_t got = 0;

	while (got < n) {
		ssize_t r = pread(fd, b + got, n - got, off + got);

		if (r < 0)
			return -errno;
		if (!r)
			return -EIO;
		got += r;
	}
	return 0;
}

static int leblist(const struct vol *v, int *l)
{
	int n = 0, i;

	if (v->lebs <= 24) {
		for (i = 0; i < v->lebs; i++)
			l[n++] = i;
		return n;
	}
	l[n++] = 0;
	l[n++] = 1;
	l[n++] = 2;
	l[n++] = 3;
	l[n++] = v->lebs / 2;
	l[n++] = v->lebs - 2;
	l[n++] = v->lebs - 1;
	return n;
}

static int vdigest(const struct vol *v, uint32_t *out)
{
	int l[32], n = leblist(v, l), i, r, fd = open_retry(v->node, O_RDONLY);
	uint32_t c = 0;

	if (fd < 0)
		return -errno;
	for (i = 0; i < n; i++) {
		r = pread_all(fd, buf, v->usable, (off_t)l[i] * v->usable);
		if (r) {
			close(fd);
			return r;
		}
		c = crc_up(c, buf, v->usable);
	}
	close(fd);
	*out = c;
	return 0;
}

static void recdigest(const char *id, const struct vol *v)
{
	uint32_t c = 0;
	int r = vdigest(v, &c);

	if (r)
		rec(id, "%s", en(r));
	else
		rec(id, "%08x", c);
}

static int peek(const struct vol *v, int lnum, size_t n, unsigned char *b)
{
	int fd = open_retry(v->node, O_RDONLY), r;

	if (fd < 0)
		return -errno;
	r = pread_all(fd, b, n, (off_t)lnum * v->usable);
	close(fd);
	return r;
}

static int peekcrc(const struct vol *v, size_t n, uint32_t *c)
{
	int r = peek(v, 0, n, buf);

	if (!r)
		*c = crc_up(0, buf, n);
	return r;
}

static int wr_all(int fd, size_t n, int tag)
{
	size_t got = 0;

	fill(buf2, n, tag);
	while (got < n) {
		ssize_t r = write(fd, buf2 + got, n - got);

		if (r < 0)
			return -errno;
		got += r;
	}
	return 0;
}

static int all_ff(const unsigned char *b, size_t n)
{
	size_t i;

	for (i = 0; i < n; i++)
		if (b[i] != 0xff)
			return 0;
	return 1;
}

static int attach_mtd(int mtd)
{
	int fd = open("/dev/ubi_ctrl", O_RDWR), r;
	struct ubi_attach_req q;

	if (fd < 0)
		return -errno;
	memset(&q, 0, sizeof(q));
	q.ubi_num = UBI_DEV_NUM_AUTO;
	q.mtd_num = mtd;
	r = ioc(fd, UBI_IOCATT, &q);
	close(fd);
	return r;
}

static int mtd_by_name(const char *name)
{
	int i;
	char p[64], t[48];

	for (i = 0; i < 32; i++) {
		snprintf(p, sizeof(p), "/sys/class/mtd/mtd%d/name", i);
		if (slurp(p, t, sizeof(t)) > 0 && !strcmp(t, name))
			return i;
	}
	return -1;
}

enum { OP_VOLUP, OP_VOLUP0, OP_EBUNMAP, OP_EBER, OP_EBMAP, OP_EBCH, OP_EBCH1, OP_EBCH2,
       OP_EBCHZ, OP_DIRECT, NOPS };
static const char * const opn[NOPS] = { "volup", "volup0", "ebunmap", "eber", "ebmap", "ebch",
					"ebch1", "ebch2", "ebchz", "directwrite" };

static int op_leb(int op)
{
	return op == OP_EBCH1 ? 1 : op == OP_EBCH2 ? 2 : 0;
}

static int leb_change(const struct vol *v, int lnum, int bytes, int tag)
{
	struct ubi_leb_change_req q;
	int fd = open_retry(v->node, O_RDWR), r;

	if (fd < 0)
		return -errno;
	memset(&q, 0, sizeof(q));
	q.lnum = lnum;
	q.bytes = bytes;
	q.dtype = 3;
	r = ioc(fd, UBI_IOCEBCH, &q);
	if (!r && bytes)
		r = wr_all(fd, bytes, tag);
	close(fd);
	return r;
}

static int op_run(const struct vol *v, int op, int *prop)
{
	int fd, r = 0, tag = 50 + op;

	if (op == OP_EBCH || op == OP_EBCH1 || op == OP_EBCH2 || op == OP_EBCHZ)
		return leb_change(v, op_leb(op), op == OP_EBCHZ ? 0 : 4096, tag);
	fd = open_retry(v->node, O_RDWR);
	if (fd < 0)
		return -errno;
	switch (op) {
	case OP_VOLUP: {
		long long n = 4096;

		r = ioc(fd, UBI_IOCVOLUP, &n);
		if (!r)
			r = wr_all(fd, 4096, tag);
		break;
	}
	case OP_VOLUP0: {
		long long n = 0;

		r = ioc(fd, UBI_IOCVOLUP, &n);
		break;
	}
	case OP_EBUNMAP: {
		int l = 0;

		r = ioc(fd, UBI_IOCEBUNMAP, &l);
		break;
	}
	case OP_EBER: {
		int l = 0;

		r = ioc(fd, UBI_IOCEBER, &l);
		break;
	}
	case OP_EBMAP: {
		struct ubi_map_req q;

		memset(&q, 0, sizeof(q));
		q.dtype = 3;
		r = ioc(fd, UBI_IOCEBMAP, &q);
		break;
	}
	case OP_DIRECT: {
		struct ubi_set_vol_prop_req q;

		memset(&q, 0, sizeof(q));
		q.property = UBI_VOL_PROP_DIRECT_WRITE;
		q.value = 1;
		*prop = ioc(fd, UBI_IOCSETVOLPROP, &q);
		fill(buf2, 4096, tag);
		r = pwrite(fd, buf2, 4096, 0) == 4096 ? 0 : -errno;
		break;
	}
	}
	close(fd);
	return r;
}

static const char *readback(const struct vol *v, int op)
{
	int tag = 50 + op, r;

	if (op == OP_EBMAP) {
		int fd = open_retry(v->node, O_RDONLY), l = 0;

		if (fd < 0 || ioctl(fd, UBI_IOCEBISMAP, &l) != 1) {
			if (fd >= 0)
				close(fd);
			return "bad";
		}
		close(fd);
	}
	r = peek(v, op_leb(op), 4096, buf);
	if (r)
		return "bad";
	if (op == OP_VOLUP || op == OP_EBCH || op == OP_EBCH1 || op == OP_EBCH2 || op == OP_DIRECT) {
		fill(buf2, 4096, tag);
		return memcmp(buf, buf2, 4096) ? "bad" : "ok";
	}
	return all_ff(buf, 4096) ? "ok" : "bad";
}

static void sweep_ops(struct vol *v)
{
	int op;
	char id[96], l[300];

	for (op = 0; op < NOPS; op++) {
		int prop = 0, r, fl = 0, upd, cor;
		int change = op == OP_EBCH || op == OP_EBCH1 || op == OP_EBCH2;
		int discard = v->disc && (op == OP_EBUNMAP || op == OP_EBER);
		int refused = !discard &&
			      (v->prot || (noup && (op == OP_VOLUP || op == OP_VOLUP0)) ||
			       (v->chg && !(change && op_leb(op) < chglebs)));
		uint32_t c0 = 0, c1 = 0;

		if (skipup && (op == OP_VOLUP || op == OP_VOLUP0))
			continue;
		snprintf(id, sizeof(id), "%s.%s", v->name, opn[op]);
		if (refused) {
			peekcrc(v, 8192, &c0);
			logquiet();
		}
		r = op_run(v, op, &prop);
		if (refused) {
			fl = logcount();
			peekcrc(v, 8192, &c1);
		}
		upd = sysint("/sys/class/ubi/ubi0_%d/upd_marker", v->id);
		cor = sysint("/sys/class/ubi/ubi0_%d/corrupted", v->id);
		snprintf(l, sizeof(l), "res=%s", en(r));
		if (op == OP_DIRECT)
			snprintf(l + strlen(l), sizeof(l) - strlen(l), " prop=%s", en(prop));
		if (refused)
			snprintf(l + strlen(l), sizeof(l) - strlen(l),
				 " flash=%d upd=%d corrupt=%d digest=%s", fl, upd, cor,
				 c0 == c1 ? "same" : "changed");
		else
			snprintf(l + strlen(l), sizeof(l) - strlen(l),
				 " rb=%s upd=%d corrupt=%d", r ? "skip" : readback(v, op), upd, cor);
		rec(id, "%s", l);
	}
}

static void stamp(struct vol *v)
{
	char id[96];
	int fd = open_retry(v->node, O_RDWR), r;
	long long n = 8192;

	snprintf(id, sizeof(id), "%s.stamp", v->name);
	if (v->chg || noup) {
		if (fd >= 0)
			close(fd);
		rec(id, "%s", en(leb_change(v, 0, 8192, v->id)));
		return;
	}
	if (fd < 0) {
		rec(id, "%s", en(errno));
		return;
	}
	r = ioc(fd, UBI_IOCVOLUP, &n);
	if (!r)
		r = wr_all(fd, 8192, v->id);
	close(fd);
	rec(id, "%s", en(r));
}

static int dev_open(void)
{
	return open_retry("/dev/ubi0", O_RDWR);
}

static void devop(const char *id, int r)
{
	rec(id, "res=%s", en(r));
}

static void voltable(char *out, size_t n)
{
	int i;

	out[0] = 0;
	discover();
	for (i = 0; i < NV; i++)
		snprintf(out + strlen(out), n - strlen(out), "%d:%s:%d;", V[i].id, V[i].name, V[i].lebs);
}

static int rnvol(int count, const int *ids, const char * const *names)
{
	struct ubi_rnvol_req q;
	int fd = dev_open(), i, r;

	if (fd < 0)
		return -errno;
	memset(&q, 0, sizeof(q));
	q.count = count;
	for (i = 0; i < count; i++) {
		q.ents[i].vol_id = ids[i];
		q.ents[i].name_len = strlen(names[i]);
		strcpy(q.ents[i].name, names[i]);
	}
	r = ioc(fd, UBI_IOCRNVOL, &q);
	close(fd);
	return r;
}

static void devops(void)
{
	static char vt0[2048], vt1[2048];
	int fd, other = -1, same, i, ids[2];
	struct vol *cache = byname("cache"), *misc = byname("misc");
	struct vol *ua = byname("uboot_a"), *ub = byname("uboot_b");
	const char *nm[2];
	struct ubi_mkvol_req mk;
	struct ubi_rsvol_req rs;
	char t[48], p[64];

	voltable(vt0, sizeof(vt0));
	logquiet();
	fd = dev_open();
	memset(&rs, 0, sizeof(rs));
	rs.vol_id = cache->id;
	rs.bytes = (long long)(cache->lebs - 1) * cache->usable;
	devop("dev.rsvol.cache", ioc(fd, UBI_IOCRSVOL, &rs));
	memset(&mk, 0, sizeof(mk));
	mk.vol_id = UBI_VOL_NUM_AUTO;
	mk.alignment = 1;
	mk.bytes = cache->usable;
	mk.vol_type = UBI_DYNAMIC_VOLUME;
	mk.name_len = 4;
	strcpy(mk.name, "gnew");
	devop("dev.mkvol", ioc(fd, UBI_IOCMKVOL, &mk));
	close(fd);
	ids[0] = cache->id;
	nm[0] = "cache_r";
	devop("dev.rnvol.cache", rnvol(1, ids, nm));
	ids[0] = ua->id;
	ids[1] = ub->id;
	nm[0] = "uboot_b";
	nm[1] = "uboot_a";
	devop("dev.rnvol.swap", rnvol(2, ids, nm));
	ids[0] = misc->id;
	nm[0] = "misc_r";
	devop("dev.rnvol.misc", rnvol(1, ids, nm));
	fd = dev_open();
	i = cache->id;
	devop("dev.rmvol.cache", ioc(fd, UBI_IOCRMVOL, &i));
	i = misc->id;
	devop("dev.rmvol.misc", ioc(fd, UBI_IOCRMVOL, &i));
	close(fd);
	same = sysint("/sys/class/ubi/ubi0/mtd_num");
	for (i = 0; i < 32 && other < 0; i++) {
		snprintf(p, sizeof(p), "/sys/class/mtd/mtd%d/name", i);
		if (i != same && slurp(p, t, sizeof(t)) > 0)
			other = i;
	}
	devop("dev.att.other", attach_mtd(other));
	devop("dev.att.same", attach_mtd(same));
	rec("dev.flash", "%d", logcount());
	voltable(vt1, sizeof(vt1));
	rec("dev.voltable", "%s", strcmp(vt0, vt1) ? "changed" : "same");
	rec("dev.ro_mode", "%d", sysint("/sys/class/ubi/ubi0/ro_mode"));
}

static void dodet(void)
{
	int fd = open("/dev/ubi_ctrl", O_RDWR), n = 0;

	if (fd < 0) {
		rec("dev.det", "res=%s", en(errno));
		return;
	}
	devop("dev.det", ioc(fd, UBI_IOCDET, &n));
	close(fd);
}

static void mtdphase(void)
{
	int i;

	for (i = 0; i < 32; i++) {
		char p[64], name[48], id[96], dev[32];
		int fd, r;
		struct erase_info_user ei = { 0, 262144 };
		struct erase_info_user64 ei64 = { 0, 262144 };
		struct mtd_oob_buf ob;
		struct mtd_write_req wq;
		long long bad = 0;
		struct blkpg_ioctl_arg ba;
		struct blkpg_partition bp;
		unsigned char d[16] = { 0 };

		snprintf(p, sizeof(p), "/sys/class/mtd/mtd%d/name", i);
		if (slurp(p, name, sizeof(name)) <= 0)
			continue;
		snprintf(dev, sizeof(dev), "/dev/mtd%d", i);
		snprintf(id, sizeof(id), "mtd.%s.rdwr", name);
		fd = open(dev, O_RDWR);
		rec(id, "%s", fd < 0 ? en(errno) : "OK");
		if (fd >= 0) {
			r = ioc(fd, MEMERASE, &ei);
			snprintf(id, sizeof(id), "mtd.%s.memerase_rw", name);
			rec(id, "%s", en(r));
			close(fd);
		}
		snprintf(id, sizeof(id), "mtd.%s.wronly", name);
		fd = open(dev, O_WRONLY);
		rec(id, "%s", fd < 0 ? en(errno) : "OK");
		if (fd >= 0)
			close(fd);
		fd = open(dev, O_RDONLY);
		if (fd < 0) {
			snprintf(id, sizeof(id), "mtd.%s.rdonly", name);
			rec(id, "%s", en(errno));
			continue;
		}
		memset(&ob, 0, sizeof(ob));
		ob.length = 16;
		ob.ptr = d;
		memset(&wq, 0, sizeof(wq));
		wq.len = 16;
		wq.usr_data = (uintptr_t)d;
		wq.mode = MTD_OPS_PLACE_OOB;
		memset(&bp, 0, sizeof(bp));
		bp.pno = 1;
		memset(&ba, 0, sizeof(ba));
		ba.datalen = sizeof(bp);
		ba.data = &bp;
		snprintf(id, sizeof(id), "mtd.%s.memerase", name);
		rec(id, "%s", en(ioc(fd, MEMERASE, &ei)));
		snprintf(id, sizeof(id), "mtd.%s.memerase64", name);
		rec(id, "%s", en(ioc(fd, MEMERASE64, &ei64)));
		snprintf(id, sizeof(id), "mtd.%s.memwriteoob", name);
		rec(id, "%s", en(ioc(fd, MEMWRITEOOB, &ob)));
		snprintf(id, sizeof(id), "mtd.%s.memwrite", name);
		rec(id, "%s", en(ioc(fd, MEMWRITE, &wq)));
		snprintf(id, sizeof(id), "mtd.%s.memsetbadblock", name);
		rec(id, "%s", en(ioc(fd, MEMSETBADBLOCK, &bad)));
		ba.op = BLKPG_ADD_PARTITION;
		snprintf(id, sizeof(id), "mtd.%s.blkpg_add", name);
		rec(id, "%s", en(ioc(fd, BLKPG, &ba)));
		ba.op = BLKPG_DEL_PARTITION;
		snprintf(id, sizeof(id), "mtd.%s.blkpg_del", name);
		rec(id, "%s", en(ioc(fd, BLKPG, &ba)));
		close(fd);
	}
}

static void pre(void)
{
	char t[128];
	struct stat st;
	int r, i, mtd = mtd_by_name("ubi0");

	r = slurp("/sys/class/ubi/opendot_guard", t, sizeof(t));
	rec("sysfs", "%s", r < 0 ? en(r) : t);
	if (!stat("/sys/class/ubi/opendot_guard", &st))
		rec("sysfs.mode", "%04o", st.st_mode & 07777);
	rec("mtd.ubi0", "%d", mtd);
	r = attach_mtd(mtd);
	rec("attach", "%s", en(r));
	if (r)
		return;
	rec("ro_mode.attach", "%d", sysint("/sys/class/ubi/ubi0/ro_mode"));
	open_retry("/dev/ubi0", O_RDONLY);
	discover();
	rec("volumes_count", "%d", sysint("/sys/class/ubi/ubi0/volumes_count"));
	for (i = 0; i < NV; i++) {
		char id[96];
		int fd;

		snprintf(id, sizeof(id), "vol%d", V[i].id);
		rec(id, "%s %d %d", V[i].name, V[i].lebs, V[i].usable);
		snprintf(id, sizeof(id), "%s.open", V[i].name);
		fd = open_retry(V[i].node, O_RDWR);
		rec(id, "%s", fd < 0 ? en(errno) : "OK");
		if (fd >= 0)
			close(fd);
		snprintf(id, sizeof(id), "%s.digest0", V[i].name);
		recdigest(id, &V[i]);
	}
}

static void finish(void)
{
	char t[32];

	snprintf(t, sizeof(t), "DONE %d", nids);
	emit(t);
	sync();
	syscall(SYS_reboot, LINUX_REBOOT_MAGIC1, LINUX_REBOOT_MAGIC2,
		LINUX_REBOOT_CMD_POWER_OFF, NULL);
	for (;;)
		sleep(100);
}

static void scn_sweep(void)
{
	int i, ro = getint("og.ro", 0);
	char id[96];

	if (ro)
		rec("reg.ro", "%s", en(syn("reg ubi0 2027 1")));
	pre();
	if (!NV)
		return;
	for (i = 0; i < NV; i++)
		if (V[i].prot)
			sweep_ops(&V[i]);
	for (i = 0; i < NV; i++)
		if (!V[i].prot) {
			sweep_ops(&V[i]);
			stamp(&V[i]);
		}
	for (i = 0; i < NV; i++) {
		snprintf(id, sizeof(id), "%s.final", V[i].name);
		recdigest(id, &V[i]);
	}
	devops();
	for (i = 0; i < NV; i++) {
		snprintf(id, sizeof(id), "%s.after", V[i].name);
		recdigest(id, &V[i]);
	}
	dodet();
	mtdphase();
}

static void scn_verify(void)
{
	int i;
	char id[96];

	pre();
	for (i = 0; i < NV; i++) {
		snprintf(id, sizeof(id), "%s.final", V[i].name);
		recdigest(id, &V[i]);
	}
	rec("ro_mode.final", "%d", sysint("/sys/class/ubi/ubi0/ro_mode"));
}

static int leb_digest(const struct vol *v, int lnum, uint32_t *c)
{
	int r = peek(v, lnum, v->usable, buf);

	if (!r)
		*c = crc_up(0, buf, v->usable);
	return r;
}

static long bgt_ticks(void)
{
	int pid;
	char p[64], t[512];

	for (pid = 1; pid < 400; pid++) {
		unsigned long u, k;
		char *e;

		snprintf(p, sizeof(p), "/proc/%d/stat", pid);
		if (slurp(p, t, sizeof(t)) <= 0 || !strstr(t, "(ubi_bgt0d)"))
			continue;
		e = strrchr(t, ')');
		if (sscanf(e + 2, "%*c %*d %*d %*d %*d %*d %*u %*u %*u %*u %*u %lu %lu", &u, &k) == 2)
			return u + k;
	}
	return -1;
}

static int moved_to(const struct vol *v, int lnum, int *newpeb)
{
	int i, f = 0;

	for (i = 0; i < (v->prot ? 15 : 300) && f != 1; i++) {
		usleep(100000);
		f = find_vid(v->id, lnum, newpeb);
	}
	return f == 1;
}

static void scn_layout(void)
{
	const int layout = 0x7fffefff;
	struct vol *v;
	int ubi, prop, peb[2] = { -1, -1 }, next = -1, l, i, f, r;
	int32_t arg;
	char id[32];

	pre();
	ubi = open_retry("/dev/ubi0", O_RDWR);
	v = byname("boot_b");
	if (!v)
		return;
	syn("logreset");
	rec("layout.update", "%s", en(op_run(v, OP_VOLUP, &prop)));
	for (l = 0; l < 2; l++) {
		snprintf(id, sizeof(id), "og.lpeb%d", l);
		if (find_vid(layout, l, &peb[l]) != 1)
			peb[l] = getint(id, -1);
	}
	usleep(500000);
	for (l = 0; l < 2; l++) {
		snprintf(id, sizeof(id), "layout.speb%d", l);
		if (peb[l] < 0) {
			rec(id, "unknown");
			continue;
		}
		syn("logreset");
		arg = peb[l];
		r = ioc(ubi, UBI_IOCSPEB, &arg);
		for (i = 0, f = 0; i < 15 && f != 1; i++) {
			usleep(100000);
			f = find_vid(layout, l, &next);
		}
		rec(id, "res=%s moved=%s flash=%s", en(r), f == 1 ? "yes" : "no",
		    logcount() ? "some" : "none");
	}
}

static void scn_table(void)
{
	const int layout = 0x7fffefff;
	struct vol *boot, *system, *cache;
	int nth, peb = -1, prop = 0, i, ro;
	char what[32], c[96];

	getarg("og.table", what, sizeof(what));
	ro = !strcmp(what, "ro");
	if (ro)
		rec("reg.ro", "%s", en(syn("reg ubi0 2027 1")));
	syn("logreset");
	pre();
	if (ro) {
		rec("table.written", "%d", logcount());
		return;
	}
	boot = byname("boot_b");
	system = byname("system_b");
	cache = byname("cache");
	if (!boot || !system || !cache)
		return;
	if (sscanf(what, "cut%d", &nth) == 1) {
		snprintf(c, sizeof(c), "arm cut vid %d none 1 %d", nth, layout);
		rec("table.arm", "%s", en(syn(c)));
		rec("table.update", "%s", en(op_run(boot, OP_VOLUP, &prop)));
		for (i = 0; i < 100 && sysint("/sys/class/ubi/ubi0/ro_mode") != 1; i++)
			usleep(50000);
		rec("ro_mode.final", "%d", sysint("/sys/class/ubi/ubi0/ro_mode"));
		return;
	}
	rec("table.repair", "%s", find_vid(layout, 1, &peb) == 1 ? "yes" : "no");
	rec("table.marker", "%d", sysint("/sys/class/ubi/ubi0_%d/upd_marker", boot->id));
	usleep(500000);
	syn("logreset");
	rec("table.update", "%s", en(op_run(boot, OP_VOLUP, &prop)));
	rec("table.update0", "%s", en(op_run(system, OP_VOLUP0, &prop)));
	rec("table.rewritten", "%s", find_vid(layout, 0, &peb) == 1 ||
	    find_vid(layout, 1, &peb) == 1 ? "yes" : "no");
	rec("table.marker.after", "%d %d", sysint("/sys/class/ubi/ubi0_%d/upd_marker", boot->id),
	    sysint("/sys/class/ubi/ubi0_%d/upd_marker", system->id));
	i = op_run(system, OP_EBCH1, &prop);
	rec("table.change", "%s %s", en(i), i ? "skip" : readback(system, OP_EBCH1));
	i = op_run(cache, OP_EBCH1, &prop);
	rec("table.record", "%s %s", en(i), i ? "skip" : readback(cache, OP_EBCH1));
	rec("ro_mode.final", "%d", sysint("/sys/class/ubi/ubi0/ro_mode"));
}

static void scn_scrub(void)
{
	char tgt[1024], *s, *save = NULL, id[96];
	int ubi;

	pre();
	ubi = open_retry("/dev/ubi0", O_RDWR);
	getarg("og.tgt", tgt, sizeof(tgt));
	for (s = strtok_r(tgt, ",", &save); s; s = strtok_r(NULL, ",", &save)) {
		char name[48], c[64];
		int lnum, peb, newpeb = -1, second = -1, f, r;
		int32_t arg;
		uint32_t a = 0, b = 0;
		long t0, t1;
		struct vol *v;

		if (sscanf(s, "%47[^:]:%d:%d", name, &lnum, &peb) != 3)
			continue;
		v = byname(name);
		if (!v)
			continue;
		snprintf(id, sizeof(id), "scrub.%s", name);
		leb_digest(v, lnum, &a);
		syn("logreset");
		snprintf(c, sizeof(c), "mark %d 1 20", peb + 13);
		syn(c);
		leb_digest(v, lnum, &b);
		t0 = bgt_ticks();
		f = moved_to(v, lnum, &newpeb);
		t1 = bgt_ticks();
		leb_digest(v, lnum, &b);
		usleep(200000);
		rec(id, "moved=%s newpeb_differs=%s crc_before=%08x crc_after=%08x ro_mode=%d upd=%d flash=%s busy=%s",
		    f ? "yes" : "no", f && newpeb != peb ? "yes" : "no", a, b,
		    sysint("/sys/class/ubi/ubi0/ro_mode"),
		    sysint("/sys/class/ubi/ubi0_%d/upd_marker", v->id),
		    logcount() ? "some" : "none",
		    t0 < 0 || t1 < 0 ? "unknown" : !f && t1 - t0 > 20 ? "yes" : "no");
		snprintf(id, sizeof(id), "speb.%s", name);
		syn("logreset");
		arg = f ? newpeb : peb;
		r = ioc(ubi, UBI_IOCSPEB, &arg);
		f = moved_to(v, lnum, &second);
		leb_digest(v, lnum, &b);
		rec(id, "res=%s moved=%s flash=%s crc=%s", en(r), f ? "yes" : "no",
		    logcount() ? "some" : "none", a == b ? "same" : "changed");
	}
}

static void scn_wl(void)
{
	struct vol *cache;
	int i, moved = 0, fixed = 0;
	char id[96], fixcsv[256];

	pre();
	getarg("og.fixed", fixcsv, sizeof(fixcsv));
	cache = byname("cache");
	if (!cache)
		return;
	syn("logreset");
	for (i = 0; i < 6000 && moved + fixed < 60; i++) {
		int r = leb_change(cache, 1, 4096, i & 0xff);

		if (r) {
			rec("wl.change", "%s at %d", en(r), i);
			break;
		}
		if (i % 8 == 7) {
			char *l, *e;
			int j;

			usleep(30000);
			if (logcount() < 0)
				continue;
			l = logb;
			while ((e = strchr(l, '\n'))) {
				char cl[16];
				int p, pg, v, ln;
				unsigned len;

				*e = 0;
				if (sscanf(l, "%15s %d %d %u %d %d", cl, &p, &pg, &len, &v, &ln) == 6 &&
				    !strcmp(cl, "vid") && v >= 0 && v < NVMAX && v != cache->id) {
					for (j = 0; j < NV; j++)
						if (V[j].id == v) {
							if (inlist(fixcsv, V[j].name))
								fixed++;
							else
								moved++;
						}
				}
				l = e + 1;
			}
			syn("logreset");
		}
	}
	usleep(500000);
	rec("wl.moved", "%s", moved > 0 ? "yes" : "no");
	rec("wl.fixed_moved", "%s", fixed > 0 ? "yes" : "no");
	rec("wl.enough", "%s", moved + fixed >= 60 ? "yes" : "no");
	rec("wl.ro_mode", "%d", sysint("/sys/class/ubi/ubi0/ro_mode"));
	for (i = 0; i < NV; i++) {
		if (V[i].id == cache->id)
			continue;
		snprintf(id, sizeof(id), "wl.%s", V[i].name);
		recdigest(id, &V[i]);
	}
}

static void scn_cut(void)
{
	char spec[64], c[128], cl[16], torn[16];
	struct vol *cache;
	uint32_t a = 0;
	int i;

	pre();
	cache = byname("cache");
	getarg("og.cut", spec, sizeof(spec));
	if (!cache || sscanf(spec, "%15[^:]:%15s", cl, torn) != 2)
		return;
	rec("cut.first", "%s", en(leb_change(cache, 1, 4096, 55)));
	leb_digest(cache, 1, &a);
	rec("cut.before", "%08x", a);
	snprintf(c, sizeof(c), "arm cut %s 1 %s 1", cl, torn);
	rec("cut.arm", "%s", en(syn(c)));
	rec("cut.res", "%s", en(leb_change(cache, 1, 4096, 77)));
	for (i = 0; i < 100 && sysint("/sys/class/ubi/ubi0/ro_mode") != 1; i++)
		usleep(50000);
}

static void scn_cutverify(void)
{
	struct vol *cache;
	int i;
	char id[96];
	uint32_t c = 0;

	pre();
	cache = byname("cache");
	if (!cache)
		return;
	for (i = 0; i < NV; i++) {
		snprintf(id, sizeof(id), "%s.final", V[i].name);
		recdigest(id, &V[i]);
	}
	leb_digest(cache, 1, &c);
	rec("cut.leb1", "%08x", c);
	{
		int r = leb_change(cache, 1, 4096, 99);

		if (!r && !peek(cache, 1, 4096, buf)) {
			fill(buf2, 4096, 99);
			rec("cut.rewrite", "OK %s", memcmp(buf, buf2, 4096) ? "bad" : "ok");
		} else {
			rec("cut.rewrite", "%s", en(r));
		}
	}
	rec("ro_mode.final", "%d", sysint("/sys/class/ubi/ubi0/ro_mode"));
}

static int fsz(int i)
{
	return 1000 + i * 3571;
}

static int wfile(const char *p, int n, int tag)
{
	int fd = open(p, O_WRONLY | O_CREAT | O_TRUNC, 0644), r;

	if (fd < 0)
		return -errno;
	r = wr_all(fd, n, tag);
	close(fd);
	return r;
}

static int rfile(const char *p, uint32_t *c, int *n)
{
	int fd = open(p, O_RDONLY), r;

	if (fd < 0)
		return -errno;
	r = read(fd, buf, sizeof(buf));
	close(fd);
	if (r < 0)
		return -errno;
	*c = crc_up(0, buf, r);
	*n = r;
	return 0;
}

static void scn_ubifs1(int cut)
{
	struct vol *u;
	int fd, i, r;
	long long z = 0;
	char p[64];

	pre();
	u = byname("userdata");
	if (!u)
		return;
	fd = open_retry(u->node, O_RDWR);
	r = ioc(fd, UBI_IOCVOLUP, &z);
	close(fd);
	rec("ubifs.unmap", "%s", en(r));
	r = mount("ubi0:userdata", "/mnt", "ubifs", 0, NULL);
	rec("ubifs.mount", "%s", en(r ? -errno : 0));
	if (r)
		return;
	for (i = 0; i < 24; i++) {
		snprintf(p, sizeof(p), "/mnt/f%d", i);
		r = wfile(p, fsz(i), 200 + i);
		if (r)
			rec("ubifs.write", "f%d %s", i, en(r));
	}
	mkdir("/mnt/d", 0755);
	rec("ubifs.d_g.write", "%s", en(wfile("/mnt/d/g", 20000, 300)));
	rec("ubifs.x.write", "%s", en(wfile("/mnt/x", 3000, 301)));
	rec("ubifs.x.unlink", "%s", en(unlink("/mnt/x") ? -errno : 0));
	sync();
	if (cut) {
		rec("ubifs.arm", "%s", en(syn("arm cut data 1 part 1")));
		for (i = 0; i < 8; i++) {
			snprintf(p, sizeof(p), "/mnt/big%d", i);
			wfile(p, 200000, 302 + i);
		}
		sync();
	}
}

static int kmsg_has(const char *needle)
{
	static char rec_buf[8192];
	int fd = open("/dev/kmsg", O_RDONLY | O_NONBLOCK), found = 0;
	ssize_t r;

	if (fd < 0)
		return 0;
	while ((r = read(fd, rec_buf, sizeof(rec_buf) - 1)) > 0) {
		rec_buf[r] = 0;
		if (strstr(rec_buf, needle))
			found = 1;
	}
	close(fd);
	return found;
}

static void scn_ubifs2(void)
{
	int i, r, n;
	uint32_t c;
	char p[64], id[96];
	struct vol *u;

	pre();
	u = byname("userdata");
	if (!u)
		return;
	syn("logreset");
	r = mount("ubi0:userdata", "/mnt", "ubifs", MS_RDONLY, NULL);
	rec("ubifs.ro_mount", "%s", en(r ? -errno : 0));
	rec("ubifs.ro_mount.flash", "%d", logcount());
	rec("ubifs.recovery", "%s", kmsg_has("recovery needed") ? "yes" : "no");
	if (!r) {
		for (i = 0; i < 24; i++) {
			snprintf(p, sizeof(p), "/mnt/f%d", i);
			snprintf(id, sizeof(id), "ubifs.f%d", i);
			r = rfile(p, &c, &n);
			if (r)
				rec(id, "%s", en(r));
			else
				rec(id, "%08x %d", c, n);
		}
		r = rfile("/mnt/d/g", &c, &n);
		rec("ubifs.d_g", "%s", r ? en(r) : (snprintf(id, sizeof(id), "%08x %d", c, n), id));
		r = access("/mnt/x", F_OK);
		rec("ubifs.x", "%s", r ? en(-errno) : "present");
		r = wfile("/mnt/new", 10, 1);
		rec("ubifs.ro_write", "%s", en(r));
		r = umount("/mnt");
		rec("ubifs.umount", "%s", en(r ? -errno : 0));
		rec("ubifs.umount.flash", "%d", logcount());
	}
	r = mount("ubi0:userdata", "/mnt", "ubifs", 0, NULL);
	rec("ubifs.rw_mount", "%s", en(r ? -errno : 0));
	rec("ubifs.rw_mount.flash", "%d", logcount());
	rec("ubifs.rw_mount.ro_mode", "%d", sysint("/sys/class/ubi/ubi0/ro_mode"));
	if (!r)
		umount("/mnt");
	syn("logreset");
	r = mount("ubi0:userdata", "/mnt", "ubifs", MS_RDONLY, NULL);
	rec("ubifs.ro_mount2", "%s", en(r ? -errno : 0));
	if (!r) {
		r = rfile("/mnt/f5", &c, &n);
		rec("ubifs.f5.again", "%s", r ? en(r) : (snprintf(id, sizeof(id), "%08x %d", c, n), id));
		r = umount("/mnt");
		rec("ubifs.umount2", "%s", en(r ? -errno : 0));
	}
	rec("ubifs.ro_mount2.flash", "%d", logcount());
	recdigest("userdata.final", u);
}

static void scn_empty(void)
{
	int r, mtd = mtd_by_name("ubi0");
	char t[128];

	rec("sysfs", "%s", slurp("/sys/class/ubi/opendot_guard", t, sizeof(t)) < 0 ? "ENOENT" : t);
	syn("logreset");
	r = attach_mtd(mtd);
	rec("attach", "%s", en(r));
	rec("flash", "%d", logcount());
	if (!r) {
		rec("ro_mode", "%d", sysint("/sys/class/ubi/ubi0/ro_mode"));
		rec("volumes_count", "%d", sysint("/sys/class/ubi/ubi0/volumes_count"));
	}
}

static void scn_blk(void)
{
	char names[256], *s, *save = NULL, id[96], dev[48];
	pre();
	getarg("og.blk", names, sizeof(names));
	for (s = strtok_r(names, ",", &save); s; s = strtok_r(NULL, ",", &save)) {
		struct vol *v = byname(s);
		int fd, bfd, r;
		uint32_t a = 0, b = 0;
		char blkreq[128];

		if (!v)
			continue;
		peekcrc(v, 4096, &a);
		syn("logreset");
		fd = open_retry(v->node, O_RDWR);
		memset(blkreq, 0, sizeof(blkreq));
		r = ioc(fd, UBI_IOCVOLCRBLK, blkreq);
		snprintf(id, sizeof(id), "blk.%s.create", s);
		rec(id, "%s", en(r));
		snprintf(dev, sizeof(dev), "/dev/ubiblock0_%d", v->id);
		bfd = r ? -1 : open_retry(dev, O_RDONLY);
		snprintf(id, sizeof(id), "blk.%s.read", s);
		if (bfd < 0) {
			rec(id, "%s", en(errno));
		} else {
			r = pread_all(bfd, buf, 4096, 0);
			if (!r)
				b = crc_up(0, buf, 4096);
			rec(id, "%s %s", en(r), a == b ? "same" : "differ");
			close(bfd);
			snprintf(id, sizeof(id), "blk.%s.crc", s);
			rec(id, "%08x", b);
			snprintf(id, sizeof(id), "blk.%s.rdwr", s);
			bfd = open(dev, O_RDWR);
			rec(id, "%s", bfd < 0 ? en(errno) : "OK");
			if (bfd >= 0)
				close(bfd);
			snprintf(id, sizeof(id), "blk.%s.wronly", s);
			bfd = open(dev, O_WRONLY);
			rec(id, "%s", bfd < 0 ? en(errno) : "OK");
			if (bfd >= 0)
				close(bfd);
		}
		snprintf(id, sizeof(id), "blk.%s.flash", s);
		rec(id, "%d", logcount());
		snprintf(id, sizeof(id), "blk.%s.remove", s);
		rec(id, "%s", en(ioc(fd, UBI_IOCVOLRMBLK, NULL)));
		close(fd);
	}
}

int main(void)
{
	char scn[32];

	mount("proc", "/proc", "proc", 0, NULL);
	mount("sysfs", "/sys", "sysfs", 0, NULL);
	mount("devtmpfs", "/dev", "devtmpfs", 0, NULL);
	kmsg = open("/dev/kmsg", O_WRONLY);
	if (kmsg < 0)
		return 91;
	if (rawread("/proc/cmdline", cmd, 2048) < 0)
		return 92;
	crc_init();
	getarg("og.prot", protcsv, sizeof(protcsv));
	getarg("og.chg", chgcsv, sizeof(chgcsv));
	getarg("og.disc", disccsv, sizeof(disccsv));
	noup = getint("og.noup", 0);
	skipup = getint("og.skipup", 0);
	chglebs = getint("og.chglebs", 2);
	if (!strcmp(protcsv, "-"))
		protcsv[0] = 0;
	getarg("og.scn", scn, sizeof(scn));
	emit("START");
	if (!strcmp(scn, "format"))
		rec("format", "%s", en(syn("format cache 11 20 1 0 1 0 -1 2048")));
	else if (!strcmp(scn, "sweep"))
		scn_sweep();
	else if (!strcmp(scn, "verify"))
		scn_verify();
	else if (!strcmp(scn, "scrub"))
		scn_scrub();
	else if (!strcmp(scn, "layout"))
		scn_layout();
	else if (!strcmp(scn, "table"))
		scn_table();
	else if (!strcmp(scn, "wl"))
		scn_wl();
	else if (!strcmp(scn, "cut"))
		scn_cut();
	else if (!strcmp(scn, "cutverify"))
		scn_cutverify();
	else if (!strcmp(scn, "ubifs1"))
		scn_ubifs1(0);
	else if (!strcmp(scn, "ubifs1cut"))
		scn_ubifs1(1);
	else if (!strcmp(scn, "ubifs2"))
		scn_ubifs2();
	else if (!strcmp(scn, "empty"))
		scn_empty();
	else if (!strcmp(scn, "blk"))
		scn_blk();
	else
		emit("FAIL unknown scenario");
	finish();
	return 0;
}
