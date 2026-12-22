// SPDX-License-Identifier: GPL-2.0-only
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <linux/input.h>
#include <pthread.h>
#include <signal.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/prctl.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>
#ifdef UL9_FAKE_ALSA
#include "ul9-mute-trace-fake.h"
#else
#include <alsa/asoundlib.h>
#include <alsa/control_plugin.h>
#include <alsa/pcm_plugin.h>

_Static_assert(SND_LIB_MAJOR == 1 && SND_LIB_MINOR == 2 && SND_LIB_SUBMINOR == 15,
	       "the direct hw open calls are reviewed for alsa-lib 1.2.15 only");
#endif

#ifndef UL9_EXIT
#define UL9_EXIT _exit
#endif

#ifndef MT_IO_FAKE
#define MT_OPEN(path, flags) open(path, flags)
#define MT_FSTAT(fd, st) fstat(fd, st)
#define MT_IOCTL(fd, req, arg) ioctl(fd, req, arg)
#define MT_READ(fd, buf, len) read(fd, buf, len)
#define MT_CLOSE(fd) close(fd)
#define MT_DIRECT_READ(buf, size) direct_read_file(buf, size)
#define MT_THREADS 1
#endif

#ifndef MT_SECONDS
#define MT_SECONDS 45
#endif

#define CTL_NAME "hw:0"
#define PCM_NAME "hw:0,9"
#define CARD_ID "mt-snd-card"
#define PCM_TOKEN "UL9"
#define CARD_INDEX 0
#define PCM_DEVICE 9
#define SUBDEVICE 0
#define SUBDEVICE_ANY (-1)
#define CHANNELS 6
#define CUT_CHANNELS 4
#define RATE 96000
#define PERIOD 960UL
#define PERIODS 4
#define DISCARD_READS 20UL
#define MEASURE_READS (MT_SECONDS * 100UL)
#define TOTAL_READS (DISCARD_READS + MEASURE_READS)
#define DISCARD_FRAMES (DISCARD_READS * PERIOD)
#define MEASURE_FRAMES (MEASURE_READS * PERIOD)
#define TOTAL_FRAMES (TOTAL_READS * PERIOD)
#define BUFFER_FRAMES (PERIOD * PERIODS)
#define WAIT_MS 500
#define SLACK_NS 3000000000LL
#define DEADLINE_NS ((int64_t)TOTAL_READS * 10000000LL + SLACK_NS)
#define STEP_LIMIT_NS 250000000LL
#define ALARM_SECONDS (MT_SECONDS + 5)
#define CUT_FRAMES 480UL
#define MAX_TRANS 64
#define NS_NUM 125000LL
#define NS_DEN 12LL
#define PRESS_LEAD_NS 300000000LL
#define ONE_MS_FRAMES 96
#define EVENT_MAX 32
#define EVENT_BATCH 32
#define EVENT_ROUNDS 16
#define INPUT_FMT "/dev/input/event%d"
#define DIRECT_PATH "/sys/kernel/debug/gpio"
#define DIRECT_LABEL "mute_state"
#define DIRECT_BUF 32768
#define DIRECT_PERIOD_NS 20000000LL
#define JOIN_POLLS 100
#define REPORT_MAX 163840

_Static_assert(MT_SECONDS >= 1 && MT_SECONDS <= 120, "run time is 1 to 120 s");
_Static_assert(DISCARD_READS * PERIOD * 1000UL == 200UL * RATE, "discard is 200 ms");
_Static_assert(MEASURE_FRAMES == (unsigned long)MT_SECONDS * RATE, "measurement is MT_SECONDS");
_Static_assert(PERIOD * PERIODS * CHANNELS * 4 % 64 == 0, "buffer is a multiple of 64 bytes");
_Static_assert(PERIOD * PERIODS * CHANNELS * 4 <= 262144, "buffer is at most 256 KiB");
_Static_assert(PERIOD * 1000000000ULL / RATE == 10000000ULL, "a period is 10 ms");
_Static_assert(1000000000LL * NS_DEN == NS_NUM * RATE, "frame to ns factor");
_Static_assert(KEY_MUTE == 113 && SW_MUTE_DEVICE == 0x0e, "mute codes");
_Static_assert(sizeof(struct input_event) == 24, "64-bit input event layout");

struct ev {
	int64_t t;
	int value;
};

struct dtr {
	int64_t from;
	int64_t to;
	int value;
};

struct zrun {
	int64_t sf;
	int64_t ef;
	int open_start;
	int open_end;
};

struct item {
	int64_t t;
	int kind;
	int idx;
};

enum { I_KEY, I_SWITCH, I_DIRECT, I_ZERO };

enum { DR_OK = 0, DR_NONE = -1, DR_MANY = -2, DR_BAD = -3 };

struct direct {
	int available;
	int have;
	int prev;
	int active_low;
	int init_value;
	int64_t init_from;
	int64_t init_to;
	int64_t prev_t0;
	int64_t max_gap;
	int64_t max_read;
	unsigned long reads;
	unsigned long failed;
	int overflow;
	int stalled;
	int ntr;
	struct dtr tr[MAX_TRANS];
	const char *reason;
};

struct state {
	struct ev keys[MAX_TRANS];
	int nkeys;
	struct ev sws[MAX_TRANS];
	int nsws;
	struct zrun runs[CUT_CHANNELS][MAX_TRANS];
	int nruns[CUT_CHANNELS];
	uint64_t zlen[CHANNELS];
	int64_t zstart[CHANNELS];
	int nonzero[CHANNELS];
	int overflow;
	int have_anchor;
	int64_t o_min;
	int64_t o_max;
	int64_t o_half;
	int64_t anchor;
	int64_t unc;
	int init_sw;
	int64_t init_sw_t;
	char input[32];
	struct direct d;
	struct direct ds;
	struct item items[7 * MAX_TRANS];
};

static const int handled[] = { SIGINT, SIGTERM, SIGHUP, SIGQUIT, SIGALRM };

static int32_t scratch[PERIOD * CHANNELS];
static struct state st;
static char report[REPORT_MAX];
static char dtext[DIRECT_BUF + 1];
static int evfd = -1;
static pthread_mutex_t dmx = PTHREAD_MUTEX_INITIALIZER;
static volatile sig_atomic_t dstop;

static void wipe(void)
{
	explicit_bzero(scratch, sizeof scratch);
	explicit_bzero(&st, sizeof st);
	explicit_bzero(report, sizeof report);
	explicit_bzero(dtext, sizeof dtext);
}

static void scrub(void)
{
	explicit_bzero(scratch, sizeof scratch);
}

static void on_signal(int sig)
{
	static const char interrupted[] = "ul9-mute-trace: refused: interrupted\n";
	static const char timed_out[] = "ul9-mute-trace: refused: run time limit exceeded\n";
	ssize_t w;

	wipe();
	if (sig == SIGALRM)
		w = write(STDERR_FILENO, timed_out, sizeof timed_out - 1);
	else
		w = write(STDERR_FILENO, interrupted, sizeof interrupted - 1);
	(void)w;
	UL9_EXIT(1);
}

static int refuse(FILE *err, const char *what, long code)
{
	fprintf(err, "ul9-mute-trace: refused: %s (%ld)\n", what, code);
	return -1;
}

static int step(FILE *err, const char *what, int rc)
{
	if (rc < 0)
		return refuse(err, what, rc);
	return 0;
}

static int now_ns(int64_t *out)
{
	struct timespec ts;

	if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0)
		return -1;
	*out = (int64_t)ts.tv_sec * 1000000000LL + ts.tv_nsec;
	return 0;
}

static int wait_ms(int64_t left_ns)
{
	if (left_ns >= (int64_t)WAIT_MS * 1000000LL)
		return WAIT_MS;
	return (int)((left_ns + 999999) / 1000000);
}

static int token_match(const char *s)
{
	size_t n = strlen(PCM_TOKEN);

	if (!s || strncmp(s, PCM_TOKEN, n) != 0)
		return 0;
	return !((s[n] >= '0' && s[n] <= '9') || (s[n] >= 'A' && s[n] <= 'Z') ||
		 (s[n] >= 'a' && s[n] <= 'z') || s[n] == '_');
}

static int harden(FILE *err)
{
	struct rlimit none = { 0, 0 };
	size_t i;
	struct sigaction sa;

	if (setrlimit(RLIMIT_CORE, &none) != 0)
		return refuse(err, "disable core dumps", errno);
	if (prctl(PR_SET_DUMPABLE, 0, 0, 0, 0) != 0)
		return refuse(err, "clear the dumpable flag", errno);
	if (clearenv() != 0 || setenv("HOME", "/nonexistent", 1) != 0)
		return refuse(err, "reset the environment", errno);
	memset(&sa, 0, sizeof sa);
	sa.sa_handler = on_signal;
	sigfillset(&sa.sa_mask);
	for (i = 0; i < sizeof handled / sizeof handled[0]; i++)
		if (sigaction(handled[i], &sa, NULL) != 0)
			return refuse(err, "install signal handler", errno);
	alarm(ALARM_SECONDS);
	return 0;
}

static void hold_signals(void)
{
	sigset_t set;
	size_t i;

	sigemptyset(&set);
	for (i = 0; i < sizeof handled / sizeof handled[0]; i++)
		sigaddset(&set, handled[i]);
	sigprocmask(SIG_BLOCK, &set, NULL);
}

static int check_pcm_info(const snd_pcm_info_t *info, FILE *err, int opened)
{
	if (snd_pcm_info_get_card(info) != CARD_INDEX || snd_pcm_info_get_device(info) != PCM_DEVICE ||
	    snd_pcm_info_get_subdevice(info) != SUBDEVICE || snd_pcm_info_get_stream(info) != SND_PCM_STREAM_CAPTURE)
		return refuse(err, opened ? "opened pcm is not card 0 device 9 subdevice 0 capture" :
					     "control reports another card, device, subdevice or stream", 0);
	if (!token_match(snd_pcm_info_get_id(info)) && !token_match(snd_pcm_info_get_name(info)))
		return refuse(err, opened ? "opened pcm is not UL9" : "capture device 9 is not UL9", 0);
	if (snd_pcm_info_get_subdevices_count(info) != 1)
		return refuse(err, opened ? "opened pcm does not have exactly one subdevice" :
					     "capture device 9 does not have exactly one subdevice", 0);
	return 0;
}

static int check_identity(FILE *err)
{
	snd_ctl_t *ctl = NULL;
	snd_ctl_card_info_t *card = NULL;
	snd_pcm_info_t *pcm = NULL;
	const char *id, *name;
	int ret = -1;

	if (step(err, "open control card 0", snd_ctl_hw_open(&ctl, CTL_NAME, CARD_INDEX, SND_CTL_READONLY)))
		return -1;
	if (step(err, "allocate card info", snd_ctl_card_info_malloc(&card)))
		goto out;
	if (step(err, "allocate pcm info", snd_pcm_info_malloc(&pcm)))
		goto out;
	if (step(err, "read card info", snd_ctl_card_info(ctl, card)))
		goto out;
	if (snd_ctl_card_info_get_card(card) != CARD_INDEX) {
		refuse(err, "control reports another card index", 0);
		goto out;
	}
	id = snd_ctl_card_info_get_id(card);
	name = snd_ctl_card_info_get_name(card);
	if (!(id && strcmp(id, CARD_ID) == 0) && !(name && strcmp(name, CARD_ID) == 0)) {
		refuse(err, "card 0 is not mt-snd-card", 0);
		goto out;
	}
	snd_pcm_info_set_device(pcm, PCM_DEVICE);
	snd_pcm_info_set_subdevice(pcm, SUBDEVICE);
	snd_pcm_info_set_stream(pcm, SND_PCM_STREAM_CAPTURE);
	if (step(err, "read capture pcm info of device 9", snd_ctl_pcm_info(ctl, pcm)))
		goto out;
	if (check_pcm_info(pcm, err, 0) != 0)
		goto out;
	if (snd_pcm_info_get_subdevices_avail(pcm) != 1) {
		refuse(err, "capture subdevice 0 is not available", 0);
		goto out;
	}
	ret = 0;
out:
	if (pcm)
		snd_pcm_info_free(pcm);
	if (card)
		snd_ctl_card_info_free(card);
	if (snd_ctl_close(ctl) < 0 && ret == 0)
		ret = refuse(err, "close control", 0);
	return ret;
}

static int configure(snd_pcm_t *pcm, FILE *err)
{
	snd_pcm_hw_params_t *hw = NULL;
	snd_pcm_sw_params_t *sw = NULL;
	snd_pcm_access_t access;
	snd_pcm_format_t format;
	snd_pcm_uframes_t got_period, got_buffer, got_min;
	unsigned channels, rate, periods;
	int dir, ret = -1;

	if (step(err, "allocate hw params", snd_pcm_hw_params_malloc(&hw)))
		return -1;
	if (step(err, "allocate sw params", snd_pcm_sw_params_malloc(&sw)))
		goto out;
	if (step(err, "hw params any", snd_pcm_hw_params_any(pcm, hw)))
		goto out;
	if (step(err, "set access", snd_pcm_hw_params_set_access(pcm, hw, SND_PCM_ACCESS_RW_INTERLEAVED)))
		goto out;
	if (step(err, "set format", snd_pcm_hw_params_set_format(pcm, hw, SND_PCM_FORMAT_S32_LE)))
		goto out;
	if (step(err, "set channels", snd_pcm_hw_params_set_channels(pcm, hw, CHANNELS)))
		goto out;
	if (step(err, "set rate", snd_pcm_hw_params_set_rate(pcm, hw, RATE, 0)))
		goto out;
	if (step(err, "set period size", snd_pcm_hw_params_set_period_size(pcm, hw, PERIOD, 0)))
		goto out;
	if (step(err, "set periods", snd_pcm_hw_params_set_periods(pcm, hw, PERIODS, 0)))
		goto out;
	if (step(err, "install hw params", snd_pcm_hw_params(pcm, hw)))
		goto out;
	if (snd_pcm_hw_params_get_access(hw, &access) < 0 || access != SND_PCM_ACCESS_RW_INTERLEAVED) {
		refuse(err, "access is not interleaved", 0);
		goto out;
	}
	if (snd_pcm_hw_params_get_format(hw, &format) < 0 || format != SND_PCM_FORMAT_S32_LE) {
		refuse(err, "format is not S32_LE", 0);
		goto out;
	}
	if (snd_pcm_hw_params_get_channels(hw, &channels) < 0 || channels != CHANNELS) {
		refuse(err, "channels are not 6", 0);
		goto out;
	}
	if (snd_pcm_hw_params_get_rate(hw, &rate, &dir) < 0 || rate != RATE || dir != 0) {
		refuse(err, "rate is not 96000", 0);
		goto out;
	}
	if (snd_pcm_hw_params_get_period_size(hw, &got_period, &dir) < 0 || got_period != PERIOD || dir != 0) {
		refuse(err, "period size is not 960", 0);
		goto out;
	}
	if (snd_pcm_hw_params_get_periods(hw, &periods, &dir) < 0 || periods != PERIODS || dir != 0) {
		refuse(err, "period count is not 4", 0);
		goto out;
	}
	if (snd_pcm_hw_params_get_buffer_size(hw, &got_buffer) < 0 || got_buffer != PERIOD * PERIODS) {
		refuse(err, "buffer size is not 3840", 0);
		goto out;
	}
	if (step(err, "read sw params", snd_pcm_sw_params_current(pcm, sw)))
		goto out;
	if (step(err, "set avail min", snd_pcm_sw_params_set_avail_min(pcm, sw, PERIOD)))
		goto out;
	if (step(err, "install sw params", snd_pcm_sw_params(pcm, sw)))
		goto out;
	if (step(err, "read back sw params", snd_pcm_sw_params_current(pcm, sw)))
		goto out;
	if (snd_pcm_sw_params_get_avail_min(sw, &got_min) < 0 || got_min != PERIOD) {
		refuse(err, "avail min is not 960", 0);
		goto out;
	}
	ret = 0;
out:
	if (sw)
		snd_pcm_sw_params_free(sw);
	if (hw)
		snd_pcm_hw_params_free(hw);
	return ret;
}
static int check_opened(snd_pcm_t *pcm, FILE *err)
{
	snd_pcm_info_t *info = NULL;
	int ret = -1;

	if (step(err, "allocate pcm info", snd_pcm_info_malloc(&info)))
		return -1;
	if (step(err, "read opened pcm info", snd_pcm_info(pcm, info)))
		goto out;
	ret = check_pcm_info(info, err, 1);
out:
	snd_pcm_info_free(info);
	return ret;
}


static int bit_get(const unsigned char *bits, unsigned n)
{
	return (bits[n / 8] >> (n % 8)) & 1;
}

static void close_inputs(void)
{
	if (evfd >= 0)
		MT_CLOSE(evfd);
	evfd = -1;
}

static int classify(int fd, int *match, FILE *err)
{
	unsigned char types[8], keys[KEY_MAX / 8 + 1], sws[SW_MAX / 8 + 1];

	memset(types, 0, sizeof types);
	memset(keys, 0, sizeof keys);
	memset(sws, 0, sizeof sws);
	if (MT_IOCTL(fd, EVIOCGBIT(0, sizeof types), types) < 0)
		return refuse(err, "read input event types", errno);
	*match = 0;
	if (!bit_get(types, EV_KEY) || !bit_get(types, EV_SW))
		return 0;
	if (MT_IOCTL(fd, EVIOCGBIT(EV_KEY, sizeof keys), keys) < 0)
		return refuse(err, "read input key bits", errno);
	if (MT_IOCTL(fd, EVIOCGBIT(EV_SW, sizeof sws), sws) < 0)
		return refuse(err, "read input switch bits", errno);
	*match = bit_get(keys, KEY_MUTE) && bit_get(sws, SW_MUTE_DEVICE);
	return 0;
}

static int open_inputs(FILE *err)
{
	char path[32];
	struct stat sb;
	unsigned char sw[SW_MAX / 8 + 1];
	int clk = CLOCK_MONOTONIC;
	int i, fd, match, matches = 0, second;

	for (i = 0; i < EVENT_MAX; i++) {
		snprintf(path, sizeof path, INPUT_FMT, i);
		fd = MT_OPEN(path, O_RDONLY | O_NONBLOCK | O_CLOEXEC);
		if (fd < 0) {
			if (errno == ENOENT)
				continue;
			return refuse(err, "open input device", errno);
		}
		if (MT_FSTAT(fd, &sb) != 0) {
			MT_CLOSE(fd);
			return refuse(err, "stat input device", errno);
		}
		if (!S_ISCHR(sb.st_mode)) {
			MT_CLOSE(fd);
			continue;
		}
		if (classify(fd, &match, err) != 0) {
			MT_CLOSE(fd);
			return -1;
		}
		if (match && ++matches == 1) {
			evfd = fd;
			snprintf(st.input, sizeof st.input, "%s", path);
		} else {
			MT_CLOSE(fd);
		}
	}
	if (matches != 1)
		return refuse(err, matches ? "more than one mute input device" : "no mute input device", matches);
	if (MT_IOCTL(evfd, EVIOCSCLOCKID, &clk) < 0)
		return refuse(err, "select the monotonic input clock", errno);
	second = MT_OPEN(st.input, O_RDONLY | O_NONBLOCK | O_CLOEXEC);
	if (second < 0)
		return refuse(err, "open input device again", errno);
	memset(sw, 0, sizeof sw);
	if (MT_IOCTL(second, EVIOCGSW(sizeof sw), sw) < 0) {
		MT_CLOSE(second);
		return refuse(err, "read the initial switch state", errno);
	}
	MT_CLOSE(second);
	if (now_ns(&st.init_sw_t) != 0)
		return refuse(err, "clock read failed", 0);
	st.init_sw = bit_get(sw, SW_MUTE_DEVICE);
	return 0;
}

static int add_event(struct ev *list, int *count, int64_t t, int value, FILE *err)
{
	if (*count >= MAX_TRANS)
		return refuse(err, "too many input transitions", MAX_TRANS);
	list[*count].t = t;
	list[*count].value = value;
	(*count)++;
	return 0;
}

static int handle_event(const struct input_event *e, FILE *err)
{
	int64_t t = (int64_t)e->time.tv_sec * 1000000000LL + (int64_t)e->time.tv_usec * 1000LL;

	if (e->type == EV_SYN && e->code == SYN_DROPPED)
		return refuse(err, "input events were dropped", 0);
	if (e->type == EV_KEY && e->code == KEY_MUTE && (e->value == 0 || e->value == 1))
		return add_event(st.keys, &st.nkeys, t, e->value, err);
	if (e->type == EV_SW && e->code == SW_MUTE_DEVICE)
		return add_event(st.sws, &st.nsws, t, e->value != 0, err);
	return 0;
}

static int drain_events(FILE *err)
{
	struct input_event ev[EVENT_BATCH];
	ssize_t n;
	size_t i;
	int round;

	for (round = 0; round < EVENT_ROUNDS; round++) {
		n = MT_READ(evfd, ev, sizeof ev);
		if (n < 0 && errno == EINTR)
			continue;
		if (n < 0 && (errno == EAGAIN || errno == EWOULDBLOCK))
			return 0;
		if (n < 0)
			return refuse(err, "read input events", errno);
		if (n == 0 || (size_t)n % sizeof ev[0] != 0)
			return refuse(err, "short input read", n);
		for (i = 0; i < (size_t)n / sizeof ev[0]; i++)
			if (handle_event(&ev[i], err) != 0)
				return -1;
		if ((size_t)n < sizeof ev)
			return 0;
	}
	return 0;
}

#ifndef MT_IO_FAKE
static ssize_t direct_read_file(char *buf, size_t size)
{
	size_t used = 0;
	ssize_t n;
	int fd, saved;

	fd = open(DIRECT_PATH, O_RDONLY | O_CLOEXEC);
	if (fd < 0)
		return -1;
	for (;;) {
		n = read(fd, buf + used, size - used);
		if (n < 0 && errno == EINTR)
			continue;
		if (n <= 0)
			break;
		used += (size_t)n;
		if (used == size)
			break;
	}
	saved = errno;
	close(fd);
	if (n < 0) {
		errno = saved;
		return -1;
	}
	if (used == size) {
		errno = EFBIG;
		return -1;
	}
	return (ssize_t)used;
}
#endif

static int direct_parse(const char *text, size_t len, int *value, int *active_low)
{
	const char *p = text, *end = text + len;
	size_t want = strlen(DIRECT_LABEL);
	int found = 0, bad = 0;

	while (p < end) {
		const char *nl = memchr(p, '\n', (size_t)(end - p));
		const char *eol = nl ? nl : end;
		const char *open = memchr(p, '(', (size_t)(eol - p));
		const char *bar = open ? memchr(open, '|', (size_t)(eol - open)) : NULL;
		const char *close = bar ? memchr(bar, ')', (size_t)(eol - bar)) : NULL;

		if (close) {
			const char *label = bar + 1, *stop = close;

			while (stop > label && stop[-1] == ' ')
				stop--;
			if ((size_t)(stop - label) == want && memcmp(label, DIRECT_LABEL, want) == 0) {
				char rest[64], dir[8], val[8];
				size_t n = (size_t)(eol - (close + 1));

				found++;
				if (n >= sizeof rest)
					n = sizeof rest - 1;
				memcpy(rest, close + 1, n);
				rest[n] = 0;
				dir[0] = val[0] = 0;
				if (sscanf(rest, "%7s %7s", dir, val) != 2 || strcmp(dir, "in") != 0 ||
				    (strcmp(val, "hi") != 0 && strcmp(val, "lo") != 0)) {
					bad = 1;
				} else {
					*value = strcmp(val, "hi") == 0;
					*active_low = strstr(rest, "ACTIVE LOW") != NULL;
				}
			}
		}
		p = nl ? nl + 1 : end;
	}
	if (found == 0)
		return DR_NONE;
	if (found > 1)
		return DR_MANY;
	return bad ? DR_BAD : DR_OK;
}

#define DR_READ (-4)
#define DR_CLOCK (-5)

static int direct_take(int64_t *t0, int64_t *t1, int *value, int *active_low)
{
	ssize_t n;
	int saved;

	if (now_ns(t0) != 0)
		return DR_CLOCK;
	n = MT_DIRECT_READ(dtext, DIRECT_BUF);
	saved = errno;
	if (now_ns(t1) != 0)
		return DR_CLOCK;
	if (n < 0) {
		errno = saved;
		return DR_READ;
	}
	return direct_parse(dtext, (size_t)n, value, active_low);
}

static void direct_feed(struct direct *d, int64_t t0, int64_t t1, int value, int active_low)
{
	d->reads++;
	d->active_low = active_low;
	if (t1 - t0 > d->max_read)
		d->max_read = t1 - t0;
	if (!d->have) {
		d->have = 1;
		d->init_value = value;
		d->init_from = t0;
		d->init_to = t1;
	} else {
		if (t1 - d->prev_t0 > d->max_gap)
			d->max_gap = t1 - d->prev_t0;
		if (value != d->prev) {
			if (d->ntr >= MAX_TRANS) {
				d->overflow = 1;
			} else {
				d->tr[d->ntr].from = d->prev_t0;
				d->tr[d->ntr].to = t1;
				d->tr[d->ntr].value = value;
				d->ntr++;
			}
		}
	}
	d->prev = value;
	d->prev_t0 = t0;
}

static const char *direct_reason(int rc, int err)
{
	switch (rc) {
	case DR_NONE:
		return "no_line";
	case DR_MANY:
		return "ambiguous_line";
	case DR_BAD:
		return "unreadable_line";
	case DR_CLOCK:
		return "clock";
	default:
		break;
	}
	if (err == ENOENT)
		return "not_mounted";
	if (err == EACCES || err == EPERM)
		return "not_permitted";
	if (err == EFBIG)
		return "too_large";
	return "read_failed";
}

static void direct_probe(void)
{
	int64_t t0 = 0, t1 = 0;
	int value = 0, low = 0, rc, saved;

	rc = direct_take(&t0, &t1, &value, &low);
	saved = errno;
	if (rc != DR_OK || t1 < t0) {
		st.d.reason = direct_reason(rc, saved);
		return;
	}
	st.d.available = 1;
	direct_feed(&st.d, t0, t1, value, low);
}

static void *direct_thread(void *arg)
{
	struct timespec ts;
	int64_t t0, t1, now, next;
	int rc, value, low;

	(void)arg;
	if (now_ns(&next) != 0)
		return NULL;
	while (!dstop) {
		rc = direct_take(&t0, &t1, &value, &low);
		pthread_mutex_lock(&dmx);
		if (rc == DR_OK && t1 >= t0)
			direct_feed(&st.d, t0, t1, value, low);
		else
			st.d.failed++;
		pthread_mutex_unlock(&dmx);
		if (now_ns(&now) != 0)
			return NULL;
		next += DIRECT_PERIOD_NS;
		if (next > now + DIRECT_PERIOD_NS)
			next = now + DIRECT_PERIOD_NS;
		if (next > now) {
			ts.tv_sec = (next - now) / 1000000000LL;
			ts.tv_nsec = (next - now) % 1000000000LL;
			nanosleep(&ts, NULL);
		} else {
			next = now;
		}
	}
	return NULL;
}

static pthread_t dthread;
static int dlive;

static void direct_start(void)
{
	sigset_t all, old;
	size_t i;
	int rc;

	if (!st.d.available)
		return;
	dstop = 0;
	sigemptyset(&all);
	for (i = 0; i < sizeof handled / sizeof handled[0]; i++)
		sigaddset(&all, handled[i]);
	pthread_sigmask(SIG_BLOCK, &all, &old);
	rc = pthread_create(&dthread, NULL, direct_thread, NULL);
	pthread_sigmask(SIG_SETMASK, &old, NULL);
	if (rc != 0) {
		st.d.available = 0;
		st.d.reason = "thread_failed";
		return;
	}
	dlive = 1;
}

static void direct_stop(void)
{
	struct timespec ts = { 0, 10000000L };
	int i;

	if (!dlive)
		return;
	dstop = 1;
	for (i = 0; i < JOIN_POLLS; i++) {
		if (pthread_tryjoin_np(dthread, NULL) == 0) {
			dlive = 0;
			return;
		}
		nanosleep(&ts, NULL);
	}
	pthread_mutex_lock(&dmx);
	st.d.stalled = 1;
	pthread_mutex_unlock(&dmx);
	dlive = 0;
}

static void add_run(int ch, int64_t sf, int64_t ef, int open_end)
{
	struct zrun *r;

	if (ef <= (int64_t)DISCARD_FRAMES)
		return;
	if (st.nruns[ch] >= MAX_TRANS) {
		st.overflow = 1;
		return;
	}
	r = &st.runs[ch][st.nruns[ch]++];
	r->sf = sf;
	r->ef = ef;
	r->open_start = sf == 0;
	r->open_end = open_end;
}

static void scan(const int32_t *s, uint64_t base)
{
	unsigned long f;
	unsigned ch;

	for (f = 0; f < PERIOD; f++) {
		uint64_t g = base + f;

		for (ch = 0; ch < CHANNELS; ch++) {
			if (s[f * CHANNELS + ch] == 0) {
				if (st.zlen[ch]++ == 0)
					st.zstart[ch] = (int64_t)g;
			} else {
				if (ch < CUT_CHANNELS && st.zlen[ch] >= CUT_FRAMES)
					add_run((int)ch, st.zstart[ch], (int64_t)g, 0);
				st.zlen[ch] = 0;
				if (g >= DISCARD_FRAMES)
					st.nonzero[ch] = 1;
			}
		}
	}
}

static void finish_runs(void)
{
	int ch;

	for (ch = 0; ch < CUT_CHANNELS; ch++)
		if (st.zlen[ch] >= CUT_FRAMES)
			add_run(ch, st.zstart[ch], (int64_t)TOTAL_FRAMES, 1);
}

static void anchor_sample(unsigned long i, int64_t tb, int64_t ta, long avail)
{
	int64_t hw = (int64_t)((i + 1) * PERIOD) + avail;
	int64_t o = (tb + ta) / 2 - hw * NS_NUM / NS_DEN;
	int64_t half = (ta - tb + 1) / 2;

	if (!st.have_anchor || o < st.o_min)
		st.o_min = o;
	if (!st.have_anchor || o > st.o_max)
		st.o_max = o;
	if (half > st.o_half)
		st.o_half = half;
	st.have_anchor = 1;
}

static int tick(FILE *err, int64_t *last, int64_t deadline, int64_t *now)
{
	if (now_ns(now) != 0)
		return refuse(err, "clock read failed", 0);
	if (*now < *last)
		return refuse(err, "clock went backwards", 0);
	if (*now - *last > STEP_LIMIT_NS)
		return refuse(err, "clock step or stall", 0);
	if (*now > deadline)
		return refuse(err, "deadline exceeded", 0);
	*last = *now;
	return 0;
}

#ifndef MT_TICK
#define MT_TICK(i) ((void)(i))
#endif

static int read_periods(snd_pcm_t *pcm, FILE *err)
{
	snd_pcm_sframes_t n, av;
	snd_pcm_state_t state;
	int64_t deadline, last, now, tb;
	unsigned long i;
	int rc, ret = -1;

	if (step(err, "prepare", snd_pcm_prepare(pcm)))
		goto out;
	if (now_ns(&last) != 0) {
		refuse(err, "clock read failed", 0);
		goto out;
	}
	deadline = last + DEADLINE_NS;
	if (step(err, "start", snd_pcm_start(pcm)))
		goto out;
	for (i = 0; i < TOTAL_READS; i++) {
		if (tick(err, &last, deadline, &now) != 0)
			goto out;
		rc = snd_pcm_wait(pcm, wait_ms(deadline - now));
		if (rc == 0) {
			refuse(err, "wait timed out", 0);
			goto out;
		}
		if (rc < 0) {
			refuse(err, rc == -EPIPE ? "xrun while waiting" : "wait failed", rc);
			goto out;
		}
		n = snd_pcm_readi(pcm, scratch, PERIOD);
		state = snd_pcm_state(pcm);
		if (n == (snd_pcm_sframes_t)PERIOD && state == SND_PCM_STATE_RUNNING)
			scan(scratch, i * PERIOD);
		scrub();
		if (n == -EPIPE) {
			refuse(err, "xrun while reading", n);
			goto out;
		}
		if (n < 0) {
			refuse(err, "read failed", n);
			goto out;
		}
		if ((unsigned long)n != PERIOD) {
			refuse(err, "partial read", n);
			goto out;
		}
		if (state == SND_PCM_STATE_XRUN) {
			refuse(err, "xrun", state);
			goto out;
		}
		if (state != SND_PCM_STATE_RUNNING) {
			refuse(err, "pcm is not running", state);
			goto out;
		}
		if (st.overflow) {
			refuse(err, "too many zero runs", MAX_TRANS);
			goto out;
		}
		if (tick(err, &last, deadline, &tb) != 0)
			goto out;
		if (i >= DISCARD_READS) {
			av = snd_pcm_avail_update(pcm);
			if (tick(err, &last, deadline, &now) != 0)
				goto out;
			if (av < 0) {
				refuse(err, av == -EPIPE ? "xrun while reading the position" : "position read failed", av);
				goto out;
			}
			if ((unsigned long)av > BUFFER_FRAMES) {
				refuse(err, "implausible available frames", av);
				goto out;
			}
			anchor_sample(i, tb, now, av);
		}
		MT_TICK(i);
		if (drain_events(err) != 0)
			goto out;
		if (i + 1 == DISCARD_READS) {
			fprintf(err, "ul9-mute-trace: capture running, press Mute now\n");
			fflush(err);
		}
	}
	finish_runs();
	if (st.overflow) {
		refuse(err, "too many zero runs", MAX_TRANS);
		goto out;
	}
	st.anchor = st.o_min + (st.o_max - st.o_min) / 2;
	st.unc = (st.o_max - st.o_min + 1) / 2 + st.o_half;
	fprintf(err, "ul9-mute-trace: capture finished\n");
	fflush(err);
	ret = 0;
out:
	scrub();
	return ret;
}


static int capture(FILE *err)
{
	snd_pcm_t *pcm = NULL;
	int ret;

	if (step(err, "open card 0 device 9 capture",
		 snd_pcm_hw_open(&pcm, PCM_NAME, CARD_INDEX, PCM_DEVICE, SUBDEVICE_ANY, SND_PCM_STREAM_CAPTURE,
				 SND_PCM_NONBLOCK, 0, 0)))
		return -1;
	ret = check_opened(pcm, err);
	if (ret == 0)
		ret = configure(pcm, err);
	if (ret == 0)
		ret = read_periods(pcm, err);
	if (snd_pcm_close(pcm) < 0 && ret == 0)
		ret = refuse(err, "close pcm", 0);
	scrub();
	return ret;
}

struct text {
	char *buf;
	size_t size;
	size_t used;
	int bad;
};

static void tput(struct text *x, const char *fmt, ...) __attribute__((format(printf, 2, 3)));

static void tput(struct text *x, const char *fmt, ...)
{
	va_list ap;
	int len;

	if (x->bad)
		return;
	va_start(ap, fmt);
	len = vsnprintf(x->buf + x->used, x->size - x->used, fmt, ap);
	va_end(ap);
	if (len < 0 || (size_t)len >= x->size - x->used)
		x->bad = 1;
	else
		x->used += (size_t)len;
}

static void fmt_ms(char *dst, size_t size, int64_t ns)
{
	int64_t a = ns < 0 ? -ns : ns;

	a = (a + 500) / 1000;
	snprintf(dst, size, "%s%lld.%03lld", ns < 0 && a != 0 ? "-" : "", (long long)(a / 1000),
		 (long long)(a % 1000));
}

static void tms(struct text *x, const char *label, int64_t ns)
{
	char s[32];

	fmt_ms(s, sizeof s, ns);
	tput(x, " %s=%s", label, s);
}

static void tnone(struct text *x, const char *label)
{
	tput(x, " %s=none", label);
}

static void topt(struct text *x, const char *label, int have, int64_t ns)
{
	if (have)
		tms(x, label, ns);
	else
		tnone(x, label);
}

static const char *yesno(int yes)
{
	return yes ? "yes" : "no";
}

static int64_t frame_ns(int64_t g)
{
	return st.anchor + g * NS_NUM / NS_DEN;
}

static int64_t base_ns(void)
{
	return frame_ns((int64_t)DISCARD_FRAMES);
}

static int64_t end_rel(void)
{
	return frame_ns((int64_t)TOTAL_FRAMES) - base_ns();
}

static int64_t run_start(int ch, int i)
{
	return frame_ns(st.runs[ch][i].sf) - base_ns();
}

static int64_t run_end(int ch, int i)
{
	return frame_ns(st.runs[ch][i].ef) - base_ns();
}

static int collect(void)
{
	int n = 0, i, ch, j;
	struct item it;

	for (i = 0; i < st.nkeys; i++)
		st.items[n++] = (struct item){ st.keys[i].t - base_ns(), I_KEY, i };
	for (i = 0; i < st.nsws; i++)
		st.items[n++] = (struct item){ st.sws[i].t - base_ns(), I_SWITCH, i };
	for (i = 0; i < st.ds.ntr; i++)
		st.items[n++] = (struct item){ st.ds.tr[i].from - base_ns(), I_DIRECT, i };
	for (ch = 0; ch < CUT_CHANNELS; ch++)
		for (i = 0; i < st.nruns[ch]; i++)
			st.items[n++] = (struct item){ run_start(ch, i), I_ZERO, ch * MAX_TRANS + i };
	for (i = 1; i < n; i++) {
		it = st.items[i];
		for (j = i; j > 0 && st.items[j - 1].t > it.t; j--)
			st.items[j] = st.items[j - 1];
		st.items[j] = it;
	}
	return n;
}

static void render_transitions(struct text *x)
{
	int n = collect(), k;

	for (k = 0; k < n; k++) {
		const struct item *it = &st.items[k];
		char a[32], b[32];

		switch (it->kind) {
		case I_KEY:
			fmt_ms(a, sizeof a, st.keys[it->idx].t - base_ns());
			tput(x, "key value=%d t=%s\n", st.keys[it->idx].value, a);
			break;
		case I_SWITCH:
			fmt_ms(a, sizeof a, st.sws[it->idx].t - base_ns());
			tput(x, "switch value=%d t=%s\n", st.sws[it->idx].value, a);
			break;
		case I_DIRECT:
			fmt_ms(a, sizeof a, st.ds.tr[it->idx].from - base_ns());
			fmt_ms(b, sizeof b, st.ds.tr[it->idx].to - base_ns());
			tput(x, "direct value=%d t_from=%s t_to=%s\n", st.ds.tr[it->idx].value, a, b);
			break;
		default: {
			int ch = it->idx / MAX_TRANS, i = it->idx % MAX_TRANS;
			const struct zrun *r = &st.runs[ch][i];

			fmt_ms(a, sizeof a, run_start(ch, i));
			fmt_ms(b, sizeof b, run_end(ch, i));
			tput(x, "zero ch=%d start=%s end=%s frames=%lld%s%s\n", ch, a, b, (long long)(r->ef - r->sf),
			     r->open_start ? " open_start=1" : "", r->open_end ? " open_end=1" : "");
			break;
		}
		}
	}
}

struct ival {
	int64_t from;
	int64_t to;
	int value;
};

static int build_intervals(struct ival *iv)
{
	int64_t end = end_rel(), cur = 0, t;
	int n = 0, value = st.init_sw, i;

	for (i = 0; i < st.nsws; i++) {
		t = st.sws[i].t - base_ns();
		if (t <= 0) {
			value = st.sws[i].value;
			continue;
		}
		if (t >= end)
			break;
		iv[n++] = (struct ival){ cur, t, value };
		cur = t;
		value = st.sws[i].value;
	}
	iv[n++] = (struct ival){ cur, end, value };
	return n;
}

static void cover(int ch, int64_t a, int64_t b, int *throughout, int64_t *uncovered)
{
	int64_t covered = 0, lo, hi;
	int i;

	*throughout = 0;
	for (i = 0; i < st.nruns[ch]; i++) {
		int64_t rs = run_start(ch, i), re = run_end(ch, i);

		if (rs <= a && re >= b)
			*throughout = 1;
		lo = rs > a ? rs : a;
		hi = re < b ? re : b;
		if (hi > lo)
			covered += hi - lo;
	}
	*uncovered = (b - a) - covered;
}

static void render_intervals(struct text *x)
{
	struct ival iv[MAX_TRANS + 1];
	int n = build_intervals(iv), k, ch;

	for (k = 0; k < n; k++) {
		int through[CUT_CHANNELS];
		int64_t unc[CUT_CHANNELS];

		tput(x, "interval n=%d switch=%d", k + 1, iv[k].value);
		tms(x, "from", iv[k].from);
		tms(x, "to", iv[k].to);
		for (ch = 0; ch < CUT_CHANNELS; ch++) {
			char name[32];

			cover(ch, iv[k].from, iv[k].to, &through[ch], &unc[ch]);
			snprintf(name, sizeof name, "ch%d_cut_throughout", ch);
			tput(x, " %s=%s", name, yesno(through[ch]));
			snprintf(name, sizeof name, "ch%d_uncovered_ms", ch);
			tms(x, name, unc[ch]);
		}
		tput(x, " ch0to2_cut_throughout=%s ch3_cut_throughout=%s\n",
		     yesno(through[0] && through[1] && through[2]), yesno(through[3]));
	}
}

static int find_start(int ch, int64_t lo, int64_t hi)
{
	int i;

	for (i = 0; i < st.nruns[ch]; i++) {
		int64_t t = run_start(ch, i) + base_ns();

		if (!st.runs[ch][i].open_start && t >= lo && t < hi)
			return i;
	}
	return -1;
}

static int find_end(int ch, int64_t lo, int64_t hi)
{
	int i;

	for (i = 0; i < st.nruns[ch]; i++) {
		int64_t t = run_end(ch, i) + base_ns();

		if (!st.runs[ch][i].open_end && t >= lo && t < hi)
			return i;
	}
	return -1;
}

static int64_t frames_ns(int64_t f)
{
	return f * NS_NUM / NS_DEN;
}

static void render_spread(struct text *x, const char *what, const int64_t *frame, const int *have)
{
	int64_t worst = 0, d;
	int c;
	char name[40];

	if (!have[0] || !have[1] || !have[2] || !have[3]) {
		snprintf(name, sizeof name, "%s_max_diff_ms", what);
		tnone(x, name);
		snprintf(name, sizeof name, "%s_within_1ms", what);
		tput(x, " %s=na", name);
		return;
	}
	for (c = 0; c < 3; c++) {
		d = frame[3] - frame[c];
		if (d < 0)
			d = -d;
		if (d > worst)
			worst = d;
	}
	snprintf(name, sizeof name, "%s_max_diff_ms", what);
	tms(x, name, frames_ns(worst));
	snprintf(name, sizeof name, "%s_within_1ms", what);
	tput(x, " %s=%s", name, yesno(worst <= ONE_MS_FRAMES));
}

static int render_presses(struct text *x)
{
	int presses = 0, k, ch;

	for (k = 0; k < st.nkeys; k++) {
		int64_t tk, lo, hi = INT64_MAX, sw_t = 0, cs[CUT_CHANNELS], ce[CUT_CHANNELS];
		int64_t fs[CUT_CHANNELS], fe[CUT_CHANNELS];
		int si = -1, di = -1, j, have_s[CUT_CHANNELS], have_e[CUT_CHANNELS];

		if (st.keys[k].value != 1)
			continue;
		presses++;
		tk = st.keys[k].t;
		lo = tk - PRESS_LEAD_NS;
		for (j = k + 1; j < st.nkeys; j++)
			if (st.keys[j].value == 1) {
				hi = st.keys[j].t - PRESS_LEAD_NS;
				break;
			}
		for (j = 0; j < st.nsws && si < 0; j++)
			if (st.sws[j].t >= lo && st.sws[j].t < hi)
				si = j;
		for (j = 0; j < st.ds.ntr && di < 0; j++)
			if (st.ds.tr[j].to >= lo && st.ds.tr[j].from < hi)
				di = j;
		tput(x, "press n=%d", presses);
		tms(x, "key_down", tk - base_ns());
		if (si >= 0) {
			sw_t = st.sws[si].t;
			tput(x, " switch=%d", st.sws[si].value);
			tms(x, "switch_delay_ms", sw_t - tk);
		} else {
			tput(x, " switch=none");
			tnone(x, "switch_delay_ms");
		}
		if (st.ds.available) {
			if (di >= 0) {
				tput(x, " direct=%d", st.ds.tr[di].value);
				tms(x, "direct_from_delay_ms", st.ds.tr[di].from - tk);
				tms(x, "direct_to_delay_ms", st.ds.tr[di].to - tk);
			} else {
				tput(x, " direct=none");
				tnone(x, "direct_from_delay_ms");
				tnone(x, "direct_to_delay_ms");
			}
		}
		tput(x, "\n");
		for (ch = 0; ch < CUT_CHANNELS; ch++) {
			int a = find_start(ch, lo, hi), b = find_end(ch, lo, hi);

			have_s[ch] = a >= 0;
			have_e[ch] = b >= 0;
			cs[ch] = a >= 0 ? run_start(ch, a) + base_ns() : 0;
			ce[ch] = b >= 0 ? run_end(ch, b) + base_ns() : 0;
			fs[ch] = a >= 0 ? st.runs[ch][a].sf : 0;
			fe[ch] = b >= 0 ? st.runs[ch][b].ef : 0;
			tput(x, "press n=%d ch=%d", presses, ch);
			topt(x, "cut_start_delay_ms", have_s[ch], cs[ch] - tk);
			topt(x, "cut_to_switch_ms", have_s[ch] && si >= 0, sw_t - cs[ch]);
			topt(x, "resume_delay_ms", have_e[ch], ce[ch] - tk);
			topt(x, "resume_after_switch_ms", have_e[ch] && si >= 0, ce[ch] - sw_t);
			tput(x, "\n");
		}
		tput(x, "press n=%d ch3_vs_ch0to2", presses);
		render_spread(x, "start", fs, have_s);
		render_spread(x, "resume", fe, have_e);
		tput(x, "\n");
	}
	return presses;
}

static int render(struct text *x)
{
	char a[32], b[32];
	int presses, ch;

	tput(x, "ul9-mute-trace 1\n");
	tput(x, "geometry card=%s device=%s format=S32_LE access=interleaved channels=%d rate=%d "
		"period_frames=%lu periods=%d buffer_frames=%lu discard_ms=200 measure_ms=%d "
		"measure_frames=%lu cut_min_frames=%lu unit=ms_from_capture_start\n",
	     CARD_ID, PCM_NAME, CHANNELS, RATE, PERIOD, PERIODS, BUFFER_FRAMES, MT_SECONDS * 1000, MEASURE_FRAMES,
	     CUT_FRAMES);
	if (st.ds.available)
		tput(x, "sources input=%s direct=available label=%s\n", st.input, DIRECT_LABEL);
	else
		tput(x, "sources input=%s direct=unavailable reason=%s\n", st.input, st.ds.reason ? st.ds.reason : "unknown");
	tput(x, "anchor method=read_return_minus_avail");
	tms(x, "uncertainty_ms", st.unc);
	tms(x, "spread_ms", st.o_max - st.o_min);
	tput(x, " reads=%lu\n", MEASURE_READS);
	fmt_ms(a, sizeof a, st.init_sw_t - base_ns());
	tput(x, "initial switch value=%d t=%s\n", st.init_sw, a);
	if (st.ds.available) {
		fmt_ms(a, sizeof a, st.ds.init_from - base_ns());
		fmt_ms(b, sizeof b, st.ds.init_to - base_ns());
		tput(x, "initial direct value=%d t_from=%s t_to=%s\n", st.ds.init_value, a, b);
		tput(x, "direct reads=%lu failed=%lu stalled=%s active_low=%s", st.ds.reads, st.ds.failed,
		     yesno(st.ds.stalled), yesno(st.ds.active_low));
		tms(x, "max_sample_gap_ms", st.ds.max_gap);
		tms(x, "max_read_ms", st.ds.max_read);
		tput(x, "\n");
	}
	render_transitions(x);
	for (ch = CUT_CHANNELS; ch < CHANNELS; ch++)
		tput(x, "channel ch=%d always_zero=%s\n", ch, yesno(!st.nonzero[ch]));
	render_intervals(x);
	presses = render_presses(x);
	tput(x, "complete presses=%d key_events=%d switch_events=%d direct_transitions=%d\n", presses, st.nkeys,
	     st.nsws, st.ds.ntr);
	return x->bad ? -1 : (int)x->used;
}

static int emit(FILE *out, FILE *err)
{
	struct text x = { report, sizeof report, 0, 0 };
	int len;

	hold_signals();
	len = render(&x);
	if (len < 0) {
		wipe();
		return refuse(err, "report does not fit", 0);
	}
	if (fwrite(report, 1, (size_t)len, out) != (size_t)len || fflush(out) != 0) {
		wipe();
		return refuse(err, "write failed", errno);
	}
	wipe();
	return 0;
}

static int ul9_run(int argc, FILE *out, FILE *err)
{
	int rc;

	if (argc != 1) {
		fprintf(err, "usage: ul9-mute-trace\n");
		return 2;
	}
	if (harden(err) != 0)
		return 1;
	dstop = 0;
	dlive = 0;
	if (check_identity(err) != 0 || open_inputs(err) != 0) {
		alarm(0);
		close_inputs();
		return 1;
	}
	direct_probe();
#ifdef MT_THREADS
	direct_start();
#endif
	rc = capture(err);
	direct_stop();
	close_inputs();
	alarm(0);
	if (rc != 0)
		return 1;
	pthread_mutex_lock(&dmx);
	st.ds = st.d;
	pthread_mutex_unlock(&dmx);
	if (st.ds.overflow) {
		refuse(err, "too many direct transitions", MAX_TRANS);
		return 1;
	}
	return emit(out, err) == 0 ? 0 : 1;
}

int ul9_main(int argc, char **argv, FILE *out, FILE *err)
{
	int rc;

	(void)argv;
	wipe();
	rc = ul9_run(argc, out, err);
	wipe();
	return rc;
}

#ifndef UL9_TEST
int main(int argc, char **argv)
{
	return ul9_main(argc, argv, stdout, stderr);
}
#endif
