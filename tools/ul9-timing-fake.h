// SPDX-License-Identifier: GPL-2.0-only
#ifndef UL9_TIMING_FAKE_H
#define UL9_TIMING_FAKE_H

#include <errno.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

typedef unsigned long snd_pcm_uframes_t;
typedef long snd_pcm_sframes_t;
typedef struct timespec snd_htimestamp_t;

typedef enum { SND_PCM_STREAM_PLAYBACK, SND_PCM_STREAM_CAPTURE } snd_pcm_stream_t;
typedef enum { SND_PCM_ACCESS_MMAP_INTERLEAVED, SND_PCM_ACCESS_RW_INTERLEAVED = 3 } snd_pcm_access_t;
typedef enum { SND_PCM_FORMAT_S16_LE = 2, SND_PCM_FORMAT_S32_LE = 10 } snd_pcm_format_t;
typedef enum { SND_PCM_TSTAMP_NONE, SND_PCM_TSTAMP_ENABLE } snd_pcm_tstamp_t;
typedef enum { SND_PCM_TSTAMP_TYPE_GETTIMEOFDAY, SND_PCM_TSTAMP_TYPE_MONOTONIC } snd_pcm_tstamp_type_t;
typedef enum {
	SND_PCM_STATE_OPEN,
	SND_PCM_STATE_SETUP,
	SND_PCM_STATE_PREPARED,
	SND_PCM_STATE_RUNNING,
	SND_PCM_STATE_XRUN,
	SND_PCM_STATE_DRAINING,
	SND_PCM_STATE_PAUSED,
	SND_PCM_STATE_SUSPENDED
} snd_pcm_state_t;

#define SND_PCM_NONBLOCK 1

enum fake_fn {
	F_CTL_OPEN,
	F_CARD_INFO,
	F_PCM_INFO,
	F_CTL_CLOSE,
	F_PCM_OPEN,
	F_HW_ANY,
	F_SET_ACCESS,
	F_SET_FORMAT,
	F_SET_CHANNELS,
	F_SET_RATE,
	F_SET_PERIOD,
	F_SET_PERIODS,
	F_HW_INSTALL,
	F_SW_CURRENT,
	F_SET_TMODE,
	F_SET_TTYPE,
	F_SET_AVAIL,
	F_SW_INSTALL,
	F_PREPARE,
	F_START,
	F_STATUS,
	F_PCM_CLOSE,
	F_FN_COUNT
};

enum fake_ts {
	TS_OK,
	TS_STATUS_ZERO,
	TS_STATUS_BAD_NSEC,
	TS_TRIGGER_ZERO,
	TS_STATUS_BACKWARDS
};

#define FAKE_STEPS 16
#define FAKE_UNSET (-1L)

struct fake_step {
	int wait;
	long read;
	int state;
	unsigned long avail;
	unsigned long avail_max;
	long delay;
	int ts;
	int64_t advance_ns;
};

struct fake_state {
	int fail[F_FN_COUNT];
	const char *card_id;
	const char *card_name;
	const char *pcm_id;
	const char *pcm_name;
	long ov_access;
	long ov_format;
	long ov_channels;
	long ov_rate;
	long ov_rate_dir;
	long ov_period;
	long ov_period_dir;
	long ov_periods;
	long ov_periods_dir;
	long ov_buffer;
	long ov_tmode;
	long ov_ttype;
	struct fake_step step[FAKE_STEPS];
	int status_calls;
	int wait_calls;
	int read_calls;
	int64_t now_ns;
	int clock_calls;
	int clock_fail_at;
	int clock_back_at;
	int bad_clock_id;
	int ctl_opens;
	int pcm_opens;
	int pcm_start_calls;
	int live_handles;
	int live_objects;
	int calls;
	char ctl_name[32];
	char pcm_name_opened[32];
	snd_pcm_stream_t pcm_stream;
	int pcm_mode;
	unsigned long period;
	int64_t period_ns;
	int64_t last_status_ns;
	int64_t status_stamp;
};

static struct fake_state fake;

typedef struct { int unused; } snd_ctl_t;
typedef struct { int unused; } snd_ctl_card_info_t;
typedef struct { unsigned device; unsigned subdevice; snd_pcm_stream_t stream; } snd_pcm_info_t;
typedef struct { int unused; } snd_pcm_t;
typedef struct {
	snd_pcm_access_t access;
	snd_pcm_format_t format;
	unsigned channels;
	unsigned rate;
	unsigned long period;
	unsigned periods;
} snd_pcm_hw_params_t;
typedef struct {
	snd_pcm_tstamp_t tmode;
	snd_pcm_tstamp_type_t ttype;
	unsigned long avail_min;
} snd_pcm_sw_params_t;
typedef struct { int unused; } snd_pcm_status_t;

static inline void fake_reset(unsigned long period)
{
	int i;

	memset(&fake, 0, sizeof fake);
	fake.card_id = "mt-snd-card";
	fake.card_name = "mt-snd-card";
	fake.pcm_id = "UL9";
	fake.pcm_name = "UL9 (*)";
	fake.ov_access = FAKE_UNSET;
	fake.ov_format = FAKE_UNSET;
	fake.ov_channels = FAKE_UNSET;
	fake.ov_rate = FAKE_UNSET;
	fake.ov_rate_dir = FAKE_UNSET;
	fake.ov_period = FAKE_UNSET;
	fake.ov_period_dir = FAKE_UNSET;
	fake.ov_periods = FAKE_UNSET;
	fake.ov_periods_dir = FAKE_UNSET;
	fake.ov_buffer = FAKE_UNSET;
	fake.ov_tmode = FAKE_UNSET;
	fake.ov_ttype = FAKE_UNSET;
	fake.now_ns = 1000000000;
	fake.clock_fail_at = -1;
	fake.clock_back_at = -1;
	fake.period = period;
	fake.period_ns = (int64_t)period * 1000000000 / 96000;
	for (i = 0; i < FAKE_STEPS; i++) {
		fake.step[i].wait = 1;
		fake.step[i].read = (long)period;
		fake.step[i].state = SND_PCM_STATE_RUNNING;
		fake.step[i].avail = period;
		fake.step[i].avail_max = period;
		fake.step[i].delay = 0;
	}
}

static inline int fake_clock_gettime(clockid_t id, struct timespec *ts)
{
	int64_t t;

	if (id != CLOCK_MONOTONIC)
		fake.bad_clock_id = 1;
	if (fake.clock_calls++ == fake.clock_fail_at)
		return -1;
	t = fake.now_ns;
	if (fake.clock_calls - 1 == fake.clock_back_at)
		t -= 5000;
	ts->tv_sec = t / 1000000000;
	ts->tv_nsec = t % 1000000000;
	fake.now_ns += 1000;
	return 0;
}

#define clock_gettime fake_clock_gettime

static inline int fake_gate(enum fake_fn fn)
{
	fake.calls++;
	return fake.fail[fn];
}

static inline int snd_ctl_open(snd_ctl_t **ctl, const char *name, int mode)
{
	static snd_ctl_t handle;
	int rc = fake_gate(F_CTL_OPEN);

	(void)mode;
	fake.ctl_opens++;
	strncpy(fake.ctl_name, name, sizeof fake.ctl_name - 1);
	if (rc)
		return rc;
	fake.live_handles++;
	*ctl = &handle;
	return 0;
}

static inline int snd_ctl_close(snd_ctl_t *ctl)
{
	(void)ctl;
	fake.live_handles--;
	return fake_gate(F_CTL_CLOSE);
}

static inline int snd_ctl_card_info_malloc(snd_ctl_card_info_t **p)
{
	*p = calloc(1, sizeof **p);
	fake.live_objects++;
	return *p ? 0 : -ENOMEM;
}

static inline void snd_ctl_card_info_free(snd_ctl_card_info_t *p)
{
	fake.live_objects--;
	free(p);
}

static inline int snd_ctl_card_info(snd_ctl_t *ctl, snd_ctl_card_info_t *info)
{
	(void)ctl;
	(void)info;
	return fake_gate(F_CARD_INFO);
}

static inline const char *snd_ctl_card_info_get_id(const snd_ctl_card_info_t *info)
{
	(void)info;
	return fake.card_id;
}

static inline const char *snd_ctl_card_info_get_name(const snd_ctl_card_info_t *info)
{
	(void)info;
	return fake.card_name;
}

static inline int snd_pcm_info_malloc(snd_pcm_info_t **p)
{
	*p = calloc(1, sizeof **p);
	fake.live_objects++;
	return *p ? 0 : -ENOMEM;
}

static inline void snd_pcm_info_free(snd_pcm_info_t *p)
{
	fake.live_objects--;
	free(p);
}

static inline void snd_pcm_info_set_device(snd_pcm_info_t *p, unsigned v)
{
	p->device = v;
}

static inline void snd_pcm_info_set_subdevice(snd_pcm_info_t *p, unsigned v)
{
	p->subdevice = v;
}

static inline void snd_pcm_info_set_stream(snd_pcm_info_t *p, snd_pcm_stream_t v)
{
	p->stream = v;
}

static inline int snd_ctl_pcm_info(snd_ctl_t *ctl, snd_pcm_info_t *info)
{
	(void)ctl;
	if (info->device != 9 || info->subdevice != 0 || info->stream != SND_PCM_STREAM_CAPTURE)
		return -ENOENT;
	return fake_gate(F_PCM_INFO);
}

static inline const char *snd_pcm_info_get_id(const snd_pcm_info_t *info)
{
	(void)info;
	return fake.pcm_id;
}

static inline const char *snd_pcm_info_get_name(const snd_pcm_info_t *info)
{
	(void)info;
	return fake.pcm_name;
}

static inline int snd_pcm_open(snd_pcm_t **pcm, const char *name, snd_pcm_stream_t stream, int mode)
{
	static snd_pcm_t handle;
	int rc = fake_gate(F_PCM_OPEN);

	fake.pcm_opens++;
	strncpy(fake.pcm_name_opened, name, sizeof fake.pcm_name_opened - 1);
	fake.pcm_stream = stream;
	fake.pcm_mode = mode;
	if (rc)
		return rc;
	fake.live_handles++;
	*pcm = &handle;
	return 0;
}

static inline int snd_pcm_close(snd_pcm_t *pcm)
{
	(void)pcm;
	fake.live_handles--;
	return fake_gate(F_PCM_CLOSE);
}

static inline int snd_pcm_hw_params_malloc(snd_pcm_hw_params_t **p)
{
	*p = calloc(1, sizeof **p);
	fake.live_objects++;
	return *p ? 0 : -ENOMEM;
}

static inline void snd_pcm_hw_params_free(snd_pcm_hw_params_t *p)
{
	fake.live_objects--;
	free(p);
}

static inline int snd_pcm_hw_params_any(snd_pcm_t *pcm, snd_pcm_hw_params_t *p)
{
	(void)pcm;
	(void)p;
	return fake_gate(F_HW_ANY);
}

static inline int snd_pcm_hw_params_set_access(snd_pcm_t *pcm, snd_pcm_hw_params_t *p, snd_pcm_access_t v)
{
	(void)pcm;
	p->access = v;
	return fake_gate(F_SET_ACCESS);
}

static inline int snd_pcm_hw_params_set_format(snd_pcm_t *pcm, snd_pcm_hw_params_t *p, snd_pcm_format_t v)
{
	(void)pcm;
	p->format = v;
	return fake_gate(F_SET_FORMAT);
}

static inline int snd_pcm_hw_params_set_channels(snd_pcm_t *pcm, snd_pcm_hw_params_t *p, unsigned v)
{
	(void)pcm;
	p->channels = v;
	return fake_gate(F_SET_CHANNELS);
}

static inline int snd_pcm_hw_params_set_rate(snd_pcm_t *pcm, snd_pcm_hw_params_t *p, unsigned v, int dir)
{
	(void)pcm;
	(void)dir;
	p->rate = v;
	return fake_gate(F_SET_RATE);
}

static inline int snd_pcm_hw_params_set_period_size(snd_pcm_t *pcm, snd_pcm_hw_params_t *p, snd_pcm_uframes_t v, int dir)
{
	(void)pcm;
	(void)dir;
	p->period = v;
	return fake_gate(F_SET_PERIOD);
}

static inline int snd_pcm_hw_params_set_periods(snd_pcm_t *pcm, snd_pcm_hw_params_t *p, unsigned v, int dir)
{
	(void)pcm;
	(void)dir;
	p->periods = v;
	return fake_gate(F_SET_PERIODS);
}

static inline int snd_pcm_hw_params(snd_pcm_t *pcm, snd_pcm_hw_params_t *p)
{
	(void)pcm;
	(void)p;
	return fake_gate(F_HW_INSTALL);
}

static inline int snd_pcm_hw_params_get_access(const snd_pcm_hw_params_t *p, snd_pcm_access_t *v)
{
	*v = fake.ov_access != FAKE_UNSET ? (snd_pcm_access_t)fake.ov_access : p->access;
	return 0;
}

static inline int snd_pcm_hw_params_get_format(const snd_pcm_hw_params_t *p, snd_pcm_format_t *v)
{
	*v = fake.ov_format != FAKE_UNSET ? (snd_pcm_format_t)fake.ov_format : p->format;
	return 0;
}

static inline int snd_pcm_hw_params_get_channels(const snd_pcm_hw_params_t *p, unsigned *v)
{
	*v = fake.ov_channels != FAKE_UNSET ? (unsigned)fake.ov_channels : p->channels;
	return 0;
}

static inline int snd_pcm_hw_params_get_rate(const snd_pcm_hw_params_t *p, unsigned *v, int *dir)
{
	*v = fake.ov_rate != FAKE_UNSET ? (unsigned)fake.ov_rate : p->rate;
	*dir = fake.ov_rate_dir != FAKE_UNSET ? (int)fake.ov_rate_dir : 0;
	return 0;
}

static inline int snd_pcm_hw_params_get_period_size(const snd_pcm_hw_params_t *p, snd_pcm_uframes_t *v, int *dir)
{
	*v = fake.ov_period != FAKE_UNSET ? (unsigned long)fake.ov_period : p->period;
	*dir = fake.ov_period_dir != FAKE_UNSET ? (int)fake.ov_period_dir : 0;
	return 0;
}

static inline int snd_pcm_hw_params_get_periods(const snd_pcm_hw_params_t *p, unsigned *v, int *dir)
{
	*v = fake.ov_periods != FAKE_UNSET ? (unsigned)fake.ov_periods : p->periods;
	*dir = fake.ov_periods_dir != FAKE_UNSET ? (int)fake.ov_periods_dir : 0;
	return 0;
}

static inline int snd_pcm_hw_params_get_buffer_size(const snd_pcm_hw_params_t *p, snd_pcm_uframes_t *v)
{
	*v = fake.ov_buffer != FAKE_UNSET ? (unsigned long)fake.ov_buffer : p->period * p->periods;
	return 0;
}

static inline int snd_pcm_sw_params_malloc(snd_pcm_sw_params_t **p)
{
	*p = calloc(1, sizeof **p);
	fake.live_objects++;
	return *p ? 0 : -ENOMEM;
}

static inline void snd_pcm_sw_params_free(snd_pcm_sw_params_t *p)
{
	fake.live_objects--;
	free(p);
}

static inline int snd_pcm_sw_params_current(snd_pcm_t *pcm, snd_pcm_sw_params_t *p)
{
	(void)pcm;
	(void)p;
	return fake_gate(F_SW_CURRENT);
}

static inline int snd_pcm_sw_params_set_tstamp_mode(snd_pcm_t *pcm, snd_pcm_sw_params_t *p, snd_pcm_tstamp_t v)
{
	(void)pcm;
	p->tmode = v;
	return fake_gate(F_SET_TMODE);
}

static inline int snd_pcm_sw_params_set_tstamp_type(snd_pcm_t *pcm, snd_pcm_sw_params_t *p, snd_pcm_tstamp_type_t v)
{
	(void)pcm;
	p->ttype = v;
	return fake_gate(F_SET_TTYPE);
}

static inline int snd_pcm_sw_params_set_avail_min(snd_pcm_t *pcm, snd_pcm_sw_params_t *p, snd_pcm_uframes_t v)
{
	(void)pcm;
	p->avail_min = v;
	return fake_gate(F_SET_AVAIL);
}

static inline int snd_pcm_sw_params(snd_pcm_t *pcm, snd_pcm_sw_params_t *p)
{
	(void)pcm;
	(void)p;
	return fake_gate(F_SW_INSTALL);
}

static inline int snd_pcm_sw_params_get_tstamp_mode(const snd_pcm_sw_params_t *p, snd_pcm_tstamp_t *v)
{
	*v = fake.ov_tmode != FAKE_UNSET ? (snd_pcm_tstamp_t)fake.ov_tmode : p->tmode;
	return 0;
}

static inline int snd_pcm_sw_params_get_tstamp_type(const snd_pcm_sw_params_t *p, snd_pcm_tstamp_type_t *v)
{
	*v = fake.ov_ttype != FAKE_UNSET ? (snd_pcm_tstamp_type_t)fake.ov_ttype : p->ttype;
	return 0;
}

static inline int snd_pcm_prepare(snd_pcm_t *pcm)
{
	(void)pcm;
	return fake_gate(F_PREPARE);
}

static inline int snd_pcm_start(snd_pcm_t *pcm)
{
	(void)pcm;
	fake.pcm_start_calls++;
	fake.now_ns += 2000;
	return fake_gate(F_START);
}

static inline int snd_pcm_wait(snd_pcm_t *pcm, int timeout)
{
	struct fake_step *s = &fake.step[fake.wait_calls < FAKE_STEPS ? fake.wait_calls : FAKE_STEPS - 1];

	(void)pcm;
	(void)timeout;
	fake.wait_calls++;
	fake.now_ns += fake.period_ns + s->advance_ns;
	return s->wait;
}

static inline int snd_pcm_status_malloc(snd_pcm_status_t **p)
{
	*p = calloc(1, sizeof **p);
	fake.live_objects++;
	return *p ? 0 : -ENOMEM;
}

static inline void snd_pcm_status_free(snd_pcm_status_t *p)
{
	fake.live_objects--;
	free(p);
}

static inline struct fake_step *fake_cur(void)
{
	int i = fake.status_calls - 1;

	return &fake.step[i < FAKE_STEPS ? (i < 0 ? 0 : i) : FAKE_STEPS - 1];
}

static inline int snd_pcm_status(snd_pcm_t *pcm, snd_pcm_status_t *st)
{
	(void)pcm;
	(void)st;
	fake.status_calls++;
	fake.status_stamp = fake.now_ns - 500;
	return fake_gate(F_STATUS);
}

static inline snd_pcm_state_t snd_pcm_status_get_state(const snd_pcm_status_t *st)
{
	(void)st;
	return (snd_pcm_state_t)fake_cur()->state;
}

static inline snd_pcm_uframes_t snd_pcm_status_get_avail(const snd_pcm_status_t *st)
{
	(void)st;
	return fake_cur()->avail;
}

static inline snd_pcm_uframes_t snd_pcm_status_get_avail_max(const snd_pcm_status_t *st)
{
	(void)st;
	return fake_cur()->avail_max;
}

static inline snd_pcm_sframes_t snd_pcm_status_get_delay(const snd_pcm_status_t *st)
{
	(void)st;
	return fake_cur()->delay;
}

static inline void snd_pcm_status_get_htstamp(const snd_pcm_status_t *st, snd_htimestamp_t *ts)
{
	struct fake_step *s = fake_cur();
	int64_t t = fake.status_stamp;

	(void)st;
	if (s->ts == TS_STATUS_ZERO) {
		ts->tv_sec = 0;
		ts->tv_nsec = 0;
		return;
	}
	if (s->ts == TS_STATUS_BAD_NSEC) {
		ts->tv_sec = 5;
		ts->tv_nsec = 1000000000;
		return;
	}
	if (s->ts == TS_STATUS_BACKWARDS && fake.last_status_ns)
		t = fake.last_status_ns - 100;
	fake.last_status_ns = t;
	ts->tv_sec = t / 1000000000;
	ts->tv_nsec = t % 1000000000;
}

static inline void snd_pcm_status_get_trigger_htstamp(const snd_pcm_status_t *st, snd_htimestamp_t *ts)
{
	struct fake_step *s = fake_cur();

	(void)st;
	if (s->ts == TS_TRIGGER_ZERO) {
		ts->tv_sec = 0;
		ts->tv_nsec = 0;
		return;
	}
	ts->tv_sec = 1;
	ts->tv_nsec = 50000;
}

static inline snd_pcm_sframes_t snd_pcm_readi(snd_pcm_t *pcm, void *buf, snd_pcm_uframes_t frames)
{
	struct fake_step *s = &fake.step[fake.read_calls < FAKE_STEPS ? fake.read_calls : FAKE_STEPS - 1];

	(void)pcm;
	fake.read_calls++;
	memset(buf, 0xA5, frames * 6 * 4);
	return s->read;
}

#endif
