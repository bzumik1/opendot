#ifndef UL9_MUTE_TRACE_FAKE_H
#define UL9_MUTE_TRACE_FAKE_H

#include "ul9-energy-fake.h"

struct mt_fake {
	long avail;
	long (*avail_fn)(int call);
	int avail_calls;
	int avail_fail_at;
	long avail_fail;
	int64_t tick_ns;
	int clock_calls;
	int clock_fail_at;
	int clock_back_at;
	int64_t clock_back_by;
	int clock_jump_at;
	int64_t clock_jump_ns;
	int bad_clock_id;
};

static struct mt_fake mt_fake;

static inline void mt_fake_reset(unsigned long period)
{
	fake_reset(period);
	memset(&mt_fake, 0, sizeof mt_fake);
	mt_fake.avail_fail_at = -1;
	mt_fake.clock_fail_at = -1;
	mt_fake.clock_back_at = -1;
	mt_fake.clock_back_by = 5000;
	mt_fake.clock_jump_at = -1;
}

static inline int mt_clock_gettime(clockid_t id, struct timespec *ts)
{
	int64_t t;
	int call = mt_fake.clock_calls++;

	if (id != CLOCK_MONOTONIC)
		mt_fake.bad_clock_id = 1;
	if (call == mt_fake.clock_fail_at)
		return -1;
	if (call == mt_fake.clock_jump_at)
		fake.now_ns += mt_fake.clock_jump_ns;
	t = fake.now_ns;
	if (call == mt_fake.clock_back_at)
		t -= mt_fake.clock_back_by;
	ts->tv_sec = t / 1000000000;
	ts->tv_nsec = t % 1000000000;
	fake.now_ns += mt_fake.tick_ns;
	return 0;
}

#undef clock_gettime
#define clock_gettime mt_clock_gettime

static inline snd_pcm_sframes_t snd_pcm_avail_update(snd_pcm_t *pcm)
{
	int call = mt_fake.avail_calls++;

	(void)pcm;
	fake.calls_after_close += fake.closed;
	if (call == mt_fake.avail_fail_at)
		return mt_fake.avail_fail;
	return mt_fake.avail_fn ? mt_fake.avail_fn(call) : mt_fake.avail;
}

#endif
