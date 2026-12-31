/* SPDX-License-Identifier: GPL-2.0-or-later */

#ifndef OPENDOT_START_H
#define OPENDOT_START_H

#ifdef __UBOOT__
#include <linux/types.h>
#else
#include <stdbool.h>
#endif

#define OD_RAM_LOADER_EL 3

enum od_start {
	OD_START_FLASH,
	OD_START_NO_FLASH,
	OD_START_RAM,
	OD_START_REFUSED,
};

static inline enum od_start od_start_mode(bool ram, bool fastboot, bool ubi,
					  unsigned int el)
{
	if (ram && !fastboot && el != OD_RAM_LOADER_EL)
		return OD_START_REFUSED;
	if (ram)
		return OD_START_RAM;

	return ubi ? OD_START_FLASH : OD_START_NO_FLASH;
}

static inline bool od_start_reads_inputs(bool ram, unsigned int el)
{
	return !ram && el != OD_RAM_LOADER_EL;
}

static inline bool od_start_boots_slot(bool ram, bool fastboot)
{
	return !ram || fastboot;
}

static inline bool od_start_fixes_dt(bool ram, bool el3_linux, bool slot_ready)
{
	return slot_ready || (ram && el3_linux);
}

static inline bool od_start_dryrun_allowed(bool ram, unsigned int el)
{
	return ram && el == OD_RAM_LOADER_EL;
}

#endif
