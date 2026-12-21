#define _GNU_SOURCE
#include <errno.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/prctl.h>
#include <sys/resource.h>
#include <time.h>
#include <unistd.h>
#ifdef UL9_FAKE_ALSA
#include "ul9-energy-fake.h"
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

#define CTL_NAME "hw:0"
#define PCM_NAME "hw:0,9"
#define CARD_ID "mt-snd-card"
#define PCM_TOKEN "UL9"
#define CARD_INDEX 0
#define PCM_DEVICE 9
#define SUBDEVICE 0
#define SUBDEVICE_ANY (-1)
#define CHANNELS 6
#define RATE 96000
#define PERIOD 960UL
#define PERIODS 4
#define DISCARD_READS 20UL
#define MEASURE_READS 100UL
#define TOTAL_READS (DISCARD_READS + MEASURE_READS)
#define MEASURE_FRAMES (MEASURE_READS * PERIOD)
#define WAIT_MS 500
#define DEADLINE_NS 1500000000LL
#define ALARM_SECONDS 5
#define REPORT_MAX 1024

_Static_assert(DISCARD_READS * PERIOD * 1000UL == 200UL * RATE, "discard is 200 ms");
_Static_assert(MEASURE_FRAMES == RATE, "measurement is one second");
_Static_assert(PERIOD * PERIODS * CHANNELS * 4 % 64 == 0, "buffer is a multiple of 64 bytes");
_Static_assert(PERIOD * PERIODS * CHANNELS * 4 <= 262144, "buffer is at most 256 KiB");

typedef unsigned __int128 u128;

struct channel {
	int64_t sum;
	u128 square;
	uint32_t zeros;
	uint32_t clips;
};

static const int handled[] = { SIGINT, SIGTERM, SIGHUP, SIGQUIT, SIGALRM };

static int32_t scratch[PERIOD * CHANNELS];
static struct channel acc[CHANNELS];

static void wipe(void)
{
	explicit_bzero(scratch, sizeof scratch);
	explicit_bzero(acc, sizeof acc);
}

static void scrub(void)
{
	explicit_bzero(scratch, sizeof scratch);
}

static void on_signal(int sig)
{
	static const char interrupted[] = "ul9-energy: refused: interrupted\n";
	static const char timed_out[] = "ul9-energy: refused: run time limit exceeded\n";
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
	fprintf(err, "ul9-energy: refused: %s (%ld)\n", what, code);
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

static void accumulate(const int32_t *samples)
{
	unsigned long frame;
	unsigned ch;

	for (frame = 0; frame < PERIOD; frame++) {
		for (ch = 0; ch < CHANNELS; ch++) {
			int32_t v = samples[frame * CHANNELS + ch];
			struct channel *a = &acc[ch];

			a->sum += v;
			a->square += (u128)((int64_t)v * v);
			a->zeros += v == 0;
			a->clips += v == INT32_MAX || v == INT32_MIN;
		}
	}
}

static int read_periods(snd_pcm_t *pcm, FILE *err)
{
	snd_pcm_sframes_t n;
	snd_pcm_state_t state;
	int64_t deadline, last, now;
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
		if (now_ns(&now) != 0) {
			refuse(err, "clock read failed", 0);
			goto out;
		}
		if (now < last) {
			refuse(err, "clock went backwards", 0);
			goto out;
		}
		if (now >= deadline) {
			refuse(err, "deadline exceeded", 0);
			goto out;
		}
		last = now;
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
		if (n == (snd_pcm_sframes_t)PERIOD && state == SND_PCM_STATE_RUNNING && i >= DISCARD_READS)
			accumulate(scratch);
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
		if (now_ns(&now) != 0) {
			refuse(err, "clock read failed", 0);
			goto out;
		}
		if (now < last) {
			refuse(err, "clock went backwards", 0);
			goto out;
		}
		if (now > deadline) {
			refuse(err, "deadline exceeded", 0);
			goto out;
		}
		last = now;
	}
	ret = 0;
out:
	scrub();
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

static u128 isqrt(u128 n)
{
	u128 bit = (u128)1 << 126;
	u128 root = 0;

	while (bit > n)
		bit >>= 2;
	while (bit) {
		if (n >= root + bit) {
			n -= root + bit;
			root = (root >> 1) + bit;
		} else {
			root >>= 1;
		}
		bit >>= 2;
	}
	return root;
}

static int render(char *text, size_t size)
{
	size_t used;
	int len;
	unsigned ch;

	len = snprintf(text, size,
		       "ul9-energy 1\n"
		       "geometry card=%s device=%s format=S32_LE access=interleaved channels=%d rate=%d "
		       "period_frames=%lu periods=%d buffer_frames=%lu discard_ms=200 measure_ms=1000 "
		       "measure_frames=%lu unit=s32_count\n",
		       CARD_ID, PCM_NAME, CHANNELS, RATE, PERIOD, PERIODS, PERIOD * PERIODS, MEASURE_FRAMES);
	if (len < 0 || (size_t)len >= size)
		return -1;
	used = (size_t)len;
	for (ch = 0; ch < CHANNELS; ch++) {
		const struct channel *a = &acc[ch];
		u128 numer = (u128)MEASURE_FRAMES * a->square - (u128)((__int128)a->sum * a->sum);
		uint64_t mag = a->sum < 0 ? 0 - (uint64_t)a->sum : (uint64_t)a->sum;
		uint64_t rms = (uint64_t)(isqrt(numer * 1000000) / MEASURE_FRAMES);
		uint64_t dc = mag * 1000 / MEASURE_FRAMES;

		len = snprintf(text + used, size - used,
			       "channel index=%u rms=%llu.%03llu dc=%s%llu.%03llu zeros=%u clips=%u\n",
			       ch, (unsigned long long)(rms / 1000), (unsigned long long)(rms % 1000),
			       a->sum < 0 && dc != 0 ? "-" : "",
			       (unsigned long long)(dc / 1000), (unsigned long long)(dc % 1000),
			       a->zeros, a->clips);
		if (len < 0 || (size_t)len >= size - used)
			return -1;
		used += (size_t)len;
	}
	len = snprintf(text + used, size - used, "complete channels=%d\n", CHANNELS);
	if (len < 0 || (size_t)len >= size - used)
		return -1;
	return (int)(used + (size_t)len);
}

static int emit(FILE *out, FILE *err)
{
	char text[REPORT_MAX];
	int len;

	hold_signals();
	len = render(text, sizeof text);
	wipe();
	if (len < 0)
		return refuse(err, "report does not fit", 0);
	if (fwrite(text, 1, (size_t)len, out) != (size_t)len || fflush(out) != 0)
		return refuse(err, "write failed", errno);
	return 0;
}

static int ul9_run(int argc, FILE *out, FILE *err)
{
	if (argc != 1) {
		fprintf(err, "usage: ul9-energy\n");
		return 2;
	}
	if (harden(err) != 0)
		return 1;
	if (check_identity(err) != 0 || capture(err) != 0) {
		alarm(0);
		return 1;
	}
	alarm(0);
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
