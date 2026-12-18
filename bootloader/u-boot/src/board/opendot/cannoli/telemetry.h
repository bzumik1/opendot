/* SPDX-License-Identifier: GPL-2.0-or-later */

#ifndef __OPENDOT_TELEMETRY_H
#define __OPENDOT_TELEMETRY_H

#include <linux/types.h>

#define OD_TELEMETRY_ADDR 0x444f0100UL
#define OD_TELEMETRY_SIZE 0x400UL

void od_telemetry_init(void);
void od_telemetry_late(void);
void od_telemetry_stage(const char *stage, char mark);
unsigned int od_telemetry_el(void);
ulong od_telemetry_cntfrq(void);

#endif
