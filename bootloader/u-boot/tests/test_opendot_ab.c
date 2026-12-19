// SPDX-License-Identifier: GPL-2.0-or-later

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "opendot_ab.h"

static unsigned long checks;
static unsigned long failures;

#define CHECK(cond, ...)                                                   \
	do {                                                               \
		checks++;                                                  \
		if (!(cond)) {                                             \
			failures++;                                        \
			if (failures <= 20) {                              \
				fprintf(stderr, "%s:%d: ", __FILE__,       \
					__LINE__);                         \
				fprintf(stderr, __VA_ARGS__);              \
				fputc('\n', stderr);                       \
			}                                                  \
		}                                                          \
	} while (0)

static void put_le32(uint8_t *p, uint32_t v)
{
	p[0] = v & 0xff;
	p[1] = (v >> 8) & 0xff;
	p[2] = (v >> 16) & 0xff;
	p[3] = (v >> 24) & 0xff;
}

static void put_le16(uint8_t *p, uint16_t v)
{
	p[0] = v & 0xff;
	p[1] = (v >> 8) & 0xff;
}

static void build_record(uint8_t *buf, uint32_t seq, uint8_t active,
			 uint8_t flags, uint8_t max_fail)
{
	memset(buf, 0xff, 4096);
	memset(buf, 0, OD_RECORD_LENGTH);
	put_le32(buf, OD_RECORD_MAGIC);
	put_le16(buf + 4, OD_RECORD_VERSION);
	put_le16(buf + 6, OD_RECORD_LENGTH);
	put_le32(buf + 8, seq);
	buf[12] = active;
	buf[13] = flags;
	buf[14] = max_fail;
	put_le32(buf + 16, 0x6766e400U);
	put_le32(buf + 24, 0x01234567U);
	put_le32(buf + 32, 0x89abcdefU);
	put_le32(buf + 60, od_crc32(buf, 60));
}

static void test_crc32(void)
{
	static const uint8_t check[] = "123456789";
	uint8_t zeros[32] = { 0 };

	CHECK(od_crc32(check, 9) == 0xcbf43926U, "crc32 check value");
	CHECK(od_crc32(check, 0) == 0, "crc32 of nothing");
	CHECK(od_crc32(zeros, sizeof(zeros)) == 0x190a55adU,
	      "crc32 of 32 zero bytes");
}

static void test_golden_record(void)
{
	static const uint8_t golden[OD_RECORD_LENGTH] = {
		0x4f, 0x44, 0x42, 0x52, 0x01, 0x00, 0x40, 0x00,
		0x07, 0x00, 0x00, 0x00, 0x01, 0x07, 0x03, 0x00,
		0x00, 0xe4, 0x66, 0x67, 0x00, 0x00, 0x00, 0x00,
		0x67, 0x45, 0x23, 0x01, 0x00, 0x00, 0x00, 0x00,
		0xef, 0xcd, 0xab, 0x89, 0x00, 0x00, 0x00, 0x00,
		0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
		0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
		0x00, 0x00, 0x00, 0x00, 0xf1, 0x82, 0x69, 0x16,
	};
	static const uint32_t golden_crc = 0x166982f1U;
	uint8_t buf[4096];
	struct od_record rec;

	CHECK(od_crc32(golden, OD_RECORD_CRC_OFFSET) == golden_crc,
	      "golden CRC32 is 0x%08x", od_crc32(golden, OD_RECORD_CRC_OFFSET));
	CHECK(golden[60] == (golden_crc & 0xff) &&
		      golden[61] == ((golden_crc >> 8) & 0xff) &&
		      golden[62] == ((golden_crc >> 16) & 0xff) &&
		      golden[63] == ((golden_crc >> 24) & 0xff),
	      "golden CRC32 is stored little-endian");
	CHECK(od_record_parse(golden, sizeof(golden), &rec),
	      "golden bytes parse");
	build_record(buf, 7, OD_SLOT_B, 0x07, 3);
	CHECK(memcmp(buf, golden, OD_RECORD_LENGTH) == 0,
	      "record layout matches the golden bytes");
	CHECK(od_record_parse(buf, sizeof(buf), &rec), "golden record parses");
	CHECK(rec.seq == 7 && rec.active_slot == OD_SLOT_B &&
		      rec.flags == 0x07 && rec.max_fail == 3,
	      "golden record fields");
	CHECK(!od_record_parse(buf, OD_RECORD_LENGTH - 1, &rec),
	      "short buffer is rejected");
	CHECK(!od_record_parse(NULL, sizeof(buf), &rec), "NULL is rejected");
}

static void test_record_bit_flips(void)
{
	uint8_t buf[4096];
	int byte;
	int bit;

	for (byte = 0; byte < OD_RECORD_LENGTH; byte++) {
		for (bit = 0; bit < 8; bit++) {
			build_record(buf, 42, OD_SLOT_A, 0x07, 3);
			buf[byte] ^= (uint8_t)(1U << bit);
			CHECK(!od_record_parse(buf, sizeof(buf), NULL),
			      "flip of byte %d bit %d is rejected", byte, bit);
		}
	}

	build_record(buf, 42, OD_SLOT_A, 0x07, 3);
	buf[OD_RECORD_LENGTH] = 0;
	buf[4095] = 0;
	CHECK(od_record_parse(buf, sizeof(buf), NULL),
	      "bytes after the record are ignored");

	memset(buf, 0xff, sizeof(buf));
	CHECK(!od_record_parse(buf, sizeof(buf), NULL),
	      "erased LEB is rejected");
	memset(buf, 0, sizeof(buf));
	CHECK(!od_record_parse(buf, sizeof(buf), NULL), "zeroed LEB is rejected");
}

static void test_record_fields(void)
{
	uint8_t buf[4096];
	struct od_record rec;
	unsigned int active;
	unsigned int flags;
	unsigned int max_fail;
	uint32_t seqs[] = { 0, 1, 2, 0x7fffffffU, 0x80000000U, 0xfffffffeU,
			    0xffffffffU };
	size_t i;

	for (active = 0; active < 4; active++) {
		for (flags = 0; flags < 256; flags++) {
			bool expect = active <= 1 &&
				      od_slot_bootable((uint8_t)flags,
						       (enum od_slot)active);

			build_record(buf, 9, (uint8_t)active, (uint8_t)flags, 2);
			CHECK(od_record_parse(buf, sizeof(buf), &rec) == expect,
			      "active %u flags 0x%02x", active, flags);
			if (expect)
				CHECK(rec.active_slot == active &&
					      rec.flags == flags &&
					      rec.max_fail == 2,
				      "fields for active %u flags 0x%02x",
				      active, flags);
		}
	}

	for (i = 0; i < sizeof(seqs) / sizeof(seqs[0]); i++) {
		bool expect = seqs[i] != 0 && seqs[i] != 0xffffffffU;

		build_record(buf, seqs[i], OD_SLOT_A, 0x01, 3);
		CHECK(od_record_parse(buf, sizeof(buf), &rec) == expect,
		      "seq 0x%08x", seqs[i]);
	}

	for (max_fail = 0; max_fail < 256; max_fail++) {
		bool expect = max_fail >= 1 && max_fail <= 7;

		build_record(buf, 5, OD_SLOT_B, 0x06, (uint8_t)max_fail);
		CHECK(od_record_parse(buf, sizeof(buf), &rec) == expect,
		      "max_fail %u", max_fail);
		if (expect)
			CHECK(rec.max_fail == max_fail, "max_fail %u kept",
			      max_fail);
	}

	build_record(buf, 5, OD_SLOT_A, 0x01, 3);
	put_le16(buf + 4, 2);
	put_le32(buf + 60, od_crc32(buf, 60));
	CHECK(!od_record_parse(buf, sizeof(buf), NULL), "version 2 is rejected");

	build_record(buf, 5, OD_SLOT_A, 0x01, 3);
	put_le16(buf + 6, 128);
	put_le32(buf + 60, od_crc32(buf, 60));
	CHECK(!od_record_parse(buf, sizeof(buf), NULL), "length 128 is rejected");

	build_record(buf, 5, OD_SLOT_A, 0x01, 3);
	put_le32(buf, 0x52424f44U);
	put_le32(buf + 60, od_crc32(buf, 60));
	CHECK(!od_record_parse(buf, sizeof(buf), NULL),
	      "byte-swapped magic is rejected");
}

static void test_record_select(void)
{
	static const uint32_t seqs[] = { 1, 2, 3, 0x7ffffffeU, 0x7fffffffU,
					 0x80000000U, 0x80000001U, 0xfffffffdU,
					 0xfffffffeU };
	struct od_record r0 = { 0 };
	struct od_record r1 = { 0 };
	struct od_record out;
	size_t i;
	size_t j;
	int v0;
	int v1;

	for (i = 0; i < sizeof(seqs) / sizeof(seqs[0]); i++) {
		for (j = 0; j < sizeof(seqs) / sizeof(seqs[0]); j++) {
			r0.seq = seqs[i];
			r0.active_slot = OD_SLOT_A;
			r1.seq = seqs[j];
			r1.active_slot = OD_SLOT_B;
			for (v0 = 0; v0 < 2; v0++) {
				for (v1 = 0; v1 < 2; v1++) {
					int expect;
					int got;

					if (v0 && v1)
						expect = (int32_t)(seqs[j] -
								   seqs[i]) > 0;
					else if (v0)
						expect = 0;
					else if (v1)
						expect = 1;
					else
						expect = -1;

					memset(&out, 0xa5, sizeof(out));
					got = od_record_select(v0, &r0, v1, &r1,
							       &out);
					CHECK(got == expect,
					      "select %08x/%d %08x/%d", seqs[i],
					      v0, seqs[j], v1);
					if (expect >= 0)
						CHECK(out.seq ==
							      (expect ? seqs[j] :
									seqs[i]),
						      "selected copy");
				}
			}
		}
	}

	r0.seq = 10;
	r1.seq = 10;
	CHECK(od_record_select(true, &r0, true, &r1, &out) == 0 &&
		      out.active_slot == OD_SLOT_A,
	      "equal seq prefers LEB 0");
	r0.seq = 0xfffffffeU;
	r1.seq = 1;
	CHECK(od_record_select(true, &r0, true, &r1, &out) == 1,
	      "seq wraps: 1 is newer than 0xfffffffe");
}

struct model {
	int action;
	int reason;
	int slot;
	int trial;
	int kind;
	int fc;
};

static int model_record_ok(const struct od_inputs *in)
{
	const struct od_record *r = &in->record;

	return in->record_valid && r->seq != 0 && r->seq != 0xffffffffU &&
	       r->active_slot <= 1 && ((r->flags >> r->active_slot) & 1) &&
	       r->max_fail >= 1 && r->max_fail <= 7;
}

static struct model reference(const struct od_inputs *in)
{
	struct model m = { 0 };
	int ok = model_record_ok(in);
	int x = ok ? in->record.active_slot : 0;
	int y = 1 - x;
	int flags = ok ? in->record.flags : 0x01;
	int st = (in->reg >> 8) & 0xff;
	int fc = (in->reg >> 16) & 0xf;
	int mf = ok ? in->record.max_fail : 3;
	int st_slot = -1;
	int st_kind = 0;
	int trial_request = -1;
	int trial_failed = 0;
	int y_bootable = (flags >> y) & 1;
	int fallback_ok = (flags & 0x04) && y_bootable;

	if (in->el == 3) {
		m.action = OD_ACTION_DIAGNOSTICS;
		m.reason = OD_REASON_DIAGNOSTICS;
		m.slot = x;
		m.fc = fc;
		m.kind = -1;
		return m;
	}

	if ((st >> 4) == 0xa)
		st_slot = 0;
	else if ((st >> 4) == 0xb)
		st_slot = 1;
	if (st_slot >= 0 && (st & 0xf) >= 1 && (st & 0xf) <= 4)
		st_kind = st & 0xf;

	switch (st_kind) {
	case 1:
		fc = 0;
		trial_request = st_slot;
		break;
	case 2:
	case 4:
		fc = fc == 15 ? 15 : fc + 1;
		break;
	case 3:
		if (st_slot != x)
			trial_failed = 1;
		else
			fc = fc == 15 ? 15 : fc + 1;
		break;
	default:
		fc = 0;
		break;
	}
	m.fc = fc;

	if (st == 0xc1 || in->key == OD_KEY_LONG) {
		m.action = OD_ACTION_MANUAL;
		m.reason = OD_REASON_MANUAL;
		m.slot = x;
		m.kind = 2;
	} else if (in->key == OD_KEY_SHORT && y_bootable) {
		m.action = OD_ACTION_BOOT;
		m.reason = OD_REASON_KEY;
		m.slot = y;
		m.trial = 1;
		m.kind = 3;
	} else if (trial_request >= 0 && ((flags >> trial_request) & 1)) {
		m.action = OD_ACTION_BOOT;
		m.reason = OD_REASON_TRIAL;
		m.slot = trial_request;
		m.trial = 1;
		m.kind = 3;
	} else if (fc >= 2 * mf) {
		m.action = OD_ACTION_BOTH_FAILING;
		m.reason = OD_REASON_BOTH_FAILING;
		if (fallback_ok && st_slot == x) {
			m.slot = y;
			m.kind = 4;
		} else {
			m.slot = x;
			m.kind = 2;
		}
	} else if (fc >= mf && fallback_ok) {
		m.action = OD_ACTION_BOOT;
		m.reason = OD_REASON_FALLBACK;
		m.slot = y;
		m.kind = 4;
	} else {
		m.action = OD_ACTION_BOOT;
		m.reason = trial_failed ? OD_REASON_TRIAL_FAILED :
			   !ok ? OD_REASON_NO_RECORD :
				 OD_REASON_NORMAL;
		m.slot = x;
		m.kind = 2;
	}

	return m;
}

static void check_decision(const struct od_inputs *in,
			   const struct od_decision *d)
{
	struct model m = reference(in);
	int ok = model_record_ok(in);
	uint32_t keep = in->reg & ~(OD_REG_MODE_MASK | OD_REG_STATE_MASK |
				    OD_REG_FAIL_MASK);

	CHECK((int)d->action == m.action && (int)d->reason == m.reason &&
		      (int)d->slot == m.slot && (int)d->trial == m.trial &&
		      (int)d->fail_count == m.fc,
	      "el %u reg 0x%08x key %d rec %d/%u/0x%02x/%u: got %d/%s/%d/%d/%d want %d/%s/%d/%d/%d",
	      in->el, in->reg, in->key, in->record_valid,
	      in->record.active_slot, in->record.flags, in->record.max_fail,
	      d->action, od_reason_name(d->reason), d->slot, d->trial,
	      d->fail_count, m.action, od_reason_name((enum od_reason)m.reason),
	      m.slot, m.trial, m.fc);

	CHECK(d->record_valid == ok, "record validity %d", d->record_valid);
	if (in->el != 3 && ((in->reg >> 8) & 0xff) == 0xc1)
		CHECK(d->action == OD_ACTION_MANUAL && d->fail_count == 0,
		      "reboot bootloader from OpenDot Linux is manual: reg 0x%08x",
		      in->reg);
	if (in->el != 3 && ((in->reg >> 8) & 0xff) != 0xc1 &&
	    in->key != OD_KEY_LONG)
		CHECK(d->action != OD_ACTION_MANUAL,
		      "no 0xC1 and no Vol+ long is not manual: reg 0x%08x",
		      in->reg);
	if (in->el != 3 && ((in->reg >> 8) & 0xff) == 0xc0 &&
	    in->key == OD_KEY_NONE)
		CHECK(d->action != OD_ACTION_MANUAL && d->fail_count == 0,
		      "an orderly reboot is never manual: reg 0x%08x",
		      in->reg);
	CHECK(d->fail_count <= OD_FAIL_COUNT_MAX, "fail count in range");

	if (m.action == OD_ACTION_DIAGNOSTICS) {
		CHECK(d->reg == in->reg, "EL3 leaves the register alone");
		return;
	}

	CHECK(d->state == od_state(d->slot, (enum od_state_kind)m.kind),
	      "state 0x%02x for slot %d kind %d", d->state, d->slot, m.kind);
	CHECK((d->reg & ~(OD_REG_MODE_MASK | OD_REG_STATE_MASK |
			  OD_REG_FAIL_MASK)) == keep,
	      "foreign bits preserved in 0x%08x", d->reg);
	CHECK((d->reg & OD_REG_MODE_MASK) == 0, "reboot mode cleared");
	CHECK(((d->reg & OD_REG_STATE_MASK) >> OD_REG_STATE_SHIFT) == d->state,
	      "state written");
	CHECK(((d->reg & OD_REG_FAIL_MASK) >> OD_REG_FAIL_SHIFT) ==
		      d->fail_count,
	      "fail count written");
	CHECK(d->committed == (ok ? in->record.active_slot : 0),
	      "committed slot");
	CHECK(d->trial == ((d->state & 0x0f) == OD_KIND_TRIAL),
	      "trial flag matches the state kind");
	CHECK(od_slot_bootable(d->flags, d->slot),
	      "selection requires a bootable slot");
	if (d->reason == OD_REASON_FALLBACK ||
	    (d->reason == OD_REASON_BOTH_FAILING && d->slot != d->committed))
		CHECK(od_slot_bootable(d->flags, d->slot) &&
			      (d->flags & OD_FLAG_FALLBACK_ALLOWED) &&
			      d->slot != d->committed &&
			      (d->state & 0x0f) == OD_KIND_FALLBACK,
		      "fallback only to a bootable other slot");
	if (((in->reg >> 8) & 0xff) ==
	    od_state(od_other(d->committed), OD_KIND_FALLBACK))
		CHECK(d->fail_count ==
			      (((in->reg >> 16) & 0xf) == 15 ?
				       15 :
				       ((in->reg >> 16) & 0xf) + 1),
		      "a fallback slot crash counts, saturating");
}

static void test_decide_exhaustive(void)
{
	static const uint8_t max_fails[] = { 0, 1, 2, 3, 7, 8, 255 };
	static const uint32_t foreign[] = { 0, 0x000000f0U, 0xfff000f0U };
	struct od_inputs in;
	struct od_decision d;
	unsigned int el;
	unsigned int st;
	unsigned int fc;
	unsigned int rm;
	unsigned int key;
	int rec;
	size_t f;

	for (el = 1; el <= 3; el++)
	for (st = 0; st < 256; st++)
	for (fc = 0; fc < 16; fc++)
	for (rm = 0; rm < 16; rm++)
	for (key = OD_KEY_NONE; key <= OD_KEY_LONG; key++)
	for (f = 0; f < sizeof(foreign) / sizeof(foreign[0]); f++)
	for (rec = -1; rec < 2 * 8 * (int)sizeof(max_fails); rec++) {
		memset(&in, 0, sizeof(in));
		in.el = el;
		in.reg = foreign[f] | rm | st << 8 | fc << 16;
		in.key = (enum od_key)key;
		if (rec >= 0) {
			uint8_t active = rec & 1;
			uint8_t flags = (rec >> 1) & 7;

			flags |= active ? OD_FLAG_SLOT_B_BOOTABLE :
					  OD_FLAG_SLOT_A_BOOTABLE;
			in.record_valid = true;
			in.record.seq = 100;
			in.record.active_slot = active;
			in.record.flags = flags;
			in.record.max_fail = max_fails[(rec >> 4) %
						       sizeof(max_fails)];
		}
		od_decide(&in, &d);
		check_decision(&in, &d);
	}
}

static uint32_t reg_of(uint8_t st, uint8_t fc, uint8_t rm)
{
	return (uint32_t)rm | (uint32_t)st << 8 | (uint32_t)fc << 16;
}

static struct od_decision decide(uint32_t reg, enum od_key key, int active,
				 uint8_t flags)
{
	struct od_inputs in = { 0 };
	struct od_decision d;

	in.el = 2;
	in.reg = reg;
	in.key = key;
	if (active >= 0) {
		in.record_valid = true;
		in.record.seq = 1;
		in.record.active_slot = (uint8_t)active;
		in.record.flags = flags;
		in.record.max_fail = OD_MAX_FAIL_DEFAULT;
	}
	od_decide(&in, &d);

	return d;
}

static void test_failure_modes(void)
{
	struct od_decision d;
	uint32_t reg;
	int boot;

	d = decide(reg_of(0xb3, 0, 0), OD_KEY_NONE, OD_SLOT_A, 0x07);
	CHECK(d.slot == OD_SLOT_A && d.reason == OD_REASON_TRIAL_FAILED &&
		      d.state == 0xa2,
	      "trial of B panicked: A boots, trial-failed");

	d = decide(reg_of(0xb1, 0, 0), OD_KEY_NONE, OD_SLOT_A, 0x07);
	CHECK(d.slot == OD_SLOT_B && d.trial && d.state == 0xb3 &&
		      d.reason == OD_REASON_TRIAL,
	      "reboot try-b starts a trial of B");

	d = decide(reg_of(0xc0, 5, 0), OD_KEY_NONE, OD_SLOT_A, 0x07);
	CHECK(d.slot == OD_SLOT_A && d.fail_count == 0 &&
		      d.reason == OD_REASON_NORMAL,
	      "orderly reboot clears the fail count");

	d = decide(reg_of(0x00, 9, 0), OD_KEY_NONE, -1, 0);
	CHECK(d.slot == OD_SLOT_A && d.reason == OD_REASON_NO_RECORD &&
		      d.fail_count == 0,
	      "no record boots A");

	d = decide(reg_of(0xc1, 0, 3), OD_KEY_NONE, OD_SLOT_B, 0x07);
	CHECK(d.action == OD_ACTION_MANUAL && d.slot == OD_SLOT_B &&
		      d.reason == OD_REASON_MANUAL && d.state == 0xb2 &&
		      (d.reg & 0xf) == 0,
	      "reboot bootloader from OpenDot Linux is manual and cleared");

	d = decide(reg_of(0xc1, 0, 0), OD_KEY_NONE, OD_SLOT_A, 0x07);
	CHECK(d.action == OD_ACTION_MANUAL && d.slot == OD_SLOT_A &&
		      d.reason == OD_REASON_MANUAL && d.state == 0xa2 &&
		      d.fail_count == 0,
	      "0xC1 is manual whatever BL2 leaves in [3:0]");

	d = decide(reg_of(0xc1, 9, 5), OD_KEY_NONE, OD_SLOT_A, 0x07);
	CHECK(d.action == OD_ACTION_MANUAL && d.fail_count == 0 &&
		      (d.reg & 0xf) == 0,
	      "0xC1 is a clean end: the fail count restarts");

	d = decide(reg_of(0xc0, 0, 3), OD_KEY_NONE, OD_SLOT_B, 0x07);
	CHECK(d.action == OD_ACTION_BOOT && d.slot == OD_SLOT_B &&
		      d.reason == OD_REASON_NORMAL && d.state == 0xb2 &&
		      d.fail_count == 0 && (d.reg & 0xf) == 0,
	      "a plain reboot with mode 3 left by BL2 boots normally");

	d = decide(reg_of(0xc0, 7, 3), OD_KEY_NONE, OD_SLOT_A, 0x07);
	CHECK(d.action == OD_ACTION_BOOT && d.slot == OD_SLOT_A &&
		      d.reason == OD_REASON_NORMAL && d.fail_count == 0,
	      "a plain reboot with mode 3 clears the fail count");

	d = decide(reg_of(0x00, 0, 3), OD_KEY_NONE, OD_SLOT_B, 0x07);
	CHECK(d.action == OD_ACTION_BOOT && d.slot == OD_SLOT_B &&
		      d.reason == OD_REASON_NORMAL && (d.reg & 0xf) == 0,
	      "reboot mode 3 after a power-on is a normal boot, cleared");

	d = decide(reg_of(0x00, 0, 3), OD_KEY_NONE, -1, 0);
	CHECK(d.action == OD_ACTION_BOOT && d.slot == OD_SLOT_A &&
		      d.reason == OD_REASON_NO_RECORD && d.fail_count == 0,
	      "stock state, NONRST_REG2 3 and no record, boots A");

	d = decide(reg_of(0xa2, 1, 3), OD_KEY_NONE, OD_SLOT_A, 0x07);
	CHECK(d.action == OD_ACTION_BOOT && d.slot == OD_SLOT_A &&
		      d.reason == OD_REASON_NORMAL && d.fail_count == 2 &&
		      d.state == 0xa2,
	      "reboot mode 3 still counts an abnormal end of A");

	d = decide(reg_of(0xa2, 3, 3), OD_KEY_NONE, OD_SLOT_A, 0x07);
	CHECK(d.action == OD_ACTION_BOOT && d.slot == OD_SLOT_B &&
		      d.reason == OD_REASON_FALLBACK && d.fail_count == 4 &&
		      d.state == 0xb4 && (d.reg & 0xf) == 0,
	      "reboot mode 3 left by BL2 does not hide F2");

	d = decide(reg_of(0xa2, 5, 3), OD_KEY_NONE, OD_SLOT_A, 0x07);
	CHECK(d.action == OD_ACTION_BOTH_FAILING && d.slot == OD_SLOT_B &&
		      d.fail_count == 6 && d.state == 0xb4,
	      "reboot mode 3 left by BL2 does not hide F1");

	d = decide(reg_of(0xb1, 4, 3), OD_KEY_NONE, OD_SLOT_A, 0x07);
	CHECK(d.slot == OD_SLOT_B && d.trial && d.reason == OD_REASON_TRIAL &&
		      d.fail_count == 0,
	      "reboot mode 3 with a trial request starts the trial");

	d = decide(reg_of(0xc1, 9, 3), OD_KEY_SHORT, OD_SLOT_A, 0x07);
	CHECK(d.action == OD_ACTION_MANUAL && d.fail_count == 0,
	      "manual from OpenDot Linux wins over Vol+ short");

	d = decide(reg_of(0xa2, 0, 0), OD_KEY_SHORT, OD_SLOT_A, 0x01);
	CHECK(d.slot == OD_SLOT_A && !d.trial && d.reason == OD_REASON_NORMAL &&
		      d.fail_count == 1 && d.state == 0xa2,
	      "Vol+ short skips an unmarked B and counts the crash");

	d = decide(reg_of(0xb1, 4, 0), OD_KEY_NONE, OD_SLOT_A, 0x05);
	CHECK(d.slot == OD_SLOT_A && !d.trial && d.state == 0xa2 &&
		      d.fail_count == 0 && d.reason == OD_REASON_NORMAL,
	      "try-b cannot start an unmarked B even with fallback allowed");
	od_load_failed(&d);
	CHECK(d.action == OD_ACTION_STOP, "a failed A cannot load unmarked B");

	d = decide(reg_of(0xa1, 4, 0), OD_KEY_SHORT, OD_SLOT_B, 0x06);
	CHECK(d.slot == OD_SLOT_B && !d.trial && d.state == 0xb2,
	      "neither Vol+ nor try-a can start an unmarked A");

	d = decide(reg_of(0xb1, 0, 0), OD_KEY_SHORT, -1, 0);
	CHECK(d.slot == OD_SLOT_A && !d.trial && d.reason == OD_REASON_NO_RECORD,
	      "without a record only A is eligible");

	d = decide(reg_of(0xc0, 0, 0), OD_KEY_SHORT, OD_SLOT_A, 0x03);
	CHECK(d.slot == OD_SLOT_B && d.trial && d.reason == OD_REASON_KEY,
	      "Vol+ can try a marked B without automatic fallback");

	d = decide(reg_of(0xa2, 0, 0), OD_KEY_LONG, OD_SLOT_A, 0x07);
	CHECK(d.action == OD_ACTION_MANUAL, "Vol+ long is manual");

	reg = 0;
	for (boot = 0; boot <= 24; boot++) {
		d = decide(reg, OD_KEY_NONE, OD_SLOT_A, 0x07);
		reg = d.reg;
		CHECK(d.fail_count == (boot < 15 ? boot : 15),
		      "boot %d after %d crashes has fc %u", boot, boot,
		      d.fail_count);
		if (boot < 3)
			CHECK(d.slot == OD_SLOT_A && d.state == 0xa2 &&
				      d.action == OD_ACTION_BOOT,
			      "crash %d of A keeps A", boot);
		else if (boot < 6)
			CHECK(d.slot == OD_SLOT_B && d.state == 0xb4 &&
				      d.reason == OD_REASON_FALLBACK,
			      "crash %d falls back to B", boot);
		else
			CHECK(d.action == OD_ACTION_BOTH_FAILING &&
				      d.reason == OD_REASON_BOTH_FAILING &&
				      d.slot == (boot % 2 ? OD_SLOT_B :
							    OD_SLOT_A) &&
				      d.state == (boot % 2 ? 0xb4 : 0xa2),
			      "crash %d alternates the slots", boot);
	}

	reg = 0;
	for (boot = 0; boot <= 20; boot++) {
		d = decide(reg, OD_KEY_NONE, OD_SLOT_A, 0x03);
		reg = d.reg;
		CHECK(d.slot == OD_SLOT_A && d.state == 0xa2 &&
			      d.action == (boot < 6 ? OD_ACTION_BOOT :
						      OD_ACTION_BOTH_FAILING) &&
			      d.fail_count == (boot < 15 ? boot : 15),
		      "without FALLBACK_ALLOWED crash %d retries A", boot);
	}

	reg = 0;
	for (boot = 0; boot <= 20; boot++) {
		d = decide(reg, OD_KEY_NONE, OD_SLOT_A, 0x07);
		CHECK(d.slot == OD_SLOT_A && d.fail_count == (boot ? 1 : 0) &&
			      d.reason == OD_REASON_NORMAL,
		      "isolated crash %d after a healthy run counts from 1",
		      boot);
		reg = d.reg & ~OD_REG_FAIL_MASK;
	}

	d = decide(reg_of(0xb4, 5, 0), OD_KEY_NONE, OD_SLOT_A, 0x07);
	CHECK(d.action == OD_ACTION_BOTH_FAILING && d.slot == OD_SLOT_A &&
		      d.state == 0xa2 && d.fail_count == 6,
	      "the fallback slot crashing to 2 * max_fail goes back to A");

	d = decide(reg_of(0xb4, 0, 0), OD_KEY_NONE, OD_SLOT_A, 0x07);
	CHECK(d.slot == OD_SLOT_A && d.reason == OD_REASON_NORMAL &&
		      d.fail_count == 1,
	      "a crash of the fallback slot after a healthy run tries A");

	d = decide(reg_of(0xb3, 9, 0), OD_KEY_NONE, OD_SLOT_A, 0x07);
	CHECK(d.action == OD_ACTION_BOTH_FAILING && d.slot == OD_SLOT_A &&
		      d.fail_count == 9,
	      "a failed trial while both fail goes back to A");

	d = decide(reg_of(0xa2, 13, 0), OD_KEY_NONE, OD_SLOT_B, 0x06);
	CHECK(d.action == OD_ACTION_BOTH_FAILING && d.slot == OD_SLOT_B &&
		      d.state == 0xb2,
	      "both failing without a bootable other slot stays on B");

	d = decide(reg_of(0xa2, 2, 0), OD_KEY_NONE, OD_SLOT_A, 0x03);
	CHECK(d.slot == OD_SLOT_A && d.reason == OD_REASON_NORMAL,
	      "no fallback without FALLBACK_ALLOWED");

	d = decide(reg_of(0xb4, 3, 0), OD_KEY_NONE, OD_SLOT_A, 0x07);
	CHECK(d.slot == OD_SLOT_B && d.reason == OD_REASON_FALLBACK &&
		      d.fail_count == 4,
	      "a crash during a fallback boot counts");

	d = decide(reg_of(0xa3, 1, 0), OD_KEY_NONE, OD_SLOT_A, 0x07);
	CHECK(d.slot == OD_SLOT_A && d.fail_count == 2 &&
		      d.reason == OD_REASON_NORMAL,
	      "a crash in a trial of the committed slot counts");

	d = decide(reg_of(0x5a, 7, 0), OD_KEY_NONE, OD_SLOT_A, 0x07);
	CHECK(d.fail_count == 0 && d.reason == OD_REASON_NORMAL,
	      "an invalid state reads as clean");

	d = decide(reg_of(0xa2, 15, 0), OD_KEY_NONE, OD_SLOT_A, 0x07);
	CHECK(d.fail_count == 15, "fail count saturates");

	d = decide(reg_of(0xb4, 15, 0), OD_KEY_NONE, OD_SLOT_A, 0x07);
	CHECK(d.fail_count == 15 && d.slot == OD_SLOT_A,
	      "fail count saturates after a fallback crash");
}

static void test_record_sanity_in_decide(void)
{
	struct od_inputs in = { 0 };
	struct od_decision d;
	static const uint8_t bad_max_fail[] = { 0, 8, 15, 255 };
	size_t i;

	in.el = 2;
	in.reg = reg_of(0xb2, 2, 0);
	in.record_valid = true;
	in.record.seq = 4;
	in.record.active_slot = OD_SLOT_B;
	in.record.flags = 0x07;

	for (i = 0; i < sizeof(bad_max_fail); i++) {
		in.record.max_fail = bad_max_fail[i];
		od_decide(&in, &d);
		CHECK(!d.record_valid && d.committed == OD_SLOT_A &&
			      d.slot == OD_SLOT_A &&
			      d.reason == OD_REASON_NO_RECORD,
		      "max_fail %u is no record", bad_max_fail[i]);
	}

	in.record.max_fail = 3;
	in.record.active_slot = 2;
	od_decide(&in, &d);
	CHECK(!d.record_valid && d.slot == OD_SLOT_A,
	      "active slot 2 is no record");

	in.record.active_slot = OD_SLOT_B;
	in.record.flags = 0x05;
	od_decide(&in, &d);
	CHECK(!d.record_valid && d.slot == OD_SLOT_A,
	      "an unbootable active slot is no record");

	in.record.flags = 0x07;
	in.record.seq = 0;
	od_decide(&in, &d);
	CHECK(!d.record_valid, "seq 0 is no record");

	in.record.seq = 4;
	in.record.max_fail = 1;
	od_decide(&in, &d);
	CHECK(d.record_valid && d.slot == OD_SLOT_A &&
		      d.reason == OD_REASON_BOTH_FAILING && d.fail_count == 3,
	      "max_fail 1: fc 3 of B alternates to A");
}

static void test_load_failed(void)
{
	struct od_decision d;

	d = decide(reg_of(0xb1, 0, 0), OD_KEY_NONE, OD_SLOT_A, 0x07);
	od_load_failed(&d);
	CHECK(d.action == OD_ACTION_BOOT && d.slot == OD_SLOT_A && !d.trial &&
		      d.reason == OD_REASON_TRIAL_LOAD_FAILED &&
		      d.state == 0xa2 && ((d.reg >> 8) & 0xff) == 0xa2,
	      "trial load failure boots the committed slot");

	d = decide(reg_of(0xc0, 0, 0), OD_KEY_NONE, OD_SLOT_A, 0x03);
	od_load_failed(&d);
	CHECK(d.action == OD_ACTION_BOOT && d.slot == OD_SLOT_B &&
		      d.reason == OD_REASON_FALLBACK && d.state == 0xb4,
	      "normal load failure falls back to a bootable slot");
	od_load_failed(&d);
	CHECK(d.action == OD_ACTION_STOP, "fallback load failure stops");
	od_load_failed(&d);
	CHECK(d.action == OD_ACTION_STOP, "stop is final");

	d = decide(reg_of(0xc0, 0, 0), OD_KEY_NONE, OD_SLOT_A, 0x01);
	od_load_failed(&d);
	CHECK(d.action == OD_ACTION_STOP && d.reason == OD_REASON_BOTH_FAILING,
	      "normal load failure without a bootable other slot stops");

	d = decide(reg_of(0x00, 0, 0), OD_KEY_NONE, -1, 0);
	od_load_failed(&d);
	CHECK(d.action == OD_ACTION_STOP, "no record and no load stops");

	d = decide(reg_of(0xb1, 0, 0), OD_KEY_NONE, OD_SLOT_A, 0x07);
	od_load_failed(&d);
	od_load_failed(&d);
	CHECK(d.action == OD_ACTION_STOP && d.reason == OD_REASON_BOTH_FAILING,
	      "trial then committed load failure stops: B was already tried");

	d = decide(reg_of(0xa1, 0, 0), OD_KEY_NONE, OD_SLOT_A, 0x07);
	CHECK(d.trial && d.slot == OD_SLOT_A, "trial of the committed slot");
	od_load_failed(&d);
	CHECK(d.action == OD_ACTION_BOOT && d.slot == OD_SLOT_B &&
		      d.reason == OD_REASON_FALLBACK && d.state == 0xb4,
	      "a failed trial of the committed slot falls back, not reloads");
	od_load_failed(&d);
	CHECK(d.action == OD_ACTION_STOP, "then both slots failed");

	d = decide(reg_of(0xa2, 2, 0), OD_KEY_NONE, OD_SLOT_A, 0x07);
	CHECK(d.action == OD_ACTION_BOOT && d.slot == OD_SLOT_B &&
		      d.reason == OD_REASON_FALLBACK && d.fail_count == 3,
	      "fc 3 falls back to B");
	od_load_failed(&d);
	CHECK(d.action == OD_ACTION_BOOT && d.slot == OD_SLOT_A && !d.trial &&
		      d.reason == OD_REASON_FALLBACK_LOAD_FAILED &&
		      d.state == 0xa2 && ((d.reg >> 8) & 0xff) == 0xa2 &&
		      d.fail_count == 3 && ((d.reg >> 16) & 0xf) == 3,
	      "fallback: a B load failure boots A as X2, still counted");
	od_load_failed(&d);
	CHECK(d.action == OD_ACTION_STOP && d.reason == OD_REASON_BOTH_FAILING &&
		      d.state == 0xa2,
	      "fallback: A failing too stops");
	od_load_failed(&d);
	CHECK(d.action == OD_ACTION_STOP, "stop stays final");

	d = decide(reg_of(0xb2, 2, 0), OD_KEY_NONE, OD_SLOT_B, 0x07);
	CHECK(d.action == OD_ACTION_BOOT && d.slot == OD_SLOT_A &&
		      d.reason == OD_REASON_FALLBACK && d.state == 0xa4,
	      "fc 3 with B committed falls back to A");
	od_load_failed(&d);
	CHECK(d.action == OD_ACTION_BOOT && d.slot == OD_SLOT_B &&
		      d.reason == OD_REASON_FALLBACK_LOAD_FAILED && d.state == 0xb2,
	      "fallback: an A load failure boots B as X2");

	d = decide(reg_of(0xa2, 5, 0), OD_KEY_NONE, OD_SLOT_A, 0x07);
	CHECK(d.action == OD_ACTION_BOTH_FAILING && d.slot == OD_SLOT_B,
	      "both failing after A chooses B");
	od_load_failed(&d);
	CHECK(d.action == OD_ACTION_BOOT && d.slot == OD_SLOT_A &&
		      d.reason == OD_REASON_FALLBACK_LOAD_FAILED &&
		      d.state == 0xa2 && d.fail_count == 6 &&
		      ((d.reg >> 16) & 0xf) == 6,
	      "both failing: a B load failure boots A as X2");
	od_load_failed(&d);
	CHECK(d.action == OD_ACTION_STOP && d.reason == OD_REASON_BOTH_FAILING,
	      "both failing: both loads failing stops");

	d = decide(reg_of(0xb4, 5, 0), OD_KEY_NONE, OD_SLOT_A, 0x07);
	CHECK(d.action == OD_ACTION_BOTH_FAILING && d.slot == OD_SLOT_A,
	      "both failing after B chooses A");
	od_load_failed(&d);
	CHECK(d.action == OD_ACTION_BOOT && d.slot == OD_SLOT_B &&
		      d.reason == OD_REASON_FALLBACK && d.state == 0xb4 &&
		      d.fail_count == 6 && ((d.reg >> 16) & 0xf) == 6,
	      "both failing: an A load failure falls back to B");
	od_load_failed(&d);
	CHECK(d.action == OD_ACTION_STOP && d.reason == OD_REASON_BOTH_FAILING,
	      "both failing: A then B failing stops");

	d = decide(reg_of(0xc0, 0, 0), OD_KEY_NONE, OD_SLOT_A, 0x07);
	d.reg = 0xfff000f3U | (d.reg & 0x000fff00U);
	od_load_failed(&d);
	CHECK((d.reg & 0xfff000f0U) == 0xfff000f0U && (d.reg & 0xfU) == 0,
	      "load failure keeps the unknown bits and clears the mode");
}

static void test_helpers(void)
{
	unsigned int r;

	CHECK(od_state(OD_SLOT_A, OD_KIND_TRIAL_REQUEST) == 0xa1, "A1");
	CHECK(od_state(OD_SLOT_B, OD_KIND_FALLBACK) == 0xb4, "B4");
	CHECK(od_other(OD_SLOT_A) == OD_SLOT_B && od_other(OD_SLOT_B) == OD_SLOT_A,
	      "other slot");
	CHECK(od_slot_letter(OD_SLOT_A) == 'a' && od_slot_letter(OD_SLOT_B) == 'b',
	      "slot letters");
	CHECK(od_reg_compose(0xffffffffU, 0xa2, 3) == 0xfff3a2f0U, "compose");
	CHECK(od_reg_compose(0, 0xb3, 0x1f) == 0x000fb300U, "compose masks fc");
	for (r = 0; r < OD_REASON_COUNT; r++)
		CHECK(strcmp(od_reason_name((enum od_reason)r), "unknown") != 0,
		      "reason %u has a name", r);
	CHECK(strcmp(od_reason_name(OD_REASON_COUNT), "unknown") == 0,
	      "out of range reason");
	CHECK(strcmp(od_reason_name(OD_REASON_TRIAL_LOAD_FAILED),
		     "trial-load-failed") == 0,
	      "reason spelling");
	CHECK(strcmp(od_reason_name(OD_REASON_FALLBACK_LOAD_FAILED),
		     "fallback-load-failed") == 0,
	      "fallback-load-failed spelling");
	CHECK(!strcmp(od_action_name(OD_ACTION_DIAGNOSTICS), "DIAG") &&
		      !strcmp(od_action_name(OD_ACTION_MANUAL), "MANUAL") &&
		      !strcmp(od_action_name(OD_ACTION_BOTH_FAILING), "BOTH") &&
		      !strcmp(od_action_name(OD_ACTION_BOOT), "BOOT") &&
		      !strcmp(od_action_name(OD_ACTION_STOP), "STOP"),
	      "action names");
	CHECK(!strcmp(od_action_name((enum od_action)(OD_ACTION_STOP + 1)),
		      "unknown"),
	      "out of range action");
}

int main(void)
{
	test_crc32();
	test_golden_record();
	test_record_bit_flips();
	test_record_fields();
	test_record_select();
	test_helpers();
	test_failure_modes();
	test_record_sanity_in_decide();
	test_load_failed();
	test_decide_exhaustive();

	printf("test_opendot_ab: %lu checks, %lu failures\n", checks, failures);

	return failures ? EXIT_FAILURE : EXIT_SUCCESS;
}
