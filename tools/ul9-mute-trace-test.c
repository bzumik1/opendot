#define _GNU_SOURCE
#ifndef UL9_FAKE_ALSA
#error build with -DUL9_FAKE_ALSA -DUL9_TEST
#endif
#ifndef UL9_TEST
#error build with -DUL9_FAKE_ALSA -DUL9_TEST
#endif

#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdio.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/wait.h>

static void test_exit(int code) __attribute__((noreturn));
static int t_open(const char *path, int flags);
static int t_fstat(int fd, struct stat *sb);
static int t_ioctl(int fd, unsigned long req, void *arg);
static ssize_t t_read(int fd, void *buf, size_t len);
static int t_close(int fd);
static ssize_t t_direct(char *buf, size_t size);
static void t_tick(unsigned long i);

#define UL9_EXIT test_exit
#define MT_IO_FAKE 1
#define MT_OPEN(path, flags) t_open(path, flags)
#define MT_FSTAT(fd, sb) t_fstat(fd, sb)
#define MT_IOCTL(fd, req, arg) t_ioctl(fd, req, arg)
#define MT_READ(fd, buf, len) t_read(fd, buf, len)
#define MT_CLOSE(fd) t_close(fd)
#define MT_DIRECT_READ(buf, size) t_direct(buf, size)
#define MT_TICK(i) t_tick(i)
#include "ul9-mute-trace.c"

#define NDEV 32
#define NFD 128
#define NTEV 400
#define NZ 400
#define BASE_US 1200002LL
#define MS_FRAMES 96L

struct tdev {
	int exists;
	int regular;
	int open_errno;
	int open_limit;
	int opens;
	unsigned char types[8];
	unsigned char keys[96];
	unsigned char sws[8];
	int fail_bits;
	int fail_sw;
	int fail_clock;
};

struct tfd {
	int dev;
	int open;
	int reads;
};

struct tev {
	int at;
	int type;
	int code;
	int value;
	long long us;
};

struct tzero {
	int ch;
	long sf;
	long ef;
};

struct tdr {
	int at;
	int value;
};

static struct {
	struct tzero z[NZ];
	int nz;
	int blip_ch;
	long blip_f;
	int init_sw;
	int read_mode;
	int read_fail_at;
	struct tdr dr[NZ];
	int ndr;
	int no_feed;
	int fail_at;
	struct fake_step fail_step;
} sc;

static struct {
	int lines;
	int bad;
	int err;
	int init;
	int calls;
	int counter_mode;
	int flip_after;
	int block_from;
	volatile int release;
} dbg;

static struct tdev dev[NDEV];
static struct tfd fdi[NFD];
static int nfd;
static int open_fds;
static int bad_open_flags;
static int bad_fd;
static int clk_value;
static int clk_dev;
static struct tev tev[NTEV];
static int ntev;
static int tev_pos;
static int cur_read;
static int short_done;

static int failures;
static int dump;
static int cases;
static char *out_buf;
static size_t out_len;
static char *err_buf;
static size_t err_len;
static FILE *watch_out;
static size_t out_len_at_close;
static sigset_t saved_mask;

static void setbit(unsigned char *bits, unsigned n)
{
	bits[n / 8] |= (unsigned char)(1u << (n % 8));
}

static int mem_zero(const void *p, size_t n)
{
	const unsigned char *b = p;
	size_t i;

	for (i = 0; i < n; i++)
		if (b[i])
			return 0;
	return 1;
}

static void test_exit(int code)
{
	int bad = 0;

	bad |= !mem_zero(scratch, sizeof scratch);
	bad |= !mem_zero(&st, sizeof st);
	bad |= !mem_zero(report, sizeof report);
	bad |= !mem_zero(dtext, sizeof dtext);
	if (watch_out) {
		fflush(watch_out);
		if (out_len)
			bad |= 2;
	}
	_exit(bad ? 90 + bad : code);
}

static void check(int ok, const char *name, const char *what)
{
	if (!ok) {
		failures++;
		fprintf(stderr, "FAIL %s: %s\n", name, what);
	}
}

static struct tfd *fd_get(int fd)
{
	int i = fd - 100;

	if (i < 0 || i >= nfd || !fdi[i].open) {
		bad_fd++;
		errno = EBADF;
		return NULL;
	}
	return &fdi[i];
}

static int t_open(const char *path, int flags)
{
	char again[40];
	int n = -1;

	if (sscanf(path, "/dev/input/event%d", &n) != 1 || n < 0 || n >= NDEV) {
		errno = ENOENT;
		return -1;
	}
	snprintf(again, sizeof again, "/dev/input/event%d", n);
	if (strcmp(again, path) != 0) {
		errno = ENOENT;
		return -1;
	}
	if ((flags & O_ACCMODE) != O_RDONLY || !(flags & O_NONBLOCK) || !(flags & O_CLOEXEC))
		bad_open_flags++;
	if (!dev[n].exists) {
		errno = ENOENT;
		return -1;
	}
	if (dev[n].open_errno) {
		errno = dev[n].open_errno;
		return -1;
	}
	if (dev[n].open_limit && dev[n].opens >= dev[n].open_limit) {
		errno = EMFILE;
		return -1;
	}
	if (nfd >= NFD) {
		errno = EMFILE;
		return -1;
	}
	dev[n].opens++;
	fdi[nfd].dev = n;
	fdi[nfd].open = 1;
	fdi[nfd].reads = 0;
	open_fds++;
	return 100 + nfd++;
}

static int t_close(int fd)
{
	struct tfd *f = fd_get(fd);

	if (!f)
		return -1;
	f->open = 0;
	open_fds--;
	return 0;
}

static int t_fstat(int fd, struct stat *sb)
{
	struct tfd *f = fd_get(fd);

	if (!f)
		return -1;
	memset(sb, 0, sizeof *sb);
	sb->st_mode = dev[f->dev].regular ? S_IFREG : S_IFCHR;
	return 0;
}

static int t_ioctl(int fd, unsigned long req, void *arg)
{
	struct tfd *f = fd_get(fd);
	struct tdev *d;
	unsigned size, nr;

	if (!f)
		return -1;
	d = &dev[f->dev];
	size = _IOC_SIZE(req);
	nr = _IOC_NR(req);
	if (req == EVIOCSCLOCKID) {
		if (d->fail_clock) {
			errno = EINVAL;
			return -1;
		}
		clk_value = *(int *)arg;
		clk_dev = f->dev;
		return 0;
	}
	if (req == EVIOCGSW(size) && nr == 0x1b) {
		unsigned char *p = arg;

		if (d->fail_sw) {
			errno = EIO;
			return -1;
		}
		memset(p, 0, size);
		if (sc.init_sw)
			setbit(p, SW_MUTE_DEVICE);
		return 0;
	}
	if (req == EVIOCGBIT(nr - 0x20, size) && nr >= 0x20 && nr < 0x40) {
		unsigned ev = nr - 0x20;
		const unsigned char *src;
		size_t have;

		if (d->fail_bits) {
			errno = EIO;
			return -1;
		}
		if (ev == 0) {
			src = d->types;
			have = sizeof d->types;
		} else if (ev == EV_KEY) {
			src = d->keys;
			have = sizeof d->keys;
		} else if (ev == EV_SW) {
			src = d->sws;
			have = sizeof d->sws;
		} else {
			errno = EINVAL;
			return -1;
		}
		memset(arg, 0, size);
		memcpy(arg, src, size < have ? size : have);
		return (int)size;
	}
	errno = ENOTTY;
	return -1;
}

static ssize_t t_read(int fd, void *buf, size_t len)
{
	struct tfd *f = fd_get(fd);
	struct input_event *e = buf;
	size_t max = len / sizeof *e, n = 0;

	if (!f)
		return -1;
	f->reads++;
	if (sc.read_mode && cur_read >= sc.read_fail_at) {
		if (sc.read_mode == 1 && !short_done) {
			short_done = 1;
			memset(buf, 0, 10);
			return 10;
		}
		if (sc.read_mode == 2) {
			errno = EIO;
			return -1;
		}
		if (sc.read_mode == 3)
			return 0;
	}
	while (tev_pos < ntev && tev[tev_pos].at <= cur_read && n < max) {
		memset(&e[n], 0, sizeof e[n]);
		e[n].time.tv_sec = (time_t)(tev[tev_pos].us / 1000000);
		e[n].time.tv_usec = (suseconds_t)(tev[tev_pos].us % 1000000);
		e[n].type = (unsigned short)tev[tev_pos].type;
		e[n].code = (unsigned short)tev[tev_pos].code;
		e[n].value = tev[tev_pos].value;
		n++;
		tev_pos++;
	}
	if (n == 0) {
		errno = EAGAIN;
		return -1;
	}
	return (ssize_t)(n * sizeof *e);
}

static int dscript_value(long i)
{
	int v = dbg.init, k;

	for (k = 0; k < sc.ndr; k++)
		if (sc.dr[k].at <= i)
			v = sc.dr[k].value;
	return v;
}

static ssize_t t_direct(char *buf, size_t size)
{
	int n, k, value;

	dbg.calls++;
	while (dbg.block_from && dbg.calls >= dbg.block_from && !dbg.release)
		usleep(1000);
	if (dbg.err) {
		errno = dbg.err;
		return -1;
	}
	value = dbg.counter_mode ? dbg.calls > dbg.flip_after : dscript_value(cur_read);
	n = snprintf(buf, size,
		     " gpio-100 (                    |gpiochip0           ) in  hi\n"
		     " gpio-401 (mute_state          |other               ) in  lo\n");
	for (k = 0; k < dbg.lines; k++)
		n += snprintf(buf + n, size - (size_t)n, " gpio-%d (%-20.20s|%-20.20s) %s %s %s\n", 500 + k, "",
			      "mute_state", dbg.bad ? "out" : "in ", value ? "hi" : "lo", "ACTIVE LOW");
	return n;
}

static void t_tick(unsigned long i)
{
	int64_t t;

	cur_read = (int)i;
	if (sc.fail_at && (int)i + 1 == sc.fail_at)
		fake.step[FAKE_STEPS - 1] = sc.fail_step;
	if (st.d.available && !sc.no_feed) {
		t = fake.now_ns;
		direct_feed(&st.d, t, t + 200000, dscript_value((long)i), 1);
	}
}

static int32_t sval(int ch, int64_t g)
{
	int32_t v = 0x5BCD1500 + ch * 16 + (int32_t)(g & 15) + 1;

	return (ch & 1) ? -v : v;
}

static void tfill(int32_t *buf, unsigned long frames, int call)
{
	int64_t base = (int64_t)call * (int64_t)frames, g, lo, hi;
	unsigned long f;
	int ch, k;

	for (f = 0; f < frames; f++)
		for (ch = 0; ch < 6; ch++)
			buf[f * 6 + (unsigned)ch] = sval(ch, base + (int64_t)f);
	for (k = 0; k < sc.nz; k++) {
		lo = sc.z[k].sf > base ? sc.z[k].sf : base;
		hi = sc.z[k].ef < base + (int64_t)frames ? sc.z[k].ef : base + (int64_t)frames;
		for (g = lo; g < hi; g++)
			buf[(unsigned long)(g - base) * 6 + (unsigned)sc.z[k].ch] = 0;
	}
	if (sc.blip_f && sc.blip_f >= base && sc.blip_f < base + (int64_t)frames)
		buf[(unsigned long)(sc.blip_f - base) * 6 + (unsigned)sc.blip_ch] = 1;
}

static long zf(long ms)
{
	return (long)DISCARD_FRAMES + MS_FRAMES * ms;
}

static void zero(int ch, long sf, long ef)
{
	if (sc.nz < NZ) {
		sc.z[sc.nz].ch = ch;
		sc.z[sc.nz].sf = sf;
		sc.z[sc.nz].ef = ef;
		sc.nz++;
	}
}

static void add_ev(int at, int type, int code, int value, long long us)
{
	if (ntev + 2 > NTEV)
		return;
	tev[ntev++] = (struct tev){ at, type, code, value, us };
	tev[ntev++] = (struct tev){ at, EV_SYN, SYN_REPORT, 0, us };
}

static void evt(int type, int code, int value, long long rel_us)
{
	add_ev(20 + (int)(rel_us / 10000), type, code, value, BASE_US + rel_us);
}

static void fail_step(int k, int wait, long read, int state)
{
	struct fake_step *s = &sc.fail_step;

	s->wait = wait;
	s->read = read;
	s->state = state;
	if (k < FAKE_STEPS - 1)
		fake.step[k] = *s;
	else
		sc.fail_at = k;
}

static void dchange(long read, int value)
{
	if (sc.ndr < NZ) {
		sc.dr[sc.ndr].at = (int)read;
		sc.dr[sc.ndr].value = value;
		sc.ndr++;
	}
}

static void scn_reset(void)
{
	memset(&sc, 0, sizeof sc);
	memset(dev, 0, sizeof dev);
	memset(fdi, 0, sizeof fdi);
	memset(tev, 0, sizeof tev);
	nfd = 0;
	open_fds = 0;
	bad_open_flags = 0;
	bad_fd = 0;
	clk_value = -1;
	clk_dev = -1;
	ntev = 0;
	tev_pos = 0;
	cur_read = -1;
	short_done = 0;
	dbg.lines = 1;
	dbg.bad = 0;
	dbg.err = 0;
	dbg.init = 1;
	dbg.calls = 0;
	dbg.counter_mode = 0;
	dbg.flip_after = 0;
	dbg.block_from = 0;
	dbg.release = 0;
	mt_fake_reset(960);
	fake.fill = tfill;
	dev[0].exists = 1;
	setbit(dev[0].types, EV_KEY);
	setbit(dev[0].keys, KEY_POWER);
	dev[3].exists = 1;
	setbit(dev[3].types, EV_KEY);
	setbit(dev[3].types, EV_SW);
	setbit(dev[3].keys, KEY_MUTE);
	setbit(dev[3].keys, KEY_VOLUMEUP);
	setbit(dev[3].sws, SW_MUTE_DEVICE);
	dev[5].exists = 1;
	dev[5].regular = 1;
	setbit(dev[5].types, EV_KEY);
	setbit(dev[5].types, EV_SW);
	setbit(dev[5].keys, KEY_MUTE);
	setbit(dev[5].sws, SW_MUTE_DEVICE);
	dev[7].exists = 1;
	setbit(dev[7].types, EV_KEY);
	setbit(dev[7].types, EV_SW);
	setbit(dev[7].keys, KEY_MUTE);
	setbit(dev[7].sws, SW_LID);
	dev[9].exists = 1;
	setbit(dev[9].types, EV_SW);
	setbit(dev[9].sws, SW_MUTE_DEVICE);
}

static void on_close_hook(void)
{
	fflush(watch_out);
	out_len_at_close = out_len;
}

static int seq_pos(enum fake_fn fn)
{
	int i;

	for (i = 0; i < fake.seq_len; i++)
		if (fake.seq[i] == (int)fn)
			return i;
	return -1;
}

static void check_order(const char *name)
{
	int open = seq_pos(F_PCM_OPEN);
	int info = seq_pos(F_OPEN_INFO);
	int hw = seq_pos(F_HW_ANY);
	int prep = seq_pos(F_PREPARE);
	int ctl_info = seq_pos(F_PCM_INFO);
	int ctl_close = seq_pos(F_CTL_CLOSE);

	if (open >= 0)
		check(ctl_info >= 0 && ctl_info < ctl_close && ctl_close < open, name,
		      "control not read and closed before the pcm is opened");
	if (info >= 0)
		check(open >= 0 && open < info, name, "pcm info read before the pcm was opened");
	if (hw >= 0)
		check(info >= 0 && info < hw, name, "pcm configured before its identity was read");
	if (prep >= 0)
		check(info >= 0 && info < prep, name, "pcm prepared before its identity was read");
}

static const char *const prefixes[] = { "ul9-mute-trace 1", "geometry ", "sources ", "anchor ", "initial ",
					"direct ", "key ", "switch ", "zero ", "channel ", "interval ",
					"press ", "complete " };

static int whitelisted(const char *line, size_t n)
{
	size_t i, l;

	for (i = 0; i < sizeof prefixes / sizeof prefixes[0]; i++) {
		l = strlen(prefixes[i]);
		if (n >= l && memcmp(line, prefixes[i], l) == 0)
			return 1;
	}
	return 0;
}

static void check_no_samples(const char *name)
{
	char s[32];
	int ch, k;
	const char *p = out_buf, *nl;

	if (!out_buf || !out_len)
		return;
	while (p < out_buf + out_len) {
		nl = memchr(p, '\n', (size_t)(out_buf + out_len - p));
		if (!nl) {
			check(0, name, "output line without newline");
			break;
		}
		check(whitelisted(p, (size_t)(nl - p)), name, "output line outside the whitelist");
		p = nl + 1;
	}
	for (ch = 0; ch < 6; ch++)
		for (k = 0; k < 16; k++) {
			int32_t v = sval(ch, k);

			snprintf(s, sizeof s, "%d", v < 0 ? -v : v);
			check(strstr(out_buf, s) == NULL, name, "sample value in the output");
			snprintf(s, sizeof s, "%x", (unsigned)v);
			check(strstr(out_buf, s) == NULL, name, "sample value in the output (hex)");
			snprintf(s, sizeof s, "%X", (unsigned)v);
			check(strstr(out_buf, s) == NULL, name, "sample value in the output (HEX)");
		}
}

static int run(const char *name, int argc, char **argv, int want_rc)
{
	FILE *out, *err;
	int rc;

	cases++;
	free(out_buf);
	free(err_buf);
	out_buf = err_buf = NULL;
	out_len = err_len = 0;
	out = open_memstream(&out_buf, &out_len);
	err = open_memstream(&err_buf, &err_len);
	watch_out = out;
	out_len_at_close = (size_t)-1;
	fake.on_close = on_close_hook;
	setenv("ALSA_CONFIG_PATH", "/nonexistent", 1);
	setenv("ALSA_CONFIG_DIR", "/nonexistent", 1);
	setenv("HOME", "/root", 1);
	setenv("LD_LIBRARY_PATH", "/nonexistent", 1);
	rc = ul9_main(argc, argv, out, err);
	fclose(out);
	fclose(err);
	watch_out = NULL;
	sigprocmask(SIG_SETMASK, &saved_mask, NULL);
	check(rc == want_rc, name, "exit code");
	check(mem_zero(scratch, sizeof scratch), name, "scratch not cleared");
	check(mem_zero(&st, sizeof st), name, "state not cleared");
	check(mem_zero(report, sizeof report), name, "report buffer not cleared");
	check(mem_zero(dtext, sizeof dtext), name, "debugfs text buffer not cleared");
	check(fake.live_handles == 0, name, "handle left open");
	check(fake.live_objects == 0, name, "ALSA object leaked");
	check(!fake.bad_clock_id && !mt_fake.bad_clock_id, name, "clock other than monotonic");
	check(fake.calls_after_close == 0, name, "ALSA call after close");
	check(fake.dirty_reads == 0, name, "buffer not scrubbed before a read");
	check(fake.bad_frames == 0, name, "read size is not one period");
	check(fake.ctl_opens <= 1 && fake.pcm_opens <= 1, name, "device opened more than once");
	check(fake.pcm_start_calls <= 1 && fake.prepare_calls <= 1, name, "stream prepared or started twice");
	check(alarm(0) == 0, name, "alarm left armed");
	check(open_fds == 0, name, "input descriptor left open");
	check(bad_open_flags == 0, name, "input device not opened read-only, non-blocking and close-on-exec");
	check(bad_fd == 0, name, "bad descriptor used");
	check(clk_dev < 0 || clk_value == CLOCK_MONOTONIC, name, "input clock is not CLOCK_MONOTONIC");
	if (rc != 0)
		check(out_len == 0, name, "stdout not empty on refusal");
	if (fake.read_calls)
		check(fake.last_buf == (void *)scratch, name, "read target is not the scratch buffer");
	if (fake.pcm_opens) {
		check(strcmp(fake.pcm_name_opened, "hw:0,9") == 0, name, "wrong pcm name");
		check(fake.pcm_card == 0 && fake.pcm_device == 9, name, "wrong card or device");
		check(fake.pcm_subdevice == -1, name, "subdevice is not -1");
		check(fake.pcm_stream == SND_PCM_STREAM_CAPTURE, name, "not capture");
		check(fake.pcm_mode == SND_PCM_NONBLOCK, name, "not nonblocking");
		check(fake.pcm_mmap_emulation == 0 && fake.pcm_sync_ptr == 0, name, "mmap emulation or sync ptr ioctl requested");
		check(fake.alarm_left >= 1 && fake.alarm_left <= ALARM_SECONDS, name, "alarm not armed during capture");
	}
	if (fake.ctl_opens) {
		check(strcmp(fake.ctl_name, "hw:0") == 0, name, "wrong control name");
		check(fake.ctl_card == 0 && fake.ctl_mode == SND_CTL_READONLY, name, "control is not card 0 read-only");
		check_order(name);
		check(fake.core_cur_zero && fake.core_max_zero, name, "core limit not zero");
		check(fake.dumpable == 0, name, "process still dumpable");
		check(!fake.env_leak, name, "ALSA environment not cleared");
		check(fake.env_entries == 1 && fake.env_home_ok, name, "environment is not exactly HOME=/nonexistent");
	}
	if (rc == 0) {
		check(out_len_at_close == 0, name, "output before close");
		check(out_len > 0, name, "no output");
		check(out_buf && strncmp(out_buf, "ul9-mute-trace 1\n", 17) == 0, name, "first line");
		check(err_buf && strstr(err_buf, "capture running, press Mute now\n") != NULL, name, "no start message");
		check(err_buf && strstr(err_buf, "capture finished\n") != NULL, name, "no finish message");
		check(err_buf && strstr(err_buf, "capture running") < strstr(err_buf, "capture finished"), name,
		      "message order");
		check_no_samples(name);
	}
	return rc;
}

static int run0(const char *name, int want_rc)
{
	char *argv[] = { "ul9-mute-trace", NULL };

	return run(name, 1, argv, want_rc);
}

static void want(const char *name, const char *text)
{
	if (!out_buf || !strstr(out_buf, text)) {
		failures++;
		fprintf(stderr, "FAIL %s: missing in output: %s\n", name, text);
		if (dump && out_buf)
			fprintf(stderr, "%s", out_buf);
	}
}

static void unwant(const char *name, const char *text)
{
	if (out_buf && strstr(out_buf, text)) {
		failures++;
		fprintf(stderr, "FAIL %s: unexpected in output: %s\n", name, text);
	}
}

static void before(const char *name, const char *a, const char *b)
{
	const char *pa = out_buf ? strstr(out_buf, a) : NULL, *pb = out_buf ? strstr(out_buf, b) : NULL;

	if (!pa || !pb || pa >= pb) {
		failures++;
		fprintf(stderr, "FAIL %s: order: %s before %s\n", name, a, b);
	}
}

static void err_has(const char *name, const char *text)
{
	if (!err_buf || !strstr(err_buf, text)) {
		failures++;
		fprintf(stderr, "FAIL %s: stderr lacks: %s\n", name, text);
	}
}

static void refused(const char *name, const char *text)
{
	run0(name, 1);
	err_has(name, text);
	check(out_len == 0, name, "stdout");
}

static int count_of(const char *needle)
{
	int n = 0;
	const char *p = out_buf;

	while (p && (p = strstr(p, needle)) != NULL) {
		n++;
		p += strlen(needle);
	}
	return n;
}

static void build_clean(int m, long ch3_start_extra, long ch3_end_extra)
{
	int c;

	sc.init_sw = !m;
	evt(EV_KEY, KEY_MUTE, 1, 1000000);
	evt(EV_KEY, KEY_MUTE, 2, 1050000);
	evt(EV_KEY, KEY_MUTE, 0, 1100000);
	evt(EV_SW, SW_MUTE_DEVICE, m, 1120000);
	evt(EV_KEY, KEY_VOLUMEUP, 1, 2000000);
	evt(EV_SW, SW_LID, 1, 2010000);
	evt(EV_KEY, KEY_VOLUMEUP, 0, 2100000);
	evt(EV_KEY, KEY_MUTE, 1, 4000000);
	evt(EV_KEY, KEY_MUTE, 0, 4100000);
	evt(EV_SW, SW_MUTE_DEVICE, !m, 4120000);
	for (c = 0; c < 3; c++)
		zero(c, zf(1010), zf(4130));
	zero(3, zf(1010) + ch3_start_extra, zf(4130) + ch3_end_extra);
	dchange(121, 0);
	dchange(421, 1);
}

static void test_clean(int m)
{
	char name[48], buf[512];

	snprintf(name, sizeof name, "clean presses, mute switch value %d", m);
	scn_reset();
	build_clean(m, 48, 24);
	run0(name, 0);
	want(name, "\ngeometry card=mt-snd-card device=hw:0,9 format=S32_LE access=interleaved channels=6 rate=96000 "
		   "period_frames=960 periods=4 buffer_frames=3840 discard_ms=200 measure_ms=45000 "
		   "measure_frames=4320000 cut_min_frames=480 unit=ms_from_capture_start\n");
	want(name, "\nsources input=/dev/input/event3 direct=available label=mute_state\n");
	want(name, "\nanchor method=read_return_minus_avail uncertainty_ms=0.000 spread_ms=0.000 reads=4500\n");
	snprintf(buf, sizeof buf, "\ninitial switch value=%d t=-200.002\n", !m);
	want(name, buf);
	want(name, "\ninitial direct value=1 t_from=-200.002 t_to=-200.002\n");
	want(name, "\ndirect reads=4521 failed=0 stalled=no active_low=yes max_sample_gap_ms=10.202 max_read_ms=0.200\n");
	want(name, "\nkey value=1 t=1000.000\n");
	want(name, "\nkey value=0 t=1100.000\n");
	snprintf(buf, sizeof buf, "\nswitch value=%d t=1120.000\n", m);
	want(name, buf);
	snprintf(buf, sizeof buf, "\nswitch value=%d t=4120.000\n", !m);
	want(name, buf);
	want(name, "\ndirect value=0 t_from=1010.000 t_to=1020.200\n");
	want(name, "\ndirect value=1 t_from=4010.000 t_to=4020.200\n");
	want(name, "\nzero ch=0 start=1010.000 end=4130.000 frames=299520\n");
	want(name, "\nzero ch=2 start=1010.000 end=4130.000 frames=299520\n");
	want(name, "\nzero ch=3 start=1010.500 end=4130.250 frames=299496\n");
	want(name, "\nchannel ch=4 always_zero=no\n");
	want(name, "\nchannel ch=5 always_zero=no\n");
	snprintf(buf, sizeof buf, "\ninterval n=1 switch=%d from=0.000 to=1120.000 ch0_cut_throughout=no "
				  "ch0_uncovered_ms=1010.000", !m);
	want(name, buf);
	snprintf(buf, sizeof buf, "\ninterval n=2 switch=%d from=1120.000 to=4120.000 ch0_cut_throughout=yes "
				  "ch0_uncovered_ms=0.000 ch1_cut_throughout=yes ch1_uncovered_ms=0.000 "
				  "ch2_cut_throughout=yes ch2_uncovered_ms=0.000 ch3_cut_throughout=yes "
				  "ch3_uncovered_ms=0.000 ch0to2_cut_throughout=yes ch3_cut_throughout=yes\n", m);
	want(name, buf);
	snprintf(buf, sizeof buf, "\ninterval n=3 switch=%d from=4120.000 to=45000.000 ch0_cut_throughout=no "
				  "ch0_uncovered_ms=40870.000", !m);
	want(name, buf);
	snprintf(buf, sizeof buf, "\npress n=1 key_down=1000.000 switch=%d switch_delay_ms=120.000 direct=0 "
				  "direct_from_delay_ms=10.000 direct_to_delay_ms=20.200\n", m);
	want(name, buf);
	want(name, "\npress n=1 ch=0 cut_start_delay_ms=10.000 cut_to_switch_ms=110.000 resume_delay_ms=none "
		   "resume_after_switch_ms=none\n");
	want(name, "\npress n=1 ch=3 cut_start_delay_ms=10.500 cut_to_switch_ms=109.500 resume_delay_ms=none "
		   "resume_after_switch_ms=none\n");
	want(name, "\npress n=1 ch3_vs_ch0to2 start_max_diff_ms=0.500 start_within_1ms=yes resume_max_diff_ms=none "
		   "resume_within_1ms=na\n");
	snprintf(buf, sizeof buf, "\npress n=2 key_down=4000.000 switch=%d switch_delay_ms=120.000 direct=1 "
				  "direct_from_delay_ms=10.000 direct_to_delay_ms=20.200\n", !m);
	want(name, buf);
	want(name, "\npress n=2 ch=0 cut_start_delay_ms=none cut_to_switch_ms=none resume_delay_ms=130.000 "
		   "resume_after_switch_ms=10.000\n");
	want(name, "\npress n=2 ch=3 cut_start_delay_ms=none cut_to_switch_ms=none resume_delay_ms=130.250 "
		   "resume_after_switch_ms=10.250\n");
	want(name, "\npress n=2 ch3_vs_ch0to2 start_max_diff_ms=none start_within_1ms=na resume_max_diff_ms=0.250 "
		   "resume_within_1ms=yes\n");
	want(name, "\ncomplete presses=2 key_events=4 switch_events=2 direct_transitions=2\n");
	before(name, "\nkey value=1 t=1000.000\n", "\nzero ch=0 start=1010.000");
	before(name, "\ndirect value=0 t_from=1010.000", "\nzero ch=3 start=1010.500");
	before(name, "\nzero ch=3 start=1010.500", "\nkey value=0 t=1100.000\n");
	before(name, "\nkey value=0 t=1100.000\n", "\nkey value=1 t=4000.000\n");
	before(name, "\nzero ch=0 start=1010.000", "\ninterval n=1 ");
	unwant(name, "key value=2");
	check(count_of("\nkey value=") == 4, name, "key line count");
	check(count_of("\nswitch value=") == 2, name, "switch line count");
	check(count_of("\nzero ch=") == 4, name, "zero line count");
}

static void test_no_press(void)
{
	const char *name = "no press";

	scn_reset();
	run0(name, 0);
	want(name, "\nsources input=/dev/input/event3 direct=available label=mute_state\n");
	want(name, "\ninitial switch value=0 t=-200.002\n");
	want(name, "\ninterval n=1 switch=0 from=0.000 to=45000.000 ch0_cut_throughout=no ch0_uncovered_ms=45000.000");
	want(name, "\ncomplete presses=0 key_events=0 switch_events=0 direct_transitions=0\n");
	unwant(name, "\nzero ");
	unwant(name, "\npress ");
	unwant(name, "\nkey ");
	check(fake.read_calls == 4520, name, "read count");
	check(fake.wait_calls == 4520, name, "wait count");
}

static void test_ch3_cases(void)
{
	const char *name = "ch3 starts late";

	scn_reset();
	build_clean(1, 120, 0);
	run0(name, 0);
	want(name, "\npress n=1 ch3_vs_ch0to2 start_max_diff_ms=1.250 start_within_1ms=no ");

	name = "ch3 starts exactly 1 ms late";
	scn_reset();
	build_clean(1, 96, 0);
	run0(name, 0);
	want(name, "\npress n=1 ch3_vs_ch0to2 start_max_diff_ms=1.000 start_within_1ms=yes ");

	name = "ch3 starts 97 frames late";
	scn_reset();
	build_clean(1, 97, 0);
	run0(name, 0);
	want(name, "start_within_1ms=no ");

	name = "ch3 starts early";
	scn_reset();
	build_clean(1, -48, 0);
	run0(name, 0);
	want(name, "\npress n=1 ch3_vs_ch0to2 start_max_diff_ms=0.500 start_within_1ms=yes ");

	name = "ch3 not cut";
	scn_reset();
	build_clean(1, 0, 0);
	sc.nz = 3;
	run0(name, 0);
	want(name, "ch3_uncovered_ms=3000.000 ch0to2_cut_throughout=yes ch3_cut_throughout=no\n");
	want(name, "\npress n=1 ch=3 cut_start_delay_ms=none cut_to_switch_ms=none resume_delay_ms=none "
		   "resume_after_switch_ms=none\n");
	want(name, "\npress n=1 ch3_vs_ch0to2 start_max_diff_ms=none start_within_1ms=na resume_max_diff_ms=none "
		   "resume_within_1ms=na\n");
	unwant(name, "\nzero ch=3 ");

	name = "one channel not cut";
	scn_reset();
	build_clean(0, 0, 0);
	sc.nz = 0;
	zero(0, zf(1010), zf(4130));
	zero(2, zf(1010), zf(4130));
	zero(3, zf(1010), zf(4130));
	run0(name, 0);
	want(name, "ch1_cut_throughout=no ch1_uncovered_ms=3000.000 ch2_cut_throughout=yes");
	want(name, "ch0to2_cut_throughout=no ch3_cut_throughout=yes\n");
	want(name, "\npress n=1 ch=1 cut_start_delay_ms=none cut_to_switch_ms=none resume_delay_ms=none "
		   "resume_after_switch_ms=none\n");

	name = "single nonzero sample splits a cut";
	scn_reset();
	build_clean(0, 0, 0);
	sc.blip_ch = 1;
	sc.blip_f = zf(2000);
	run0(name, 0);
	want(name, "ch1_cut_throughout=no ch1_uncovered_ms=0.010 ");
	want(name, "ch0to2_cut_throughout=no ch3_cut_throughout=yes\n");
	check(count_of("\nzero ch=1 ") == 2, name, "ch1 should be two runs");
}

static void test_lone_press(void)
{
	const char *name = "press without a switch event";

	scn_reset();
	evt(EV_KEY, KEY_MUTE, 1, 1000000);
	evt(EV_KEY, KEY_MUTE, 0, 1100000);
	evt(EV_KEY, KEY_MUTE, 1, 4000000);
	evt(EV_KEY, KEY_MUTE, 0, 4100000);
	evt(EV_SW, SW_MUTE_DEVICE, 1, 4120000);
	zero(0, zf(4010), zf(6000));
	run0(name, 0);
	want(name, "\npress n=1 key_down=1000.000 switch=none switch_delay_ms=none ");
	want(name, "\npress n=2 key_down=4000.000 switch=1 switch_delay_ms=120.000 ");
	want(name, "\npress n=2 ch=0 cut_start_delay_ms=10.000 cut_to_switch_ms=110.000 resume_delay_ms=2000.000 "
		   "resume_after_switch_ms=1880.000\n");
	want(name, "\npress n=1 ch=0 cut_start_delay_ms=none cut_to_switch_ms=none resume_delay_ms=none "
		   "resume_after_switch_ms=none\n");
}

static void test_runs(void)
{
	const char *name = "run crossing periods and starting mid-period";

	scn_reset();
	zero(0, (long)DISCARD_FRAMES + 660, (long)DISCARD_FRAMES + 1260);
	zero(1, (long)DISCARD_FRAMES + 700, (long)DISCARD_FRAMES + 700 + 480);
	zero(2, (long)DISCARD_FRAMES + 700, (long)DISCARD_FRAMES + 700 + 479);
	zero(3, (long)DISCARD_FRAMES + 100, (long)DISCARD_FRAMES + 100 + 5000);
	run0(name, 0);
	want(name, "\nzero ch=0 start=6.875 end=13.125 frames=600\n");
	want(name, "\nzero ch=1 start=7.292 end=12.292 frames=480\n");
	want(name, "\nzero ch=3 start=1.042 end=53.125 frames=5000\n");
	unwant(name, "\nzero ch=2 ");
	before(name, "\nzero ch=3 start=1.042", "\nzero ch=0 start=6.875");
	before(name, "\nzero ch=0 start=6.875", "\nzero ch=1 start=7.292");

	name = "run spanning the discard window";
	scn_reset();
	zero(0, 0, zf(100));
	zero(1, 0, 5000);
	zero(2, 1000, zf(100));
	run0(name, 0);
	want(name, "\nzero ch=0 start=-200.000 end=100.000 frames=28800 open_start=1\n");
	want(name, "\nzero ch=2 start=-189.583 end=100.000 frames=27800\n");
	unwant(name, "\nzero ch=1 ");

	name = "run until the end of the capture";
	scn_reset();
	zero(1, zf(40000), (long)TOTAL_FRAMES + 100);
	run0(name, 0);
	want(name, "\nzero ch=1 start=40000.000 end=45000.000 frames=480000 open_end=1\n");

	name = "short run ignored in both channel classes";
	scn_reset();
	zero(0, zf(500), zf(500) + 479);
	zero(3, zf(500), zf(500) + 479);
	zero(4, zf(500), zf(500) + 5000);
	run0(name, 0);
	unwant(name, "\nzero ");
	want(name, "\nchannel ch=4 always_zero=no\n");

	name = "ch4 and ch5 always zero";
	scn_reset();
	zero(4, 0, (long)TOTAL_FRAMES);
	zero(5, 0, (long)TOTAL_FRAMES);
	run0(name, 0);
	want(name, "\nchannel ch=4 always_zero=yes\n");
	want(name, "\nchannel ch=5 always_zero=yes\n");
	unwant(name, "\nzero ch=4");

	name = "ch5 nonzero only during the discard window";
	scn_reset();
	zero(5, zf(0), (long)TOTAL_FRAMES);
	zero(4, zf(0) - 1, (long)TOTAL_FRAMES);
	run0(name, 0);
	want(name, "\nchannel ch=4 always_zero=yes\n");
	want(name, "\nchannel ch=5 always_zero=yes\n");

	name = "ch4 nonzero once after the discard window";
	scn_reset();
	zero(4, 0, zf(900));
	zero(4, zf(900) + 1, (long)TOTAL_FRAMES);
	run0(name, 0);
	want(name, "\nchannel ch=4 always_zero=no\n");
}

static long alt_avail(int call)
{
	return (call & 1) ? 96 : 0;
}

static void test_anchor(void)
{
	const char *name = "anchor with available frames";
	double unc = 0, spread = 0;
	const char *p;

	scn_reset();
	mt_fake.avail = 100;
	evt(EV_KEY, KEY_MUTE, 1, 1000000);
	run0(name, 0);
	want(name, "\nanchor method=read_return_minus_avail uncertainty_ms=0.000 spread_ms=0.000 reads=4500\n");
	want(name, "\nkey value=1 t=1001.042\n");
	want(name, "\ninitial switch value=0 t=-198.960\n");

	name = "anchor spread between reads";
	scn_reset();
	mt_fake.avail_fn = alt_avail;
	run0(name, 0);
	want(name, "\nanchor method=read_return_minus_avail uncertainty_ms=0.500 spread_ms=1.000 reads=4500\n");

	name = "anchor with a moving clock";
	scn_reset();
	mt_fake.tick_ns = 4000;
	run0(name, 0);
	p = out_buf ? strstr(out_buf, "\nanchor ") : NULL;
	check(p && sscanf(p, "\nanchor method=read_return_minus_avail uncertainty_ms=%lf spread_ms=%lf", &unc, &spread) == 2,
	      name, "anchor line");
	check(spread > 1.0, name, "spread covers the drift");
	check(unc >= spread / 2 + 0.0015, name, "uncertainty lacks the read half-width");
	check(strstr(out_buf, "\nanchor method=read_return_minus_avail uncertainty_ms=0.000 ") == NULL, name,
	      "uncertainty is zero");
}

static void test_direct(void)
{
	const char *name = "debugfs not mounted";

	scn_reset();
	dbg.err = ENOENT;
	build_clean(1, 0, 0);
	run0(name, 0);
	want(name, "\nsources input=/dev/input/event3 direct=unavailable reason=not_mounted\n");
	unwant(name, "\ndirect ");
	unwant(name, "\ninitial direct");
	unwant(name, "direct_from_delay_ms");
	want(name, "\npress n=1 key_down=1000.000 switch=1 switch_delay_ms=120.000\n");
	want(name, "\ncomplete presses=2 key_events=4 switch_events=2 direct_transitions=0\n");
	want(name, "\nzero ch=0 start=1010.000 end=4130.000 frames=299520\n");

	name = "debugfs not permitted";
	scn_reset();
	dbg.err = EACCES;
	run0(name, 0);
	want(name, "direct=unavailable reason=not_permitted\n");

	name = "debugfs permission denied by capability";
	scn_reset();
	dbg.err = EPERM;
	run0(name, 0);
	want(name, "direct=unavailable reason=not_permitted\n");

	name = "debugfs read fails";
	scn_reset();
	dbg.err = EIO;
	run0(name, 0);
	want(name, "direct=unavailable reason=read_failed\n");

	name = "debugfs without the line";
	scn_reset();
	dbg.lines = 0;
	run0(name, 0);
	want(name, "direct=unavailable reason=no_line\n");

	name = "debugfs with two lines";
	scn_reset();
	dbg.lines = 2;
	run0(name, 0);
	want(name, "direct=unavailable reason=ambiguous_line\n");

	name = "debugfs line is not an input";
	scn_reset();
	dbg.bad = 1;
	run0(name, 0);
	want(name, "direct=unavailable reason=unreadable_line\n");

	name = "clock fails at the start of the debugfs read";
	scn_reset();
	mt_fake.clock_fail_at = 1;
	run0(name, 0);
	want(name, "direct=unavailable reason=clock\n");

	name = "clock fails at the end of the debugfs read";
	scn_reset();
	mt_fake.clock_fail_at = 2;
	run0(name, 0);
	want(name, "direct=unavailable reason=clock\n");

	name = "direct transitions at the limit";
	scn_reset();
	{
		int k;

		for (k = 0; k < MAX_TRANS; k++)
			dchange(30 + k, k & 1);
	}
	run0(name, 0);
	want(name, "direct_transitions=64\n");

	name = "direct transitions over the limit";
	scn_reset();
	{
		int k;

		for (k = 0; k <= MAX_TRANS; k++)
			dchange(30 + k, k & 1);
	}
	refused(name, "refused: too many direct transitions (64)");
}

static void test_parse(void)
{
	static const struct {
		const char *text;
		int rc;
		int value;
		int low;
	} t[] = {
		{ " gpio-500 (                    |mute_state          ) in  hi\n", DR_OK, 1, 0 },
		{ " gpio-500 (                    |mute_state          ) in  lo ACTIVE LOW\n", DR_OK, 0, 1 },
		{ " gpio-500 (x|mute_state) in hi", DR_OK, 1, 0 },
		{ " gpio-1 (a|b) in hi\n gpio-2 (c|d) in lo\n", DR_NONE, 0, 0 },
		{ " gpio-1 (mute_state|b) in hi\n", DR_NONE, 0, 0 },
		{ " gpio-1 (a|mute_state2) in hi\n", DR_NONE, 0, 0 },
		{ " gpio-1 (a|xmute_state) in hi\n", DR_NONE, 0, 0 },
		{ " gpio-1 (a|mute_stat) in hi\n", DR_NONE, 0, 0 },
		{ "", DR_NONE, 0, 0 },
		{ " gpio-1 (a|mute_state) in hi\n gpio-2 (a|mute_state) in lo\n", DR_MANY, 0, 0 },
		{ " gpio-1 (a|mute_state) out hi\n", DR_BAD, 0, 0 },
		{ " gpio-1 (a|mute_state) in ?\n", DR_BAD, 0, 0 },
		{ " gpio-1 (a|mute_state) in\n", DR_BAD, 0, 0 },
		{ " gpio-1 (a|mute_state in hi\n", DR_NONE, 0, 0 },
	};
	size_t i;

	for (i = 0; i < sizeof t / sizeof t[0]; i++) {
		int value = -1, low = -1, rc;
		char name[48];

		cases++;
		snprintf(name, sizeof name, "parse case %zu", i);
		rc = direct_parse(t[i].text, strlen(t[i].text), &value, &low);
		check(rc == t[i].rc, name, "result");
		if (rc == DR_OK) {
			check(value == t[i].value, name, "value");
			check(low == t[i].low, name, "active low");
		}
	}
}

static void test_thread(void)
{
	const char *name = "direct thread";
	struct timespec ts = { 0, 250000000L };
	int k;

	cases++;
	scn_reset();
	wipe();
	mt_fake.tick_ns = 1000000;
	dbg.counter_mode = 1;
	dbg.flip_after = 3;
	dstop = 0;
	dlive = 0;
	direct_probe();
	check(st.d.available, name, "probe");
	direct_start();
	check(dlive, name, "thread started");
	nanosleep(&ts, NULL);
	direct_stop();
	check(!dlive, name, "thread not joined");
	check(!st.d.stalled, name, "stalled");
	check(st.d.reads >= 5, name, "too few reads");
	check(st.d.failed == 0, name, "failed reads");
	check(st.d.ntr == 1 && st.d.tr[0].value == 1, name, "one transition to 1");
	check(st.d.tr[0].to >= st.d.tr[0].from, name, "bracket");
	check(!st.d.overflow, name, "overflow");
	wipe();

	name = "direct thread that blocks";
	cases++;
	scn_reset();
	wipe();
	dbg.counter_mode = 1;
	dbg.flip_after = 100;
	dbg.block_from = 2;
	dstop = 0;
	dlive = 0;
	direct_probe();
	check(st.d.available, name, "probe");
	direct_start();
	check(dlive, name, "thread started");
	for (k = 0; k < 500 && dbg.calls < 2; k++)
		usleep(1000);
	check(dbg.calls == 2, name, "thread did not reach the read");
	direct_stop();
	check(st.d.stalled, name, "stall not noticed");
	check(!dlive, name, "still marked live");
	dbg.release = 1;
	pthread_join(dthread, NULL);
	wipe();
}

static void test_inputs(void)
{
	const char *name = "two matching input devices";

	scn_reset();
	dev[11].exists = 1;
	memcpy(&dev[11], &dev[3], sizeof dev[11]);
	refused(name, "refused: more than one mute input device (2)");

	name = "no matching input device";
	scn_reset();
	memset(&dev[3], 0, sizeof dev[3]);
	refused(name, "refused: no mute input device (0)");
	check(fake.pcm_opens == 0 && fake.read_calls == 0, name, "capture started without an input");

	name = "key and switch on different devices";
	scn_reset();
	memset(&dev[3], 0, sizeof dev[3]);
	dev[3].exists = 1;
	setbit(dev[3].types, EV_KEY);
	setbit(dev[3].keys, KEY_MUTE);
	dev[4].exists = 1;
	setbit(dev[4].types, EV_SW);
	setbit(dev[4].sws, SW_MUTE_DEVICE);
	refused(name, "refused: no mute input device (0)");

	name = "regular file is skipped";
	scn_reset();
	memset(&dev[3], 0, sizeof dev[3]);
	refused(name, "refused: no mute input device (0)");

	name = "matching device at the last index";
	scn_reset();
	memcpy(&dev[31], &dev[3], sizeof dev[31]);
	memset(&dev[3], 0, sizeof dev[3]);
	run0(name, 0);
	want(name, "\nsources input=/dev/input/event31 direct=available");

	name = "device that cannot be opened";
	scn_reset();
	dev[2].exists = 1;
	dev[2].open_errno = EACCES;
	refused(name, "refused: open input device (13)");

	name = "device bits cannot be read";
	scn_reset();
	dev[1].exists = 1;
	dev[1].fail_bits = 1;
	refused(name, "refused: read input event types (5)");

	name = "clock selection fails";
	scn_reset();
	dev[3].fail_clock = 1;
	refused(name, "refused: select the monotonic input clock (22)");

	name = "initial switch cannot be read";
	scn_reset();
	dev[3].fail_sw = 1;
	refused(name, "refused: read the initial switch state (5)");

	name = "device cannot be opened twice";
	scn_reset();
	dev[3].open_limit = 1;
	refused(name, "refused: open input device again (24)");

	name = "initial switch is muted";
	scn_reset();
	sc.init_sw = 1;
	run0(name, 0);
	want(name, "\ninitial switch value=1 t=-200.002\n");
	want(name, "\ninterval n=1 switch=1 from=0.000 to=45000.000 ");
}

static void test_events(void)
{
	const char *name = "SYN_DROPPED";

	scn_reset();
	add_ev(60, EV_SYN, SYN_DROPPED, 0, BASE_US + 100000);
	refused(name, "refused: input events were dropped (0)");
	check(fake.read_calls < 4520, name, "capture continued after the drop");

	name = "SYN_DROPPED in the middle of a batch";
	scn_reset();
	evt(EV_KEY, KEY_MUTE, 1, 1000000);
	add_ev(130, EV_SYN, SYN_DROPPED, 0, BASE_US + 1100000);
	evt(EV_KEY, KEY_MUTE, 0, 1100000);
	refused(name, "refused: input events were dropped (0)");

	name = "short input read";
	scn_reset();
	evt(EV_KEY, KEY_MUTE, 1, 1000000);
	sc.read_mode = 1;
	sc.read_fail_at = 50;
	refused(name, "refused: short input read (10)");

	name = "empty input read";
	scn_reset();
	sc.read_mode = 3;
	sc.read_fail_at = 50;
	refused(name, "refused: short input read (0)");

	name = "failing input read";
	scn_reset();
	sc.read_mode = 2;
	sc.read_fail_at = 50;
	refused(name, "refused: read input events (5)");

	name = "key events at the limit";
	scn_reset();
	{
		int k;

		for (k = 0; k < MAX_TRANS; k++)
			evt(EV_KEY, KEY_MUTE, (k & 1) ^ 1, 1000000 + 10000LL * k);
	}
	run0(name, 0);
	want(name, "key_events=64 switch_events=0 ");
	check(count_of("\npress n=") >= 32 * 4, name, "press lines");

	name = "key events over the limit";
	scn_reset();
	{
		int k;

		for (k = 0; k <= MAX_TRANS; k++)
			evt(EV_KEY, KEY_MUTE, (k & 1) ^ 1, 1000000 + 10000LL * k);
	}
	refused(name, "refused: too many input transitions (64)");

	name = "switch events over the limit";
	scn_reset();
	{
		int k;

		for (k = 0; k <= MAX_TRANS; k++)
			evt(EV_SW, SW_MUTE_DEVICE, k & 1, 1000000 + 10000LL * k);
	}
	refused(name, "refused: too many input transitions (64)");

	name = "events before the capture is running are kept";
	scn_reset();
	add_ev(5, EV_KEY, KEY_MUTE, 1, BASE_US - 150000);
	run0(name, 0);
	want(name, "\nkey value=1 t=-150.000\n");

	name = "other input events ignored";
	scn_reset();
	evt(EV_KEY, KEY_VOLUMEUP, 1, 1000000);
	evt(EV_SW, SW_LID, 1, 1100000);
	evt(EV_MSC, MSC_SCAN, 1, 1200000);
	evt(EV_KEY, KEY_MUTE, 2, 1300000);
	run0(name, 0);
	want(name, "\ncomplete presses=0 key_events=0 switch_events=0 direct_transitions=0\n");
}

static void test_overflow(void)
{
	const char *name = "zero runs at the limit";
	int k, c;

	scn_reset();
	for (k = 0; k < MAX_TRANS; k++)
		zero(0, zf(100 + 20 * k), zf(106 + 20 * k));
	run0(name, 0);
	check(count_of("\nzero ch=0 ") == 64, name, "run count");

	name = "zero runs over the limit";
	scn_reset();
	for (k = 0; k <= MAX_TRANS; k++)
		zero(2, zf(100 + 20 * k), zf(106 + 20 * k));
	refused(name, "refused: too many zero runs (64)");
	check(fake.read_calls < 200, name, "capture continued after the overflow");

	name = "zero runs over the limit at the end";
	scn_reset();
	for (k = 0; k < MAX_TRANS; k++)
		zero(1, zf(100 + 20 * k), zf(106 + 20 * k));
	zero(1, zf(44000), (long)TOTAL_FRAMES + 10);
	refused(name, "refused: too many zero runs (64)");

	name = "largest report";
	scn_reset();
	for (c = 0; c < 4; c++)
		for (k = 0; k < MAX_TRANS; k++)
			zero(c, zf(100 + 20 * k), zf(106 + 20 * k));
	for (k = 0; k < MAX_TRANS; k++) {
		evt(EV_KEY, KEY_MUTE, 1, 2000000 + 100000LL * k);
		dchange(30 + k, k & 1);
	}
	for (k = 0; k < MAX_TRANS; k++)
		evt(EV_SW, SW_MUTE_DEVICE, k & 1, 2000000 + 100000LL * k + 50000);
	run0(name, 0);
	want(name, "\ncomplete presses=64 key_events=64 switch_events=64 direct_transitions=64\n");
	check(out_len < sizeof report, name, "report fills the buffer");
	if (out_len > sizeof report * 9 / 10)
		check(0, name, "report within 10 percent of the buffer");
}

static void test_runtime(void)
{
	const char *name = "xrun while waiting";
	char *argv3[] = { "ul9-mute-trace", "extra", NULL };

	scn_reset();
	fail_step(500, -EPIPE, 960, SND_PCM_STATE_RUNNING);
	refused(name, "refused: xrun while waiting");

	name = "wait times out";
	scn_reset();
	fail_step(500, 0, 960, SND_PCM_STATE_RUNNING);
	refused(name, "refused: wait timed out");

	name = "xrun while reading";
	scn_reset();
	fail_step(1500, 1, -EPIPE, SND_PCM_STATE_RUNNING);
	evt(EV_KEY, KEY_MUTE, 1, 1000000);
	refused(name, "refused: xrun while reading");

	name = "xrun state";
	scn_reset();
	fail_step(1500, 1, 960, SND_PCM_STATE_XRUN);
	refused(name, "refused: xrun (4)");

	name = "pcm stops running";
	scn_reset();
	fail_step(300, 1, 960, SND_PCM_STATE_SETUP);
	refused(name, "refused: pcm is not running");

	name = "short read";
	scn_reset();
	fail_step(900, 1, 959, SND_PCM_STATE_RUNNING);
	refused(name, "refused: partial read (959)");

	name = "read fails";
	scn_reset();
	fail_step(900, 1, -EIO, SND_PCM_STATE_RUNNING);
	refused(name, "refused: read failed");

	name = "xrun in the very last read";
	scn_reset();
	fail_step(4519, 1, -EPIPE, SND_PCM_STATE_RUNNING);
	refused(name, "refused: xrun while reading");

	name = "position read fails";
	scn_reset();
	mt_fake.avail_fail_at = 5;
	mt_fake.avail_fail = -EIO;
	refused(name, "refused: position read failed (-5)");

	name = "xrun while reading the position";
	scn_reset();
	mt_fake.avail_fail_at = 5;
	mt_fake.avail_fail = -EPIPE;
	refused(name, "refused: xrun while reading the position");

	name = "implausible available frames";
	scn_reset();
	mt_fake.avail = 4000;
	refused(name, "refused: implausible available frames (4000)");

	name = "clock jumps forward";
	scn_reset();
	mt_fake.clock_jump_at = 400;
	mt_fake.clock_jump_ns = 300000000;
	refused(name, "refused: clock step or stall");

	name = "clock goes backwards";
	scn_reset();
	mt_fake.clock_back_at = 400;
	mt_fake.clock_back_by = 5000000;
	refused(name, "refused: clock went backwards");

	name = "clock fails in the capture";
	scn_reset();
	mt_fake.clock_fail_at = 400;
	refused(name, "refused: clock read failed");

	name = "clock fails reading the initial switch";
	scn_reset();
	mt_fake.clock_fail_at = 0;
	refused(name, "refused: clock read failed");

	name = "deadline exceeded";
	scn_reset();
	{
		int k;

		for (k = 0; k < 40; k++)
			fake.step[k].advance_ns = 200000000;
	}
	refused(name, "refused: deadline exceeded");

	name = "arguments";
	scn_reset();
	run(name, 2, argv3, 2);
	err_has(name, "usage: ul9-mute-trace");
	check(fake.ctl_opens == 0 && fake.pcm_opens == 0 && open_fds == 0, name, "device touched");
	check(dev[3].opens == 0, name, "input touched");

	name = "wrong card";
	scn_reset();
	fake.card_id = "other";
	fake.card_name = "other";
	refused(name, "refused: card 0 is not mt-snd-card");
	check(fake.pcm_opens == 0 && fake.read_calls == 0, name, "capture started");

	name = "ids";
	scn_reset();
	fake.pcm_id = "OTHER";
	fake.pcm_name = "OTHER (*)";
	refused(name, "refused:");
	check(fake.read_calls == 0, name, "capture started");

	name = "pcm open fails";
	scn_reset();
	fake.fail[F_PCM_OPEN] = -EBUSY;
	refused(name, "refused: open card 0 device 9 capture");
	check(dev[3].opens == 2, name, "inputs not opened before the pcm");

	name = "prepare fails";
	scn_reset();
	fake.fail[F_PREPARE] = -EIO;
	refused(name, "refused: prepare");

	name = "start fails";
	scn_reset();
	fake.fail[F_START] = -EIO;
	refused(name, "refused: start");

	name = "close fails";
	scn_reset();
	fake.fail[F_PCM_CLOSE] = -EIO;
	refused(name, "refused: close pcm");

	name = "hw params wrong rate";
	scn_reset();
	fake.ov_rate = 48000;
	refused(name, "refused:");
	check(fake.read_calls == 0, name, "capture started");

	name = "hw params wrong format";
	scn_reset();
	fake.ov_format = SND_PCM_FORMAT_S16_LE;
	refused(name, "refused:");

	name = "hw params wrong channels";
	scn_reset();
	fake.ov_channels = 8;
	refused(name, "refused:");

	name = "hw params wrong period";
	scn_reset();
	fake.ov_period = 480;
	refused(name, "refused:");

	name = "hw params wrong periods";
	scn_reset();
	fake.ov_periods = 8;
	refused(name, "refused:");
}

static void test_output_write(void)
{
	const char *name = "output write fails";
	char *argv[] = { "ul9-mute-trace", NULL };
	FILE *full, *err;
	char *errb = NULL;
	size_t errl = 0;
	int rc;

	cases++;
	scn_reset();
	full = fopen("/dev/full", "w");
	err = open_memstream(&errb, &errl);
	check(full != NULL, name, "open /dev/full");
	if (!full) {
		fclose(err);
		free(errb);
		return;
	}
	rc = ul9_main(1, argv, full, err);
	fclose(err);
	sigprocmask(SIG_SETMASK, &saved_mask, NULL);
	check(rc == 1, name, "exit code");
	check(errb && strstr(errb, "refused: write failed") != NULL, name, "message");
	check(mem_zero(&st, sizeof st) && mem_zero(report, sizeof report), name, "state not cleared");
	check(fake.read_calls == 4520, name, "capture was not complete");
	fclose(full);
	free(errb);
}

static void signal_case(const char *name, int sig, int at_wait, int at)
{
	char *argv[] = { "ul9-mute-trace", NULL };
	pid_t pid;
	int status;

	cases++;
	fflush(NULL);
	pid = fork();
	if (pid == 0) {
		FILE *out, *err;
		int fd = open("/dev/null", O_WRONLY);

		dup2(fd, STDERR_FILENO);
		scn_reset();
		build_clean(1, 0, 0);
		fake.signal_no = sig;
		if (at_wait)
			fake.signal_wait_at = at;
		else
			fake.signal_read_at = at;
		out = open_memstream(&out_buf, &out_len);
		err = open_memstream(&err_buf, &err_len);
		watch_out = out;
		ul9_main(1, argv, out, err);
		_exit(77);
	}
	if (pid < 0 || waitpid(pid, &status, 0) != pid) {
		check(0, name, "fork or wait");
		return;
	}
	check(WIFEXITED(status), name, "did not exit normally");
	check(WIFEXITED(status) && WEXITSTATUS(status) == 1, name,
	      "exit status is not 1 with clean memory and empty stdout");
}

static void test_signals(void)
{
	static const int sigs[] = { SIGINT, SIGTERM, SIGHUP, SIGQUIT, SIGALRM };
	size_t i;

	for (i = 0; i < sizeof sigs / sizeof sigs[0]; i++) {
		char name[64];

		snprintf(name, sizeof name, "signal %d in a wait", sigs[i]);
		signal_case(name, sigs[i], 1, 200);
		snprintf(name, sizeof name, "signal %d after a measured read", sigs[i]);
		signal_case(name, sigs[i], 0, 200);
	}
	signal_case("signal during the first wait", SIGTERM, 1, 0);
	signal_case("signal after the first read", SIGTERM, 0, 0);
	signal_case("signal after the last read", SIGTERM, 0, 4519);
	signal_case("signal after a discarded read", SIGTERM, 0, 5);
	signal_case("signal with events collected", SIGTERM, 0, 500);
}

static void test_constants(void)
{
	cases++;
	check(MT_SECONDS == 45, "constants", "default run time is 45 s");
	check(ALARM_SECONDS > MT_SECONDS && ALARM_SECONDS <= MT_SECONDS + 10, "constants", "alarm above the run time");
	check(DISCARD_FRAMES == 19200, "constants", "discard is 200 ms");
	check(CUT_FRAMES == 480, "constants", "cut is 5 ms");
}

int main(void)
{
	sigset_t none;

	dump = getenv("MT_DUMP") != NULL;
	sigemptyset(&none);
	sigprocmask(SIG_SETMASK, &none, &saved_mask);
	test_constants();
	test_no_press();
	test_clean(1);
	test_clean(0);
	test_ch3_cases();
	test_lone_press();
	test_runs();
	test_anchor();
	test_direct();
	test_parse();
	test_thread();
	test_inputs();
	test_events();
	test_overflow();
	test_runtime();
	test_output_write();
	test_signals();
	free(out_buf);
	free(err_buf);
	printf("%d cases, %d failures\n", cases, failures);
	return failures ? 1 : 0;
}
