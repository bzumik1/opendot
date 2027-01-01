/* SPDX-License-Identifier: GPL-2.0-or-later */

#ifndef OPENDOT_RAM_IMAGE_H
#define OPENDOT_RAM_IMAGE_H

#ifdef __UBOOT__
#include <linux/types.h>
#else
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#endif

#define OD_FDT_MAGIC 0xd00dfeedU
#define OD_FDT_HEADER_SIZE 40
#define OD_FDT_VERSION 17

bool od_ram_image_fit(const uint8_t *image, size_t size, uint64_t *fit);

#endif
