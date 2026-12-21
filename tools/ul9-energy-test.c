#define _GNU_SOURCE
#ifndef UL9_FAKE_ALSA
#error build with -DUL9_FAKE_ALSA -DUL9_TEST
#endif
#ifndef UL9_TEST
#error build with -DUL9_FAKE_ALSA -DUL9_TEST
#endif

#include <fcntl.h>
#include <math.h>
#include <sys/types.h>
#include <sys/wait.h>

static void test_exit(int code) __attribute__((noreturn));
#define UL9_EXIT test_exit
#include "ul9-energy.c"

#define CLEAN_CHANNEL "rms=0.000 dc=16843009.000 zeros=0 clips=0\n"

static int failures;
static int cases;

static char *out_buf;
static size_t out_len;
static char *err_buf;
static size_t err_len;
static FILE *watch_out;
static size_t out_len_at_close;
static sigset_t saved_mask;

static void test_exit(int code)
{
	unsigned char *p;
	size_t i;
	int bad = 0;

	p = (unsigned char *)scratch;
	for (i = 0; i < sizeof scratch; i++)
		bad |= p[i] != 0;
	p = (unsigned char *)acc;
	for (i = 0; i < sizeof acc; i++)
		bad |= p[i] != 0;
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

static int run(const char *name, int argc, char **argv, int want_rc)
{
	FILE *out, *err;
	size_t i;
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
	memset(scratch, 0x5A, sizeof scratch);
	memset(acc, 0x5A, sizeof acc);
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
	for (i = 0; i < sizeof scratch; i++)
		if (((unsigned char *)scratch)[i] != 0) {
			check(0, name, "scratch not cleared");
			break;
		}
	for (i = 0; i < sizeof acc; i++)
		if (((unsigned char *)acc)[i] != 0) {
			check(0, name, "accumulators not cleared");
			break;
		}
	check(fake.live_handles == 0, name, "handle left open");
	check(fake.live_objects == 0, name, "ALSA object leaked");
	check(!fake.bad_clock_id, name, "clock other than monotonic");
	check(fake.calls_after_close == 0, name, "ALSA call after close");
	check(fake.dirty_reads == 0, name, "buffer not scrubbed before a read");
	check(fake.bad_frames == 0, name, "read size is not one period");
	check(fake.ctl_opens <= 1 && fake.pcm_opens <= 1, name, "device opened more than once");
	check(fake.pcm_start_calls <= 1 && fake.prepare_calls <= 1, name, "stream prepared or started twice");
	check(alarm(0) == 0, name, "alarm left armed");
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
	}
	return rc;
}

static int run0(const char *name, int want_rc)
{
	char *argv[] = { "ul9-energy", NULL };

	return run(name, 1, argv, want_rc);
}

static void err_has(const char *name, const char *text)
{
	check(err_buf && strstr(err_buf, text) != NULL, name, text);
}

static void refused(const char *name, const char *text)
{
	run0(name, 1);
	err_has(name, text);
	check(out_len == 0, name, "stdout");
}

static int64_t parse_milli(const char *s)
{
	int neg = *s == '-';
	int64_t whole = 0, frac = 0;
	int i;

	if (neg)
		s++;
	while (*s >= '0' && *s <= '9')
		whole = whole * 10 + (*s++ - '0');
	if (*s++ != '.')
		return INT64_MIN;
	for (i = 0; i < 3; i++) {
		if (*s < '0' || *s > '9')
			return INT64_MIN;
		frac = frac * 10 + (*s++ - '0');
	}
	return neg ? -(whole * 1000 + frac) : whole * 1000 + frac;
}

struct parsed {
	int64_t rms;
	int64_t dc;
	unsigned zeros;
	unsigned clips;
};

static int parse_channel(unsigned ch, struct parsed *p)
{
	char key[32], line[160];
	const char *s, *e, *v;

	snprintf(key, sizeof key, "channel index=%u ", ch);
	s = out_buf ? strstr(out_buf, key) : NULL;
	if (!s)
		return -1;
	e = strchr(s, '\n');
	if (!e || (size_t)(e - s) >= sizeof line)
		return -1;
	memcpy(line, s, (size_t)(e - s));
	line[e - s] = 0;
	v = strstr(line, " rms=");
	if (!v)
		return -1;
	p->rms = parse_milli(v + 5);
	v = strstr(line, " dc=");
	if (!v)
		return -1;
	p->dc = parse_milli(v + 4);
	v = strstr(line, " zeros=");
	if (!v)
		return -1;
	p->zeros = (unsigned)strtoul(v + 7, NULL, 10);
	v = strstr(line, " clips=");
	if (!v)
		return -1;
	p->clips = (unsigned)strtoul(v + 7, NULL, 10);
	return 0;
}

static void line_is(const char *name, unsigned ch, const char *text)
{
	char want[160];

	snprintf(want, sizeof want, "channel index=%u %s\n", ch, text);
	check(out_buf && strstr(out_buf, want) != NULL, name, want);
}

static int32_t (*gen)(int call, unsigned long frame, unsigned ch);

static void fill_gen(int32_t *buf, unsigned long frames, int call)
{
	unsigned long f;
	unsigned c;

	for (f = 0; f < frames; f++)
		for (c = 0; c < CHANNELS; c++)
			buf[f * CHANNELS + c] = gen(call, f, c);
}

static void use_gen(int32_t (*g)(int, unsigned long, unsigned))
{
	gen = g;
	fake.fill = fill_gen;
}

static void against_reference(const char *name, int32_t (*g)(int, unsigned long, unsigned))
{
	unsigned ch;
	int call;
	unsigned long f;

	for (ch = 0; ch < CHANNELS; ch++) {
		struct parsed p = { 0, 0, 0, 0 };
		int64_t sum = 0;
		unsigned zeros = 0, clips = 0;
		long double mean, s2 = 0, rms;
		int64_t want_rms, want_dc;

		for (call = (int)DISCARD_READS; call < (int)TOTAL_READS; call++)
			for (f = 0; f < PERIOD; f++) {
				int32_t v = g(call, f, ch);

				sum += v;
				zeros += v == 0;
				clips += v == INT32_MAX || v == INT32_MIN;
			}
		mean = (long double)sum / 96000.0L;
		for (call = (int)DISCARD_READS; call < (int)TOTAL_READS; call++)
			for (f = 0; f < PERIOD; f++) {
				long double d = (long double)g(call, f, ch) - mean;

				s2 += d * d;
			}
		rms = sqrtl(s2 / 96000.0L);
		want_rms = (int64_t)floorl(rms * 1000.0L);
		want_dc = sum * 1000 / 96000;
		check(parse_channel(ch, &p) == 0, name, "channel line");
		check(llabs((long long)(p.rms - want_rms)) <= 1, name, "rms differs from the reference");
		check(p.dc == want_dc, name, "dc differs from the reference");
		check(p.zeros == zeros, name, "zero count differs from the reference");
		check(p.clips == clips, name, "clip count differs from the reference");
	}
}

static uint64_t mix(uint64_t x)
{
	uint64_t z = x + 0x9E3779B97F4A7C15ULL;

	z = (z ^ (z >> 30)) * 0xBF58476D1CE4E5B9ULL;
	z = (z ^ (z >> 27)) * 0x94D049BB133111EBULL;
	return z ^ (z >> 31);
}

static int rnd_mode;
static uint64_t rnd_seed;

static int32_t g_random(int call, unsigned long f, unsigned ch)
{
	uint64_t idx = ((uint64_t)call * PERIOD + f) * CHANNELS + ch;
	uint64_t z = mix(rnd_seed * 0x1000003ULL + idx);
	int64_t full = (int32_t)(z >> 32);
	int64_t v;

	switch (rnd_mode) {
	case 0:
		v = full;
		break;
	case 1:
		v = (int64_t)(z >> 40) - 8388608 + (int64_t)(ch + 1) * 1000003;
		break;
	case 2:
		v = full * 3;
		break;
	case 3:
		v = (z >> 61) < 5 ? 0 : full;
		break;
	default:
		v = full >> (ch * 4);
		break;
	}
	if (v > INT32_MAX)
		v = INT32_MAX;
	if (v < INT32_MIN)
		v = INT32_MIN;
	return (int32_t)v;
}

static int32_t g_zero(int call, unsigned long f, unsigned ch)
{
	(void)call;
	(void)f;
	(void)ch;
	return 0;
}

static int32_t g_const(int call, unsigned long f, unsigned ch)
{
	(void)call;
	(void)f;
	return (int32_t)((ch + 1) * 1000);
}

static int32_t g_min(int call, unsigned long f, unsigned ch)
{
	(void)call;
	(void)f;
	(void)ch;
	return INT32_MIN;
}

static int32_t g_max(int call, unsigned long f, unsigned ch)
{
	(void)call;
	(void)f;
	(void)ch;
	return INT32_MAX;
}

static int32_t g_extremes(int call, unsigned long f, unsigned ch)
{
	(void)call;
	(void)ch;
	return f % 2 ? INT32_MAX : INT32_MIN;
}

static int32_t g_square(int call, unsigned long f, unsigned ch)
{
	(void)call;
	(void)ch;
	return f % 2 ? 1000 : -1000;
}

static int32_t g_five(int call, unsigned long f, unsigned ch)
{
	static const int32_t v[5] = { INT32_MIN, INT32_MIN + 1, 0, INT32_MAX - 1, INT32_MAX };

	(void)call;
	(void)ch;
	return v[f % 5];
}

static int32_t g_one_channel(int call, unsigned long f, unsigned ch)
{
	(void)call;
	(void)f;
	return ch == 3 ? 5000 : 0;
}

static int32_t g_distinct(int call, unsigned long f, unsigned ch)
{
	static const int32_t v[CHANNELS] = { INT32_MIN, INT32_MAX, 0, -1, 1, 12345 };

	(void)call;
	(void)f;
	return v[ch];
}

static int32_t g_one_zero(int call, unsigned long f, unsigned ch)
{
	(void)ch;
	return call == 20 + 12345 / 960 && f == 12345 % 960 ? 0 : -1;
}

static int32_t g_tiny_negative(int call, unsigned long f, unsigned ch)
{
	return call == 20 && f == 0 && ch == 0 ? -50 : 0;
}

static int32_t g_dc_ac(int call, unsigned long f, unsigned ch)
{
	(void)call;
	(void)ch;
	return f % 2 ? 8 : 2;
}

static int32_t g_discard(int call, unsigned long f, unsigned ch)
{
	(void)f;
	(void)ch;
	return call < 20 ? INT32_MIN : 7;
}

static int32_t g_first_measured(int call, unsigned long f, unsigned ch)
{
	(void)f;
	(void)ch;
	return call == 20 ? 9 : call < 20 ? INT32_MAX : 7;
}

static int32_t g_last_measured(int call, unsigned long f, unsigned ch)
{
	(void)f;
	(void)ch;
	return call == 119 ? 9 : call < 20 ? INT32_MAX : 7;
}

static void test_success(void)
{
	char golden[1024];
	unsigned ch;
	int i;

	fake_reset(960);
	run0("success", 0);
	snprintf(golden, sizeof golden,
		 "ul9-energy 1\n"
		 "geometry card=mt-snd-card device=hw:0,9 format=S32_LE access=interleaved channels=6 rate=96000 "
		 "period_frames=960 periods=4 buffer_frames=3840 discard_ms=200 measure_ms=1000 measure_frames=96000 "
		 "unit=s32_count\n");
	for (ch = 0; ch < CHANNELS; ch++)
		snprintf(golden + strlen(golden), sizeof golden - strlen(golden), "channel index=%u %s", ch, CLEAN_CHANNEL);
	snprintf(golden + strlen(golden), sizeof golden - strlen(golden), "complete channels=6\n");
	check(err_len == 0, "success", "stderr not empty");
	check(out_buf && strcmp(out_buf, golden) == 0, "success", "golden output");
	check(fake.pcm_start_calls == 1 && fake.prepare_calls == 1, "success", "start count");
	check(fake.wait_calls == 120 && fake.read_calls == 120, "success", "call counts");
	check(fake.ctl_opens == 1 && fake.pcm_opens == 1, "success", "open counts");
	{
		static const int want[] = {
			F_CTL_OPEN, F_CARD_INFO, F_PCM_INFO, F_CTL_CLOSE, F_PCM_OPEN, F_OPEN_INFO, F_HW_ANY,
			F_SET_ACCESS, F_SET_FORMAT, F_SET_CHANNELS, F_SET_RATE, F_SET_PERIOD, F_SET_PERIODS,
			F_HW_INSTALL, F_SW_CURRENT, F_SET_AVAIL, F_SW_INSTALL, F_SW_CURRENT, F_PREPARE, F_START,
			F_PCM_CLOSE
		};

		check(fake.seq_len == (int)(sizeof want / sizeof want[0]) && memcmp(fake.seq, want, sizeof want) == 0,
		      "success", "call sequence");
	}
	for (i = 0; i < 120; i++) {
		int64_t left = 1000000000LL + DEADLINE_NS - fake.wait_clock_ns[i];
		int want = left >= 500000000LL ? 500 : (int)((left + 999999) / 1000000);

		check(fake.timeouts[i] == want && fake.timeouts[i] >= 1 && fake.timeouts[i] <= 500, "success", "wait timeout");
	}
	check(fake.timeouts[0] == 500 && fake.timeouts[119] < 500, "success", "wait timeout is capped by the deadline");

	fake_reset(960);
	use_gen(g_zero);
	run0("zero input", 0);
	for (ch = 0; ch < CHANNELS; ch++)
		line_is("zero input", ch, "rms=0.000 dc=0.000 zeros=96000 clips=0");

	fake_reset(960);
	use_gen(g_const);
	run0("constant per channel", 0);
	line_is("constant per channel", 0, "rms=0.000 dc=1000.000 zeros=0 clips=0");
	line_is("constant per channel", 5, "rms=0.000 dc=6000.000 zeros=0 clips=0");

	fake_reset(960);
	use_gen(g_min);
	run0("all minimum", 0);
	for (ch = 0; ch < CHANNELS; ch++)
		line_is("all minimum", ch, "rms=0.000 dc=-2147483648.000 zeros=0 clips=96000");

	fake_reset(960);
	use_gen(g_max);
	run0("all maximum", 0);
	for (ch = 0; ch < CHANNELS; ch++)
		line_is("all maximum", ch, "rms=0.000 dc=2147483647.000 zeros=0 clips=96000");

	fake_reset(960);
	use_gen(g_extremes);
	run0("alternating extremes", 0);
	for (ch = 0; ch < CHANNELS; ch++)
		line_is("alternating extremes", ch, "rms=2147483647.500 dc=-0.500 zeros=0 clips=96000");

	fake_reset(960);
	use_gen(g_square);
	run0("square wave", 0);
	for (ch = 0; ch < CHANNELS; ch++)
		line_is("square wave", ch, "rms=1000.000 dc=0.000 zeros=0 clips=0");

	fake_reset(960);
	use_gen(g_five);
	run0("extremes and neighbours", 0);
	for (ch = 0; ch < CHANNELS; ch++)
		line_is("extremes and neighbours", ch, "rms=1920767766.104 dc=-0.400 zeros=19200 clips=38400");
	against_reference("extremes and neighbours", g_five);

	fake_reset(960);
	use_gen(g_one_channel);
	run0("one channel", 0);
	line_is("one channel", 3, "rms=0.000 dc=5000.000 zeros=0 clips=0");
	line_is("one channel", 0, "rms=0.000 dc=0.000 zeros=96000 clips=0");
	line_is("one channel", 4, "rms=0.000 dc=0.000 zeros=96000 clips=0");

	fake_reset(960);
	use_gen(g_distinct);
	run0("distinct channels", 0);
	line_is("distinct channels", 0, "rms=0.000 dc=-2147483648.000 zeros=0 clips=96000");
	line_is("distinct channels", 1, "rms=0.000 dc=2147483647.000 zeros=0 clips=96000");
	line_is("distinct channels", 2, "rms=0.000 dc=0.000 zeros=96000 clips=0");
	line_is("distinct channels", 3, "rms=0.000 dc=-1.000 zeros=0 clips=0");
	line_is("distinct channels", 4, "rms=0.000 dc=1.000 zeros=0 clips=0");
	line_is("distinct channels", 5, "rms=0.000 dc=12345.000 zeros=0 clips=0");

	fake_reset(960);
	use_gen(g_one_zero);
	run0("one zero among minus ones", 0);
	line_is("one zero among minus ones", 0, "rms=0.003 dc=-0.999 zeros=1 clips=0");

	fake_reset(960);
	use_gen(g_tiny_negative);
	run0("tiny negative dc", 0);
	line_is("tiny negative dc", 0, "rms=0.161 dc=0.000 zeros=95999 clips=0");
	line_is("tiny negative dc", 1, "rms=0.000 dc=0.000 zeros=96000 clips=0");

	fake_reset(960);
	use_gen(g_dc_ac);
	run0("dc plus ac", 0);
	line_is("dc plus ac", 2, "rms=3.000 dc=5.000 zeros=0 clips=0");

	fake_reset(960);
	use_gen(g_discard);
	run0("discarded periods", 0);
	line_is("discarded periods", 0, "rms=0.000 dc=7.000 zeros=0 clips=0");

	fake_reset(960);
	use_gen(g_first_measured);
	run0("first measured period", 0);
	line_is("first measured period", 0, "rms=0.198 dc=7.020 zeros=0 clips=0");
	against_reference("first measured period", g_first_measured);

	fake_reset(960);
	use_gen(g_last_measured);
	run0("last measured period", 0);
	line_is("last measured period", 5, "rms=0.198 dc=7.020 zeros=0 clips=0");
	against_reference("last measured period", g_last_measured);
	check(fake.read_calls == 120, "last measured period", "read count");

	for (rnd_mode = 0; rnd_mode < 5; rnd_mode++)
		for (rnd_seed = 1; rnd_seed <= 3; rnd_seed++) {
			char name[48];

			snprintf(name, sizeof name, "random mode %d seed %d", rnd_mode, (int)rnd_seed);
			fake_reset(960);
			use_gen(g_random);
			run0(name, 0);
			against_reference(name, g_random);
		}
}

static void test_args(void)
{
	char *a1[] = { "ul9-energy", "960", NULL };
	char *a2[] = { "ul9-energy", "", NULL };
	char *a3[] = { "ul9-energy", "--help", NULL };
	char *a4[] = { "ul9-energy", "hw:0,0", NULL };
	char *a5[] = { "ul9-energy", "1", "2", NULL };
	char *a0[] = { NULL };

	fake_reset(960);
	run("one argument", 2, a1, 2);
	check(fake.calls == 0 && fake.ctl_opens == 0 && fake.pcm_opens == 0, "one argument", "ALSA touched");
	err_has("one argument", "usage: ul9-energy");
	check(out_len == 0, "one argument", "stdout");
	run("empty argument", 2, a2, 2);
	check(fake.calls == 0, "empty argument", "ALSA touched");
	run("help argument", 2, a3, 2);
	check(fake.calls == 0, "help argument", "ALSA touched");
	run("device argument", 2, a4, 2);
	check(fake.calls == 0, "device argument", "ALSA touched");
	run("two arguments", 3, a5, 2);
	check(fake.calls == 0, "two arguments", "ALSA touched");
	run("no program name", 0, a0, 2);
	check(fake.calls == 0 && out_len == 0, "no program name", "ALSA or stdout");
}

#define CTL_MISMATCH "control reports another card, device, subdevice or stream"
#define CTL_COUNT "capture device 9 does not have exactly one subdevice"
#define OPEN_MISMATCH "opened pcm is not card 0 device 9 subdevice 0 capture"
#define OPEN_COUNT "opened pcm does not have exactly one subdevice"

static void ctl_case(const char *name, long *field, long value, const char *text)
{
	fake_reset(960);
	*field = value;
	refused(name, text);
	check(fake.pcm_opens == 0 && fake.prepare_calls == 0 && fake.read_calls == 0, name,
	      "pcm opened after a control refusal");
	check(seq_pos(F_CTL_CLOSE) >= 0, name, "control not closed");
}

static void opened_case(const char *name, const char *text)
{
	refused(name, text);
	check(fake.pcm_opens == 1 && seq_pos(F_OPEN_INFO) >= 0, name, "opened pcm info not read");
	check(seq_pos(F_HW_ANY) < 0 && fake.prepare_calls == 0 && fake.pcm_start_calls == 0 &&
	      fake.read_calls == 0 && fake.wait_calls == 0, name, "pcm configured or started");
	check(seq_pos(F_PCM_CLOSE) >= 0, name, "pcm not closed");
}

static void test_identity(void)
{
	fake_reset(960);
	fake.card_id = "other";
	fake.card_name = "mt-snd-card";
	run0("card name matches", 0);
	fake_reset(960);
	fake.card_id = "mt-snd-card";
	fake.card_name = "other";
	run0("card id matches", 0);
	fake_reset(960);
	fake.card_id = NULL;
	fake.card_name = "mt-snd-card";
	run0("card id missing", 0);
	fake_reset(960);
	fake.card_id = "other";
	fake.card_name = "other";
	refused("card mismatch", "card 0 is not mt-snd-card");
	check(fake.pcm_opens == 0, "card mismatch", "pcm opened");
	fake_reset(960);
	fake.card_id = "mt-snd-card0";
	fake.card_name = NULL;
	refused("card id longer", "card 0 is not mt-snd-card");
	fake_reset(960);
	fake.card_id = NULL;
	fake.card_name = NULL;
	refused("card without strings", "card 0 is not mt-snd-card");

	fake_reset(960);
	fake.pcm_id = "x";
	fake.pcm_name = "UL9";
	run0("pcm name exact", 0);
	fake_reset(960);
	fake.pcm_id = "UL9 (*)";
	fake.pcm_name = "x";
	run0("pcm id with suffix", 0);
	fake_reset(960);
	fake.pcm_id = "UL9-x";
	fake.pcm_name = "x";
	run0("pcm id with dash", 0);
	fake_reset(960);
	fake.pcm_id = "UL9_x";
	fake.pcm_name = "x";
	refused("pcm id underscore", "capture device 9 is not UL9");
	check(fake.pcm_opens == 0, "pcm id underscore", "pcm opened");
	fake_reset(960);
	fake.pcm_id = "UL90";
	fake.pcm_name = "x";
	refused("pcm id digit", "capture device 9 is not UL9");
	fake_reset(960);
	fake.pcm_id = "ul9";
	fake.pcm_name = "x";
	refused("pcm id lowercase", "capture device 9 is not UL9");
	fake_reset(960);
	fake.pcm_id = "UL9a";
	fake.pcm_name = "x";
	refused("pcm id letter", "capture device 9 is not UL9");
	fake_reset(960);
	fake.pcm_id = "xUL9";
	fake.pcm_name = "x";
	refused("pcm id prefix", "capture device 9 is not UL9");
	fake_reset(960);
	fake.pcm_id = "UL";
	fake.pcm_name = "x";
	refused("pcm id short", "capture device 9 is not UL9");
	fake_reset(960);
	fake.pcm_id = NULL;
	fake.pcm_name = NULL;
	refused("pcm without strings", "capture device 9 is not UL9");

	fake_reset(960);
	fake.fail[F_CTL_OPEN] = -ENOENT;
	refused("control open fails", "open control card 0");
	check(fake.live_handles == 0 && fake.pcm_opens == 0, "control open fails", "state");
	fake_reset(960);
	fake.fail[F_CARD_INFO] = -EIO;
	refused("card info fails", "read card info");
	fake_reset(960);
	fake.fail[F_PCM_INFO] = -ENOENT;
	refused("pcm info fails", "read capture pcm info of device 9");
	fake_reset(960);
	fake.fail[F_CTL_CLOSE] = -EIO;
	refused("control close fails", "close control");
	check(fake.pcm_opens == 0, "control close fails", "pcm opened");

	ctl_case("control card index", &fake.ov_card_index, 1, "control reports another card index");
	ctl_case("control pcm card", &fake.ov_cpcm_card, 1, CTL_MISMATCH);
	ctl_case("control pcm device", &fake.ov_cpcm_device, 8, CTL_MISMATCH);
	ctl_case("control pcm subdevice", &fake.ov_cpcm_subdevice, 1, CTL_MISMATCH);
	ctl_case("control pcm stream", &fake.ov_cpcm_stream, SND_PCM_STREAM_PLAYBACK, CTL_MISMATCH);
	ctl_case("control pcm without subdevices", &fake.ov_cpcm_count, 0, CTL_COUNT);
	ctl_case("control pcm two subdevices", &fake.ov_cpcm_count, 2, CTL_COUNT);
	ctl_case("control pcm busy", &fake.ov_cpcm_avail, 0, "capture subdevice 0 is not available");
	ctl_case("control pcm avail above count", &fake.ov_cpcm_avail, 2, "capture subdevice 0 is not available");

	fake_reset(960);
	fake.ov_opcm_card = 1;
	opened_case("opened pcm card", OPEN_MISMATCH);
	fake_reset(960);
	fake.ov_opcm_device = 8;
	opened_case("opened pcm device", OPEN_MISMATCH);
	fake_reset(960);
	fake.ov_opcm_subdevice = 1;
	opened_case("opened pcm subdevice", OPEN_MISMATCH);
	fake_reset(960);
	fake.ov_opcm_stream = SND_PCM_STREAM_PLAYBACK;
	opened_case("opened pcm stream", OPEN_MISMATCH);
	fake_reset(960);
	fake.ov_opcm_count = 0;
	opened_case("opened pcm without subdevices", OPEN_COUNT);
	fake_reset(960);
	fake.ov_opcm_count = 2;
	opened_case("opened pcm two subdevices", OPEN_COUNT);
	fake_reset(960);
	fake.open_id = "UL9_x";
	fake.open_name = "x";
	opened_case("opened pcm id underscore", "opened pcm is not UL9");
	fake_reset(960);
	fake.open_id = NULL;
	fake.open_name = NULL;
	opened_case("opened pcm without strings", "opened pcm is not UL9");
	fake_reset(960);
	fake.open_id = "x";
	fake.open_name = "UL9";
	run0("opened pcm name exact", 0);
	fake_reset(960);
	fake.open_id = "UL9 (*)";
	fake.open_name = "x";
	run0("opened pcm id with suffix", 0);
	fake_reset(960);
	fake.fail[F_OPEN_INFO] = -EIO;
	opened_case("opened pcm info fails", "read opened pcm info");
}

static void test_setup(void)
{
	static const struct {
		enum fake_fn fn;
		const char *text;
	} gates[] = {
		{ F_PCM_OPEN, "open card 0 device 9 capture" },
		{ F_OPEN_INFO, "read opened pcm info" },
		{ F_HW_ANY, "hw params any" },
		{ F_SET_ACCESS, "set access" },
		{ F_SET_FORMAT, "set format" },
		{ F_SET_CHANNELS, "set channels" },
		{ F_SET_RATE, "set rate" },
		{ F_SET_PERIOD, "set period size" },
		{ F_SET_PERIODS, "set periods" },
		{ F_HW_INSTALL, "install hw params" },
		{ F_SW_CURRENT, "read sw params" },
		{ F_SET_AVAIL, "set avail min" },
		{ F_SW_INSTALL, "install sw params" },
		{ F_PREPARE, "prepare" },
		{ F_START, "start" },
	};
	size_t i;

	for (i = 0; i < sizeof gates / sizeof gates[0]; i++) {
		fake_reset(960);
		fake.fail[gates[i].fn] = -EINVAL;
		refused(gates[i].text, gates[i].text);
		check(fake.read_calls == 0 && fake.wait_calls == 0, gates[i].text, "read before setup finished");
	}

	fake_reset(960);
	fake.ov_access = SND_PCM_ACCESS_MMAP_INTERLEAVED;
	refused("access mismatch", "access is not interleaved");
	fake_reset(960);
	fake.ov_format = SND_PCM_FORMAT_S16_LE;
	refused("format mismatch", "format is not S32_LE");
	fake_reset(960);
	fake.ov_channels = 2;
	refused("channels mismatch", "channels are not 6");
	fake_reset(960);
	fake.ov_rate = 48000;
	refused("rate mismatch", "rate is not 96000");
	fake_reset(960);
	fake.ov_rate_dir = 1;
	refused("rate direction", "rate is not 96000");
	fake_reset(960);
	fake.ov_period = 480;
	refused("period mismatch", "period size is not 960");
	fake_reset(960);
	fake.ov_period_dir = 1;
	refused("period direction", "period size is not 960");
	fake_reset(960);
	fake.ov_periods = 3;
	refused("periods mismatch", "period count is not 4");
	fake_reset(960);
	fake.ov_periods_dir = 1;
	refused("periods direction", "period count is not 4");
	fake_reset(960);
	fake.ov_buffer = 1920;
	refused("buffer mismatch", "buffer size is not 3840");
	fake_reset(960);
	fake.ov_avail_min = 480;
	refused("avail min mismatch", "avail min is not 960");
	check(fake.pcm_start_calls == 0 && fake.prepare_calls == 0, "avail min mismatch", "stream started");
}

static void late(const char *what, int k, int kind, long value, const char *text)
{
	char name[96];

	fake_reset(960);
	snprintf(name, sizeof name, "%s at %d", what, k);
	if (kind == 0)
		fake.step[k].wait = (int)value;
	else if (kind == 1)
		fake.step[k].read = value;
	else
		fake.step[k].state = (int)value;
	use_gen(g_five);
	refused(name, text);
	check(fake.wait_calls == k + 1, name, "wait count");
	check(fake.read_calls == (kind == 0 ? k : k + 1), name, "read count");
}

static void test_runtime(void)
{
	static const int at[] = { 0, 1, 19, 20, 21, 60, 118, 119 };
	size_t i;

	for (i = 0; i < sizeof at / sizeof at[0]; i++) {
		int k = at[i];

		late("wait timeout", k, 0, 0, "wait timed out");
		late("wait xrun", k, 0, -EPIPE, "xrun while waiting");
		late("wait error", k, 0, -EIO, "wait failed");
		late("read xrun", k, 1, -EPIPE, "xrun while reading");
		late("read error", k, 1, -EIO, "read failed");
		late("read again", k, 1, -EAGAIN, "read failed");
		late("read zero", k, 1, 0, "partial read");
		late("read one", k, 1, 1, "partial read");
		late("read short", k, 1, 959, "partial read");
		late("read long", k, 1, 961, "partial read");
		late("state xrun", k, 2, SND_PCM_STATE_XRUN, "xrun");
		late("state setup", k, 2, SND_PCM_STATE_SETUP, "pcm is not running");
		late("state prepared", k, 2, SND_PCM_STATE_PREPARED, "pcm is not running");
		late("state draining", k, 2, SND_PCM_STATE_DRAINING, "pcm is not running");
		late("state paused", k, 2, SND_PCM_STATE_PAUSED, "pcm is not running");
		late("state suspended", k, 2, SND_PCM_STATE_SUSPENDED, "pcm is not running");
	}

	fake_reset(960);
	fake.fail[F_PCM_CLOSE] = -EIO;
	use_gen(g_five);
	refused("close fails after a complete capture", "close pcm");
	check(fake.read_calls == 120 && fake.wait_calls == 120, "close fails after a complete capture", "reads were not complete");
	check(out_len_at_close == 0, "close fails after a complete capture", "output at close");

	fake_reset(960);
	fake.step[5].wait = 2;
	run0("wait result above one", 0);
}

static void test_clock(void)
{
	static const int fail_at[] = { 0, 1, 2, 3, 4, 100, 200, 239, 240 };
	static const int back_pre[] = { 1, 3, 101, 239 };
	static const int back_post[] = { 2, 4, 100, 240 };
	size_t i;
	int64_t t0, base_last, deadline;
	int64_t base_log[256];
	int k;

	for (i = 0; i < sizeof fail_at / sizeof fail_at[0]; i++) {
		char name[48];

		fake_reset(960);
		fake.clock_fail_at = fail_at[i];
		snprintf(name, sizeof name, "clock fails at %d", fail_at[i]);
		refused(name, "clock read failed");
		check(fake.pcm_start_calls == (fail_at[i] == 0 ? 0 : 1), name, "start count");
	}
	fake_reset(960);
	fake.clock_fail_at = 241;
	run0("clock never fails", 0);
	check(fake.clock_calls == 241, "clock never fails", "clock call count");

	for (i = 0; i < sizeof back_pre / sizeof back_pre[0]; i++) {
		char name[48];

		fake_reset(960);
		fake.clock_back_at = back_pre[i];
		snprintf(name, sizeof name, "clock backwards before wait at %d", back_pre[i]);
		refused(name, "clock went backwards");
	}
	for (i = 0; i < sizeof back_post / sizeof back_post[0]; i++) {
		char name[48];

		fake_reset(960);
		fake.clock_back_at = back_post[i];
		fake.clock_back_by = 20000000;
		snprintf(name, sizeof name, "clock backwards after read at %d", back_post[i]);
		refused(name, "clock went backwards");
	}

	fake_reset(960);
	run0("deadline baseline", 0);
	t0 = 1000000000LL;
	base_last = fake.last_clock_ns;
	memcpy(base_log, fake.clock_log, sizeof base_log);
	deadline = t0 + DEADLINE_NS;
	check(base_last < deadline, "deadline baseline", "baseline ends after the deadline");

	fake_reset(960);
	fake.step[119].read_advance_ns = deadline - base_last;
	run0("last read ends exactly at the deadline", 0);
	check(fake.last_clock_ns == deadline, "last read ends exactly at the deadline", "boundary arithmetic");

	fake_reset(960);
	fake.step[119].read_advance_ns = deadline - base_last + 1;
	refused("last read ends one nanosecond late", "deadline exceeded");
	check(fake.read_calls == 120, "last read ends one nanosecond late", "read count");

	fake_reset(960);
	fake.step[0].read_advance_ns = DEADLINE_NS + 1;
	refused("first read ends late", "deadline exceeded");
	check(fake.read_calls == 1, "first read ends late", "read count");

	fake_reset(960);
	fake.step[60].read_advance_ns = 400000000LL;
	refused("slow reads", "deadline exceeded");
	check(fake.read_calls < 120, "slow reads", "ran to the end");

	fake_reset(960);
	fake.step[60].advance_ns = 700000000LL;
	refused("slow wait shortens later waits", "deadline exceeded");
	check(fake.wait_calls > 62 && fake.wait_calls < 120, "slow wait shortens later waits", "wait count");
	for (k = 0; k < fake.wait_calls; k++) {
		int64_t left = deadline - fake.wait_clock_ns[k];
		int want = left >= 500000000LL ? 500 : (int)((left + 999999) / 1000000);

		check(want >= 1 && fake.timeouts[k] == want, "slow wait shortens later waits", "wait timeout formula");
	}
	check(fake.timeouts[61] < 500, "slow wait shortens later waits", "timeout not shortened");

	fake_reset(960);
	fake.clock_jump_at = 121;
	fake.clock_jump_ns = 1000000000LL;
	refused("clock jumps past the deadline before a wait", "deadline exceeded");
	check(fake.wait_calls == 60 && fake.read_calls == 60, "clock jumps past the deadline before a wait", "counts");

	fake_reset(960);
	fake.clock_jump_at = 121;
	fake.clock_jump_ns = deadline - base_log[121];
	refused("clock reaches the deadline before a wait", "deadline exceeded");
	check(fake.wait_calls == 60 && fake.read_calls == 60, "clock reaches the deadline before a wait", "counts");

	fake_reset(960);
	fake.clock_jump_at = 121;
	fake.clock_jump_ns = deadline - base_log[121] - 1;
	refused("clock one nanosecond before the deadline at a wait", "deadline exceeded");
	check(fake.wait_calls == 61 && fake.read_calls == 61 && fake.timeouts[60] == 1, "clock one nanosecond before the deadline at a wait", "counts or timeout");

	fake_reset(960);
	fake.step[60].advance_ns = 2000000000LL;
	refused("wait overruns the deadline", "deadline exceeded");
	check(fake.wait_calls == 61 && fake.read_calls == 61, "wait overruns the deadline", "counts");
}

static void test_output(void)
{
	FILE *full, *err;
	char *errb = NULL;
	size_t errl = 0;
	char *argv[] = { "ul9-energy", NULL };
	int rc;

	fake_reset(960);
	full = fopen("/dev/full", "w");
	err = open_memstream(&errb, &errl);
	cases++;
	memset(scratch, 0x5A, sizeof scratch);
	rc = ul9_main(1, argv, full, err);
	fclose(err);
	sigprocmask(SIG_SETMASK, &saved_mask, NULL);
	check(rc == 1, "output write fails", "exit code");
	check(errb && strstr(errb, "write failed") != NULL, "output write fails", "message");
	check(fake.read_calls == 120, "output write fails", "capture was not complete");
	fclose(full);
	free(errb);
}

static void signal_case(const char *name, int sig, int at_wait, int at)
{
	char *argv[] = { "ul9-energy", NULL };
	pid_t pid;
	int status;

	cases++;
	fflush(NULL);
	pid = fork();
	if (pid == 0) {
		FILE *out, *err;
		int fd = open("/dev/null", O_WRONLY);

		dup2(fd, STDERR_FILENO);
		fake_reset(960);
		use_gen(g_five);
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
	check(WIFEXITED(status) && WEXITSTATUS(status) == 1, name, "exit status is not 1 with clean memory and empty stdout");
}

static void test_signals(void)
{
	static const int sigs[] = { SIGINT, SIGTERM, SIGHUP, SIGQUIT, SIGALRM };
	size_t i;

	for (i = 0; i < sizeof sigs / sizeof sigs[0]; i++) {
		char name[64];

		snprintf(name, sizeof name, "signal %d in a wait", sigs[i]);
		signal_case(name, sigs[i], 1, 60);
		snprintf(name, sizeof name, "signal %d after a measured read", sigs[i]);
		signal_case(name, sigs[i], 0, 60);
	}
	signal_case("signal during the first wait", SIGTERM, 1, 0);
	signal_case("signal after the first read", SIGTERM, 0, 0);
	signal_case("signal after the last read", SIGTERM, 0, 119);
	signal_case("signal after a discarded read", SIGTERM, 0, 5);
}

int main(void)
{
	sigset_t none;

	sigemptyset(&none);
	sigprocmask(SIG_SETMASK, &none, &saved_mask);
	test_success();
	test_args();
	test_identity();
	test_setup();
	test_runtime();
	test_clock();
	test_output();
	test_signals();
	free(out_buf);
	free(err_buf);
	printf("%d cases, %d failures\n", cases, failures);
	return failures ? 1 : 0;
}
