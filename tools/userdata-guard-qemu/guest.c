// SPDX-License-Identifier: GPL-2.0
#define main guard_main
#include "../ubi-guard-qemu/guest.c"
#undef main
#include <signal.h>
#include <sys/statvfs.h>
#include <sys/wait.h>

#define LAYOUT_VOLUME 0x7fffefff
#define PEBS 2027
#define PEB_SIZE 262144
#define DATA_FLAGS (MS_NOSUID | MS_NODEV | MS_NOEXEC | MS_NOATIME | 256)
#define SOURCE "ubi0:userdata"
#define HELPER "/bin/opendot-data-save"
#define ARGS_LIMIT 4096
#define CA_LIMIT 65536
#define KINDS 2

struct tally {
	long userdata, unowned, moved, fixed, layout, lines, lost;
};

struct progress {
	int ack[KINDS], tried[KINDS];
};

static const char * const kind_name[KINDS] = { "satellite.args", "ha-ca.pem" };
static const char * const kind_id[KINDS] = { "args", "ca" };
static const int kind_limit[KINDS] = { ARGS_LIMIT, CA_LIMIT };
static unsigned char content[CA_LIMIT + 1];
static unsigned char found[CA_LIMIT + 4096];
static struct tally sum;
static char fixedcsv[256];

static uint32_t mix(uint32_t x)
{
	x ^= x << 13;
	x ^= x >> 17;
	x ^= x << 5;
	return x;
}

static void noise(unsigned char *b, size_t n, uint32_t seed)
{
	uint32_t x = seed * 2654435761u + 1;
	size_t i;

	for (i = 0; i < n; i++) {
		x = mix(x);
		b[i] = x >> 11;
	}
}

static int generate(int kind, int seq)
{
	uint32_t x = mix((uint32_t)seq * 2654435761u + kind + 1);
	int n = 32 + x % (kind_limit[kind] - 31), i, h;

	h = snprintf((char *)content, sizeof(content), "seq %08d kind %d\n", seq, kind);
	for (i = h; i < n; i++) {
		x = mix(x);
		content[i] = 'A' + (x >> 9) % 57;
	}
	return n;
}

static int mounted(unsigned long extra)
{
	return mount(SOURCE, "/data", "ubifs", DATA_FLAGS | extra, NULL) ? -errno : 0;
}

static int remounted(unsigned long extra)
{
	return mounted(MS_REMOUNT | extra);
}

static int unmounted(void)
{
	return umount("/data") ? -errno : 0;
}

static pid_t helper_start(const char *arg, const unsigned char *b, size_t n)
{
	int p[2], nul;
	pid_t pid;

	if (pipe(p))
		return -1;
	pid = fork();
	if (!pid) {
		dup2(p[0], 0);
		nul = open("/dev/null", O_WRONLY);
		dup2(nul, 1);
		dup2(nul, 2);
		close(p[0]);
		close(p[1]);
		execl(HELPER, "opendot-data-save", arg, (char *)NULL);
		_exit(99);
	}
	close(p[0]);
	while (n) {
		ssize_t r = write(p[1], b, n);

		if (r < 0)
			break;
		b += r;
		n -= r;
	}
	close(p[1]);
	return pid;
}

static int helper(const char *arg, const unsigned char *b, size_t n)
{
	int st;
	pid_t pid = helper_start(arg, b, n);

	if (pid < 0 || waitpid(pid, &st, 0) != pid)
		return -1;
	return WIFEXITED(st) ? WEXITSTATUS(st) : 1000 + WTERMSIG(st);
}

static int save(int kind, int seq)
{
	int n = generate(kind, seq);

	return helper(kind_name[kind], content, n);
}

static int stored(int kind, const char *dir)
{
	char p[96];
	int fd, seq, want;
	ssize_t r, got = 0;

	snprintf(p, sizeof(p), "%s/%s", dir, kind_name[kind]);
	fd = open(p, O_RDONLY | O_NOFOLLOW);
	if (fd < 0)
		return errno == ENOENT ? 0 : -errno;
	while ((r = read(fd, found + got, sizeof(found) - got)) > 0)
		got += r;
	close(fd);
	if (r < 0)
		return -errno;
	if (got < 32 || sscanf((char *)found, "seq %d", &seq) != 1 || seq < 1)
		return -EBADMSG;
	want = generate(kind, seq);
	if (want != got || memcmp(content, found, got))
		return -EBADMSG;
	return seq;
}

static int entries(const char *dir)
{
	DIR *d = opendir(dir);
	struct dirent *e;
	int n = 0;

	if (!d)
		return -errno;
	while ((e = readdir(d)))
		n += strcmp(e->d_name, ".") && strcmp(e->d_name, "..");
	closedir(d);
	return n;
}

static void layout_digest(char *out, size_t n)
{
	int fd = open("/dev/mtd7", O_RDONLY), peb, copies = 0;
	unsigned char h[16];

	out[0] = 0;
	if (fd < 0) {
		snprintf(out, n, "%s", en(errno));
		return;
	}
	for (peb = 0; peb < PEBS; peb++) {
		off_t at = (off_t)peb * PEB_SIZE;
		uint32_t vol;

		if (pread_all(fd, h, sizeof(h), at + 2048) || memcmp(h, "UBI!", 4))
			continue;
		vol = (uint32_t)h[8] << 24 | h[9] << 16 | h[10] << 8 | h[11];
		if (vol != LAYOUT_VOLUME)
			continue;
		if (pread_all(fd, buf, PEB_SIZE, at)) {
			snprintf(out + strlen(out), n - strlen(out), "peb%d:unreadable ", peb);
			continue;
		}
		copies++;
		snprintf(out + strlen(out), n - strlen(out), "peb%d:leb%d:%08x ", peb, h[15],
			 crc_up(0, buf, PEB_SIZE));
	}
	close(fd);
	snprintf(out + strlen(out), n - strlen(out), "copies=%d", copies);
}

static int proc_count(const char *key)
{
	char t[512], *p;

	if (slurp("/proc/synthnand", t, sizeof(t)) <= 0)
		return -1;
	p = strstr(t, key);
	return p ? atoi(p + strlen(key)) : -1;
}

static void tally(void)
{
	char *l = logb, *e;
	int total = proc_count("log "), kept = logcount(), i;

	syn("logreset");
	sum.lines += kept;
	if (total > kept)
		sum.lost += total - kept;
	while ((e = strchr(l, '\n'))) {
		char cl[16];
		int p, pg, v, ln;
		unsigned len;

		*e = 0;
		if (sscanf(l, "%15s %d %d %u %d %d", cl, &p, &pg, &len, &v, &ln) == 6) {
			if (v == LAYOUT_VOLUME) {
				sum.layout++;
			} else if (v == -1) {
				sum.unowned++;
			} else {
				for (i = 0; i < NV && V[i].id != v; i++)
					;
				if (i == NV)
					sum.fixed++;
				else if (!strcmp(V[i].name, "userdata"))
					sum.userdata++;
				else if (inlist(fixedcsv, V[i].name))
					sum.fixed++;
				else
					sum.moved++;
			}
		}
		l = e + 1;
	}
}

static int vol_update(const char *name, int tag)
{
	struct vol *v = byname(name);
	long long n = 8192;
	int fd = open_retry(v->node, O_RDWR), r;

	if (fd < 0)
		return -errno;
	r = ioc(fd, UBI_IOCVOLUP, &n);
	if (!r)
		r = wr_all(fd, 8192, tag);
	close(fd);
	if (!r) {
		r = peek(v, 0, 8192, buf);
		fill(buf2, 8192, tag);
		if (!r && memcmp(buf, buf2, 8192))
			r = -EBADMSG;
	}
	return r;
}

static int vol_change(const char *name, int tag)
{
	struct vol *v = byname(name);
	int r = leb_change(v, 0, 8192, tag);

	if (!r) {
		r = peek(v, 0, 8192, buf);
		fill(buf2, 8192, tag);
		if (!r && memcmp(buf, buf2, 8192))
			r = -EBADMSG;
	}
	return r;
}

static void finals(const char *skip)
{
	int i;
	char id[96];

	for (i = 0; i < NV; i++) {
		if (inlist(skip, V[i].name))
			continue;
		snprintf(id, sizeof(id), "%s.final", V[i].name);
		recdigest(id, &V[i]);
	}
}

static void keep(const char *id)
{
	uint32_t c = 0;
	int n = 0, r = rfile("/data/keep", &c, &n);

	if (r)
		rec(id, "%s", en(r));
	else
		rec(id, "%08x %d", c, n);
}

static int blank(void)
{
	struct vol *u = byname("userdata");
	int fd = open_retry(u->node, O_RDWR), r;
	long long z = 0;

	if (fd < 0)
		return -errno;
	r = ioc(fd, UBI_IOCVOLUP, &z);
	close(fd);
	return r;
}

static void scn_format(void)
{
	pre();
	rec("blank", "%s", en(blank()));
	rec("mount", "%s", en(mount(SOURCE, "/data", "ubifs", 0, NULL) ? -errno : 0));
	rec("keep.write", "%s", en(wfile("/data/keep", 20000, 400)));
	sync();
	rec("umount", "%s", en(unmounted()));
}

static void scn_blank(void)
{
	pre();
	rec("blank", "%s", en(blank()));
}

static void open_data(void)
{
	rec("mount.ro", "%s", en(mounted(MS_RDONLY)));
	rec("mount.rw", "%s", en(remounted(0)));
	rec("prepare", "%d", helper("--prepare", NULL, 0));
}

static void live_refusals(void)
{
	static const char * const names[] = { "uboot_a", "uboot_b", "boot_a", "system_a", "tee1",
					      "tee2", "misc", "persist", "idme_nand", "userdata" };
	unsigned i;
	int op, prop, r, bad, err;
	char id[96];

	for (i = 0; i < sizeof(names) / sizeof(names[0]); i++) {
		struct vol *v = byname(names[i]);
		int own = !strcmp(names[i], "userdata");

		bad = -1;
		err = 0;
		for (op = 0; op < NOPS; op++) {
			r = op_run(v, op, &prop);
			if (own ? r == -EBUSY : r == -EPERM || (op == OP_EBMAP && r == -EBADMSG))
				continue;
			if (!own && op_leb(op) >= v->lebs && r == -EINVAL)
				continue;
			if (bad < 0) {
				bad = op;
				err = r;
			}
		}
		snprintf(id, sizeof(id), "live.%s", names[i]);
		if (bad < 0)
			rec(id, "refused");
		else
			rec(id, "ALLOWED op %d %s", bad, en(err));
	}
}

static void small_files(void)
{
	int i, bad = 0, r;
	char p[64], q[64];
	uint32_t c, w;
	int n;

	bad += !!mkdir("/data/work", 0700);
	for (i = 0; i < 200; i++) {
		snprintf(p, sizeof(p), "/data/work/f%d", i);
		snprintf(q, sizeof(q), "/data/work/g%d", i % 40);
		bad += !!wfile(p, 100 + i * 37, i);
		if (i % 3 == 0)
			bad += !!rename(p, q);
		else if (i % 3 == 1)
			bad += !!unlink(p);
		else if (i % 5 == 0)
			bad += !!link(p, "/data/work/hard") || !!unlink("/data/work/hard");
	}
	bad += !!symlink("f2", "/data/work/s");
	bad += !!truncate("/data/work/f5", 10);
	for (i = 0; i < 200; i++) {
		if (i % 3 != 2 || i == 5)
			continue;
		snprintf(p, sizeof(p), "/data/work/f%d", i);
		r = rfile(p, &c, &n);
		fill(buf2, 100 + i * 37, i);
		w = crc_up(0, buf2, 100 + i * 37);
		bad += r || n != 100 + i * 37 || c != w;
	}
	rec("files", "%s", bad ? "bad" : "ok");
}

static int churn_file(const char *p, uint32_t seed, int kib)
{
	int fd = open(p, O_WRONLY | O_CREAT | O_TRUNC, 0600), i, r = 0;
	ssize_t n, at;

	if (fd < 0)
		return -errno;
	for (i = 0; i < kib / 64 && !r; i++) {
		noise(buf, 65536, seed + i);
		for (at = 0; at < 65536 && !r; at += n) {
			n = write(fd, buf + at, 65536 - at);
			if (n < 0)
				r = -errno;
		}
	}
	if (!r && fsync(fd))
		r = -errno;
	close(fd);
	return r;
}

static void scn_rw(void)
{
	static char before[256], after[256];
	int i, limit = getint("og.mb", 64), least = getint("og.moved", 0), r = 0, seq;
	char p[64];
	long base;

	pre();
	if (!NV)
		return;
	layout_digest(before, sizeof(before));
	rec("layout.copies", "%s", strstr(before, "copies=2") ? "2" : before);
	syn("logreset");
	open_data();
	keep("keep.first");
	for (seq = 1; seq <= 20; seq++) {
		r |= save(0, seq);
		r |= save(1, seq);
	}
	rec("save", "%d", r);
	rec("save.unknown", "%d", helper("../keep", (const unsigned char *)"x", 1));
	rec("save.empty", "%d", helper("name", NULL, 0));
	small_files();
	tally();
	r = 0;
	for (i = 0; i < limit && !r && (i < 32 || sum.moved < least); i++) {
		snprintf(p, sizeof(p), "/data/work/churn%d", i % 16);
		r = churn_file(p, i * 16, 1024);
		tally();
	}
	rec("churn", "%s", en(r));
	rec("churn.mib", "%d", i);
	live_refusals();
	devops();
	dodet();
	i = open("/dev/mtd7", O_RDWR);
	rec("live.mtd7", "%s", i < 0 ? en(errno) : "OPENED");
	rec("stored.args", "%d", stored(0, "/data/opendot"));
	rec("stored.ca", "%d", stored(1, "/data/opendot"));
	keep("keep.last");
	sync();
	usleep(500000);
	tally();
	layout_digest(after, sizeof(after));
	rec("layout.same", "%s", strcmp(before, after) ? "no" : "yes");
	rec("layout.digest", "%s", after);
	rec("log.layout", "%ld", sum.layout);
	rec("log.fixed", "%ld", sum.fixed);
	rec("log.userdata", "%s", sum.userdata > 1000 ? "many" : "few");
	rec("log.moved", "%s", sum.moved >= least ? "enough" : "few");
	rec("log.lost", "%ld", sum.lost);
	rec("log.counts", "lines=%ld userdata=%ld unowned=%ld moved=%ld", sum.lines, sum.userdata,
	    sum.unowned, sum.moved);
	base = sum.layout;
	rec("update.boot_b", "%s", en(vol_update("boot_b", 8)));
	tally();
	layout_digest(after, sizeof(after));
	rec("control.log", "%s", sum.layout > base ? "layout written" : "nothing");
	rec("control.digest", "%s", strcmp(before, after) ? "changed" : "same");
	rec("change.boot_b", "%s", en(vol_change("boot_b", 8)));
	rec("stop", "%s", en(remounted(MS_RDONLY)));
	rec("save.stopped", "%d", save(0, 99));
	rec("umount", "%s", en(unmounted()));
	rec("ro_mode", "%d", sysint("/sys/class/ubi/ubi0/ro_mode"));
	finals("userdata,boot_b");
}

static void scn_after(void)
{
	pre();
	open_data();
	keep("keep.first");
	rec("stored.args", "%d", stored(0, "/data/opendot"));
	rec("stored.ca", "%d", stored(1, "/data/opendot"));
	rec("save", "%d", save(0, 500));
	rec("stored.new", "%d", stored(0, "/data/opendot"));
	rec("change.boot_b", "%s", en(vol_change("boot_b", 9)));
	rec("umount", "%s", en(unmounted()));
	rec("ro_mode", "%d", sysint("/sys/class/ubi/ubi0/ro_mode"));
	finals("userdata,boot_b");
}

static void scn_refused(void)
{
	static char before[256], after[256];

	pre();
	layout_digest(before, sizeof(before));
	syn("logreset");
	rec("mount.ro", "%s", en(mounted(MS_RDONLY)));
	keep("keep.first");
	rec("save", "%d", save(0, 1));
	rec("remount.rw", "%s", en(remounted(0)));
	keep("keep.second");
	rec("umount", "%s", en(unmounted()));
	rec("mount.rw", "%s", en(mounted(0)));
	rec("mount.again", "%s", en(mounted(MS_RDONLY)));
	keep("keep.last");
	rec("umount.again", "%s", en(unmounted()));
	usleep(200000);
	rec("flash", "%d", logcount());
	layout_digest(after, sizeof(after));
	rec("layout.same", "%s", strcmp(before, after) ? "no" : "yes");
	rec("ro_mode", "%d", sysint("/sys/class/ubi/ubi0/ro_mode"));
	finals("");
}

static void scn_roopen(void)
{
	int i, op, l, r;
	char id[96], line[256];

	pre();
	syn("logreset");
	for (i = 0; i < NV; i++) {
		struct ubi_leb_change_req ch;
		struct ubi_map_req mp;
		long long n = 4096;
		int fd = open_retry(V[i].node, O_RDONLY);

		if (fd < 0)
			continue;
		line[0] = 0;
		for (op = 0; op < 6; op++) {
			l = 0;
			memset(&ch, 0, sizeof(ch));
			ch.bytes = 4096;
			ch.dtype = 3;
			memset(&mp, 0, sizeof(mp));
			mp.dtype = 3;
			r = op == 0 ? ioc(fd, UBI_IOCVOLUP, &n) :
			    op == 1 ? ioc(fd, UBI_IOCEBCH, &ch) :
			    op == 2 ? ioc(fd, UBI_IOCEBER, &l) :
			    op == 3 ? ioc(fd, UBI_IOCEBMAP, &mp) :
			    op == 4 ? ioc(fd, UBI_IOCEBUNMAP, &l) :
				      (write(fd, content, 4096) < 0 ? -errno : 0);
			snprintf(line + strlen(line), sizeof(line) - strlen(line), "%s%s",
				 op ? " " : "", en(r));
		}
		close(fd);
		snprintf(id, sizeof(id), "%s.roopen", V[i].name);
		rec(id, "%s", line);
	}
	rec("flash", "%d", logcount());
	finals("");
}

static void scn_empty_ro(void)
{
	int r;

	pre();
	syn("logreset");
	r = mounted(MS_RDONLY);
	rec("mount.ro", "%s", en(r));
	rec("flash", "%d", logcount());
	finals("userdata");
}

static void scn_wipe(void)
{
	struct vol *u;
	int fd, l, r = 0;

	pre();
	u = byname("userdata");
	syn("logreset");
	fd = open_retry(u->node, O_RDWR);
	if (fd < 0)
		r = -errno;
	for (l = 0; !r && l < u->lebs; l++)
		r = ioc(fd, UBI_IOCEBER, &l);
	if (fd >= 0)
		close(fd);
	rec("wipe", "%s", en(r));
	rec("wipe.flash", "%s", logcount() ? "written" : "0");
	recdigest("userdata.wiped", u);
	if (!r) {
		rec("mount.rw", "%s", en(mounted(0)));
		rec("keep.write", "%s", en(wfile("/data/keep", 20000, 400)));
		sync();
		rec("umount", "%s", en(unmounted()));
	}
	rec("mount.ro", "%s", en(mounted(MS_RDONLY)));
	keep("keep.first");
	rec("umount.again", "%s", en(unmounted()));
	rec("ro_mode", "%d", sysint("/sys/class/ubi/ubi0/ro_mode"));
	finals("userdata");
}

static void scn_werr(void)
{
	char c[64];
	int hard = getint("og.hard", 0), r;

	pre();
	open_data();
	rec("save", "%d", save(0, 1) | save(1, 1));
	snprintf(c, sizeof(c), "arm fail data 1 none %d 12", hard ? 1000000 : 1);
	rec("arm", "%s", en(syn(c)));
	r = save(1, 2);
	rec("save.error", "%s", r ? "failed" : "saved");
	rec("fired", "%s", proc_count("fired ") > 0 ? "yes" : "no");
	rec("ro_mode", "%d", sysint("/sys/class/ubi/ubi0/ro_mode"));
	rec("save.next", "%s", save(0, 3) ? "failed" : "saved");
	rec("change.boot_b", "%s", en(vol_change("boot_b", 8)));
	rec("umount", "%s", en(unmounted()));
}

static void scn_full(void)
{
	struct statvfs s;
	char p[64];
	int i, r = 0;

	pre();
	open_data();
	rec("save", "%d", save(0, 1) | save(1, 1));
	for (i = 0; i < 400 && !r; i++) {
		if (statvfs("/data", &s) || (uint64_t)s.f_bavail * s.f_bsize < 17u << 20)
			break;
		snprintf(p, sizeof(p), "/data/fill%d", i);
		r = churn_file(p, i * 16, 1024);
	}
	rec("fill.first", "%s", en(r));
	for (; i < 400 && !r; i++) {
		statvfs("/data", &s);
		if ((uint64_t)s.f_bavail * s.f_bsize < 16u << 20)
			break;
		snprintf(p, sizeof(p), "/data/fill%d", i);
		r = churn_file(p, i * 16, 64);
	}
	rec("floor.save", "%d", save(0, 2));
	rec("floor.stored", "%d", stored(0, "/data/opendot"));
	for (; i < 800 && !r; i++) {
		snprintf(p, sizeof(p), "/data/fill%d", i);
		r = churn_file(p, i * 16, 256);
	}
	rec("fill.last", "%s", en(r));
	rec("full.save", "%d", save(1, 2));
	rec("full.stored", "%d", stored(1, "/data/opendot"));
	rec("change.boot_b", "%s", en(vol_change("boot_b", 8)));
	rec("umount", "%s", en(unmounted()));
	rec("ro_mode", "%d", sysint("/sys/class/ubi/ubi0/ro_mode"));
	finals("userdata,boot_b");
}

static void scn_fullafter(void)
{
	char p[64];
	int i;

	pre();
	open_data();
	keep("keep.first");
	rec("stored.args", "%d", stored(0, "/data/opendot"));
	rec("stored.ca", "%d", stored(1, "/data/opendot"));
	rec("full.save", "%d", save(0, 2));
	for (i = 0; i < 800; i++) {
		snprintf(p, sizeof(p), "/data/fill%d", i);
		unlink(p);
	}
	sync();
	rec("save", "%d", save(0, 3));
	rec("stored.new", "%d", stored(0, "/data/opendot"));
	rec("umount", "%s", en(unmounted()));
}

static void scn_kill(void)
{
	int i, st, bad = 0, killed = 0, done = 0, ack[KINDS] = { 0, 0 }, rounds = getint("og.rounds", 100);
	uint32_t x = getint("og.seed", 1);

	pre();
	open_data();
	for (i = 1; i <= rounds; i++) {
		int kind = i % KINDS, n = generate(kind, i), seq;
		pid_t pid = helper_start(kind_name[kind], content, n);

		x = mix(x);
		usleep(x % 30000);
		kill(pid, SIGKILL);
		waitpid(pid, &st, 0);
		if (WIFSIGNALED(st))
			killed++;
		else if (!WEXITSTATUS(st)) {
			done++;
			ack[kind] = i;
		} else
			bad++;
		seq = stored(kind, "/data/opendot");
		if (seq < ack[kind] || seq > i)
			bad++;
		else
			ack[kind] = seq;
	}
	rec("kill.bad", "%d", bad);
	rec("kill.both", "%s", killed > 5 && done > 5 ? "yes" : "no");
	rec("kill.counts", "killed=%d finished=%d", killed, done);
	rec("save", "%d", save(0, 1000) | save(1, 1000));
	rec("stored.args", "%d", stored(0, "/data/opendot"));
	rec("stored.ca", "%d", stored(1, "/data/opendot"));
	rec("entries", "%d", entries("/data/opendot"));
	rec("umount", "%s", en(unmounted()));
}

static void progress_get(struct progress *p)
{
	char t[256];

	memset(p, 0, sizeof(*p));
	if (slurp("/proc/synthnand_state", t, sizeof(t)) > 0 &&
	    sscanf(t, "%d %d %d %d", &p->ack[0], &p->tried[0], &p->ack[1], &p->tried[1]) != 4)
		p->ack[0] = 1 << 30;
}

static void progress_put(const struct progress *p)
{
	char t[128];
	int fd = open("/proc/synthnand_state", O_WRONLY);

	snprintf(t, sizeof(t), "%d %d %d %d\n", p->ack[0], p->tried[0], p->ack[1], p->tried[1]);
	if (fd < 0 || write(fd, t, strlen(t)) < 0)
		rec("state", "%s", en(errno));
	close(fd);
}

static void scn_powercut(void)
{
	static char digest[256];
	struct progress p;
	char torn[16], c[96], id[32];
	int k, i, r, last = getint("og.last", 0), nth = getint("og.nth", 1), late = getint("og.late", 0);

	if (last) {
		pre();
	} else {
		rec("attach", "%s", en(attach_mtd(7)));
		open_retry("/dev/ubi0", O_RDONLY);
		discover();
	}
	progress_get(&p);
	layout_digest(digest, sizeof(digest));
	rec("layout.digest", "%s", digest);
	rec("mount.ro", "%s", en(mounted(MS_RDONLY)));
	keep("keep.first");
	for (k = 0; k < KINDS; k++) {
		r = stored(k, "/data/opendot");
		snprintf(id, sizeof(id), "cut.%s", kind_id[k]);
		rec(id, "found=%d ack=%d tried=%d %s", r, p.ack[k], p.tried[k],
		    r >= p.ack[k] && r <= p.tried[k] ? "ok" : "BAD");
		if (r >= 0)
			p.ack[k] = p.tried[k] = r;
	}
	progress_put(&p);
	getarg("og.torn", torn, sizeof(torn));
	snprintf(c, sizeof(c), "arm reset any %d %s 1", nth, torn);
	if (!last && !late)
		rec("arm", "%s", en(syn(c)));
	rec("mount.rw", "%s", en(remounted(0)));
	rec("prepare", "%d", helper("--prepare", NULL, 0));
	if (!last && late)
		rec("arm", "%s", en(syn(c)));
	for (i = 0; i < (last ? 4 : 500); i++) {
		k = i % KINDS;
		p.tried[k]++;
		progress_put(&p);
		r = save(k, p.tried[k]);
		if (r) {
			rec("save.failed", "%d", r);
			break;
		}
		p.ack[k] = p.tried[k];
		progress_put(&p);
	}
	rec("saves", "%d", i);
	if (!last)
		return;
	rec("stored.same", "%s", stored(0, "/data/opendot") == p.ack[0] &&
	    stored(1, "/data/opendot") == p.ack[1] ? "yes" : "no");
	rec("entries", "%d", entries("/data/opendot"));
	rec("umount", "%s", en(unmounted()));
	rec("ro_mode", "%d", sysint("/sys/class/ubi/ubi0/ro_mode"));
	finals("userdata");
}

static int text(const char *path, const char *body, int mode)
{
	int fd = open(path, O_WRONLY | O_CREAT | O_TRUNC, mode), r = 0;
	size_t n = strlen(body);

	if (fd < 0)
		return -errno;
	if (write(fd, body, n) != (ssize_t)n || fchmod(fd, mode))
		r = -EIO;
	close(fd);
	return r;
}

static int load_system(const char *name)
{
	struct vol *v = byname(name);
	struct stat st;
	long long n;
	ssize_t got;
	int in = open("/system.img", O_RDONLY), out, r;

	if (in < 0 || fstat(in, &st))
		return -errno;
	n = st.st_size;
	out = open_retry(v->node, O_RDWR);
	if (out < 0)
		return -errno;
	r = ioc(out, UBI_IOCVOLUP, &n);
	while (!r && (got = read(in, buf, 65536)) > 0)
		if (write(out, buf, got) != got)
			r = -errno;
	close(in);
	close(out);
	return r;
}

static int plain_files(void)
{
	int r = 0;

	r |= mkdir("/data/techo5-linux", 0755);
	r |= text("/data/techo5-linux/wpa_supplicant.conf",
		  "network={\n\tssid=\"lab-data\"\n\tkey_mgmt=NONE\n}\n", 0600);
	r |= text("/data/techo5-linux/authorized_keys", "ssh-ed25519 LAB lab-data\n", 0600);
	return r;
}

static int own_files(void)
{
	int r = 0;

	r |= mkdir("/data/opendot", 0700);
	r |= text("/data/opendot/name", "Lab\n", 0644);
	r |= text("/data/opendot/satellite.args", "first\n", 0600);
	r |= text("/data/opendot/room-temp.conf", "offset 1\n", 0644);
	return r;
}

static int hostile_folder(void)
{
	int r = 0;

	r |= mkdir("/data/evil", 0700);
	r |= text("/data/evil/name", "Evil\n", 0644);
	r |= text("/data/evil/satellite.args", "evil\n", 0600);
	r |= symlink("evil", "/data/opendot");
	r |= mkdir("/data/techo5-linux", 0755);
	r |= symlink("/etc/passwd", "/data/techo5-linux/wpa_supplicant.conf");
	r |= symlink("../../../etc/passwd", "/data/techo5-linux/authorized_keys");
	return r;
}

static int hostile_files(void)
{
	int r = 0;

	r |= plain_files();
	r |= mkdir("/data/opendot", 0700);
	r |= symlink("/etc/passwd", "/data/opendot/name");
	r |= symlink("../techo5-linux/authorized_keys", "/data/opendot/room-temp.conf");
	r |= mkdir("/data/opendot/api.key", 0700);
	r |= text("/data/opendot/ha-ca.pem", "anyone\n", 0666);
	memset(content, 'x', 5000);
	content[5000] = 0;
	r |= text("/data/opendot/satellite.args", (char *)content, 0600);
	r |= symlink("/etc/passwd", "/data/opendot/.satellite.args.new");
	return r;
}

static int fill_data(void)
{
	struct statvfs s;
	char p[64];
	int i, r = 0;

	for (i = 0; i < 400 && !r; i++) {
		if (statvfs("/data", &s))
			return -errno;
		if ((uint64_t)s.f_bavail * s.f_bsize < 15u << 20)
			break;
		snprintf(p, sizeof(p), "/data/fill%d", i);
		r = churn_file(p, i * 16, 1024);
	}
	return r;
}

static int damage_log(void)
{
	struct vol *u = byname("userdata");
	unsigned char n[4];
	unsigned i, lebs;
	int fd = open_retry(u->node, O_RDONLY), r;

	if (fd < 0)
		return -errno;
	r = pread(fd, n, 4, 56) == 4 ? 0 : -EIO;
	close(fd);
	lebs = n[0] | n[1] << 8 | n[2] << 16 | (unsigned)n[3] << 24;
	if (!r && (lebs < 2 || lebs > 64))
		r = -EINVAL;
	for (i = 0; i < lebs && !r; i++)
		r = leb_change(u, 3 + i, 8192, 3);
	return r;
}

static int interrupted(void)
{
	struct vol *u = byname("userdata");
	long long n = 1 << 20;
	int fd = open_retry(u->node, O_RDWR), r;

	if (fd < 0)
		return -errno;
	r = ioc(fd, UBI_IOCVOLUP, &n);
	if (!r)
		r = wr_all(fd, 65536, 5);
	close(fd);
	return r;
}

static void scn_prepare(void)
{
	char what[32], c[64];
	int r = 0;

	getarg("og.data", what, sizeof(what));
	snprintf(c, sizeof(c), "format cache 11 20 1 0 1 0 %d 2048", strcmp(what, "missing") ? -1 : 12);
	rec("format", "%s", en(syn(c)));
	rec("attach", "%s", en(attach_mtd(7)));
	open_retry("/dev/ubi0", O_RDONLY);
	discover();
	rec("system_a", "%s", en(load_system("system_a")));
	rec("system_b", "%s", en(load_system("system_b")));
	if (!strcmp(what, "missing") || !strcmp(what, "foreign")) {
		rec("data", "OK");
		return;
	}
	r = blank();
	if (!r && strcmp(what, "empty")) {
		r = mount(SOURCE, "/data", "ubifs", 0, NULL) ? -errno : 0;
		if (!r)
			r = !strcmp(what, "hostile-folder") ? hostile_folder() :
			    !strcmp(what, "hostile-files") ? hostile_files() :
			    plain_files() | own_files();
		if (!r && !strcmp(what, "full"))
			r = fill_data();
		sync();
		r |= unmounted();
	}
	if (!r && !strcmp(what, "superblock"))
		r = leb_change(byname("userdata"), 0, 8192, 3);
	if (!r && !strcmp(what, "master"))
		r = leb_change(byname("userdata"), 1, 8192, 3) | leb_change(byname("userdata"), 2, 8192, 3);
	if (!r && !strcmp(what, "log"))
		r = damage_log();
	if (!r && !strcmp(what, "interrupted"))
		r = interrupted();
	rec("data", "%s", en(r));
}

int main(void)
{
	static const struct {
		const char *name;
		void (*run)(void);
	} own[] = {
		{ "udformat", scn_format }, { "udblank", scn_blank }, { "udrw", scn_rw },
		{ "udafter", scn_after }, { "udrefused", scn_refused }, { "udroopen", scn_roopen },
		{ "udempty", scn_empty_ro }, { "udwerr", scn_werr }, { "udfull", scn_full },
		{ "udfullafter", scn_fullafter }, { "udkill", scn_kill }, { "udcut", scn_powercut },
		{ "udprepare", scn_prepare }, { "udwipe", scn_wipe },
	};
	char scn[32];
	unsigned i;

	mount("proc", "/proc", "proc", 0, NULL);
	if (rawread("/proc/cmdline", cmd, 2048) < 0)
		return 92;
	getarg("og.scn", scn, sizeof(scn));
	for (i = 0; i < sizeof(own) / sizeof(own[0]) && strcmp(own[i].name, scn); i++)
		;
	if (i == sizeof(own) / sizeof(own[0]))
		return guard_main();
	mount("sysfs", "/sys", "sysfs", 0, NULL);
	mount("devtmpfs", "/dev", "devtmpfs", 0, NULL);
	mount("tmpfs", "/run", "tmpfs", 0, NULL);
	mkdir("/run/opendot", 0755);
	signal(SIGPIPE, SIG_IGN);
	kmsg = open("/dev/kmsg", O_WRONLY | O_CLOEXEC);
	if (kmsg < 0)
		return 91;
	crc_init();
	getarg("og.fixed", fixedcsv, sizeof(fixedcsv));
	emit("START");
	own[i].run();
	finish();
	return 0;
}
