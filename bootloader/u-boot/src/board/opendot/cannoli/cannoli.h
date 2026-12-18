/* SPDX-License-Identifier: GPL-2.0-or-later */

#ifndef __OPENDOT_CANNOLI_H
#define __OPENDOT_CANNOLI_H

#define OD_UBI_PARTITION "ubi0"
#define OD_VOLUP_BUS 4
#define OD_CPLD_ADDR 0x08
#define OD_CPLD_KEYS 0xf0
#define OD_CPLD_KEY_MASK 0x0c
#define OD_CPLD_VOLUP_ONLY 0x08
#define OD_CPLD_VOLUP_BIT 0x04
#define OD_CPLD_VOLDOWN_BIT 0x08

int od_mtd_probe(void);
int od_ubi_attach(void);
void od_diag_init(void);

#endif
