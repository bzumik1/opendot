#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "opendot_ab.h"

static uint32_t word(const char *text)
{
	char *end;
	unsigned long value = strtoul(text, &end, 16);

	assert(strlen(text) == 8 && !*end && value <= UINT32_MAX);
	return value;
}

static struct od_decision counted(uint32_t reg, enum od_slot active, uint8_t flags, unsigned int fc)
{
	struct od_inputs in = {
		.el = 2,
		.reg = reg,
		.record_valid = true,
		.record = { .seq = 17, .active_slot = active, .flags = flags, .max_fail = 3 },
	};
	struct od_decision out;

	od_decide(&in, &out);
	assert(out.record_valid && out.seq == 17 && out.committed == active);
	assert(out.fail_count == fc);
	assert(((out.reg & OD_REG_STATE_MASK) >> OD_REG_STATE_SHIFT) == out.state);
	assert(((out.reg & OD_REG_FAIL_MASK) >> OD_REG_FAIL_SHIFT) == fc);
	assert((out.reg & 0xfff000ffU) == 0x5a5000d0U);
	return out;
}

static struct od_decision decide(uint32_t reg, enum od_slot active, uint8_t flags)
{
	return counted(reg, active, flags, 0);
}

static void expect(struct od_decision d, enum od_slot slot, enum od_reason reason)
{
	assert(d.action == OD_ACTION_BOOT && d.slot == slot && d.reason == reason);
	assert(d.trial == (reason == OD_REASON_TRIAL));
	assert(d.state == od_state(slot, d.trial ? OD_KIND_TRIAL : OD_KIND_COMMITTED));
}

static void retained(uint32_t restart, enum od_slot active, enum od_slot other, uint8_t flags, int fallback)
{
	struct od_decision d = decide(restart, active, flags);

	expect(d, active, OD_REASON_NORMAL);
	for (unsigned int reset = 1; reset <= 18; reset++) {
		enum od_slot previous = d.slot;
		unsigned int fc = reset > OD_FAIL_COUNT_MAX ? OD_FAIL_COUNT_MAX : reset;
		int choose_other = reset < 6 ? reset >= 3 : previous == active;
		enum od_slot next = fallback && choose_other ? other : active;
		enum od_state_kind kind = next == active ? OD_KIND_COMMITTED : OD_KIND_FALLBACK;

		d = counted(d.reg, active, flags, fc);
		assert(d.slot == next && !d.trial && d.state == od_state(next, kind));
		if (reset < 6) {
			assert(d.action == OD_ACTION_BOOT);
			assert(d.reason == (next == active ? OD_REASON_NORMAL : OD_REASON_FALLBACK));
		} else {
			assert(d.action == OD_ACTION_BOTH_FAILING && d.reason == OD_REASON_BOTH_FAILING);
		}
	}
}

int main(int argc, char **argv)
{
	const uint8_t both = OD_FLAG_SLOT_A_BOOTABLE | OD_FLAG_SLOT_B_BOOTABLE | OD_FLAG_FALLBACK_ALLOWED;

	assert(argc == 5);
	for (int i = 0; i < 2; i++) {
		enum od_slot target = i ? OD_SLOT_B : OD_SLOT_A;
		enum od_slot active = i ? OD_SLOT_A : OD_SLOT_B;
		uint32_t request = word(argv[1 + i]);
		uint8_t only_active = i ? OD_FLAG_SLOT_A_BOOTABLE : OD_FLAG_SLOT_B_BOOTABLE;
		struct od_decision trial = decide(request, active, both);
		struct od_decision manual = decide(word(argv[4]), active, both);

		expect(trial, target, OD_REASON_TRIAL);
		expect(decide(trial.reg, active, both), active, OD_REASON_TRIAL_FAILED);
		od_load_failed(&trial);
		expect(trial, active, OD_REASON_TRIAL_LOAD_FAILED);
		expect(decide(request, active, only_active), active, OD_REASON_NORMAL);
		retained(word(argv[3]), active, target, both, 1);
		retained(word(argv[3]), active, target, both & ~OD_FLAG_FALLBACK_ALLOWED, 0);
		retained(word(argv[3]), active, target, only_active | OD_FLAG_FALLBACK_ALLOWED, 0);
		retained(word(argv[3]) | 0x2000U, active, target, both, 1);
		assert(manual.action == OD_ACTION_MANUAL && manual.reason == OD_REASON_MANUAL && !manual.trial);
	}
	puts("PASS U-Boot selection trials=2 failed_trials=2 failed_loads=2 unbootable_refusals=2 normal=8 manual=2 retained_resets=144");
	return 0;
}
