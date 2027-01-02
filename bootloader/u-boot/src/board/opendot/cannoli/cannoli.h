/* SPDX-License-Identifier: GPL-2.0-only */

#ifndef __OPENDOT_CANNOLI_H
#define __OPENDOT_CANNOLI_H

#include <linux/bitops.h>

#include "opendot_ab.h"

#define OD_UBI_PARTITION "ubi0"
#define OD_VOLUP_BUS 4
#define OD_CPLD_ADDR 0x08
#define OD_CPLD_KEYS 0xf0
#define OD_CPLD_KEY_MASK 0x0c
#define OD_CPLD_VOLUP_ONLY 0x08
#define OD_CPLD_VOLUP_BIT 0x04
#define OD_CPLD_VOLDOWN_BIT 0x08

#define OD_TOPCKGEN 0x10000000UL
#define OD_INFRACFG_AO 0x10001000UL
#define OD_TOP_I2C_SEL (OD_TOPCKGEN + 0x0d0)
#define OD_INFRA_BANK3_STA (OD_INFRACFG_AO + 0x094)
#define OD_INFRA_BANK4_STA (OD_INFRACFG_AO + 0x0ac)
#define OD_APMIXEDSYS 0x1000c000UL
#define OD_UNIVPLL_CON1 (OD_APMIXEDSYS + 0x20c)
#define OD_I2C4_MAIN_GATE 0x11009e00UL
#define OD_I2C4_MAIN_GATE_BIT BIT(1)
#define OD_I2C4_SRC_HZ 124800000U
#define OD_TOP_I2C_PDN BIT(7)
#define OD_I2C_PWR_GATE BIT(5)
#define OD_I2C_DMA_GATE BIT(18)

#define OD_WDT_NODE "/soc/watchdog@10007000"
#define OD_WDT_REBOOT_MODE_NODE OD_WDT_NODE "/reboot-mode-opendot"
#define OD_WDT_BOOTSTATE_NODE OD_WDT_NODE "/bootstate"

#if IS_ENABLED(CONFIG_USB_FUNCTION_FASTBOOT)
#define OD_RAM_IMAGE_ADDR CONFIG_FASTBOOT_BUF_ADDR
#define OD_RAM_IMAGE_SIZE CONFIG_FASTBOOT_BUF_SIZE
#else
#define OD_RAM_IMAGE_ADDR 0x47000000
#define OD_RAM_IMAGE_SIZE 0x1000000
#endif

int od_mtd_probe(void);
int od_ubi_attach(void);
void od_diag_init(void);
bool od_i2c_pwr_ungated(void);
u32 od_univpll_con1(void);
u32 od_i2c4_main_gate(void);
bool od_i2c4_clocks_on(void);
enum od_key od_read_key(void);
bool od_read_record(struct od_record *rec);
int od_load_slot(enum od_slot slot);
#if IS_ENABLED(CONFIG_MT8519_EL3_LINUX)
int od_diag_chosen_fixup(void *blob);
bool od_diag_dryrun(void *ctx, char *fields, size_t size);
#endif
#if IS_ENABLED(CONFIG_MT8519_RAM_LOADER) && \
	!IS_ENABLED(CONFIG_USB_FUNCTION_FASTBOOT)
bool od_ram_bootable(void *ctx, const uint8_t *image, size_t size);
int od_ram_start(size_t size);
#endif

#endif
