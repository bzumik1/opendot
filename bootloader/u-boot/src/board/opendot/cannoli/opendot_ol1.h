/* SPDX-License-Identifier: GPL-2.0-or-later */

#ifndef OPENDOT_OL1_H
#define OPENDOT_OL1_H

#ifdef __UBOOT__
#include <linux/types.h>
#else
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#endif

#define OD_OL1_LINE_MIN 4096U
#define OD_OL1_IMAGE_MIN 16777216U
#define OD_OL1_ANSWER_SIZE 512
#define OD_OL1_BUILD_MAX 64
#define OD_OL1_FIELDS_MAX 64
#define OD_OL1_SESSION_LEN 16
#define OD_OL1_BOOT_LEN 32
#define OD_OL1_SHA256_LEN 32
#define OD_OL1_SHA256_HEX 64

enum od_ol1_state {
	OD_OL1_EMPTY,
	OD_OL1_LOADING,
	OD_OL1_READY,
	OD_OL1_BOOTING,
	OD_OL1_FAILED,
};

enum od_ol1_nand {
	OD_OL1_NAND_UNTOUCHED,
	OD_OL1_NAND_BUSY,
	OD_OL1_NAND_READ,
};

struct od_ol1_ops {
	void (*sha256)(void *ctx, const uint8_t *data, size_t len,
		       uint8_t digest[OD_OL1_SHA256_LEN]);
	void (*send)(void *ctx, const char *line, size_t len);
	bool (*bootable)(void *ctx, const uint8_t *image, size_t size);
	bool (*dryrun)(void *ctx, char *fields, size_t size);
};

struct od_ol1_setup {
	const struct od_ol1_ops *ops;
	void *ctx;
	const char *build;
	unsigned int el;
	uint64_t reset_ticks;
	uint64_t config_ticks;
	uint32_t starts;
	uint8_t *image;
	uint32_t max;
	char *lines;
	size_t lines_size;
	uint32_t line;
};

struct od_ol1 {
	struct od_ol1_setup setup;
	char boot[OD_OL1_BOOT_LEN + 1];
	char session[OD_OL1_SESSION_LEN];
	bool open;
	uint32_t id;
	char *line;
	size_t fill;
	bool skip;
	char *last;
	size_t last_len;
	char answer[OD_OL1_ANSWER_SIZE];
	size_t answer_len;
	enum od_ol1_state state;
	enum od_ol1_nand nand;
	uint32_t size;
	uint32_t next;
	char sha256[OD_OL1_SHA256_HEX];
	char fields[OD_OL1_FIELDS_MAX];
};

bool od_ol1_init(struct od_ol1 *o, const struct od_ol1_setup *setup);
void od_ol1_input(struct od_ol1 *o, const uint8_t *data, size_t len);
bool od_ol1_boot_requested(const struct od_ol1 *o);

#endif
