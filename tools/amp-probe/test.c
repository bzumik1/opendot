#include <assert.h>
#include <errno.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

struct regulator_bulk_data { int id; };
struct regulator { int id; };
struct mutex { bool held; };
struct delayed_work { int pending; };
struct gpio_desc { int requests; };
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

static bool cannoli;
static int registrations, register_error;
#define dev_err_probe(dev, error, ...) (error)

static bool of_machine_is_compatible(const char *compatible)
{
	assert(!strcmp(compatible, "amazon,cannoli"));
	return cannoli;
}

static void max98396_monitor(void) { abort(); }

static int devm_delayed_work_autocancel(struct device *dev, struct delayed_work *work,
				       void (*callback)(void))
{
	assert(dev->priv->reset_gpio && work == &dev->priv->monitor_work);
	assert(callback == max98396_monitor && !dev->priv->monitor_enabled);
	registrations++;
	return register_error;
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

static void monitor_setup(void)
{
	struct gpio_desc gpio = {0};
	int cases = 0;

	for (int i = 0; i < 16; i++) {
		struct max98396_priv chip = { .device_id = i & 1 };
		struct device dev = { &chip };
		cannoli = i & 2;
		chip.reset_gpio = i & 4 ? &gpio : NULL;
		register_error = i & 8 ? -ENOMEM : 0;
		registrations = 0;
		bool needed = cannoli && chip.device_id == CODEC_TYPE_MAX98396;
		int expected = !needed ? 0 : chip.reset_gpio ? register_error : -ENODEV;

		assert(max98396_init_monitor(&dev, &chip) == expected);
		assert(registrations == (needed && chip.reset_gpio));
		assert(chip.monitor_enabled == (needed && !expected));
		assert(!chip.monitor_active && !chip.monitor_work.pending);
		cases++;
	}
	printf("PASS monitor setup cases=%d\n", cases);
}

static void replay(unsigned int *regs)
{
	for (int i = 0; i < calls; i++)
		regs[trace[i].reg] = (regs[trace[i].reg] & ~trace[i].mask) |
				     (trace[i].value & trace[i].mask);
}

static void thresholds(void)
{
	static const int stuck[] = {15, 13, 11, 9, 22, 0};
	static const int stuck_code[] = {0, 1, 2, 3, -1, -1};
	static const int duration[] = {64, 256, 1024, 4096};
	static const unsigned int initial[] = {0x00, 0x09, 0xff};
	struct regmap map = {0};
	struct max98396_priv chip = { .regmap = &map };
	struct device dev = { &chip };
	struct snd_soc_component component = { &dev };
	static unsigned int regs[0x2300];
	int cases = 0;

	for (int d = 0; d < 4; d++)
	for (int s = 0; s < 6; s++)
	for (int m = 0; m <= 6; m++)
	for (int flags = 0; flags < 4; flags++)
	for (int i = 0; i < 3; i++) {
		chip.dmon_duration = duration[d];
		chip.dmon_stuck_threshold = stuck[s];
		chip.dmon_mag_threshold = m;
		chip.dmon_stuck_enable = flags & 1;
		chip.dmon_mag_enable = flags & 2;
		memset(regs, 0, sizeof(regs));
		regs[MAX98396_R2039_DATA_MON_CTRL] = initial[i];
		regs[MAX98396_R203F_ENABLE_CTRLS] = initial[i];
		begin(0, 0);
		assert(max98396_component_probe(&component) == 0);
		replay(regs);
		unsigned int want = (initial[i] & ~3U) | d;
		if (stuck_code[s] >= 0)
			want = (want & ~0xcU) | (stuck_code[s] << 2);
		if (m >= 2 && m <= 5)
			want = (want & ~0x30U) | ((5 - m) << 4);
		assert(regs[MAX98396_R2039_DATA_MON_CTRL] == want);
		want = initial[i] & ~6U;
		want |= (flags & 1 ? 2 : 0) | (flags & 2 ? 4 : 0);
		assert(regs[MAX98396_R203F_ENABLE_CTRLS] == want);
		cases++;
	}

	chip = (struct max98396_priv){ .regmap = &map, .dmon_duration = 256,
		.dmon_stuck_threshold = 9, .dmon_mag_threshold = 5,
		.dmon_stuck_enable = true, .dmon_mag_enable = true };
	memset(regs, 0, sizeof(regs));
	regs[MAX98396_R203F_ENABLE_CTRLS] = 0x09;
	begin(0, 0);
	assert(max98396_component_probe(&component) == 0);
	replay(regs);
	assert(regs[MAX98396_R2039_DATA_MON_CTRL] == (1 | 3 << 2 | 0 << 4));
	assert(regs[MAX98396_R203F_ENABLE_CTRLS] == 0x0f);
	printf("PASS data monitor thresholds cases=%d\n", cases);
}

int main(void)
{
	monitor_setup();
	thresholds();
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
			chip.dmon_stuck_threshold = (int[]){15, 13, 11, 9}[i % 4];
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
