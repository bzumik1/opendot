#include <assert.h>
#include <errno.h>
#include <stdbool.h>
#include <stdio.h>
#include <string.h>

struct regulator_bulk_data { int id; };
struct regulator { int id; };
struct mutex { bool held; };
#include "max98396.h"

static struct mutex *lock(struct mutex *m)
{
	assert(!m->held);
	m->held = true;
	return m;
}

static void unlock(struct mutex **m)
{
	assert((*m)->held);
	(*m)->held = false;
}

#define guard(kind) struct mutex *held __attribute__((cleanup(unlock))) = lock

struct device { struct max98396_priv *priv; };
struct snd_soc_component { struct device *dev; };
struct regmap { bool stale, only, dirty; };
struct operation { unsigned int reg, mask, value; };
static struct operation trace[64];
static int calls, fail, missed, reads, drops, powered, syncs;

#define BIT(x) (1U << (x))
#define dev_info(dev, ...) ((void)(dev))
#define dev_err(dev, ...) ((void)(dev))
#define usleep_range(lo, hi) ((void)0)
#define snd_soc_component_get_drvdata(c) ((c)->dev->priv)
#define dev_get_drvdata(d) ((d)->priv)
#define regulator_bulk_enable(n, p) (++powered, 0)
#define regulator_bulk_disable(n, p) (--powered)
#define regulator_enable(r) (++powered, 0)
#define regulator_disable(r) (--powered)
#define regcache_cache_only(m, b) ((m)->only = (b))
#define regcache_mark_dirty(m) ((m)->dirty = true)
#define regcache_sync(m) (++syncs, 0)

static int regmap_update_bits(struct regmap *m, unsigned int reg,
			      unsigned int mask, unsigned int value)
{
	assert(!m->stale && calls < 64);
	trace[calls++] = (struct operation){reg, mask, value};
	if (calls == fail) {
		m->stale = true;
		return -EREMOTEIO;
	}
	return 0;
}

static int regmap_write(struct regmap *m, unsigned int reg, unsigned int value)
{
	if (reg == MAX98396_R2000_SW_RESET) {
		assert(!calls && value == 1);
		trace[calls++] = (struct operation){reg, ~0U, value};
		return fail == 1 ? -EREMOTEIO : 0;
	}
	return regmap_update_bits(m, reg, ~0U, value);
}

static int regmap_read(struct regmap *m, unsigned int reg, int *value)
{
	assert(m && (reg == MAX98396_R21FF_REVISION_ID || reg == MAX98397_R22FF_REVISION_ID));
	*value = 0x41;
	return ++reads <= missed ? -ETIMEDOUT : 0;
}

static int regcache_drop_region(struct regmap *m, unsigned int first, unsigned int last)
{
	assert(calls == 1 && reads && first == MAX98396_R2000_SW_RESET);
	assert(last == MAX98396_R21FF_REVISION_ID || last == MAX98397_R22FF_REVISION_ID);
	drops++;
	if (fail == -1)
		return -EIO;
	m->stale = false;
	return 0;
}

#include "baseline.inc"
#include "candidate.inc"

static void begin(int failure, int skip)
{
	calls = reads = drops = syncs = powered = 0;
	fail = failure;
	missed = skip;
	memset(trace, 0, sizeof(trace));
}

int main(void)
{
	struct regmap map = {0};
	struct regulator supply = {0};
	struct max98396_priv chip = { .regmap = &map };
	struct device dev = { &chip };
	struct snd_soc_component component = { &dev };
	struct operation expected[64];
	int profiles = 0, faults = 0;

	for (int id = 0; id <= 1; id++) {
		chip.device_id = id;
		for (int i = 0; i < 16; i++) {
			chip.v_slot = i;
			chip.i_slot = 15 - i;
			chip.interleave_mode = i % 2;
			chip.dmon_duration = 64U << (2 * (i % 4));
			chip.dmon_stuck_threshold = (int[]){15, 13, 22, 9}[i % 4];
			chip.dmon_mag_threshold = 2 + i % 4;
			chip.vbat = (i & 2) ? &supply : NULL;
			begin(0, 0);
			assert(baseline_probe(&component) == 0);
			int total = calls;
			assert(total > 20);
			memcpy(expected, trace, sizeof(trace));
			for (int j = 1; j <= total; j++) {
				begin(j, 0);
				assert(max98396_component_probe(&component) == -EREMOTEIO);
				assert(calls == j && reads == (j != 1));
				assert(!memcmp(expected, trace, j * sizeof(*trace)));
				begin(0, 0);
				assert(max98396_component_probe(&component) == 0 && drops == 1);
				assert(calls == total && !memcmp(expected, trace, sizeof(trace)));
				faults++;
			}
			begin(-1, 0);
			assert(max98396_component_probe(&component) == -EIO && calls == 1);
			for (int n = 0; n <= 3; n++) {
				begin(0, n);
				assert(max98396_component_probe(&component) == (n == 3 ? -ETIMEDOUT : 0));
				assert(reads == (n == 3 ? 3 : n + 1));
				assert(calls == (n == 3 ? 1 : total));
			}
			profiles++;
		}
		begin(0, 0);
		chip.playback_failed = true;
		assert(max98396_component_probe(&component) == -EIO);
		assert(!calls && !reads && !drops && !chip.playback_lock.held);
		chip.playback_failed = false;
		chip.pvdd = chip.vbat = &supply;
		for (int i = 0; i < 3; i++) {
			begin(i == 1, i == 2 ? 3 : 0);
			map = (struct regmap){ .only = true };
			int result = max98396_resume(&dev);
			assert(result == (i == 1 ? -EREMOTEIO : i == 2 ? -ETIMEDOUT : 0));
			assert(!drops && powered == (i ? 0 : 3) && syncs == !i);
			assert(map.only == !!i && map.dirty == !!i);
		}
	}
	printf("PASS profiles=%d faults=%d retries=%d resume=6\n", profiles, faults, faults);
	return 0;
}
