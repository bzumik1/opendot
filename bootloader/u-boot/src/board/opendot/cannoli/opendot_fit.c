// SPDX-License-Identifier: GPL-2.0-or-later

#ifdef __UBOOT__
#include <errno.h>
#include <stdio.h>
#include <vsprintf.h>
#include <linux/string.h>
#else
#include <errno.h>
#include <stdio.h>
#include <string.h>
#endif

#include "opendot_fit.h"

#define OD_IMAGE_TEXT_OFFSET 8
#define OD_IMAGE_SIZE 16
#define OD_IMAGE_FLAGS 24
#define OD_IMAGE_MAGIC 56
#define OD_IMAGE_FLAG_ANY_BASE 0x8

static bool od_alnum(char c)
{
	return (c >= '0' && c <= '9') || (c >= 'A' && c <= 'Z') ||
	       (c >= 'a' && c <= 'z');
}

bool od_conf_name_valid(const char *name, int len)
{
	int i;

	if (!name || len < 1 || len > OD_CONF_NAME_MAX || !od_alnum(name[0]))
		return false;

	for (i = 1; i < len; i++) {
		if (!od_alnum(name[i]) && name[i] != '-' && name[i] != '_' &&
		    name[i] != '.')
			return false;
	}

	return name[len] == '\0';
}

bool od_range_inside(u64 start, u64 size, u64 from, u64 to)
{
	return size && start >= from && start < to && size <= to - start;
}

int od_boot_volume_size(long long used, long long capacity)
{
	if (used <= 0)
		return -ENODATA;
	if (used > capacity)
		return -EINVAL;
	if (used > OD_BOOT_MAX)
		return -EFBIG;

	return used;
}

static u64 od_le64(const u8 *p)
{
	u64 v = 0;
	int i;

	for (i = 7; i >= 0; i--)
		v = v << 8 | p[i];

	return v;
}

int od_image_check(const u8 *image, u64 len, u64 load, u64 end,
		   u64 *image_size)
{
	u64 size;

	if (len < OD_IMAGE_HEADER_SIZE ||
	    memcmp(image + OD_IMAGE_MAGIC, "ARMd", 4))
		return -ENOEXEC;
	if (od_le64(image + OD_IMAGE_TEXT_OFFSET) ||
	    !(od_le64(image + OD_IMAGE_FLAGS) & OD_IMAGE_FLAG_ANY_BASE))
		return -ENOEXEC;

	size = od_le64(image + OD_IMAGE_SIZE);
	if (!size)
		return -ENOEXEC;
	if (!od_range_inside(load, size, load, end) ||
	    !od_range_inside(load, len, load, end))
		return -ERANGE;
	*image_size = size;

	return 0;
}

int od_bootm_arg(char *out, size_t size, unsigned long addr, const char *conf)
{
	int len;

	if (!od_conf_name_valid(conf, strlen(conf)))
		return -EINVAL;

	len = snprintf(out, size, "%lx#%s", addr, conf);

	return len > 0 && (size_t)len < size ? 0 : -ENOSPC;
}
