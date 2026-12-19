/* SPDX-License-Identifier: GPL-2.0-or-later */

#ifndef __OPENDOT_LOAD_SLOT_TEST_H
#define __OPENDOT_LOAD_SLOT_TEST_H

#define board_init od_board_init
#define board_late_init od_board_late_init
#define sandbox_read od_test_reg_read
#define sandbox_write od_test_reg_write
#define fdt_setprop_namelen od_test_setprop_namelen

unsigned int current_el(void);

#endif
