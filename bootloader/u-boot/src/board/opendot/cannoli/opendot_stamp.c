// SPDX-License-Identifier: GPL-2.0-or-later

#include "opendot_stamp.h"

#ifdef __UBOOT__
const struct od_stamp od_stamp
	__attribute__((__used__, __section__(".rodata.opendot_stamp"))) = {
	.magic = {
		'O', 'p', 'e', 'n', 'D', 'o', 't', ' ',
		'U', '-', 'B', 'o', 'o', 't', ' ', '1',
	},
};
#endif

bool od_stamp_hex(const volatile struct od_stamp *stamp,
		  char out[OD_STAMP_HEX_SIZE])
{
	static const char digits[] = "0123456789abcdef";
	u8 any = 0;
	size_t i;

	for (i = 0; i < OD_STAMP_ID_SIZE; i++) {
		u8 byte = stamp->id[i];

		any |= byte;
		out[2 * i] = digits[byte >> 4];
		out[2 * i + 1] = digits[byte & 15];
	}
	out[2 * OD_STAMP_ID_SIZE] = '\0';

	return any;
}
