// SPDX-License-Identifier: GPL-2.0-or-later

#include "opendot_ab.h"

static const char *const od_reason_names[OD_REASON_COUNT] = {
	[OD_REASON_NORMAL] = "normal",
	[OD_REASON_TRIAL] = "trial",
	[OD_REASON_KEY] = "key",
	[OD_REASON_TRIAL_FAILED] = "trial-failed",
	[OD_REASON_TRIAL_LOAD_FAILED] = "trial-load-failed",
	[OD_REASON_FALLBACK] = "fallback",
	[OD_REASON_FALLBACK_LOAD_FAILED] = "fallback-load-failed",
	[OD_REASON_MANUAL] = "manual",
	[OD_REASON_BOTH_FAILING] = "both-failing",
	[OD_REASON_NO_RECORD] = "no-record",
	[OD_REASON_DIAGNOSTICS] = "diagnostics",
};

static const char *const od_action_names[] = {
	[OD_ACTION_DIAGNOSTICS] = "DIAG",
	[OD_ACTION_MANUAL] = "MANUAL",
	[OD_ACTION_BOTH_FAILING] = "BOTH",
	[OD_ACTION_BOOT] = "BOOT",
	[OD_ACTION_STOP] = "STOP",
};

static uint32_t od_get_le32(const uint8_t *p)
{
	return (uint32_t)p[0] | (uint32_t)p[1] << 8 | (uint32_t)p[2] << 16 |
	       (uint32_t)p[3] << 24;
}

static uint16_t od_get_le16(const uint8_t *p)
{
	return (uint16_t)(p[0] | p[1] << 8);
}

uint32_t od_crc32(const uint8_t *buf, size_t len)
{
	uint32_t crc = 0xffffffffU;
	size_t i;
	int bit;

	for (i = 0; i < len; i++) {
		crc ^= buf[i];
		for (bit = 0; bit < 8; bit++)
			crc = (crc >> 1) ^ (0xedb88320U & (0U - (crc & 1U)));
	}

	return ~crc;
}

enum od_slot od_other(enum od_slot slot)
{
	return slot == OD_SLOT_A ? OD_SLOT_B : OD_SLOT_A;
}

char od_slot_letter(enum od_slot slot)
{
	return slot == OD_SLOT_A ? 'a' : 'b';
}

static uint8_t od_slot_bit(enum od_slot slot)
{
	return slot == OD_SLOT_A ? 0x01 : 0x02;
}

bool od_slot_bootable(uint8_t flags, enum od_slot slot)
{
	uint8_t bit = slot == OD_SLOT_A ? OD_FLAG_SLOT_A_BOOTABLE :
					  OD_FLAG_SLOT_B_BOOTABLE;

	return (flags & bit) != 0;
}

bool od_record_sane(const struct od_record *rec)
{
	if (rec->seq == 0 || rec->seq == 0xffffffffU)
		return false;
	if (rec->active_slot > OD_SLOT_B)
		return false;
	if (!od_slot_bootable(rec->flags, (enum od_slot)rec->active_slot))
		return false;

	return rec->max_fail >= OD_MAX_FAIL_MIN &&
	       rec->max_fail <= OD_MAX_FAIL_MAX;
}

bool od_record_parse(const uint8_t *buf, size_t len, struct od_record *rec)
{
	struct od_record parsed;

	if (!buf || len < OD_RECORD_LENGTH)
		return false;
	if (od_get_le32(buf) != OD_RECORD_MAGIC)
		return false;
	if (od_get_le16(buf + 4) != OD_RECORD_VERSION)
		return false;
	if (od_get_le16(buf + 6) != OD_RECORD_LENGTH)
		return false;
	if (od_get_le32(buf + OD_RECORD_CRC_OFFSET) !=
	    od_crc32(buf, OD_RECORD_CRC_OFFSET))
		return false;

	parsed.seq = od_get_le32(buf + 8);
	parsed.active_slot = buf[12];
	parsed.flags = buf[13];
	parsed.max_fail = buf[14];

	if (!od_record_sane(&parsed))
		return false;

	if (rec)
		*rec = parsed;

	return true;
}

int od_record_select(bool valid0, const struct od_record *rec0, bool valid1,
		     const struct od_record *rec1, struct od_record *out)
{
	int chosen;

	if (valid0 && valid1)
		chosen = (int32_t)(rec1->seq - rec0->seq) > 0 ? 1 : 0;
	else if (valid0)
		chosen = 0;
	else if (valid1)
		chosen = 1;
	else
		return -1;

	if (out)
		*out = chosen ? *rec1 : *rec0;

	return chosen;
}

uint8_t od_state(enum od_slot slot, enum od_state_kind kind)
{
	return (uint8_t)((slot == OD_SLOT_A ? 0xa0 : 0xb0) | kind);
}

uint32_t od_reg_compose(uint32_t reg, uint8_t state, uint8_t fail_count)
{
	reg &= ~(OD_REG_MODE_MASK | OD_REG_STATE_MASK | OD_REG_FAIL_MASK);
	reg |= (uint32_t)state << OD_REG_STATE_SHIFT;
	reg |= ((uint32_t)fail_count << OD_REG_FAIL_SHIFT) & OD_REG_FAIL_MASK;

	return reg;
}

static bool od_state_parse(uint8_t st, enum od_slot *slot,
			   enum od_state_kind *kind)
{
	uint8_t high = st & 0xf0;
	uint8_t low = st & 0x0f;

	if (high != 0xa0 && high != 0xb0)
		return false;
	if (low < OD_KIND_TRIAL_REQUEST || low > OD_KIND_FALLBACK)
		return false;

	*slot = high == 0xa0 ? OD_SLOT_A : OD_SLOT_B;
	*kind = (enum od_state_kind)low;

	return true;
}

static uint8_t od_fail_increment(uint8_t fc)
{
	return fc < OD_FAIL_COUNT_MAX ? (uint8_t)(fc + 1) : OD_FAIL_COUNT_MAX;
}

static void od_set(struct od_decision *d, enum od_action action,
		   enum od_slot slot, bool trial, enum od_reason reason,
		   enum od_state_kind kind)
{
	d->action = action;
	d->slot = slot;
	d->trial = trial;
	d->reason = reason;
	d->state = od_state(slot, kind);
}

void od_decide(const struct od_inputs *in, struct od_decision *d)
{
	uint8_t st = (in->reg & OD_REG_STATE_MASK) >> OD_REG_STATE_SHIFT;
	uint8_t fc = (in->reg & OD_REG_FAIL_MASK) >> OD_REG_FAIL_SHIFT;
	uint8_t max_fail = OD_MAX_FAIL_DEFAULT;
	enum od_slot x = OD_SLOT_A;
	enum od_slot prev_slot = OD_SLOT_A;
	enum od_state_kind prev_kind = OD_KIND_COMMITTED;
	bool trial_request = false;
	bool trial_failed = false;
	bool fallback_ok;

	*d = (struct od_decision){ 0 };
	d->flags = OD_FLAG_SLOT_A_BOOTABLE;
	d->record_valid = in->record_valid && od_record_sane(&in->record);

	if (d->record_valid) {
		x = (enum od_slot)in->record.active_slot;
		d->flags = in->record.flags;
		d->seq = in->record.seq;
		max_fail = in->record.max_fail;
	}
	d->committed = x;
	fallback_ok = (d->flags & OD_FLAG_FALLBACK_ALLOWED) &&
		      od_slot_bootable(d->flags, od_other(x));

	if (in->el == 3) {
		d->action = OD_ACTION_DIAGNOSTICS;
		d->reason = OD_REASON_DIAGNOSTICS;
		d->slot = x;
		d->state = st;
		d->fail_count = fc;
		d->reg = in->reg;
		return;
	}

	if (!od_state_parse(st, &prev_slot, &prev_kind)) {
		fc = 0;
	} else if (prev_kind == OD_KIND_TRIAL_REQUEST) {
		fc = 0;
		trial_request = true;
	} else if (prev_kind == OD_KIND_TRIAL && prev_slot != x) {
		trial_failed = true;
	} else {
		fc = od_fail_increment(fc);
	}

	if (st == OD_STATE_ORDERLY_BOOTLOADER || in->key == OD_KEY_LONG)
		od_set(d, OD_ACTION_MANUAL, x, false, OD_REASON_MANUAL,
		       OD_KIND_COMMITTED);
	else if (in->key == OD_KEY_SHORT && od_slot_bootable(d->flags, od_other(x)))
		od_set(d, OD_ACTION_BOOT, od_other(x), true, OD_REASON_KEY,
		       OD_KIND_TRIAL);
	else if (trial_request && od_slot_bootable(d->flags, prev_slot))
		od_set(d, OD_ACTION_BOOT, prev_slot, true, OD_REASON_TRIAL,
		       OD_KIND_TRIAL);
	else if (fc >= 2 * max_fail && fallback_ok && prev_slot == x)
		od_set(d, OD_ACTION_BOTH_FAILING, od_other(x), false,
		       OD_REASON_BOTH_FAILING, OD_KIND_FALLBACK);
	else if (fc >= 2 * max_fail)
		od_set(d, OD_ACTION_BOTH_FAILING, x, false,
		       OD_REASON_BOTH_FAILING, OD_KIND_COMMITTED);
	else if (fc >= max_fail && fallback_ok)
		od_set(d, OD_ACTION_BOOT, od_other(x), false,
		       OD_REASON_FALLBACK, OD_KIND_FALLBACK);
	else
		od_set(d, OD_ACTION_BOOT, x, false,
		       trial_failed ? OD_REASON_TRIAL_FAILED :
		       !d->record_valid ? OD_REASON_NO_RECORD :
					  OD_REASON_NORMAL,
		       OD_KIND_COMMITTED);

	d->fail_count = fc;
	d->reg = od_reg_compose(in->reg, d->state, fc);
}

void od_load_failed(struct od_decision *d)
{
	enum od_slot x = d->committed;
	enum od_slot y = od_other(x);

	if (d->action == OD_ACTION_DIAGNOSTICS || d->action == OD_ACTION_STOP)
		return;

	d->tried |= od_slot_bit(d->slot);

	if (!(d->tried & od_slot_bit(x)))
		od_set(d, OD_ACTION_BOOT, x, false,
		       d->trial ? OD_REASON_TRIAL_LOAD_FAILED :
				  OD_REASON_FALLBACK_LOAD_FAILED,
		       OD_KIND_COMMITTED);
	else if (!(d->tried & od_slot_bit(y)) && od_slot_bootable(d->flags, y))
		od_set(d, OD_ACTION_BOOT, y, false, OD_REASON_FALLBACK,
		       OD_KIND_FALLBACK);
	else
		od_set(d, OD_ACTION_STOP, x, false, OD_REASON_BOTH_FAILING,
		       OD_KIND_COMMITTED);

	d->reg = od_reg_compose(d->reg, d->state, d->fail_count);
}

const char *od_reason_name(enum od_reason reason)
{
	if ((unsigned int)reason >= OD_REASON_COUNT)
		return "unknown";

	return od_reason_names[reason];
}

const char *od_action_name(enum od_action action)
{
	if ((unsigned int)action > OD_ACTION_STOP)
		return "unknown";

	return od_action_names[action];
}
