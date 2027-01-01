// SPDX-License-Identifier: GPL-2.0-or-later

#ifdef __UBOOT__
#include <linux/string.h>
#else
#include <string.h>
#endif

#include "opendot_diag.h"
#include "opendot_ram_image.h"

#define OD_FDT_TOTALSIZE 4
#define OD_FDT_OFF_STRINGS 12
#define OD_FDT_VERSION_OFF 20
#define OD_FDT_SIZE_STRINGS 32

static uint32_t od_fdt32(const uint8_t *p)
{
	return (uint32_t)p[0] << 24 | (uint32_t)p[1] << 16 |
	       (uint32_t)p[2] << 8 | p[3];
}

static bool od_has_name(const uint8_t *strings, size_t size, const char *name)
{
	const size_t len = strlen(name) + 1;
	size_t i;

	for (i = 0; len <= size && i <= size - len; i++)
		if (!memcmp(strings + i, name, len))
			return true;

	return false;
}

bool od_ram_image_fit(const uint8_t *image, size_t size, uint64_t *fit)
{
	const uint64_t offset = od_bootimg_fit_addr(image, 0, size);
	const uint8_t *fdt;
	uint32_t strings;
	uint32_t strings_size;
	uint32_t total;

	if (size < OD_FDT_HEADER_SIZE || offset > size - OD_FDT_HEADER_SIZE)
		return false;

	fdt = image + offset;
	total = od_fdt32(fdt + OD_FDT_TOTALSIZE);
	strings = od_fdt32(fdt + OD_FDT_OFF_STRINGS);
	strings_size = od_fdt32(fdt + OD_FDT_SIZE_STRINGS);
	if (od_fdt32(fdt) != OD_FDT_MAGIC ||
	    od_fdt32(fdt + OD_FDT_VERSION_OFF) != OD_FDT_VERSION ||
	    total < OD_FDT_HEADER_SIZE || total > size - offset ||
	    strings > total || strings_size > total - strings ||
	    od_has_name(fdt + strings, strings_size, "data-offset") ||
	    od_has_name(fdt + strings, strings_size, "data-position"))
		return false;
	*fit = offset;

	return true;
}
