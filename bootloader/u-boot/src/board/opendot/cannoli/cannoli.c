// SPDX-License-Identifier: GPL-2.0-only

#include <dm.h>
#include <env.h>
#include <errno.h>
#include <fdt_support.h>
#include <i2c.h>
#include <image.h>
#include <init.h>
#include <mapmem.h>
#include <stdio.h>
#include <time.h>
#include <version.h>
#include <vsprintf.h>
#include <asm/io.h>
#include <asm/system.h>
#include <linux/delay.h>
#include <linux/err.h>
#include <linux/kernel.h>
#include <linux/libfdt.h>
#include <linux/string.h>
#include <u-boot/schedule.h>
#if IS_ENABLED(CONFIG_MTD_UBI)
#include <mtd.h>
#include <ubi_uboot.h>
#include <linux/list.h>
#include <linux/mtd/mtd.h>
#endif

#if IS_ENABLED(CONFIG_MT8519_EL3_LINUX)
#include <command.h>
#endif

#include "cannoli.h"
#include "opendot_ab.h"
#include "opendot_diag.h"
#include "telemetry.h"

#define OD_WDT_STA 0x1000700cUL
#define OD_NONRST_REG2 0x10007024UL
#define OD_UBI_PARAM OD_UBI_PARTITION ",2048"
#define OD_RECORD_VOLUME "cache"
#define OD_BOOT_MAX 0xd0b000
#define OD_LONG_PRESS_MS 5000
#define OD_MANUAL_DELAY "30"
#define OD_FIT_ENV "od_fit"
#define OD_BOOTCMD "bootm ${loadaddr}; reset"
#define OD_FASTBOOT_BOOTCMD "opendot_fit_addr; bootm ${" OD_FIT_ENV "}"

static struct od_decision od_boot;
static bool od_boot_ready;
static unsigned int od_entry_el;
static u32 od_entry_cntfrq;

static u32 od_read_cntfrq(void)
{
	u64 v;

	asm volatile("mrs %0, cntfrq_el0" : "=r" (v));

	return v;
}

int board_init(void)
{
	od_entry_el = current_el();
	od_entry_cntfrq = od_read_cntfrq();
	od_telemetry_init();
	if (IS_ENABLED(OD_DIAG))
		od_diag_init();

	return 0;
}

static void od_stage(const char *stage, char mark)
{
	od_telemetry_stage(stage, mark);
}

static u32 od_read(ulong addr)
{
	return readl((void __iomem *)addr);
}

bool od_i2c_pwr_ungated(void)
{
	return !(od_read(OD_TOP_I2C_SEL) & OD_TOP_I2C_PDN) &&
	       !(od_read(OD_INFRA_BANK4_STA) & OD_I2C_PWR_GATE);
}

u32 od_univpll_con1(void)
{
	u32 v;

	od_stage("i2c4-pll-read", 'p');
	v = od_read(OD_UNIVPLL_CON1);
	od_stage("i2c4-pll-ok", 'P');

	return v;
}

u32 od_i2c4_main_gate(void)
{
	u32 v;

	od_stage("i2c4-gate-read", 'k');
	v = od_read(OD_I2C4_MAIN_GATE);
	od_stage("i2c4-gate-ok", 'K');

	return v;
}

bool od_i2c4_clocks_on(void)
{
	return od_i2c_pwr_ungated() &&
	       !(od_read(OD_INFRA_BANK3_STA) & OD_I2C_DMA_GATE) &&
	       !(od_i2c4_main_gate() & OD_I2C4_MAIN_GATE_BIT) &&
	       od_i2c_pwr_hz(od_read(OD_TOP_I2C_SEL), od_univpll_con1()) ==
		       OD_I2C4_SRC_HZ;
}

static bool od_volup_held(struct udevice *chip)
{
	int v = dm_i2c_reg_read(chip, OD_CPLD_KEYS);

	return v >= 0 && (v & OD_CPLD_KEY_MASK) == OD_CPLD_VOLUP_ONLY;
}

static struct udevice *od_cpld(void)
{
	struct udevice *bus;
	struct udevice *chip;
	int rc;

	if (!od_i2c4_clocks_on()) {
		printf("OpenDot: I2C4 clocks off, Vol+ released\n");
		return NULL;
	}

	od_stage("i2c4-probe", 'x');
	rc = uclass_get_device_by_seq(UCLASS_I2C, OD_VOLUP_BUS, &bus);
	if (!rc)
		rc = i2c_get_chip(bus, OD_CPLD_ADDR, 1, &chip);
	od_stage(rc ? "i2c4-failed" : "i2c4-ok", 'X');

	return rc ? NULL : chip;
}

enum od_key od_read_key(void)
{
	struct udevice *chip;
	ulong start;
	int i;

	if (!IS_ENABLED(CONFIG_DM_I2C))
		return OD_KEY_NONE;
	chip = od_cpld();
	if (!chip)
		return OD_KEY_NONE;

	for (i = 0; i < 3; i++) {
		if (i)
			mdelay(20);
		if (!od_volup_held(chip))
			return OD_KEY_NONE;
	}

	start = get_timer(0);
	while (get_timer(start) < OD_LONG_PRESS_MS) {
		schedule();
		mdelay(100);
		if (!od_volup_held(chip))
			return OD_KEY_SHORT;
	}

	return OD_KEY_LONG;
}

static void od_write_state(const struct od_decision *d)
{
	void __iomem *reg = (void __iomem *)OD_NONRST_REG2;

	writel(od_reg_compose(readl(reg), d->state, d->fail_count), reg);
}

#if IS_ENABLED(CONFIG_MTD_UBI)
int od_mtd_probe(void)
{
	struct mtd_info *mtd;
	int count = 0;

	mtd_probe_devices();
	mtd_for_each_device(mtd) {
		if (mtd_is_partition(mtd) || !list_empty(&mtd->partitions))
			continue;
		if (add_mtd_partitions_of(mtd))
			printf("OpenDot: OF partitions of %s failed\n", mtd->name);
	}

	mtd_for_each_device(mtd) {
		count++;
		if (mtd->flags & MTD_WRITEABLE) {
			printf("OpenDot: %s is writeable, refusing NAND access\n",
			       mtd->name);
			return -EPERM;
		}
	}

	return count ? 0 : -ENODEV;
}

int od_ubi_attach(void)
{
	struct mtd_info *mtd;
	bool writeable;
	int err;

	err = od_mtd_probe();
	if (err)
		return err;
	mtd = get_mtd_device_nm(OD_UBI_PARTITION);
	if (IS_ERR_OR_NULL(mtd))
		return -ENODEV;
	writeable = mtd->flags & MTD_WRITEABLE;
	put_mtd_device(mtd);

	if (writeable) {
		printf("OpenDot: %s is writeable, refusing to attach\n",
		       OD_UBI_PARTITION);
		return -EPERM;
	}

	err = ubi_mtd_param_parse(OD_UBI_PARAM, NULL);
	if (!err)
		err = ubi_init();
	if (err)
		return err;

	if (!ubi_devices[0] || !ubi_devices[0]->ro_mode) {
		printf("OpenDot: UBI is not read-only, detaching\n");
		ubi_exit();
		return -EPERM;
	}

	return 0;
}

bool od_read_record(struct od_record *rec)
{
	struct ubi_volume_desc *desc;
	struct od_record copies[2];
	bool valid[2] = { false, false };
	u8 buf[OD_RECORD_LENGTH];
	int lnum;

	desc = ubi_open_volume_nm(0, OD_RECORD_VOLUME, UBI_READONLY);
	if (IS_ERR(desc))
		return false;

	for (lnum = 0; lnum < 2; lnum++) {
		if (ubi_leb_read(desc, lnum, (char *)buf, 0, sizeof(buf), 0))
			continue;
		valid[lnum] = od_record_parse(buf, sizeof(buf), &copies[lnum]);
		printf("OpenDot: record copy %d %s\n", lnum,
		       valid[lnum] ? "valid" : "invalid");
	}
	ubi_close_volume(desc);

	return od_record_select(valid[0], &copies[0], valid[1], &copies[1],
				rec) >= 0;
}

static int od_attach(void)
{
	int err;

	od_stage("nand-probe", 'n');
	err = od_mtd_probe();
	od_stage(err ? "nand-failed" : "nand-ok", 'N');
	if (err)
		return err;

	od_stage("ubi-attach", 'u');
	err = od_ubi_attach();
	od_stage(err ? "ubi-failed" : "ubi-ok", 'U');

	return err;
}

static bool od_fit_image_hashed(const void *fit, int image)
{
	int node;

	fdt_for_each_subnode(node, fit, image) {
		const char *name = fit_get_name(fit, node, NULL);

		if (name && !strncmp(name, FIT_HASH_NODENAME,
				     strlen(FIT_HASH_NODENAME)))
			return true;
	}

	return false;
}

static int od_fit_check_prop(const void *fit, int conf, const char *prop,
			     bool required)
{
	int count = fit_conf_get_prop_node_count(fit, conf, prop);
	int image;
	int i;

	if (count == -FDT_ERR_NOTFOUND && !required)
		return 0;
	if (count <= 0)
		return -ENOENT;

	for (i = 0; i < count; i++) {
		image = fit_conf_get_prop_node_index(fit, conf, prop, i);
		if (image < 0)
			return -ENOENT;
		if (!od_fit_image_hashed(fit, image))
			return -ENOKEY;
		if (!fit_image_verify(fit, image))
			return -EBADMSG;
	}

	return 0;
}

static int od_fit_check(const void *fit, ulong size)
{
	int conf;
	int err;

	if (fit_check_format(fit, size))
		return -ENOEXEC;

	conf = fit_conf_get_node(fit, NULL);
	if (conf < 0)
		return -ENOENT;

	err = od_fit_check_prop(fit, conf, FIT_KERNEL_PROP, true);
	if (!err)
		err = od_fit_check_prop(fit, conf, FIT_FDT_PROP, true);
	if (!err)
		err = od_fit_check_prop(fit, conf, FIT_RAMDISK_PROP, false);
	if (!err)
		err = od_fit_check_prop(fit, conf, FIT_LOADABLE_PROP, false);

	return err;
}

int od_load_slot(enum od_slot slot)
{
	char name[] = "boot_x";
	struct ubi_volume_desc *desc;
	struct ubi_volume_info vi;
	long long size;
	long long done;
	void *fit;
	int lnum;
	int err = 0;

	name[5] = od_slot_letter(slot);
	desc = ubi_open_volume_nm(0, name, UBI_READONLY);
	if (IS_ERR(desc))
		return PTR_ERR(desc);

	ubi_get_volume_info(desc, &vi);
	size = min_t(long long, vi.used_bytes, OD_BOOT_MAX);
	fit = map_sysmem(CONFIG_SYS_LOAD_ADDR, size);

	for (lnum = 0, done = 0; !err && done < size; lnum++) {
		int len = min_t(long long, vi.usable_leb_size, size - done);

		schedule();
		err = ubi_leb_read(desc, lnum, (char *)fit + done, 0, len, 0);
		done += len;
	}
	ubi_close_volume(desc);

	if (!err)
		err = od_fit_check(fit, size);
	unmap_sysmem(fit);

	printf("OpenDot: load %s: %d\n", name, err);

	return err;
}

static int od_load(enum od_slot slot)
{
	int err;

	od_stage("slot-load", 'r');
	err = od_load_slot(slot);
	od_stage(err ? "slot-failed" : "slot-ok", 'R');

	return err;
}
#endif

#if IS_ENABLED(CONFIG_MT8519_EL3_LINUX)
static int do_opendot_fit_addr(struct cmd_tbl *cmdtp, int flag, int argc,
			       char *const argv[])
{
	const ulong addr = CONFIG_FASTBOOT_BUF_ADDR;
	const uint8_t *buf;
	ulong fit;

	if (argc != 1)
		return CMD_RET_USAGE;

	buf = map_sysmem(addr, CONFIG_FASTBOOT_BUF_SIZE);
	fit = od_bootimg_fit_addr(buf, addr, CONFIG_FASTBOOT_BUF_SIZE);
	unmap_sysmem(buf);

	return env_set_hex(OD_FIT_ENV, fit) ? CMD_RET_FAILURE : CMD_RET_SUCCESS;
}

U_BOOT_CMD(opendot_fit_addr, 1, 0, do_opendot_fit_addr,
	   "set od_fit to the FIT in the fastboot buffer",
	   "- the FIT behind a valid Android boot image header, else the buffer itself");

static void od_fastboot_bootcmd(void)
{
	env_set_hex(OD_FIT_ENV, CONFIG_FASTBOOT_BUF_ADDR);
	env_set("fastboot_bootcmd", OD_FASTBOOT_BOOTCMD);
}
#endif

static void od_report(const struct od_decision *d)
{
	printf("OpenDot: action %d slot %c committed %c reason %s trial %d fc %u seq %u state 0x%02x\n",
	       d->action, od_slot_letter(d->slot), od_slot_letter(d->committed),
	       od_reason_name(d->reason), d->trial, d->fail_count, d->seq,
	       d->state);
}

int board_late_init(void)
{
	const bool usb_diag = IS_ENABLED(CONFIG_USB_FUNCTION_FASTBOOT);
	struct od_inputs in = { 0 };
	char bootargs[32];

	if (usb_diag)
		od_telemetry_late();
	else
		od_stage("late", 'l');
#if IS_ENABLED(CONFIG_MT8519_EL3_LINUX)
	od_fastboot_bootcmd();
#endif

	in.el = current_el();
	in.reg = readl((void __iomem *)OD_NONRST_REG2);
	printf("OpenDot: EL%u NONRST_REG2 0x%08x WDT_STA 0x%08x\n", in.el,
	       in.reg, readl((void __iomem *)OD_WDT_STA));
	if (!usb_diag && in.el != 3)
		in.key = od_read_key();
	printf("OpenDot: key %d\n", in.key);

#if IS_ENABLED(CONFIG_MTD_UBI)
	if (!usb_diag && in.el != 3 && !od_attach())
		in.record_valid = od_read_record(&in.record);
#endif

	od_decide(&in, &od_boot);
	od_report(&od_boot);
	if (!usb_diag)
		od_stage("decide", 'd');

	if (usb_diag || !IS_ENABLED(CONFIG_MTD_UBI) ||
	    od_boot.action == OD_ACTION_DIAGNOSTICS)
		return 0;

	od_write_state(&od_boot);

	if (od_boot.action == OD_ACTION_MANUAL ||
	    od_boot.action == OD_ACTION_BOTH_FAILING)
		env_set("bootdelay", OD_MANUAL_DELAY);

#if IS_ENABLED(CONFIG_MTD_UBI)
	while (od_boot.action != OD_ACTION_STOP && od_load(od_boot.slot)) {
		od_load_failed(&od_boot);
		od_write_state(&od_boot);
		od_report(&od_boot);
	}
#endif

	if (od_boot.action == OD_ACTION_STOP)
		return 0;

	snprintf(bootargs, sizeof(bootargs), "androidboot.slot_suffix=_%c",
		 od_slot_letter(od_boot.slot));
	env_set("bootargs", bootargs);
	env_set("bootcmd", OD_BOOTCMD);
	od_boot_ready = true;

	return 0;
}

static int od_enable_watchdog_children(void *blob)
{
	static const char *const nodes[] = {
		OD_WDT_REBOOT_MODE_NODE,
		OD_WDT_BOOTSTATE_NODE,
	};
	int node;
	int err;
	int i;

	for (i = 0; i < ARRAY_SIZE(nodes); i++) {
		node = fdt_path_offset(blob, nodes[i]);
		if (node == -FDT_ERR_NOTFOUND) {
			printf("OpenDot: %s absent\n", nodes[i]);
			continue;
		}
		if (node < 0)
			return node;
		err = fdt_status_okay(blob, node);
		if (err)
			return err;
	}

	return 0;
}

static int od_fdt_entry(void *blob)
{
	int node;
	int err;

	node = fdt_find_or_add_subnode(blob, 0, "chosen");
	if (node < 0)
		return node;

	err = fdt_setprop_u32(blob, node, "opendot,el", od_entry_el);
	if (!err)
		err = fdt_setprop_u32(blob, node, "opendot,cntfrq",
				      od_entry_cntfrq);

	return err;
}

static int od_fdt_chosen(void *blob)
{
	char slot[2] = { od_slot_letter(od_boot.slot), '\0' };
	int node;
	int err;

	node = fdt_find_or_add_subnode(blob, 0, "chosen");
	if (node < 0)
		return node;

	err = fdt_setprop_string(blob, node, "opendot,slot", slot);
	if (!err)
		err = fdt_setprop_string(blob, node, "opendot,boot-reason",
					 od_reason_name(od_boot.reason));
	if (!err)
		err = fdt_setprop_u32(blob, node, "opendot,trial", od_boot.trial);
	if (!err)
		err = fdt_setprop_u32(blob, node, "opendot,fail-count",
				      od_boot.fail_count);
	if (!err)
		err = fdt_setprop_u32(blob, node, "opendot,record-seq",
				      od_boot.seq);
	if (!err)
		err = fdt_setprop_string(blob, node, "opendot,uboot",
					 PLAIN_VERSION);

	return err;
}

int ft_board_setup(void *blob, struct bd_info *bd)
{
	const bool ram_linux = IS_ENABLED(CONFIG_MT8519_EL3_LINUX) &&
			       IS_ENABLED(OD_DIAG);
	int err;

	if (!od_boot_ready && !ram_linux)
		return 0;

	err = od_enable_watchdog_children(blob);
	if (!err)
		err = od_fdt_entry(blob);
	if (err)
		return err;

	if (od_boot_ready)
		return od_fdt_chosen(blob);
#if IS_ENABLED(CONFIG_MT8519_EL3_LINUX)
	if (ram_linux)
		return od_diag_chosen_fixup(blob);
#endif

	return 0;
}
