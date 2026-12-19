/* SPDX-License-Identifier: GPL-2.0-only */

#ifndef __OPENDOT_FIT_BOOT_H
#define __OPENDOT_FIT_BOOT_H

#include <linux/types.h>

void od_fit_forget(void);
int od_fit_select(ulong addr, ulong size);
int od_fit_confirm(const void *blob);

#endif
