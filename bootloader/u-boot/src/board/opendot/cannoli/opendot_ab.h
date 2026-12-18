/* SPDX-License-Identifier: GPL-2.0-or-later */

#ifndef OPENDOT_AB_H
#define OPENDOT_AB_H

#ifdef __UBOOT__
#include <linux/types.h>
#else
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#endif

#define OD_RECORD_MAGIC 0x5242444fU
#define OD_RECORD_VERSION 1
#define OD_RECORD_LENGTH 64
#define OD_RECORD_CRC_OFFSET 60

#define OD_FLAG_SLOT_A_BOOTABLE 0x01
#define OD_FLAG_SLOT_B_BOOTABLE 0x02
#define OD_FLAG_FALLBACK_ALLOWED 0x04

#define OD_MAX_FAIL_DEFAULT 3
#define OD_MAX_FAIL_MIN 1
#define OD_MAX_FAIL_MAX 7
#define OD_FAIL_COUNT_MAX 15

#define OD_REG_MODE_MASK 0x0000000fU
#define OD_REG_STATE_SHIFT 8
#define OD_REG_STATE_MASK 0x0000ff00U
#define OD_REG_FAIL_SHIFT 16
#define OD_REG_FAIL_MASK 0x000f0000U

#define OD_STATE_CLEAN 0x00
#define OD_STATE_ORDERLY 0xc0
#define OD_STATE_ORDERLY_BOOTLOADER 0xc1

enum od_slot {
	OD_SLOT_A = 0,
	OD_SLOT_B = 1,
};

enum od_state_kind {
	OD_KIND_TRIAL_REQUEST = 1,
	OD_KIND_COMMITTED = 2,
	OD_KIND_TRIAL = 3,
	OD_KIND_FALLBACK = 4,
};

enum od_key {
	OD_KEY_NONE,
	OD_KEY_SHORT,
	OD_KEY_LONG,
};

enum od_action {
	OD_ACTION_DIAGNOSTICS,
	OD_ACTION_MANUAL,
	OD_ACTION_BOTH_FAILING,
	OD_ACTION_BOOT,
	OD_ACTION_STOP,
};

enum od_reason {
	OD_REASON_NORMAL,
	OD_REASON_TRIAL,
	OD_REASON_KEY,
	OD_REASON_TRIAL_FAILED,
	OD_REASON_TRIAL_LOAD_FAILED,
	OD_REASON_FALLBACK,
	OD_REASON_FALLBACK_LOAD_FAILED,
	OD_REASON_MANUAL,
	OD_REASON_BOTH_FAILING,
	OD_REASON_NO_RECORD,
	OD_REASON_DIAGNOSTICS,
	OD_REASON_COUNT,
};

struct od_record {
	uint32_t seq;
	uint8_t active_slot;
	uint8_t flags;
	uint8_t max_fail;
};

struct od_inputs {
	unsigned int el;
	uint32_t reg;
	enum od_key key;
	bool record_valid;
	struct od_record record;
};

struct od_decision {
	enum od_action action;
	enum od_reason reason;
	enum od_slot slot;
	enum od_slot committed;
	bool trial;
	bool record_valid;
	uint8_t flags;
	uint8_t tried;
	uint8_t state;
	uint8_t fail_count;
	uint32_t seq;
	uint32_t reg;
};

uint32_t od_crc32(const uint8_t *buf, size_t len);
bool od_record_sane(const struct od_record *rec);
bool od_record_parse(const uint8_t *buf, size_t len, struct od_record *rec);
int od_record_select(bool valid0, const struct od_record *rec0, bool valid1,
		     const struct od_record *rec1, struct od_record *out);
uint8_t od_state(enum od_slot slot, enum od_state_kind kind);
uint32_t od_reg_compose(uint32_t reg, uint8_t state, uint8_t fail_count);
bool od_slot_bootable(uint8_t flags, enum od_slot slot);
enum od_slot od_other(enum od_slot slot);
void od_decide(const struct od_inputs *in, struct od_decision *out);
void od_load_failed(struct od_decision *d);
const char *od_reason_name(enum od_reason reason);
const char *od_action_name(enum od_action action);
char od_slot_letter(enum od_slot slot);

#endif
