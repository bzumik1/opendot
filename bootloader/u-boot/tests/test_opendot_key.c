#include <assert.h>
#include <stdio.h>
#include "opendot_ab.h"

typedef unsigned long ulong;
struct udevice { int unused; };
static struct udevice device;
static int enabled, present, sample, inject, value;
static ulong elapsed;
static unsigned int checks;

#define CONFIG_DM_I2C enabled
#define IS_ENABLED(config) (config)

static struct udevice *od_cpld(void)
{
	return present ? &device : NULL;
}

static int dm_i2c_reg_read(struct udevice *chip, int reg)
{
	assert(chip == &device && reg == 0xf0);
	assert(sample < 53);
	assert(elapsed == (ulong)(sample < 3 ? 20 * sample : 40 + 100 * (sample - 2)));
	return sample++ == inject ? value : 0x1a;
}

static ulong get_timer(ulong start)
{
	return elapsed - start;
}

static void mdelay(ulong ms)
{
	elapsed += ms;
}

static void schedule(void)
{
	assert(elapsed >= 40);
}

#include "key.inc"

static void selection(enum od_key key, enum od_slot active)
{
	struct od_inputs in = {
		.el = 2,
		.key = key,
		.record_valid = true,
		.record = { 7, active, 7, OD_MAX_FAIL_DEFAULT },
	};
	struct od_decision d;

	od_decide(&in, &d);
	assert(d.committed == active && d.seq == 7);
	assert(d.trial == (key == OD_KEY_SHORT));
	assert(d.slot == (d.trial ? od_other(active) : active));
	assert(d.action == (key == OD_KEY_LONG ? OD_ACTION_MANUAL : OD_ACTION_BOOT));
	assert(d.reason == (key == OD_KEY_LONG ? OD_REASON_MANUAL :
			    d.trial ? OD_REASON_KEY : OD_REASON_NORMAL));
	if (key == OD_KEY_NONE) {
		in.reg = od_reg_compose(0, od_state(od_other(active), OD_KIND_TRIAL_REQUEST), 0);
		od_decide(&in, &d);
		assert(d.trial && d.slot == od_other(active) && d.reason == OD_REASON_TRIAL);
	}
	if (key == OD_KEY_SHORT) {
		in.record.flags = 1U << active;
		od_decide(&in, &d);
		assert(!d.trial && d.slot == active && d.reason == OD_REASON_NORMAL);
	}
}

static void check(int position, int reading, enum od_key expected, int count)
{
	enum od_key actual;

	inject = position;
	value = reading;
	sample = 0;
	elapsed = 0;
	actual = od_read_key();
	if (actual != expected)
		fprintf(stderr, "sample %d reading %d: got %d expected %d\n",
			position, reading, actual, expected);
	assert(actual == expected && sample == count);
	selection(actual, OD_SLOT_A);
	selection(actual, OD_SLOT_B);
	checks++;
}

int main(void)
{
	int i;

	check(-1, 0, OD_KEY_NONE, 0);
	enabled = 1;
	check(-1, 0, OD_KEY_NONE, 0);
	present = 1;
	check(-1, 0, OD_KEY_LONG, 53);
	for (i = 0; i < 53; i++) {
		check(i, -5, OD_KEY_NONE, i + 1);
		check(i, -110, OD_KEY_NONE, i + 1);
		check(i, 0x12, OD_KEY_NONE, i + 1);
		check(i, 0x16, OD_KEY_NONE, i + 1);
		check(i, 0x1e, i < 3 || i == 52 ? OD_KEY_NONE : OD_KEY_SHORT, i + 1);
		check(i, 0x08, OD_KEY_LONG, 53);
	}
	printf("test_opendot_key: %u checks passed\n", checks);
	return 0;
}
