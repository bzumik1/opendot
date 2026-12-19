// SPDX-License-Identifier: GPL-2.0-only
#ifndef UL9_FAKE_ALSA
#error build with -DUL9_FAKE_ALSA -DUL9_TEST
#endif
#ifndef UL9_TEST
#error build with -DUL9_FAKE_ALSA -DUL9_TEST
#endif

#include "ul9-timing.c"

static int failures;
static int cases;

static char *out_buf;
static size_t out_len;
static char *err_buf;
static size_t err_len;

static void check(int ok, const char *name, const char *what)
{
	if (!ok) {
		failures++;
		fprintf(stderr, "FAIL %s: %s\n", name, what);
	}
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
	out = open_memstream(&out_buf, &out_len);
	err = open_memstream(&err_buf, &err_len);
	memset(scratch, 0x5A, sizeof scratch);
	rc = ul9_main(argc, argv, out, err);
	fclose(out);
	fclose(err);
	check(rc == want_rc, name, "exit code");
	for (i = 0; i < sizeof scratch; i++)
		if (((unsigned char *)scratch)[i] != 0) {
			check(0, name, "scratch not cleared");
			break;
		}
	check(fake.live_handles == 0, name, "handle left open");
	check(fake.live_objects == 0, name, "ALSA object leaked");
	check(!fake.bad_clock_id, name, "clock other than monotonic");
	if (rc != 0)
		check(out_len == 0, name, "stdout not empty on refusal");
	if (fake.pcm_opens) {
		check(strcmp(fake.pcm_name_opened, "hw:0,9") == 0, name, "wrong pcm name");
		check(fake.pcm_stream == SND_PCM_STREAM_CAPTURE, name, "not capture");
		check(fake.pcm_mode == SND_PCM_NONBLOCK, name, "not nonblocking");
	}
	if (fake.ctl_opens)
		check(strcmp(fake.ctl_name, "hw:0") == 0, name, "wrong control name");
	return rc;
}

static int run2(const char *name, const char *a, const char *b, int want_rc)
{
	char *argv[] = { "ul9-timing", (char *)a, (char *)b, NULL };

	return run(name, 3, argv, want_rc);
}

static void err_has(const char *name, const char *text)
{
	check(err_buf && strstr(err_buf, text) != NULL, name, text);
}

static void refused(const char *name, const char *text)
{
	run2(name, "480", "3", 1);
	err_has(name, text);
	check(out_len == 0, name, "stdout");
}

static const char *golden_ok =
	"ul9-timing 1\n"
	"geometry card=mt-snd-card device=hw:0,9 format=S32_LE access=interleaved channels=6 rate=96000 "
	"period_frames=480 periods=4 buffer_frames=1920 tstamp=monotonic\n"
	"start before_ns=1000000000 after_ns=1000003000\n"
	"period index=0 before_ns=1005004000 status_ns=1005004500 after_ns=1005005000 trigger_ns=1000050000 "
	"avail=480 avail_max=480 delay=0\n"
	"period index=1 before_ns=1010006000 status_ns=1010006500 after_ns=1010007000 trigger_ns=1000050000 "
	"avail=480 avail_max=480 delay=0\n"
	"period index=2 before_ns=1015008000 status_ns=1015008500 after_ns=1015009000 trigger_ns=1000050000 "
	"avail=480 avail_max=480 delay=0\n"
	"complete reads=3\n";

static void test_success(void)
{
	char *argv[] = { "ul9-timing", "480", "3", NULL };
	int i, lines = 0;

	fake_reset(480);
	run("success", 3, argv, 0);
	check(err_len == 0, "success", "stderr not empty");
	check(out_buf && strcmp(out_buf, golden_ok) == 0, "success", "golden output");
	check(fake.pcm_start_calls == 1, "success", "start count");
	check(fake.wait_calls == 3 && fake.read_calls == 3, "success", "call counts");

	fake_reset(4800);
	fake.step[0].avail = 4800;
	run2("success max period", "4800", "16", 0);
	for (i = 0; out_buf && out_buf[i]; i++)
		lines += out_buf[i] == '\n';
	check(lines == 3 + 16 + 1, "success max period", "line count");
	check(strstr(out_buf, "period_frames=4800 periods=4 buffer_frames=19200") != NULL, "success max period", "geometry");

	fake_reset(1);
	run2("success min", "1", "1", 0);
	check(strstr(out_buf, "buffer_frames=4") != NULL, "success min", "geometry");

	fake_reset(480);
	fake.step[1].avail = 960;
	fake.step[1].avail_max = 1920;
	fake.step[1].delay = -3;
	run2("success varied status", "480", "2", 0);
	check(strstr(out_buf, "avail=960 avail_max=1920 delay=-3") != NULL, "success varied status", "values");

	fake_reset(480);
	fake.card_id = "other";
	fake.card_name = "mt-snd-card";
	run2("name matches", "480", "1", 0);
	fake_reset(480);
	fake.card_id = "mt-snd-card";
	fake.card_name = "other";
	run2("id matches", "480", "1", 0);
	fake_reset(480);
	fake.pcm_id = "x";
	fake.pcm_name = "UL9";
	run2("pcm name exact", "480", "1", 0);
	fake_reset(480);
	fake.pcm_id = "UL9 (*)";
	fake.pcm_name = "x";
	run2("pcm id with suffix", "480", "1", 0);
}

static void test_args(void)
{
	static const char *bad[] = { "", "0", "4801", "00480", "0480", "480x", "-1", "+480", " 480", "480 ", "4.5",
				     "99999", "123456", "0x10", "٤" };
	char *none[] = { "ul9-timing", NULL };
	char *one[] = { "ul9-timing", "480", NULL };
	char *four[] = { "ul9-timing", "480", "3", "extra", NULL };
	char *flag[] = { "ul9-timing", "--device", "hw:1,0", NULL };
	size_t i;
	char name[64];

	fake_reset(480);
	run("no args", 1, none, 2);
	run("one arg", 2, one, 2);
	run("four args", 4, four, 2);
	run("flag", 3, flag, 2);
	for (i = 0; i < sizeof bad / sizeof bad[0]; i++) {
		snprintf(name, sizeof name, "bad period %zu", i);
		run2(name, bad[i], "3", 2);
		snprintf(name, sizeof name, "bad reads %zu", i);
		run2(name, "480", bad[i], 2);
	}
	run2("reads 0", "480", "0", 2);
	run2("reads 17", "480", "17", 2);
	check(fake.calls == 0 && fake.ctl_opens == 0 && fake.pcm_opens == 0, "args", "ALSA touched on bad args");
	check(strstr(err_buf, "usage: ul9-timing") != NULL, "args", "usage text");
}

static void test_identity(void)
{
	fake_reset(480);
	fake.fail[F_CTL_OPEN] = -ENOENT;
	refused("ctl open", "open control hw:0 (-2)");
	check(fake.pcm_opens == 0, "ctl open", "pcm opened");

	fake_reset(480);
	fake.fail[F_CARD_INFO] = -EIO;
	refused("card info", "read card info (-5)");
	check(fake.pcm_opens == 0, "card info", "pcm opened");

	fake_reset(480);
	fake.card_id = "mt-snd-card2";
	fake.card_name = "Other";
	refused("wrong card", "card 0 is not mt-snd-card");
	check(fake.pcm_opens == 0, "wrong card", "pcm opened");

	fake_reset(480);
	fake.card_id = NULL;
	fake.card_name = NULL;
	refused("null card strings", "card 0 is not mt-snd-card");

	fake_reset(480);
	fake.fail[F_PCM_INFO] = -ENXIO;
	refused("pcm info", "read capture pcm info of device 9 (-6)");
	check(fake.pcm_opens == 0, "pcm info", "pcm opened");

	fake_reset(480);
	fake.pcm_id = "UL90";
	fake.pcm_name = "UL9x";
	refused("wrong pcm", "capture device 9 is not UL9");
	check(fake.pcm_opens == 0, "wrong pcm", "pcm opened");

	fake_reset(480);
	fake.pcm_id = "DL2";
	fake.pcm_name = "ul9";
	refused("lowercase pcm", "capture device 9 is not UL9");

	fake_reset(480);
	fake.pcm_id = NULL;
	fake.pcm_name = NULL;
	refused("null pcm strings", "capture device 9 is not UL9");

	fake_reset(480);
	fake.fail[F_CTL_CLOSE] = -EIO;
	refused("ctl close", "close control (0)");
	check(fake.pcm_opens == 0, "ctl close", "pcm opened");
}

static void test_setup(void)
{
	static const struct {
		int fn;
		const char *text;
	} faults[] = {
		{ F_PCM_OPEN, "open hw:0,9 capture (-16)" },
		{ F_HW_ANY, "hw params any (-16)" },
		{ F_SET_ACCESS, "set access (-16)" },
		{ F_SET_FORMAT, "set format (-16)" },
		{ F_SET_CHANNELS, "set channels (-16)" },
		{ F_SET_RATE, "set rate (-16)" },
		{ F_SET_PERIOD, "set period size (-16)" },
		{ F_SET_PERIODS, "set periods (-16)" },
		{ F_HW_INSTALL, "install hw params (-16)" },
		{ F_SW_CURRENT, "read sw params (-16)" },
		{ F_SET_TMODE, "enable timestamps (-16)" },
		{ F_SET_TTYPE, "select monotonic timestamps (-16)" },
		{ F_SET_AVAIL, "set avail min (-16)" },
		{ F_SW_INSTALL, "install sw params (-16)" },
		{ F_PREPARE, "prepare (-16)" },
		{ F_START, "start (-16)" },
		{ F_STATUS, "status (-16)" },
	};
	size_t i;

	for (i = 0; i < sizeof faults / sizeof faults[0]; i++) {
		fake_reset(480);
		fake.fail[faults[i].fn] = -EBUSY;
		refused(faults[i].text, faults[i].text);
		check(fake.pcm_opens == 1, faults[i].text, "pcm open count");
	}

	fake_reset(480);
	fake.ov_access = SND_PCM_ACCESS_MMAP_INTERLEAVED;
	refused("access readback", "access is not interleaved");
	fake_reset(480);
	fake.ov_format = SND_PCM_FORMAT_S16_LE;
	refused("format readback", "format is not S32_LE");
	fake_reset(480);
	fake.ov_channels = 2;
	refused("channels readback", "channels are not 6");
	fake_reset(480);
	fake.ov_rate = 48000;
	refused("rate readback", "rate is not 96000");
	fake_reset(480);
	fake.ov_rate_dir = 1;
	refused("rate dir readback", "rate is not 96000");
	fake_reset(480);
	fake.ov_period = 512;
	refused("period readback", "period size differs");
	fake_reset(480);
	fake.ov_period_dir = 1;
	refused("period dir readback", "period size differs");
	fake_reset(480);
	fake.ov_periods = 2;
	refused("periods readback", "period count differs");
	fake_reset(480);
	fake.ov_periods_dir = 1;
	refused("periods dir readback", "period count differs");
	fake_reset(480);
	fake.ov_buffer = 1000;
	refused("buffer readback", "buffer size differs");
	fake_reset(480);
	fake.ov_tmode = SND_PCM_TSTAMP_NONE;
	refused("tstamp mode readback", "timestamps are not enabled");
	fake_reset(480);
	fake.ov_ttype = SND_PCM_TSTAMP_TYPE_GETTIMEOFDAY;
	refused("tstamp type readback", "timestamps are not monotonic");
	check(fake.pcm_start_calls == 0, "readbacks", "started after a refused setup");

	fake_reset(480);
	fake.fail[F_PCM_CLOSE] = -EIO;
	refused("pcm close", "close pcm (0)");
	check(out_len == 0, "pcm close", "output after close failure");
}

static void test_runtime(void)
{
	fake_reset(480);
	fake.step[0].wait = 0;
	refused("timeout first", "wait timed out");
	check(fake.read_calls == 0, "timeout first", "read after timeout");

	fake_reset(480);
	fake.step[2].wait = 0;
	refused("timeout after good periods", "wait timed out");
	check(fake.read_calls == 2, "timeout after good periods", "read count");

	fake_reset(480);
	fake.step[1].wait = -EPIPE;
	refused("wait xrun", "xrun while waiting (-32)");

	fake_reset(480);
	fake.step[0].wait = -EINTR;
	refused("wait error", "wait failed (-4)");

	fake_reset(480);
	fake.step[1].read = -EPIPE;
	refused("read xrun", "xrun while reading (-32)");

	fake_reset(480);
	fake.step[0].read = -EAGAIN;
	refused("read eagain", "read failed (-11)");
	check(fake.read_calls == 1, "read eagain", "retried");

	fake_reset(480);
	fake.step[2].read = -ESTRPIPE;
	refused("read suspended", "read failed (-86)");

	fake_reset(480);
	fake.step[0].read = 479;
	refused("partial read", "partial read (479)");

	fake_reset(480);
	fake.step[0].read = 0;
	refused("zero read", "partial read (0)");

	fake_reset(480);
	fake.step[0].read = 481;
	refused("long read", "partial read (481)");

	fake_reset(480);
	fake.step[1].state = SND_PCM_STATE_XRUN;
	refused("state xrun", "xrun (4)");
	check(fake.read_calls == 1, "state xrun", "read after xrun state");

	fake_reset(480);
	fake.step[0].state = SND_PCM_STATE_PREPARED;
	refused("state prepared", "pcm is not running (2)");

	fake_reset(480);
	fake.step[0].state = SND_PCM_STATE_SUSPENDED;
	refused("state suspended", "pcm is not running (7)");

	fake_reset(480);
	fake.step[0].state = SND_PCM_STATE_DRAINING;
	refused("state draining", "pcm is not running (5)");

	fake_reset(480);
	fake.step[0].avail = 1921;
	refused("avail over buffer", "avail exceeds the buffer");

	fake_reset(480);
	fake.step[0].avail_max = 1921;
	refused("avail max over buffer", "avail exceeds the buffer");

	fake_reset(480);
	fake.step[1].ts = TS_STATUS_ZERO;
	refused("status timestamp zero", "status timestamp missing or invalid");

	fake_reset(480);
	fake.step[0].ts = TS_STATUS_BAD_NSEC;
	refused("status timestamp nsec", "status timestamp missing or invalid");

	fake_reset(480);
	fake.step[0].ts = TS_TRIGGER_ZERO;
	refused("trigger timestamp zero", "trigger timestamp missing or invalid");

	fake_reset(480);
	fake.step[1].ts = TS_STATUS_BACKWARDS;
	refused("status timestamp backwards", "status timestamp went backwards");

	fake_reset(480);
	fake.step[1].advance_ns = 6000000000LL;
	refused("run time limit", "run time limit exceeded");

	fake_reset(480);
	fake.clock_fail_at = 0;
	refused("clock fails at start", "clock read failed");
	check(fake.pcm_start_calls == 0, "clock fails at start", "started");

	fake_reset(480);
	fake.clock_fail_at = 1;
	refused("clock fails after start", "clock read failed");

	fake_reset(480);
	fake.clock_fail_at = 2;
	refused("clock fails before status", "clock read failed");

	fake_reset(480);
	fake.clock_fail_at = 3;
	refused("clock fails after status", "clock read failed");

	fake_reset(480);
	fake.clock_back_at = 3;
	refused("clock backwards in bracket", "clock went backwards");

	fake_reset(480);
	fake.clock_back_at = 1;
	refused("clock backwards at start", "clock read failed or went backwards");
}

int main(void)
{
	test_success();
	test_args();
	test_identity();
	test_setup();
	test_runtime();
	free(out_buf);
	free(err_buf);
	printf("%d cases, %d failures\n", cases, failures);
	return failures ? 1 : 0;
}
