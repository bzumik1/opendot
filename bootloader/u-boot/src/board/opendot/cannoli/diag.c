// SPDX-License-Identifier: GPL-2.0-only

#include <console.h>
#include <cyclic.h>
#include <dm.h>
#include <errno.h>
#include <fastboot.h>
#include <fdt_support.h>
#include <i2c.h>
#include <image.h>
#include <malloc.h>
#include <mapmem.h>
#include <mtd.h>
#include <stdio.h>
#include <time.h>
#include <ubi_uboot.h>
#include <vsprintf.h>
#include <wdt.h>
#include <asm/global_data.h>
#include <asm/io.h>
#include <asm/system.h>
#include <linux/bitops.h>
#include <linux/err.h>
#include <linux/kernel.h>
#include <linux/libfdt.h>
#include <linux/list.h>
#include <linux/mtd/mtd.h>
#include <linux/string.h>
#include <u-boot/schedule.h>
#include <u-boot/sha256.h>

#include "cannoli.h"
#include "fit_boot.h"
#include "opendot_diag.h"
#include "opendot_start.h"
#include "telemetry.h"

DECLARE_GLOBAL_DATA_PTR;

#define OD_TOP_NFI_SEL (OD_TOPCKGEN + 0x0b0)
#define OD_INFRA_BANK6_STA (OD_INFRACFG_AO + 0x0d8)
#define OD_NAND_GATES 0x0001000eU
#define OD_TOP_NFI_PDN (BIT(7) | BIT(15))
#define OD_WDT_STA 0x1000700cUL
#define OD_NONRST_REG 0x10007020UL
#define OD_NONRST_REG2 0x10007024UL
#define OD_PSTORE_CONSOLE 0x4449f000UL
#define OD_I2C_FIRST 0x08
#define OD_I2C_LAST 0x77
#define OD_LOG_LINES 24
#define OD_LOG_READ 256
#define OD_LOG_READS_MAX 4096
#define OD_OP_NAME_MAX 16
#define OD_FIT_MAX 0x4000000UL
#define OD_WDT_GRACE_MS 200
#define OD_WDT_TIMEOUT_MS 1000
#define OD_WDT_POLL_US 10000

enum od_state {
	OD_UNTRIED,
	OD_OK,
	OD_FAILED,
};

struct od_diag {
	enum od_state nand;
	int nand_rc;
	enum od_state ubi;
	int ubi_rc;
	char nand_id[OD_FB_SIZE];
	char log_op[OD_OP_NAME_MAX];
	char log[OD_LOG_LINES][OD_FB_SIZE];
	int log_lines;
	int log_dropped;
	bool log_ovf;
	char sha_vol[UBI_VOL_NAME_MAX + 1];
	u8 sha[OD_SHA256_LEN];
	bool sha_valid;
	char readlen[OD_FB_SIZE];
	char fit_vol[UBI_VOL_NAME_MAX + 1];
	ulong fit_size;
	char oem[OD_FB_SIZE];
	struct cyclic_info wdt_cyclic;
	ulong wdt_armed;
};

static struct od_diag od;

static u32 od_read(ulong addr)
{
	return readl((void __iomem *)addr);
}

static int od_err(char *out, const char *what, int rc)
{
	snprintf(out, OD_FB_SIZE, "err=%s %d", what, rc);

	return rc < 0 ? rc : -EIO;
}

void od_diag_init(void)
{
	gd->flags &= ~GD_FLG_RECORD;
	console_record_reset();
}

static void od_log_begin(const char *op)
{
	strlcpy(od.log_op, op, sizeof(od.log_op));
	od.log_lines = 0;
	od.log_dropped = 0;
	od.log_ovf = false;
	console_record_reset_enable();
}

static void od_log_end(void)
{
	char line[OD_LOG_READ];
	int i;

	gd->flags &= ~GD_FLG_RECORD;
	od.log_ovf = gd->flags & GD_FLG_RECORD_OVF;
	gd->flags &= ~GD_FLG_RECORD_OVF;

	for (i = 0; i < OD_LOG_READS_MAX; i++) {
		int n = console_record_readline(line, sizeof(line));

		if (n < 0)
			break;
		while (n > 0 && (line[n - 1] == '\n' || line[n - 1] == '\r'))
			line[--n] = '\0';
		if (!n)
			continue;
		if (od.log_lines < OD_LOG_LINES)
			od_fmt_text(od.log[od.log_lines++], line);
		else
			od.log_dropped++;
	}

	od_diag_init();
}

static void od_nand_id_from_log(void)
{
	int i = od_nand_id_line(od.log, od.log_lines);

	if (i < 0)
		od.nand_id[0] = '\0';
	else
		strlcpy(od.nand_id, od.log[i], sizeof(od.nand_id));
}

static bool od_nand_clocks_on(void)
{
	return !(od_read(OD_INFRA_BANK6_STA) & OD_NAND_GATES) &&
	       !(od_read(OD_TOP_NFI_SEL) & OD_TOP_NFI_PDN);
}

static int od_nand_ready(bool retry)
{
	if (od.nand == OD_OK || (od.nand == OD_FAILED && !retry))
		return od.nand_rc;

	if (!od_nand_clocks_on()) {
		od.nand = OD_FAILED;
		od.nand_rc = -EIO;
		strlcpy(od.nand_id, "err=clk-gated", sizeof(od.nand_id));
		return od.nand_rc;
	}

	od_telemetry_stage("nand-probe", 'n');
	od_log_begin("nand-probe");
	od.nand_rc = od_mtd_probe();
	od_log_end();
	od_nand_id_from_log();
	od.nand = od.nand_rc ? OD_FAILED : OD_OK;
	od_telemetry_stage(od.nand_rc ? "nand-failed" : "nand-ok", 'N');

	return od.nand_rc;
}

static int od_ubi_ready(void)
{
	int rc;

	if (od.ubi != OD_UNTRIED)
		return od.ubi_rc;

	rc = od_nand_ready(false);
	if (rc)
		return rc;

	od_telemetry_stage("ubi-attach", 'u');
	od_log_begin("ubi-attach");
	rc = od_ubi_attach();
	od_log_end();
	if (!rc && (!ubi_devices[0] || ubi_devices[0]->ro_mode != 1)) {
		ubi_exit();
		rc = -EPERM;
	}
	od.ubi_rc = rc;
	od.ubi = rc ? OD_FAILED : OD_OK;
	od_telemetry_stage(rc ? "ubi-failed" : "ubi-ok", 'U');

	return rc;
}

#if IS_ENABLED(CONFIG_USB_FUNCTION_FASTBOOT)
static struct mtd_info *od_nand_master(unsigned int *parts, bool *ro)
{
	struct mtd_info *master = NULL;
	struct mtd_info *mtd;

	*parts = 0;
	*ro = true;
	mtd_for_each_device(mtd) {
		if (mtd->flags & MTD_WRITEABLE)
			*ro = false;
		if (mtd_is_partition(mtd))
			(*parts)++;
		else if (!master)
			master = mtd;
	}

	return master;
}

static int od_gv_nand_clk(const char *param, char *out)
{
	snprintf(out, OD_FB_SIZE, "0x%08x 0x%08x", od_read(OD_INFRA_BANK6_STA),
		 od_read(OD_TOP_NFI_SEL));

	return 0;
}

static int od_gv_nand_id(const char *param, char *out)
{
	od_nand_ready(false);
	if (od.nand_id[0])
		strlcpy(out, od.nand_id, OD_FB_SIZE);
	else
		snprintf(out, OD_FB_SIZE, "rc=%d", od.nand_rc);

	return 0;
}

static int od_gv_nand_geom(const char *param, char *out)
{
	struct mtd_info *master;
	unsigned int parts;
	bool ro;
	int rc;

	rc = od_nand_ready(false);
	if (rc)
		return od_err(out, "nand", rc);

	master = od_nand_master(&parts, &ro);
	if (!master)
		return od_err(out, "nomtd", -ENODEV);

	od_fmt_nand_geom(out, master->size, master->erasesize,
			 master->writesize, master->oobsize, parts, ro);

	return 0;
}

static int od_gv_ubi_info(const char *param, char *out)
{
	struct ubi_device *ubi;
	int rc;

	rc = od_ubi_ready();
	if (rc)
		return od_err(out, "ubi", rc);

	ubi = ubi_devices[0];
	od_fmt_ubi_info(out, ubi->ro_mode, ubi->vol_count, ubi->peb_count,
			ubi->bad_peb_count, ubi->leb_size, ubi->min_io_size);

	return 0;
}

static struct ubi_volume *od_ubi_volume(const char *param)
{
	struct ubi_device *ubi = ubi_devices[0];
	int index = od_parse_vol_index(param);
	int i;

	if (!param)
		return NULL;
	if (index >= 0)
		return ubi->volumes[index];

	for (i = 0; i < ubi->vtbl_slots; i++) {
		if (ubi->volumes[i] && !strcmp(ubi->volumes[i]->name, param))
			return ubi->volumes[i];
	}

	return NULL;
}

static int od_gv_ubi_vol(const char *param, char *out)
{
	struct ubi_volume *vol;
	int rc;

	rc = od_ubi_ready();
	if (rc)
		return od_err(out, "ubi", rc);

	vol = od_ubi_volume(param);
	if (!vol)
		return od_err(out, "novol", -ENOENT);

	od_fmt_ubi_vol(out, vol->vol_id, vol->name,
		       vol->vol_type == UBI_STATIC_VOLUME, vol->used_bytes,
		       (long long)vol->reserved_pebs * vol->usable_leb_size,
		       vol->reserved_pebs, vol->corrupted);

	return 0;
}

static struct ubi_volume_desc *od_open_volume(const char *name,
					      const char *stage,
					      const char *failed,
					      struct ubi_volume_info *vi,
					      char *out)
{
	struct ubi_volume_desc *desc;
	int rc;

	rc = od_ubi_ready();
	if (rc) {
		od_err(out, "ubi", rc);
		return NULL;
	}

	od_telemetry_stage(stage, 'r');
	desc = ubi_open_volume_nm(0, name, UBI_READONLY);
	if (IS_ERR(desc)) {
		od_err(out, "open", PTR_ERR(desc));
		od_telemetry_stage(failed, 'R');
		return NULL;
	}
	ubi_get_volume_info(desc, vi);

	return desc;
}

static int od_ubi_sha(const char *name, char *out)
{
	struct ubi_volume_desc *desc;
	struct ubi_volume_info vi;
	sha256_context ctx;
	long long done = 0;
	int errors = 0;
	int first_bad = -1;
	int first_rc = 0;
	int lnum;
	char *buf;

	if (!name || !name[0])
		return od_err(out, "novol", -EINVAL);
	if (od.sha_valid && !strcmp(od.sha_vol, name))
		return 0;

	od.sha_valid = false;
	od.readlen[0] = '\0';
	desc = od_open_volume(name, "ubi-sha", "ubi-sha-failed", &vi, out);
	if (!desc)
		return -ENOENT;

	buf = malloc(vi.usable_leb_size);
	if (!buf) {
		ubi_close_volume(desc);
		od_telemetry_stage("ubi-sha-failed", 'R');
		return od_err(out, "nomem", -ENOMEM);
	}

	sha256_starts(&ctx);
	for (lnum = 0; done < vi.used_bytes; lnum++) {
		int len = min_t(long long, vi.usable_leb_size,
				vi.used_bytes - done);
		int rc;

		schedule();
		rc = ubi_leb_read(desc, lnum, buf, 0, len, 0);
		if (rc) {
			if (!errors) {
				first_bad = lnum;
				first_rc = rc;
			}
			errors++;
		} else {
			sha256_update(&ctx, (const u8 *)buf, len);
		}
		done += len;
	}
	sha256_finish(&ctx, od.sha);
	free(buf);
	ubi_close_volume(desc);
	od_telemetry_stage(errors ? "ubi-sha-failed" : "ubi-sha-ok", 'R');

	od_fmt_readlen(od.readlen, done, lnum, errors, first_bad, first_rc);
	if (errors)
		return od_err(out, "read", first_rc);

	strlcpy(od.sha_vol, name, sizeof(od.sha_vol));
	od.sha_valid = true;

	return 0;
}

static int od_gv_ubi_sha(const char *param, char *out, int half)
{
	int rc = od_ubi_sha(param, out);

	if (rc)
		return rc;

	od_sha_half(out, od.sha, half);

	return 0;
}

static int od_gv_ubi_sha1(const char *param, char *out)
{
	return od_gv_ubi_sha(param, out, 0);
}

static int od_gv_ubi_sha2(const char *param, char *out)
{
	return od_gv_ubi_sha(param, out, 1);
}

static int od_gv_ubi_readlen(const char *param, char *out)
{
	strlcpy(out, od.readlen[0] ? od.readlen : "-", OD_FB_SIZE);

	return 0;
}

static int od_ubi_fit_load(const char *name, const void **fitp, char *out)
{
	struct ubi_volume_desc *desc;
	struct ubi_volume_info vi;
	ulong total;
	ulong done;
	int lnum;
	int rc = 0;
	void *fit;

	if (!name || !name[0])
		return od_err(out, "novol", -EINVAL);
	if (od.fit_size && !strcmp(od.fit_vol, name)) {
		fit = map_sysmem(CONFIG_SYS_LOAD_ADDR, od.fit_size);
		if (!fdt_check_header(fit) && fdt_totalsize(fit) == od.fit_size) {
			*fitp = fit;
			return 0;
		}
		unmap_sysmem(fit);
	}

	od.fit_size = 0;
	desc = od_open_volume(name, "ubi-fit", "ubi-fit-failed", &vi, out);
	if (!desc)
		return -ENOENT;

	total = min_t(long long, vi.used_bytes, vi.usable_leb_size);
	if (total < sizeof(struct fdt_header)) {
		ubi_close_volume(desc);
		od_telemetry_stage("ubi-fit-failed", 'R');
		return od_err(out, "short", -EINVAL);
	}

	fit = map_sysmem(CONFIG_SYS_LOAD_ADDR, OD_FIT_MAX);
	rc = ubi_leb_read(desc, 0, fit, 0, total, 0);
	if (!rc && fdt_magic(fit) != FDT_MAGIC)
		rc = -ENOEXEC;
	if (!rc) {
		total = fdt_totalsize(fit);
		if (total > vi.used_bytes || total > OD_FIT_MAX)
			rc = -EFBIG;
	}

	for (lnum = 0, done = 0; !rc && done < total; lnum++) {
		ulong len = min_t(ulong, vi.usable_leb_size, total - done);

		schedule();
		if (lnum)
			rc = ubi_leb_read(desc, lnum, (char *)fit + done, 0,
					  len, 0);
		done += len;
	}
	ubi_close_volume(desc);

	if (!rc && fdt_check_header(fit))
		rc = -ENOEXEC;
	od_telemetry_stage(rc ? "ubi-fit-failed" : "ubi-fit-ok", 'R');

	if (rc) {
		unmap_sysmem(fit);
		return od_err(out, rc == -ENOEXEC ? "nofit" : "read", rc);
	}

	strlcpy(od.fit_vol, name, sizeof(od.fit_vol));
	od.fit_size = total;
	*fitp = fit;

	return 0;
}

static long long od_fit_find_u32(const void *fit, const char *prop)
{
	int node = 0;
	int depth = 0;

	while (node >= 0) {
		const fdt32_t *v;
		int len;

		v = fdt_getprop(fit, node, prop, &len);
		if (v && len == sizeof(*v))
			return fdt32_to_cpu(*v);
		node = fdt_next_node(fit, node, &depth);
	}

	return -1;
}

static int od_gv_ubi_fit(const char *param, char *out)
{
	const fdt32_t *ts;
	const void *fit;
	int images;
	int node;
	int count = 0;
	int len;
	int rc;

	rc = od_ubi_fit_load(param, &fit, out);
	if (rc)
		return rc;

	images = fdt_path_offset(fit, FIT_IMAGES_PATH);
	if (images >= 0) {
		fdt_for_each_subnode(node, fit, images)
			count++;
	}
	ts = fdt_getprop(fit, 0, FIT_TIMESTAMP_PROP, &len);

	od_fmt_fit(out, fdt_totalsize(fit),
		   od_fit_find_u32(fit, "anti-rollback-version"),
		   ts && len == sizeof(*ts) ? (long long)fdt32_to_cpu(*ts) : -1,
		   count);
	unmap_sysmem(fit);

	return 0;
}

static int od_gv_ubi_fitdesc(const char *param, char *out)
{
	const char *desc;
	const void *fit;
	int len;
	int rc;

	rc = od_ubi_fit_load(param, &fit, out);
	if (rc)
		return rc;

	desc = fdt_getprop(fit, 0, FIT_DESC_PROP, &len);
	if (desc && len > 0 && !desc[len - 1])
		od_fmt_text(out, desc);
	else
		strlcpy(out, "-", OD_FB_SIZE);
	unmap_sysmem(fit);

	return 0;
}

static int od_gv_ubi_fitimgs(const char *param, char *out)
{
	unsigned int omitted = 0;
	const void *fit;
	int images;
	int node;
	int rc;

	rc = od_ubi_fit_load(param, &fit, out);
	if (rc)
		return rc;

	out[0] = '\0';
	images = fdt_path_offset(fit, FIT_IMAGES_PATH);
	if (images >= 0) {
		fdt_for_each_subnode(node, fit, images) {
			const char *raw = fdt_get_name(fit, node, NULL);
			char name[OD_FB_SIZE];

			od_fmt_text(name, raw ? raw : "?");
			if (omitted ||
			    !od_list_add(out, name, ',',
					 fdt_next_subnode(fit, node) < 0))
				omitted++;
		}
	}
	od_list_more(out, omitted);
	if (!out[0])
		strlcpy(out, "-", OD_FB_SIZE);
	unmap_sysmem(fit);

	return 0;
}

static int od_gv_i2c4_clk(const char *param, char *out)
{
	char main_gate[12] = "gated";

	if (od_i2c_pwr_ungated())
		snprintf(main_gate, sizeof(main_gate), "0x%08x",
			 od_i2c4_main_gate());

	snprintf(out, OD_FB_SIZE, "0x%08x 0x%08x 0x%08x %s 0x%08x",
		 od_read(OD_TOP_I2C_SEL), od_read(OD_INFRA_BANK4_STA),
		 od_read(OD_INFRA_BANK3_STA), main_gate, od_univpll_con1());

	return 0;
}

static int od_i2c4_bus(struct udevice **bus, char *out)
{
	int rc;

	if (!od_i2c4_clocks_on())
		return od_err(out, "clk", -EIO);

	od_telemetry_stage("i2c4-probe", 'x');
	rc = uclass_get_device_by_seq(UCLASS_I2C, OD_VOLUP_BUS, bus);
	od_telemetry_stage(rc ? "i2c4-failed" : "i2c4-ok", 'X');
	if (rc)
		return od_err(out, "bus", rc);

	return 0;
}

static int od_gv_i2c4_scan(const char *param, char *out)
{
	unsigned int omitted = 0;
	struct udevice *bus;
	struct udevice *dev;
	char item[4];
	uint addr;
	int rc;

	rc = od_i2c4_bus(&bus, out);
	if (rc)
		return rc;

	out[0] = '\0';
	od_telemetry_stage("i2c4-scan", 'y');
	for (addr = OD_I2C_FIRST; addr <= OD_I2C_LAST; addr++) {
		schedule();
		if (dm_i2c_probe(bus, addr, 0, &dev))
			continue;
		snprintf(item, sizeof(item), "%02x", addr);
		if (omitted || !od_list_add(out, item, ' ', addr == OD_I2C_LAST))
			omitted++;
	}
	od_telemetry_stage("i2c4-scan-done", 'Y');
	od_list_more(out, omitted);
	if (!out[0])
		strlcpy(out, "none", OD_FB_SIZE);

	return 0;
}

static int od_gv_volplus(const char *param, char *out)
{
	struct udevice *bus;
	struct udevice *chip;
	int rc;
	int v;

	rc = od_i2c4_bus(&bus, out);
	if (rc)
		return rc;

	rc = i2c_get_chip(bus, OD_CPLD_ADDR, 1, &chip);
	if (rc)
		return od_err(out, "chip", rc);

	od_telemetry_stage("i2c4-read", 'y');
	v = dm_i2c_reg_read(chip, OD_CPLD_KEYS);
	od_telemetry_stage(v < 0 ? "i2c4-read-failed" : "i2c4-read-ok", 'Y');
	if (v < 0)
		return od_err(out, "read", v);

	snprintf(out, OD_FB_SIZE, "reg=0x%02x volup=%d voldown=%d", v,
		 !(v & OD_CPLD_VOLUP_BIT), !(v & OD_CPLD_VOLDOWN_BIT));

	return 0;
}

static int od_gv_nonrst_now(const char *param, char *out)
{
	snprintf(out, OD_FB_SIZE, "0x%08x 0x%08x 0x%08x", od_read(OD_WDT_STA),
		 od_read(OD_NONRST_REG), od_read(OD_NONRST_REG2));

	return 0;
}

static int od_gv_pstore(const char *param, char *out)
{
	od_fmt_pstore(out, od_read(OD_PSTORE_CONSOLE),
		      od_read(OD_PSTORE_CONSOLE + 4),
		      od_read(OD_PSTORE_CONSOLE + 8));

	return 0;
}

static int od_gv_log(const char *param, char *out)
{
	int index;

	if (!param) {
		snprintf(out, OD_FB_SIZE, "op=%s lines=%d dropped=%d ovf=%d",
			 od.log_op[0] ? od.log_op : "-", od.log_lines,
			 od.log_dropped, od.log_ovf);
		return 0;
	}

	index = od_parse_vol_index(param);
	if (index < 0 || index >= od.log_lines)
		return od_err(out, "noline", -ENOENT);

	strlcpy(out, od.log[index], OD_FB_SIZE);

	return 0;
}

static int od_gv_oem(const char *param, char *out)
{
	strlcpy(out, od.oem[0] ? od.oem : "-", OD_FB_SIZE);

	return 0;
}
#endif

#if IS_ENABLED(CONFIG_MT8519_EL3_LINUX)
struct od_ab_chosen {
	char slot;
	u8 fail_count;
};

static struct od_ab_chosen od_chosen;
static char od_ab[OD_FB_SIZE];

#if IS_ENABLED(CONFIG_USB_FUNCTION_FASTBOOT)
static int od_gv_ab(const char *param, char *out)
{
	strlcpy(out, od_ab[0] ? od_ab : "-", OD_FB_SIZE);

	return 0;
}
#endif

int od_diag_chosen_fixup(void *blob)
{
	char slot[2] = { od_chosen.slot, '\0' };
	int node;
	int err;

	if (!od_chosen.slot)
		return 0;

	node = fdt_find_or_add_subnode(blob, 0, "chosen");
	if (node < 0)
		return node;

	err = fdt_setprop_string(blob, node, "opendot,slot", slot);
	if (!err)
		err = fdt_setprop_u32(blob, node, "opendot,fail-count",
				      od_chosen.fail_count);

	return err;
}
#endif

#if IS_ENABLED(CONFIG_USB_FUNCTION_FASTBOOT)
struct od_handler {
	const char *name;
	int (*run)(const char *param, char *out);
};

static const struct od_handler od_getvars[] = {
	{ "opendot-nand-clk", od_gv_nand_clk },
	{ "opendot-nand-id", od_gv_nand_id },
	{ "opendot-nand-geom", od_gv_nand_geom },
	{ "opendot-ubi-info", od_gv_ubi_info },
	{ "opendot-ubi-vol", od_gv_ubi_vol },
	{ "opendot-ubi-sha1", od_gv_ubi_sha1 },
	{ "opendot-ubi-sha2", od_gv_ubi_sha2 },
	{ "opendot-ubi-readlen", od_gv_ubi_readlen },
	{ "opendot-ubi-fit", od_gv_ubi_fit },
	{ "opendot-ubi-fitdesc", od_gv_ubi_fitdesc },
	{ "opendot-ubi-fitimgs", od_gv_ubi_fitimgs },
	{ "opendot-i2c4-clk", od_gv_i2c4_clk },
	{ "opendot-i2c4-scan", od_gv_i2c4_scan },
	{ "opendot-volplus", od_gv_volplus },
	{ "opendot-nonrst-now", od_gv_nonrst_now },
	{ "opendot-pstore", od_gv_pstore },
	{ "opendot-log", od_gv_log },
	{ "opendot-oem", od_gv_oem },
#if IS_ENABLED(CONFIG_MT8519_EL3_LINUX)
	{ "opendot-ab", od_gv_ab },
#endif
};

static void od_respond(int rc, const char *out, char *response)
{
	if (rc)
		fastboot_fail(out[0] ? out : "error", response);
	else
		fastboot_okay(out, response);
}

bool fastboot_board_getvar(const char *var, const char *var_parameter,
			   char *response)
{
	char out[OD_FB_SIZE] = "";
	int i;

	for (i = 0; i < ARRAY_SIZE(od_getvars); i++) {
		if (!strcmp(var, od_getvars[i].name)) {
			od_respond(od_getvars[i].run(var_parameter, out), out,
				   response);
			return true;
		}
	}

	return false;
}

static int od_oem_nand_probe(const char *arg, char *out)
{
	int rc;

	if (!od_no_args(arg))
		return od_err(out, "usage", -EINVAL);

	rc = od_nand_ready(true);

	if (od.nand_id[0])
		strlcpy(out, od.nand_id, OD_FB_SIZE);
	else
		snprintf(out, OD_FB_SIZE, "rc=%d", rc);

	return rc;
}

static int od_oem_ubi_attach(const char *arg, char *out)
{
	if (!od_no_args(arg))
		return od_err(out, "usage", -EINVAL);

	return od_gv_ubi_info(NULL, out);
}

static int od_oem_nonrst_set(const char *arg, char *out)
{
	void __iomem *reg2 = (void __iomem *)OD_NONRST_REG2;
	u32 value;
	u32 high;

	if (!od_parse_nonrst_args(arg, &value, &high))
		return od_err(out, "usage", -EINVAL);

	writel(value, (void __iomem *)OD_NONRST_REG);
	writel(od_nonrst2_compose(readl(reg2), high), reg2);
	od_telemetry_stage("nonrst-set", 's');

	snprintf(out, OD_FB_SIZE, "0x%08x 0x%08x", od_read(OD_NONRST_REG),
		 od_read(OD_NONRST_REG2));

	return 0;
}

static void od_wdt_fire(struct cyclic_info *c)
{
	struct udevice *wdt;
	int rc;

	if (get_timer(od.wdt_armed) < OD_WDT_GRACE_MS)
		return;

	cyclic_unregister(c);
	rc = uclass_first_device_err(UCLASS_WDT, &wdt);
	if (!rc) {
		od_telemetry_stage("wdt-timeout", 'w');
		rc = wdt_start(wdt, OD_WDT_TIMEOUT_MS, 0);
	}
	if (rc) {
		od_err(od.oem, "wdt-start", rc);
		od_telemetry_stage("wdt-failed", 'W');
		return;
	}

	for (;;)
		;
}

static int od_oem_wdt_timeout(const char *arg, char *out)
{
	struct udevice *wdt;
	int rc;

	if (!od_no_args(arg))
		return od_err(out, "usage", -EINVAL);

	rc = uclass_first_device_err(UCLASS_WDT, &wdt);
	if (rc)
		return od_err(out, "wdt", rc);

	od.wdt_armed = get_timer(0);
	cyclic_register(&od.wdt_cyclic, od_wdt_fire, OD_WDT_POLL_US,
			"opendot-wdt");
	snprintf(out, OD_FB_SIZE, "wdt reset %u ms after %u ms",
		 OD_WDT_TIMEOUT_MS, OD_WDT_GRACE_MS);

	return 0;
}
#endif

#if IS_ENABLED(CONFIG_MT8519_EL3_LINUX)
static int od_oem_ab_dryrun(const char *arg, char *out)
{
	struct od_inputs in = { 0 };
	struct od_decision d;
	int fit_rc;
	int rc;

	od_ab[0] = '\0';
	if (!od_no_args(arg))
		return od_err(out, "usage", -EINVAL);

	rc = od_ubi_ready();
	if (rc)
		return od_err(out, "ubi", rc);

	od_telemetry_stage("ab-dryrun", 'd');
	in.el = 2;
	in.reg = od_read(OD_NONRST_REG2);
	in.key = od_read_key();
	in.record_valid = od_read_record(&in.record);
	od_decide(&in, &d);
	od.fit_size = 0;
	fit_rc = od_load_slot(d.slot);
	od_telemetry_stage("ab-dryrun-done", 'D');

	od_fmt_ab(od_ab, od_slot_letter(d.slot), od_action_name(d.action),
		  d.record_valid, d.seq, d.fail_count, fit_rc);
	strlcpy(out, od_ab, OD_FB_SIZE);

	return 0;
}

#if IS_ENABLED(CONFIG_USB_FUNCTION_FASTBOOT)
static int od_oem_ab_chosen(const char *arg, char *out)
{
	char slot;
	u8 fail_count;

	if (!od_parse_ab_chosen(arg, &slot, &fail_count))
		return od_err(out, "usage", -EINVAL);

	od_chosen.slot = slot;
	od_chosen.fail_count = fail_count;
	od_fmt_ab_chosen(out, slot, fail_count);

	return 0;
}
#else
bool od_diag_dryrun(void *ctx, char *fields, size_t size)
{
	char out[OD_FB_SIZE] = "";
	int rc;

	if (!od_start_dryrun_allowed(IS_ENABLED(CONFIG_MT8519_RAM_LOADER),
				     current_el()))
		return false;
	rc = od_oem_ab_dryrun("", out);
	od_fit_forget();
	if (rc)
		return false;

	return strlcpy(fields, out, size) < size;
}
#endif
#endif

#if IS_ENABLED(CONFIG_USB_FUNCTION_FASTBOOT)
static const struct od_handler od_oems[] = {
	{ "nand-probe", od_oem_nand_probe },
	{ "ubi-attach", od_oem_ubi_attach },
	{ "nonrst-set", od_oem_nonrst_set },
	{ "wdt-timeout", od_oem_wdt_timeout },
#if IS_ENABLED(CONFIG_MT8519_EL3_LINUX)
	{ "ab-dryrun", od_oem_ab_dryrun },
	{ "ab-chosen", od_oem_ab_chosen },
#endif
};

void fastboot_oem_board(char *cmd_parameter, void *data, u32 size,
			char *response)
{
	char out[OD_FB_SIZE] = "";
	const char *arg;
	int rc = -ENOENT;
	int i;

	snprintf(out, OD_FB_SIZE, "err=unknown");
	for (i = 0; i < ARRAY_SIZE(od_oems); i++) {
		if (od_oem_token(cmd_parameter, od_oems[i].name, &arg)) {
			out[0] = '\0';
			rc = od_oems[i].run(arg, out);
			break;
		}
	}

	strlcpy(od.oem, out, sizeof(od.oem));
	od_respond(rc, out, response);
}
#endif
