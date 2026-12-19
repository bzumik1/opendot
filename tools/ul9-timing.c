// SPDX-License-Identifier: GPL-2.0-only
#define _GNU_SOURCE
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <time.h>
#ifdef UL9_FAKE_ALSA
#include "ul9-timing-fake.h"
#else
#include <alsa/asoundlib.h>
#endif

#define CTL_NAME "hw:0"
#define PCM_NAME "hw:0,9"
#define CARD_ID "mt-snd-card"
#define PCM_TOKEN "UL9"
#define PCM_DEVICE 9
#define CHANNELS 6
#define RATE 96000
#define PERIODS 4
#define MAX_PERIOD 4800
#define MAX_READS 16
#define WAIT_MS 500
#define RUN_LIMIT_NS 5000000000LL

struct geometry {
	unsigned long period;
	unsigned long buffer;
};

struct sample {
	int64_t before;
	int64_t status;
	int64_t after;
	int64_t trigger;
	unsigned long avail;
	unsigned long avail_max;
	long delay;
};

static int32_t scratch[MAX_PERIOD * CHANNELS];
static struct sample samples[MAX_READS];
static int64_t start_before;
static int64_t start_after;

static void scrub(void)
{
	explicit_bzero(scratch, sizeof scratch);
}

static int refuse(FILE *err, const char *what, long code)
{
	fprintf(err, "ul9-timing: refused: %s (%ld)\n", what, code);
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

static int stamp_ns(const struct timespec *ts, int64_t *out)
{
	if (ts->tv_sec < 0 || ts->tv_nsec < 0 || ts->tv_nsec >= 1000000000L)
		return -1;
	if (ts->tv_sec == 0 && ts->tv_nsec == 0)
		return -1;
	*out = (int64_t)ts->tv_sec * 1000000000LL + ts->tv_nsec;
	return 0;
}

static int parse_count(const char *s, unsigned long max, unsigned long *out)
{
	unsigned long v = 0;
	size_t n = 0;

	if (s[0] < '1' || s[0] > '9')
		return -1;
	for (; s[n]; n++) {
		if (s[n] < '0' || s[n] > '9' || n >= 5)
			return -1;
		v = v * 10 + (unsigned long)(s[n] - '0');
	}
	if (v > max)
		return -1;
	*out = v;
	return 0;
}

static int token_match(const char *s)
{
	size_t n = strlen(PCM_TOKEN);

	if (!s || strncmp(s, PCM_TOKEN, n) != 0)
		return 0;
	return !((s[n] >= '0' && s[n] <= '9') || (s[n] >= 'A' && s[n] <= 'Z') ||
		 (s[n] >= 'a' && s[n] <= 'z') || s[n] == '_');
}

static int check_identity(FILE *err)
{
	snd_ctl_t *ctl = NULL;
	snd_ctl_card_info_t *card = NULL;
	snd_pcm_info_t *pcm = NULL;
	const char *id, *name;
	int ret = -1;

	if (step(err, "open control hw:0", snd_ctl_open(&ctl, CTL_NAME, 0)))
		return -1;
	if (step(err, "allocate card info", snd_ctl_card_info_malloc(&card)))
		goto out;
	if (step(err, "allocate pcm info", snd_pcm_info_malloc(&pcm)))
		goto out;
	if (step(err, "read card info", snd_ctl_card_info(ctl, card)))
		goto out;
	id = snd_ctl_card_info_get_id(card);
	name = snd_ctl_card_info_get_name(card);
	if (!(id && strcmp(id, CARD_ID) == 0) && !(name && strcmp(name, CARD_ID) == 0)) {
		refuse(err, "card 0 is not mt-snd-card", 0);
		goto out;
	}
	snd_pcm_info_set_device(pcm, PCM_DEVICE);
	snd_pcm_info_set_subdevice(pcm, 0);
	snd_pcm_info_set_stream(pcm, SND_PCM_STREAM_CAPTURE);
	if (step(err, "read capture pcm info of device 9", snd_ctl_pcm_info(ctl, pcm)))
		goto out;
	if (!token_match(snd_pcm_info_get_id(pcm)) && !token_match(snd_pcm_info_get_name(pcm))) {
		refuse(err, "capture device 9 is not UL9", 0);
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

static int configure(snd_pcm_t *pcm, unsigned long period, struct geometry *g, FILE *err)
{
	snd_pcm_hw_params_t *hw = NULL;
	snd_pcm_sw_params_t *sw = NULL;
	snd_pcm_access_t access;
	snd_pcm_format_t format;
	snd_pcm_tstamp_t tmode;
	snd_pcm_tstamp_type_t ttype;
	snd_pcm_uframes_t got_period, got_buffer;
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
	if (step(err, "set period size", snd_pcm_hw_params_set_period_size(pcm, hw, period, 0)))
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
	if (snd_pcm_hw_params_get_period_size(hw, &got_period, &dir) < 0 || got_period != period || dir != 0) {
		refuse(err, "period size differs from the request", 0);
		goto out;
	}
	if (snd_pcm_hw_params_get_periods(hw, &periods, &dir) < 0 || periods != PERIODS || dir != 0) {
		refuse(err, "period count differs from the request", 0);
		goto out;
	}
	if (snd_pcm_hw_params_get_buffer_size(hw, &got_buffer) < 0 || got_buffer != period * PERIODS) {
		refuse(err, "buffer size differs from the request", 0);
		goto out;
	}
	if (step(err, "read sw params", snd_pcm_sw_params_current(pcm, sw)))
		goto out;
	if (step(err, "enable timestamps", snd_pcm_sw_params_set_tstamp_mode(pcm, sw, SND_PCM_TSTAMP_ENABLE)))
		goto out;
	if (step(err, "select monotonic timestamps",
		 snd_pcm_sw_params_set_tstamp_type(pcm, sw, SND_PCM_TSTAMP_TYPE_MONOTONIC)))
		goto out;
	if (step(err, "set avail min", snd_pcm_sw_params_set_avail_min(pcm, sw, period)))
		goto out;
	if (step(err, "install sw params", snd_pcm_sw_params(pcm, sw)))
		goto out;
	if (step(err, "read back sw params", snd_pcm_sw_params_current(pcm, sw)))
		goto out;
	if (snd_pcm_sw_params_get_tstamp_mode(sw, &tmode) < 0 || tmode != SND_PCM_TSTAMP_ENABLE) {
		refuse(err, "timestamps are not enabled", 0);
		goto out;
	}
	if (snd_pcm_sw_params_get_tstamp_type(sw, &ttype) < 0 || ttype != SND_PCM_TSTAMP_TYPE_MONOTONIC) {
		refuse(err, "timestamps are not monotonic", 0);
		goto out;
	}
	g->period = got_period;
	g->buffer = got_buffer;
	ret = 0;
out:
	if (sw)
		snd_pcm_sw_params_free(sw);
	if (hw)
		snd_pcm_hw_params_free(hw);
	return ret;
}

static int read_periods(snd_pcm_t *pcm, unsigned long period, unsigned long reads,
			const struct geometry *g, FILE *err)
{
	snd_pcm_status_t *st = NULL;
	snd_htimestamp_t hts, tts;
	snd_pcm_sframes_t n;
	unsigned long i;
	int64_t prev = 0;
	int rc, ret = -1;

	if (step(err, "allocate status", snd_pcm_status_malloc(&st)))
		return -1;
	if (step(err, "prepare", snd_pcm_prepare(pcm)))
		goto out;
	if (now_ns(&start_before) != 0) {
		refuse(err, "clock read failed", 0);
		goto out;
	}
	if (step(err, "start", snd_pcm_start(pcm)))
		goto out;
	if (now_ns(&start_after) != 0 || start_after < start_before) {
		refuse(err, "clock read failed or went backwards", 0);
		goto out;
	}
	for (i = 0; i < reads; i++) {
		struct sample *s = &samples[i];
		snd_pcm_state_t state;

		rc = snd_pcm_wait(pcm, WAIT_MS);
		if (rc == 0) {
			refuse(err, "wait timed out", 0);
			goto out;
		}
		if (rc < 0) {
			refuse(err, rc == -EPIPE ? "xrun while waiting" : "wait failed", rc);
			goto out;
		}
		if (now_ns(&s->before) != 0) {
			refuse(err, "clock read failed", 0);
			goto out;
		}
		rc = snd_pcm_status(pcm, st);
		if (now_ns(&s->after) != 0) {
			refuse(err, "clock read failed", 0);
			goto out;
		}
		if (step(err, "status", rc))
			goto out;
		if (s->after < s->before || s->before < start_after) {
			refuse(err, "clock went backwards", 0);
			goto out;
		}
		if (s->after - start_before > RUN_LIMIT_NS) {
			refuse(err, "run time limit exceeded", 0);
			goto out;
		}
		state = snd_pcm_status_get_state(st);
		if (state == SND_PCM_STATE_XRUN) {
			refuse(err, "xrun", state);
			goto out;
		}
		if (state != SND_PCM_STATE_RUNNING) {
			refuse(err, "pcm is not running", state);
			goto out;
		}
		snd_pcm_status_get_htstamp(st, &hts);
		snd_pcm_status_get_trigger_htstamp(st, &tts);
		if (stamp_ns(&hts, &s->status) != 0) {
			refuse(err, "status timestamp missing or invalid", 0);
			goto out;
		}
		if (stamp_ns(&tts, &s->trigger) != 0) {
			refuse(err, "trigger timestamp missing or invalid", 0);
			goto out;
		}
		if (s->status < prev) {
			refuse(err, "status timestamp went backwards", 0);
			goto out;
		}
		prev = s->status;
		s->avail = snd_pcm_status_get_avail(st);
		s->avail_max = snd_pcm_status_get_avail_max(st);
		s->delay = snd_pcm_status_get_delay(st);
		if (s->avail > g->buffer || s->avail_max > g->buffer) {
			refuse(err, "avail exceeds the buffer", 0);
			goto out;
		}
		scrub();
		n = snd_pcm_readi(pcm, scratch, period);
		scrub();
		if (n == -EPIPE) {
			refuse(err, "xrun while reading", n);
			goto out;
		}
		if (n < 0) {
			refuse(err, "read failed", n);
			goto out;
		}
		if ((unsigned long)n != period) {
			refuse(err, "partial read", n);
			goto out;
		}
	}
	ret = 0;
out:
	scrub();
	snd_pcm_status_free(st);
	return ret;
}

static int capture(unsigned long period, unsigned long reads, struct geometry *g, FILE *err)
{
	snd_pcm_t *pcm = NULL;
	int ret;

	if (step(err, "open hw:0,9 capture", snd_pcm_open(&pcm, PCM_NAME, SND_PCM_STREAM_CAPTURE, SND_PCM_NONBLOCK)))
		return -1;
	ret = configure(pcm, period, g, err);
	if (ret == 0)
		ret = read_periods(pcm, period, reads, g, err);
	if (snd_pcm_close(pcm) < 0 && ret == 0)
		ret = refuse(err, "close pcm", 0);
	scrub();
	return ret;
}

static void report(FILE *out, const struct geometry *g, unsigned long reads)
{
	unsigned long i;

	fprintf(out, "ul9-timing 1\n");
	fprintf(out,
		"geometry card=%s device=%s format=S32_LE access=interleaved channels=%d rate=%d "
		"period_frames=%lu periods=%d buffer_frames=%lu tstamp=monotonic\n",
		CARD_ID, PCM_NAME, CHANNELS, RATE, g->period, PERIODS, g->buffer);
	fprintf(out, "start before_ns=%lld after_ns=%lld\n", (long long)start_before, (long long)start_after);
	for (i = 0; i < reads; i++) {
		const struct sample *s = &samples[i];

		fprintf(out,
			"period index=%lu before_ns=%lld status_ns=%lld after_ns=%lld trigger_ns=%lld "
			"avail=%lu avail_max=%lu delay=%ld\n",
			i, (long long)s->before, (long long)s->status, (long long)s->after,
			(long long)s->trigger, s->avail, s->avail_max, s->delay);
	}
	fprintf(out, "complete reads=%lu\n", reads);
}

static int ul9_run(int argc, char **argv, FILE *out, FILE *err)
{
	struct geometry g = { 0, 0 };
	unsigned long period, reads;

	if (argc != 3 || parse_count(argv[1], MAX_PERIOD, &period) != 0 ||
	    parse_count(argv[2], MAX_READS, &reads) != 0) {
		fprintf(err, "usage: ul9-timing PERIOD_FRAMES(1-%d) READS(1-%d)\n", MAX_PERIOD, MAX_READS);
		return 2;
	}
	memset(samples, 0, sizeof samples);
	if (check_identity(err) != 0)
		return 1;
	if (capture(period, reads, &g, err) != 0)
		return 1;
	report(out, &g, reads);
	return 0;
}

int ul9_main(int argc, char **argv, FILE *out, FILE *err)
{
	int rc;

	scrub();
	rc = ul9_run(argc, argv, out, err);
	scrub();
	return rc;
}

#ifndef UL9_TEST
int main(int argc, char **argv)
{
	return ul9_main(argc, argv, stdout, stderr);
}
#endif
