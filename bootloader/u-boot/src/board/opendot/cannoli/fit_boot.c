// SPDX-License-Identifier: GPL-2.0-only

#include <bootm.h>
#include <command.h>
#include <env.h>
#include <errno.h>
#include <gzip.h>
#include <image.h>
#include <mapmem.h>
#include <stdio.h>
#include <asm/global_data.h>
#include <linux/kernel.h>
#include <linux/libfdt.h>
#include <linux/string.h>
#include <u-boot/sha256.h>

#include "fit_boot.h"
#include "opendot_fit.h"
#include "opendot_start.h"
#include "telemetry.h"

DECLARE_GLOBAL_DATA_PTR;

struct od_fit_part {
	int node;
	ulong load;
	ulong entry;
	ulong len;
	u8 comp;
};

struct od_fit_choice {
	char conf[OD_CONF_NAME_MAX + 1];
	bool key_required;
	struct od_fit_part kernel;
	struct od_fit_part fdt;
	struct od_fit_part ramdisk;
	u64 image_size;
	ulong total;
};

static struct od_fit_choice od_choice;
static ulong od_choice_addr;
static ulong od_choice_size;
static bool od_choice_booting;
static u8 od_choice_sha256[SHA256_SUM_LEN];

static bool od_fit_key_required(void)
{
	const void *blob = gd_fdt_blob();
	int signature = fdt_subnode_offset(blob, 0, FIT_SIG_NODENAME);
	int key;

	if (signature < 0)
		return false;

	fdt_for_each_subnode(key, blob, signature) {
		const char *required = fdt_getprop(blob, key, FIT_KEY_REQUIRED,
						   NULL);

		if (required && !strcmp(required, "conf"))
			return true;
	}

	return false;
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

static bool od_fit_in_ram(u64 from, u64 to)
{
	return od_range_inside(from, to - from, gd->ram_base,
			       (u64)gd->ram_base + gd->ram_size);
}

static int od_fit_embedded(const void *fit)
{
	int images = fdt_path_offset(fit, FIT_IMAGES_PATH);
	int node;

	if (images < 0)
		return -ENOEXEC;

	fdt_for_each_subnode(node, fit, images)
		if (fdt_getprop(fit, node, FIT_DATA_OFFSET_PROP, NULL) ||
		    fdt_getprop(fit, node, FIT_DATA_POSITION_PROP, NULL))
			return -ENODATA;

	return 0;
}

static int od_fit_part(const void *fit, ulong size, int conf, const char *prop,
		       bool verify, struct od_fit_part *part, const void **data)
{
	int count = fit_conf_get_prop_node_count(fit, conf, prop);
	size_t len;
	int node;

	if (count <= 0)
		return -ENOENT;
	if (count > 1)
		return -E2BIG;

	node = fit_conf_get_prop_node_index(fit, conf, prop, 0);
	if (node < 0)
		return -ENOENT;
	if (!od_fit_image_hashed(fit, node))
		return -ENOKEY;
	if (fit_image_get_data(fit, node, data, &len))
		return -EBADMSG;
	if (!od_range_inside((uintptr_t)*data, len, (uintptr_t)fit,
			     (uintptr_t)fit + size))
		return -ENODATA;
	if (verify && !fit_image_verify(fit, node))
		return -EBADMSG;
	if (fit_image_get_comp(fit, node, &part->comp))
		return -ENOEXEC;
	if (fit_image_get_load(fit, node, &part->load))
		return -ERANGE;
	part->node = node;
	part->len = len;

	return 0;
}

static bool od_fit_part_is(const void *fit, const struct od_fit_part *part,
			   u8 type, bool os)
{
	u8 value;

	if (fit_image_get_type(fit, part->node, &value) || value != type)
		return false;
	if (fit_image_get_arch(fit, part->node, &value) ||
	    value != IH_ARCH_ARM64)
		return false;

	return !os || (!fit_image_get_os(fit, part->node, &value) &&
		       value == IH_OS_LINUX);
}

static int od_fit_kernel(const void *fit, ulong size, int conf, bool verify,
			 struct od_fit_choice *choice)
{
	struct od_fit_part *kernel = &choice->kernel;
	const void *data;
	void *window;
	ulong len;
	int err;

	err = od_fit_part(fit, size, conf, FIT_KERNEL_PROP, verify, kernel,
			  &data);
	if (err)
		return err;
	if (!od_fit_part_is(fit, kernel, IH_TYPE_KERNEL, true))
		return -ENOEXEC;
	if (kernel->load != OD_KERNEL_ADDR ||
	    fit_image_get_entry(fit, kernel->node, &kernel->entry) ||
	    kernel->entry != kernel->load ||
	    !od_fit_in_ram(OD_KERNEL_ADDR, OD_KERNEL_END))
		return -ERANGE;

	if (kernel->comp == IH_COMP_NONE)
		return od_image_check(data, kernel->len, kernel->load,
				      OD_KERNEL_END, &choice->image_size);
	if (kernel->comp != IH_COMP_GZIP || choice->key_required)
		return -EPROTONOSUPPORT;
	if (!verify)
		return 0;

	len = kernel->len;
	window = map_sysmem(kernel->load, OD_KERNEL_END - OD_KERNEL_ADDR);
	if (gunzip(window, OD_KERNEL_END - OD_KERNEL_ADDR, (void *)data, &len))
		err = -EFBIG;
	else
		err = od_image_check(window, len, kernel->load, OD_KERNEL_END,
				     &choice->image_size);
	unmap_sysmem(window);

	return err;
}

static int od_fit_fdt(const void *fit, ulong size, int conf, bool verify,
		      struct od_fit_choice *choice)
{
	struct od_fit_part *fdt = &choice->fdt;
	const void *data;
	void *window;
	int err;

	err = od_fit_part(fit, size, conf, FIT_FDT_PROP, verify, fdt, &data);
	if (err)
		return err;
	if (!od_fit_part_is(fit, fdt, IH_TYPE_FLATDT, false))
		return -ENOEXEC;
	if (fdt->comp != IH_COMP_NONE)
		return -EPROTONOSUPPORT;
	if (fdt->load != OD_FDT_ADDR ||
	    !od_range_inside(fdt->load, (u64)fdt->len + CONFIG_SYS_FDT_PAD,
			     OD_FDT_ADDR, OD_FDT_END) ||
	    !od_fit_in_ram(OD_FDT_ADDR, OD_FDT_END))
		return -ERANGE;
	if (!verify)
		return 0;

	window = map_sysmem(fdt->load, fdt->len);
	memmove(window, data, fdt->len);
	if (fdt_check_full(window, fdt->len))
		err = -ENOEXEC;
	unmap_sysmem(window);

	return err;
}

static int od_fit_ramdisk(const void *fit, ulong size, int conf, bool verify,
			  struct od_fit_choice *choice)
{
	struct od_fit_part *ramdisk = &choice->ramdisk;
	const void *data;
	int err;

	if (!fdt_getprop(fit, conf, FIT_RAMDISK_PROP, NULL))
		return 0;

	err = od_fit_part(fit, size, conf, FIT_RAMDISK_PROP, verify, ramdisk,
			  &data);
	if (err)
		return err;
	if (choice->key_required)
		return -EPROTONOSUPPORT;
	if (!od_fit_part_is(fit, ramdisk, IH_TYPE_RAMDISK, true))
		return -ENOEXEC;
	if (ramdisk->comp != IH_COMP_NONE)
		return -EPROTONOSUPPORT;
	if (ramdisk->load != OD_RAMDISK_ADDR ||
	    !od_range_inside(ramdisk->load, ramdisk->len, OD_RAMDISK_ADDR,
			     OD_RAMDISK_END) ||
	    !od_fit_in_ram(OD_RAMDISK_ADDR, OD_RAMDISK_END))
		return -ERANGE;

	return 0;
}

static int od_fit_inspect(const void *fit, ulong size, bool verify,
			  struct od_fit_choice *choice)
{
	const char *name;
	int conf;
	int len;
	int err;

	memset(choice, 0, sizeof(*choice));
	choice->key_required = od_fit_key_required();

	if (fit_check_format(fit, size))
		return -ENOEXEC;
	choice->total = fdt_totalsize(fit);
	if (choice->total > size)
		return -ENOEXEC;
	err = od_fit_embedded(fit);
	if (err)
		return err;

	conf = fit_conf_get_node(fit, NULL);
	if (conf < 0)
		return -ENOENT;
	name = fdt_get_name(fit, conf, &len);
	if (!od_conf_name_valid(name, len) ||
	    fit_conf_get_node(fit, name) != conf)
		return -EINVAL;
	strcpy(choice->conf, name);

	if (verify && fit_config_verify(fit, conf))
		return -EPERM;
	if (fdt_getprop(fit, conf, FIT_LOADABLE_PROP, NULL))
		return -EPROTONOSUPPORT;

	err = od_fit_kernel(fit, choice->total, conf, verify, choice);
	if (!err)
		err = od_fit_fdt(fit, choice->total, conf, verify, choice);
	if (!err)
		err = od_fit_ramdisk(fit, choice->total, conf, verify, choice);

	return err;
}

static bool od_fit_part_same(const struct od_fit_part *a,
			     const struct od_fit_part *b)
{
	return a->node == b->node && a->load == b->load &&
	       a->entry == b->entry && a->len == b->len && a->comp == b->comp;
}

static bool od_fit_same(const struct od_fit_choice *a,
			const struct od_fit_choice *b)
{
	return !strcmp(a->conf, b->conf) &&
	       a->key_required == b->key_required &&
	       a->total == b->total &&
	       od_fit_part_same(&a->kernel, &b->kernel) &&
	       od_fit_part_same(&a->fdt, &b->fdt) &&
	       od_fit_part_same(&a->ramdisk, &b->ramdisk);
}

void od_fit_forget(void)
{
	memset(&od_choice, 0, sizeof(od_choice));
}

int od_fit_select(ulong addr, ulong size)
{
	struct od_fit_choice choice;
	const void *fit;
	int err;

	od_fit_forget();
	fit = map_sysmem(addr, size);
	err = od_fit_inspect(fit, size, true, &choice);
	unmap_sysmem(fit);
	if (err)
		return err;

	od_choice = choice;
	od_choice_addr = addr;
	od_choice_size = size;
	printf("OpenDot: verified %s%s kernel 0x%lx+0x%llx fdt 0x%lx+0x%lx ramdisk 0x%lx+0x%lx\n",
	       choice.conf, choice.key_required ? " (key required)" : "",
	       choice.kernel.load, (unsigned long long)choice.image_size,
	       choice.fdt.load, choice.fdt.len, choice.ramdisk.load,
	       choice.ramdisk.len);

	return 0;
}

static bool od_fit_loaded(const struct bootm_headers *img, const void *blob,
			  const void *fit)
{
	const struct od_fit_part *kernel = &od_choice.kernel;
	const struct od_fit_part *ramdisk = &od_choice.ramdisk;

	if (!img->verify || !img->fit_uname_cfg ||
	    strcmp(img->fit_uname_cfg, od_choice.conf))
		return false;
	if (img->fit_hdr_os != fit || img->fit_noffset_os != kernel->node ||
	    img->fit_hdr_fdt != fit ||
	    img->fit_noffset_fdt != od_choice.fdt.node)
		return false;
	if (img->os.load != kernel->load || img->ep != kernel->entry ||
	    img->os.start != kernel->load ||
	    img->os.end != kernel->load + od_choice.image_size)
		return false;
	if (map_to_sysmem(blob) != od_choice.fdt.load ||
	    !od_range_inside(OD_FDT_ADDR, fdt_totalsize(blob), OD_FDT_ADDR,
			     OD_FDT_END))
		return false;
	if (!ramdisk->len)
		return !img->rd_start && !img->rd_end && !img->initrd_start &&
		       !img->initrd_end;

	return img->fit_hdr_rd == fit &&
	       img->fit_noffset_rd == ramdisk->node &&
	       img->initrd_start == ramdisk->load &&
	       img->initrd_end == ramdisk->load + ramdisk->len;
}

int od_fit_confirm(const void *blob)
{
	const void *fit;
	bool same;

	if (!od_choice_booting)
		return 0;

	fit = map_sysmem(od_choice_addr, od_choice_size);
	same = od_fit_loaded(&images, blob, fit);
	unmap_sysmem(fit);
	if (!same) {
		printf("OpenDot: bootm loaded something other than verified %s\n",
		       od_choice.conf);
		return -FDT_ERR_BADVALUE;
	}
	printf("OpenDot: bootm loaded verified %s\n", od_choice.conf);

	return 0;
}

const u8 *od_fit_booting_sha256(void)
{
	return od_choice_booting ? od_choice_sha256 : NULL;
}

static int od_fit_pin_env(void)
{
	static const struct {
		const char *name;
		const char *value;
	} pins[] = {
		{ "verify", NULL },
		{ "skip_board_fixup", NULL },
		{ "fdt_high", "0xffffffffffffffff" },
		{ "initrd_high", "0xffffffffffffffff" },
	};
	int i;

	for (i = 0; i < ARRAY_SIZE(pins); i++) {
		const char *now = env_get(pins[i].name);

		if (!now && !pins[i].value)
			continue;
		if (env_set(pins[i].name, pins[i].value))
			return -EIO;
	}

	return 0;
}

static int od_fit_boot(void)
{
	static char arg[OD_BOOTM_ARG_SIZE];
	struct od_fit_choice now;
	struct bootm_info bmi;
	const void *fit;
	int err;

	if (!od_choice.conf[0])
		return -ENOENT;

	err = od_fit_pin_env();
	if (err)
		return err;

	fit = map_sysmem(od_choice_addr, od_choice_size);
	err = od_fit_inspect(fit, od_choice_size, false, &now);
	if (!err && !od_fit_same(&now, &od_choice))
		err = -ESTALE;
	if (!err)
		sha256_csum_wd(fit, od_choice.total, od_choice_sha256,
			       CHUNKSZ_SHA256);
	unmap_sysmem(fit);
	if (err)
		return err;

	err = od_bootm_arg(arg, sizeof(arg), od_choice_addr, od_choice.conf);
	if (err)
		return err;

	printf("OpenDot: handing %s to bootm\n", arg);
	od_telemetry_stage("bootm", 'h');
	bootm_init(&bmi);
	bmi.addr_img = arg;
	od_choice_booting = true;
	err = bootm_run(&bmi);
	od_choice_booting = false;
	od_telemetry_stage("bootm-returned", 'H');

	return err;
}

static int do_opendot_boot(struct cmd_tbl *cmdtp, int flag, int argc,
			   char *const argv[])
{
	int err;

	if (argc != 1)
		return CMD_RET_USAGE;
	if (!od_start_boots_slot(IS_ENABLED(CONFIG_MT8519_RAM_LOADER),
				 IS_ENABLED(CONFIG_USB_FUNCTION_FASTBOOT)))
		return CMD_RET_FAILURE;

	err = od_fit_boot();
	printf("OpenDot: kernel not started: %d\n", err);

	return CMD_RET_FAILURE;
}

U_BOOT_CMD(opendot_boot, 1, 0, do_opendot_boot,
	   "boot the FIT configuration verified when its slot was loaded", "");
