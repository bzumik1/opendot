/* SPDX-License-Identifier: GPL-2.0-or-later */

#ifndef __OPENDOT_STAMP_H
#define __OPENDOT_STAMP_H

#ifdef __UBOOT__
#include <linux/types.h>
#else
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
typedef uint8_t u8;
#endif

#define OD_STAMP_MAGIC_SIZE 16
#define OD_STAMP_SEQUENCE_SIZE 4
#define OD_STAMP_LABEL_SIZE 11
#define OD_STAMP_ID_SIZE 32
#define OD_STAMP_HEX_SIZE (2 * OD_STAMP_ID_SIZE + 1)

struct od_stamp {
	u8 magic[OD_STAMP_MAGIC_SIZE];
	u8 sequence[OD_STAMP_SEQUENCE_SIZE];
	u8 slot;
	u8 label[OD_STAMP_LABEL_SIZE];
	u8 id[OD_STAMP_ID_SIZE];
};

extern const struct od_stamp od_stamp;

bool od_stamp_hex(const volatile struct od_stamp *stamp,
		  char out[OD_STAMP_HEX_SIZE]);

#endif
