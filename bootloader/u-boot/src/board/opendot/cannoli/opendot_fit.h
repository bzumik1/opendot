/* SPDX-License-Identifier: GPL-2.0-or-later */

#ifndef __OPENDOT_FIT_H
#define __OPENDOT_FIT_H

#ifdef __UBOOT__
#include <linux/types.h>
#else
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
typedef uint8_t u8;
typedef uint64_t u64;
#endif

#define OD_BOOT_MAX 0xd0b000
#define OD_KERNEL_ADDR 0x40200000
#define OD_KERNEL_END 0x42fc0000
#define OD_FDT_ADDR 0x46000000
#define OD_FDT_END 0x46800000
#define OD_RAMDISK_ADDR 0x52000000
#define OD_RAMDISK_END 0x5c000000

#define OD_CONF_NAME_MAX 63
#define OD_BOOTM_ARG_SIZE (16 + 1 + OD_CONF_NAME_MAX + 1)
#define OD_IMAGE_HEADER_SIZE 64

bool od_conf_name_valid(const char *name, int len);
bool od_range_inside(u64 start, u64 size, u64 from, u64 to);
int od_boot_volume_size(long long used, long long capacity);
int od_image_check(const u8 *image, u64 len, u64 load, u64 end,
		   u64 *image_size);
int od_bootm_arg(char *out, size_t size, unsigned long addr, const char *conf);

#endif
