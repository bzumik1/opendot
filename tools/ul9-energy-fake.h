#ifndef UL9_ENERGY_FAKE_H
#define UL9_ENERGY_FAKE_H

#include <errno.h>
#include <signal.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/prctl.h>
#include <sys/resource.h>
#include <time.h>
#include <unistd.h>

typedef unsigned long snd_pcm_uframes_t;
typedef long snd_pcm_sframes_t;

typedef enum { SND_PCM_STREAM_PLAYBACK, SND_PCM_STREAM_CAPTURE } snd_pcm_stream_t;
typedef enum { SND_PCM_ACCESS_MMAP_INTERLEAVED, SND_PCM_ACCESS_RW_INTERLEAVED = 3 } snd_pcm_access_t;
typedef enum { SND_PCM_FORMAT_S16_LE = 2, SND_PCM_FORMAT_S32_LE = 10 } snd_pcm_format_t;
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
#define SND_CTL_READONLY 4

enum fake_fn {
	F_CTL_OPEN,
	F_CARD_INFO,
	F_PCM_INFO,
	F_CTL_CLOSE,
	F_PCM_OPEN,
	F_OPEN_INFO,
	F_HW_ANY,
	F_SET_ACCESS,
	F_SET_FORMAT,
	F_SET_CHANNELS,
	F_SET_RATE,
	F_SET_PERIOD,
	F_SET_PERIODS,
	F_HW_INSTALL,
	F_SW_CURRENT,
	F_SET_AVAIL,
	F_SW_INSTALL,
	F_PREPARE,
	F_START,
	F_PCM_CLOSE,
	F_FN_COUNT
};

#define FAKE_STEPS 128
#define FAKE_SEQ 64
#define FAKE_UNSET (-1L)

struct fake_step {
	int wait;
	long read;
	int state;
	int64_t advance_ns;
	int64_t read_advance_ns;
};

struct fake_state {
	int fail[F_FN_COUNT];
	const char *card_id;
	const char *card_name;
	const char *pcm_id;
	const char *pcm_name;
	const char *open_id;
	const char *open_name;
	long ov_card_index;
	long ov_cpcm_card;
	long ov_cpcm_device;
	long ov_cpcm_subdevice;
	long ov_cpcm_stream;
	long ov_cpcm_count;
	long ov_cpcm_avail;
	long ov_opcm_card;
	long ov_opcm_device;
	long ov_opcm_subdevice;
	long ov_opcm_stream;
	long ov_opcm_count;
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
	long ov_avail_min;
	struct fake_step step[FAKE_STEPS];
	void (*fill)(int32_t *buf, unsigned long frames, int call);
	void (*on_close)(void);
	int wait_calls;
	int read_calls;
	int64_t now_ns;
	int64_t last_clock_ns;
	int clock_calls;
	int clock_fail_at;
	int clock_back_at;
	int64_t clock_back_by;
	int clock_jump_at;
	int64_t clock_jump_ns;
	int64_t clock_log[256];
	int bad_clock_id;
	int ctl_opens;
	int pcm_opens;
	int pcm_start_calls;
	int prepare_calls;
	int live_handles;
	int live_objects;
	int calls;
	int calls_after_close;
	int closed;
	char ctl_name[32];
	char pcm_name_opened[32];
	int ctl_card;
	int ctl_mode;
	int pcm_card;
	int pcm_device;
	int pcm_subdevice;
	int pcm_mmap_emulation;
	int pcm_sync_ptr;
	int seq[FAKE_SEQ];
	int seq_len;
	snd_pcm_stream_t pcm_stream;
	int pcm_mode;
	unsigned long period;
	int64_t period_ns;
	int timeouts[FAKE_STEPS];
	int64_t wait_clock_ns[FAKE_STEPS];
	int bad_frames;
	int dirty_reads;
	const void *last_buf;
	int signal_wait_at;
	int signal_read_at;
	int signal_no;
	unsigned alarm_left;
	int core_cur_zero;
	int core_max_zero;
	int dumpable;
	int env_leak;
	int env_entries;
	int env_home_ok;
};

static struct fake_state fake;

typedef struct { int unused; } snd_ctl_t;
typedef struct { int unused; } snd_ctl_card_info_t;
typedef struct {
	int card;
	unsigned device;
	unsigned subdevice;
	snd_pcm_stream_t stream;
	unsigned count;
	unsigned avail;
	const char *id;
	const char *name;
} snd_pcm_info_t;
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
	unsigned long avail_min;
} snd_pcm_sw_params_t;

static inline void fake_default_fill(int32_t *buf, unsigned long frames, int call)
{
	unsigned long i;

	(void)call;
	for (i = 0; i < frames * 6; i++)
		buf[i] = 0x01010101;
}

static inline void fake_reset(unsigned long period)
{
	int i;

	memset(&fake, 0, sizeof fake);
	fake.card_id = "mt-snd-card";
	fake.card_name = "mt-snd-card";
	fake.pcm_id = "UL9";
	fake.pcm_name = "UL9 (*)";
	fake.open_id = "UL9";
	fake.open_name = "UL9 (*)";
	fake.ov_card_index = FAKE_UNSET;
	fake.ov_cpcm_card = FAKE_UNSET;
	fake.ov_cpcm_device = FAKE_UNSET;
	fake.ov_cpcm_subdevice = FAKE_UNSET;
	fake.ov_cpcm_stream = FAKE_UNSET;
	fake.ov_cpcm_count = FAKE_UNSET;
	fake.ov_cpcm_avail = FAKE_UNSET;
	fake.ov_opcm_card = FAKE_UNSET;
	fake.ov_opcm_device = FAKE_UNSET;
	fake.ov_opcm_subdevice = FAKE_UNSET;
	fake.ov_opcm_stream = FAKE_UNSET;
	fake.ov_opcm_count = FAKE_UNSET;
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
	fake.ov_avail_min = FAKE_UNSET;
	fake.now_ns = 1000000000;
	fake.clock_fail_at = -1;
	fake.clock_back_at = -1;
	fake.clock_back_by = 5000;
	fake.clock_jump_at = -1;
	fake.signal_wait_at = -1;
	fake.signal_read_at = -1;
	fake.fill = fake_default_fill;
	fake.period = period;
	fake.period_ns = (int64_t)period * 1000000000 / 96000;
	for (i = 0; i < FAKE_STEPS; i++) {
		fake.step[i].wait = 1;
		fake.step[i].read = (long)period;
		fake.step[i].state = SND_PCM_STATE_RUNNING;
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
	if (fake.clock_calls - 1 == fake.clock_jump_at) {
		fake.now_ns += fake.clock_jump_ns;
		t = fake.now_ns;
	}
	if (fake.clock_calls - 1 == fake.clock_back_at)
		t -= fake.clock_back_by;
	if (fake.clock_calls - 1 < 256)
		fake.clock_log[fake.clock_calls - 1] = t;
	fake.last_clock_ns = t;
	ts->tv_sec = t / 1000000000;
	ts->tv_nsec = t % 1000000000;
	fake.now_ns += 1000;
	return 0;
}

#define clock_gettime fake_clock_gettime

static inline int fake_gate(enum fake_fn fn)
{
	fake.calls++;
	if (fake.closed)
		fake.calls_after_close++;
	if (fake.seq_len < FAKE_SEQ)
		fake.seq[fake.seq_len++] = (int)fn;
	return fake.fail[fn];
}

static inline int snd_ctl_hw_open(snd_ctl_t **ctl, const char *name, int card, int mode)
{
	static snd_ctl_t handle;
	struct rlimit rl;
	int rc = fake_gate(F_CTL_OPEN);

	fake.ctl_opens++;
	fake.ctl_card = card;
	fake.ctl_mode = mode;
	strncpy(fake.ctl_name, name ? name : "(null)", sizeof fake.ctl_name - 1);
	if (getrlimit(RLIMIT_CORE, &rl) == 0) {
		fake.core_cur_zero = rl.rlim_cur == 0;
		fake.core_max_zero = rl.rlim_max == 0;
	}
	fake.dumpable = prctl(PR_GET_DUMPABLE, 0, 0, 0, 0);
	fake.env_leak = getenv("ALSA_CONFIG_PATH") != NULL || getenv("ALSA_CONFIG_DIR") != NULL;
	fake.env_entries = 0;
	while (environ && environ[fake.env_entries])
		fake.env_entries++;
	fake.env_home_ok = getenv("HOME") && strcmp(getenv("HOME"), "/nonexistent") == 0;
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

static inline int snd_ctl_card_info_get_card(const snd_ctl_card_info_t *info)
{
	(void)info;
	return fake.ov_card_index != FAKE_UNSET ? (int)fake.ov_card_index : 0;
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
	info->card = fake.ov_cpcm_card != FAKE_UNSET ? (int)fake.ov_cpcm_card : 0;
	if (fake.ov_cpcm_device != FAKE_UNSET)
		info->device = (unsigned)fake.ov_cpcm_device;
	if (fake.ov_cpcm_subdevice != FAKE_UNSET)
		info->subdevice = (unsigned)fake.ov_cpcm_subdevice;
	if (fake.ov_cpcm_stream != FAKE_UNSET)
		info->stream = (snd_pcm_stream_t)fake.ov_cpcm_stream;
	info->count = fake.ov_cpcm_count != FAKE_UNSET ? (unsigned)fake.ov_cpcm_count : 1;
	info->avail = fake.ov_cpcm_avail != FAKE_UNSET ? (unsigned)fake.ov_cpcm_avail : 1;
	info->id = fake.pcm_id;
	info->name = fake.pcm_name;
	return fake_gate(F_PCM_INFO);
}

static inline int snd_pcm_info(snd_pcm_t *pcm, snd_pcm_info_t *info)
{
	(void)pcm;
	info->card = fake.ov_opcm_card != FAKE_UNSET ? (int)fake.ov_opcm_card : fake.pcm_card;
	info->device = fake.ov_opcm_device != FAKE_UNSET ? (unsigned)fake.ov_opcm_device : (unsigned)fake.pcm_device;
	info->subdevice = fake.ov_opcm_subdevice != FAKE_UNSET ? (unsigned)fake.ov_opcm_subdevice : 0;
	info->stream = fake.ov_opcm_stream != FAKE_UNSET ? (snd_pcm_stream_t)fake.ov_opcm_stream : fake.pcm_stream;
	info->count = fake.ov_opcm_count != FAKE_UNSET ? (unsigned)fake.ov_opcm_count : 1;
	info->avail = 0;
	info->id = fake.open_id;
	info->name = fake.open_name;
	return fake_gate(F_OPEN_INFO);
}

static inline int snd_pcm_info_get_card(const snd_pcm_info_t *info)
{
	return info->card;
}

static inline unsigned snd_pcm_info_get_device(const snd_pcm_info_t *info)
{
	return info->device;
}

static inline unsigned snd_pcm_info_get_subdevice(const snd_pcm_info_t *info)
{
	return info->subdevice;
}

static inline snd_pcm_stream_t snd_pcm_info_get_stream(const snd_pcm_info_t *info)
{
	return info->stream;
}

static inline unsigned snd_pcm_info_get_subdevices_count(const snd_pcm_info_t *info)
{
	return info->count;
}

static inline unsigned snd_pcm_info_get_subdevices_avail(const snd_pcm_info_t *info)
{
	return info->avail;
}

static inline const char *snd_pcm_info_get_id(const snd_pcm_info_t *info)
{
	return info->id;
}

static inline const char *snd_pcm_info_get_name(const snd_pcm_info_t *info)
{
	return info->name;
}

static inline int snd_pcm_hw_open(snd_pcm_t **pcm, const char *name, int card, int device, int subdevice,
				  snd_pcm_stream_t stream, int mode, int mmap_emulation, int sync_ptr_ioctl)
{
	static snd_pcm_t handle;
	unsigned left = alarm(0);
	int rc = fake_gate(F_PCM_OPEN);

	if (left)
		alarm(left);
	fake.alarm_left = left;
	fake.pcm_opens++;
	strncpy(fake.pcm_name_opened, name ? name : "(null)", sizeof fake.pcm_name_opened - 1);
	fake.pcm_card = card;
	fake.pcm_device = device;
	fake.pcm_subdevice = subdevice;
	fake.pcm_stream = stream;
	fake.pcm_mode = mode;
	fake.pcm_mmap_emulation = mmap_emulation;
	fake.pcm_sync_ptr = sync_ptr_ioctl;
	if (rc)
		return rc;
	fake.live_handles++;
	*pcm = &handle;
	return 0;
}

static inline int snd_pcm_close(snd_pcm_t *pcm)
{
	int rc;

	(void)pcm;
	fake.live_handles--;
	rc = fake_gate(F_PCM_CLOSE);
	fake.closed = 1;
	if (fake.on_close)
		fake.on_close();
	return rc;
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

static inline int snd_pcm_sw_params_get_avail_min(const snd_pcm_sw_params_t *p, snd_pcm_uframes_t *v)
{
	*v = fake.ov_avail_min != FAKE_UNSET ? (unsigned long)fake.ov_avail_min : p->avail_min;
	return 0;
}

static inline int snd_pcm_prepare(snd_pcm_t *pcm)
{
	(void)pcm;
	fake.prepare_calls++;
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
	int i = fake.wait_calls;
	struct fake_step *s = &fake.step[i < FAKE_STEPS ? i : FAKE_STEPS - 1];

	(void)pcm;
	if (i < FAKE_STEPS) {
		fake.timeouts[i] = timeout;
		fake.wait_clock_ns[i] = fake.last_clock_ns;
	}
	fake.wait_calls++;
	fake.calls_after_close += fake.closed;
	if (i == fake.signal_wait_at)
		raise(fake.signal_no);
	fake.now_ns += fake.period_ns + s->advance_ns;
	return s->wait;
}

static inline snd_pcm_state_t snd_pcm_state(snd_pcm_t *pcm)
{
	int i = fake.read_calls - 1;

	(void)pcm;
	if (i < 0)
		return SND_PCM_STATE_PREPARED;
	return (snd_pcm_state_t)fake.step[i < FAKE_STEPS ? i : FAKE_STEPS - 1].state;
}

static inline snd_pcm_sframes_t snd_pcm_readi(snd_pcm_t *pcm, void *buf, snd_pcm_uframes_t frames)
{
	int i = fake.read_calls;
	struct fake_step *s = &fake.step[i < FAKE_STEPS ? i : FAKE_STEPS - 1];
	const unsigned char *p = buf;
	unsigned long n;

	(void)pcm;
	fake.read_calls++;
	fake.calls_after_close += fake.closed;
	fake.last_buf = buf;
	if (frames != fake.period)
		fake.bad_frames++;
	for (n = 0; n < frames * 6 * 4; n++)
		if (p[n]) {
			fake.dirty_reads++;
			break;
		}
	fake.now_ns += s->read_advance_ns;
	if (s->read < 0)
		return s->read;
	fake.fill(buf, frames, i);
	if (i == fake.signal_read_at)
		raise(fake.signal_no);
	return s->read;
}

#endif
