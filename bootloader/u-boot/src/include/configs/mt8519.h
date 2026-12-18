/* SPDX-License-Identifier: GPL-2.0-or-later */

#ifndef __MT8519_H
#define __MT8519_H

#define CFG_SYS_SDRAM_BASE 0x40000000
#define GICD_BASE 0x0c000000
#define GICR_BASE 0x0c040000

#define CFG_EXTRA_ENV_SETTINGS \
	"fdt_high=0xffffffffffffffff\0" \
	"initrd_high=0xffffffffffffffff\0" \
	"kernel_addr_r=0x40200000\0" \
	"fdt_addr_r=0x46000000\0" \
	"scriptaddr=0x46800000\0" \
	"ramdisk_addr_r=0x52000000\0"

#endif
