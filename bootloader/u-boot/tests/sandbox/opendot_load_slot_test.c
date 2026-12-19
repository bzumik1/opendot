// SPDX-License-Identifier: GPL-2.0-or-later

#include <command.h>
#include <env.h>
#include <errno.h>
#include <mapmem.h>
#include <os.h>
#include <stdio.h>
#include <ubi_uboot.h>
#include <vsprintf.h>
#include <asm/io.h>
#include <dm/ofnode.h>
#include <linux/libfdt.h>
#include <linux/mtd/mtd.h>
#include <linux/mtd/partitions.h>
#include <linux/sizes.h>
#include <linux/string.h>

#include "cannoli.h"
#include "fit_boot.h"
#include "opendot_fit.h"
#include "telemetry.h"

#define OD_CHIP_SIZE 0x20000000UL
#define OD_PEB_SIZE 0x40000UL
#define OD_PAGE_SIZE 0x1000UL
#define OD_ECC_STRENGTH 12
#define OD_NONRST_REG2 0x10007024UL
#define OD_GUARD 0x10000UL
#define OD_GUARD_BYTE 0xa5
#define OD_FAULTS 64

enum od_fault_mode {
	OD_FAULT_EIO,
	OD_FAULT_ECC,
	OD_FAULT_BITFLIP,
	OD_FAULT_SHORT,
	OD_FAULT_SHORT_EIO,
	OD_FAULT_SHORT_ECC,
};

static const char *const od_fault_names[] = {
	"eio", "ecc", "bitflip", "short", "short-eio", "short-ecc",
};

struct od_fault {
	ulong page;
	enum od_fault_mode mode;
	uint left;
};

int od_board_late_init(void);

static u8 *od_flash;
static bool od_flash_used[OD_CHIP_SIZE / OD_PEB_SIZE];
static bool od_sealed;
static struct mtd_info od_chip;
static struct od_fault od_faults[OD_FAULTS];
static int od_fault_count;
static uint od_fault_hits;
static uint od_late_writes;
static uint od_reads;
static u64 od_read_bytes;
static u32 od_nonrst_reg2;
static uint od_el = 1;

unsigned int current_el(void)
{
	return od_el;
}

unsigned long od_test_reg_read(const void *addr, enum sandboxio_size_t size)
{
	return (ulong)addr == OD_NONRST_REG2 ? od_nonrst_reg2 : 0;
}

void od_test_reg_write(void *addr, unsigned int val, enum sandboxio_size_t size)
{
	if ((ulong)addr == OD_NONRST_REG2)
		od_nonrst_reg2 = val;
	else
		printf("UNEXPECTED register write 0x%lx\n", (ulong)addr);
}

int od_test_setprop_namelen(void *fdt, int node, const char *name, int namelen,
			    const void *val, int len)
{
	const char *fail = env_get("od_test_setprop_fail");

	if (fail && strlen(fail) == namelen && !memcmp(fail, name, namelen))
		return -FDT_ERR_NOSPACE;

	return fdt_setprop_namelen(fdt, node, name, namelen, val, len);
}

void od_telemetry_init(void)
{
}

void od_telemetry_late(void)
{
}

void od_telemetry_stage(const char *stage, char mark)
{
	printf("STAGE=%s %c\n", stage, mark);
}

unsigned int od_telemetry_el(void)
{
	return od_el;
}

ulong od_telemetry_cntfrq(void)
{
	return 13000000;
}

static struct od_fault *od_fault_find(ulong from, size_t len)
{
	int i;

	if (!od_sealed)
		return NULL;
	for (i = 0; i < od_fault_count; i++) {
		struct od_fault *f = &od_faults[i];

		if (f->left && from < f->page + OD_PAGE_SIZE &&
		    from + len > f->page)
			return f;
	}

	return NULL;
}

static int od_chip_read(struct mtd_info *mtd, loff_t from, size_t len,
			size_t *retlen, u_char *buf)
{
	struct od_fault *f = od_fault_find(from, len);
	size_t got = len;
	int ret = 0;
	size_t i;

	if (f) {
		od_fault_hits++;
		if (f->left != UINT_MAX)
			f->left--;
		switch (f->mode) {
		case OD_FAULT_EIO:
			got = 0;
			ret = -EIO;
			break;
		case OD_FAULT_ECC:
			ret = -EBADMSG;
			break;
		case OD_FAULT_BITFLIP:
			ret = OD_ECC_STRENGTH;
			break;
		case OD_FAULT_SHORT:
		case OD_FAULT_SHORT_EIO:
		case OD_FAULT_SHORT_ECC:
			got = f->page > from ? f->page - from : 0;
			if (f->mode == OD_FAULT_SHORT_EIO)
				ret = -EIO;
			else if (f->mode == OD_FAULT_SHORT_ECC)
				ret = -EBADMSG;
			break;
		}
	}

	for (i = 0; i < got; i++)
		buf[i] = ~od_flash[from + i];
	if (ret == -EBADMSG) {
		mtd->ecc_stats.failed++;
		if (got == len)
			buf[f->page > from ? f->page - from : 0] ^= 0xff;
	}
	*retlen = got;
	od_reads++;
	od_read_bytes += got;

	return ret;
}

static int od_chip_write(struct mtd_info *mtd, loff_t to, size_t len,
			 size_t *retlen, const u_char *buf)
{
	size_t i;

	if (od_sealed)
		od_late_writes++;
	od_flash_used[to / OD_PEB_SIZE] = true;
	for (i = 0; i < len; i++)
		od_flash[to + i] |= (u8)~buf[i];
	*retlen = len;

	return 0;
}

static int od_chip_erase(struct mtd_info *mtd, struct erase_info *instr)
{
	ulong peb = instr->addr / OD_PEB_SIZE;

	if (od_sealed)
		od_late_writes++;
	if (od_flash_used[peb])
		memset(od_flash + instr->addr, 0, OD_PEB_SIZE);
	od_flash_used[peb] = false;
	instr->state = MTD_ERASE_DONE;

	return 0;
}

static int od_chip_isbad(struct mtd_info *mtd, loff_t offs)
{
	return 0;
}

static int od_chip_markbad(struct mtd_info *mtd, loff_t offs)
{
	return -EIO;
}

static int od_nand_new(ulong offset, ulong size)
{
	const struct mtd_partition part = {
		.name = OD_UBI_PARTITION,
		.offset = offset,
		.size = size,
	};
	int err;

	if (od_flash)
		return -EBUSY;
	od_flash = os_malloc(OD_CHIP_SIZE);
	if (!od_flash)
		return -ENOMEM;

	od_chip.name = "od-test-nand";
	od_chip.type = MTD_NANDFLASH;
	od_chip.flags = MTD_CAP_NANDFLASH;
	od_chip.size = OD_CHIP_SIZE;
	od_chip.erasesize = OD_PEB_SIZE;
	od_chip.writesize = OD_PAGE_SIZE;
	od_chip.writebufsize = OD_PAGE_SIZE;
	od_chip.oobsize = 256;
	od_chip.subpage_sft = 1;
	od_chip.ecc_strength = OD_ECC_STRENGTH;
	od_chip.bitflip_threshold = OD_ECC_STRENGTH * 3 / 4;
	od_chip._read = od_chip_read;
	od_chip._write = od_chip_write;
	od_chip._erase = od_chip_erase;
	od_chip._block_isbad = od_chip_isbad;
	od_chip._block_markbad = od_chip_markbad;
	err = add_mtd_device(&od_chip);
	if (!err)
		err = add_mtd_partitions(&od_chip, &part, 1);
	if (!err)
		err = ubi_mtd_param_parse(OD_UBI_PARTITION ",2048", NULL);
	if (!err)
		err = ubi_init();
	if (!err && (!ubi_devices[0] || ubi_devices[0]->ro_mode))
		err = -EROFS;

	return err;
}

static struct ubi_volume *od_volume(const char *name)
{
	struct ubi_device *ubi = ubi_devices[0];
	int i;

	for (i = 0; ubi && i < ubi->vtbl_slots; i++)
		if (ubi->volumes[i] && !strcmp(ubi->volumes[i]->name, name))
			return ubi->volumes[i];

	return NULL;
}

static int od_nand_volume(const char *name, int id, ulong lebs, bool is_static)
{
	struct ubi_mkvol_req req = { 0 };

	if (!ubi_devices[0])
		return -ENODEV;
	req.vol_id = id;
	req.alignment = 1;
	req.bytes = (s64)lebs * ubi_devices[0]->leb_size;
	req.vol_type = is_static ? UBI_STATIC_VOLUME : UBI_DYNAMIC_VOLUME;
	req.name_len = strlen(name);
	strlcpy(req.name, name, sizeof(req.name));

	return ubi_create_volume(ubi_devices[0], &req);
}

static int od_nand_update(const char *name, ulong addr, ulong len, ulong sent)
{
	struct ubi_volume *vol = od_volume(name);
	void *data;
	int err;

	if (!vol)
		return -ENODEV;
	err = ubi_start_update(ubi_devices[0], vol, len);
	if (err)
		return err;
	data = map_sysmem(addr, sent);
	err = ubi_more_update_data(ubi_devices[0], vol, data, sent);
	unmap_sysmem(data);
	if (err < 0)
		return err;

	return vol->upd_marker == (sent < len) ? 0 : -EPROTO;
}

static int od_nand_leb(const char *name, int lnum, ulong addr, ulong len)
{
	struct ubi_volume_desc *desc;
	void *data;
	int err;

	desc = ubi_open_volume_nm(0, name, UBI_READWRITE);
	if (IS_ERR(desc))
		return PTR_ERR(desc);
	data = map_sysmem(addr, len);
	err = ubi_leb_change(desc, lnum, data, len);
	unmap_sysmem(data);
	ubi_close_volume(desc);

	return err;
}

static long od_nand_page(const char *name, ulong lnum, ulong offset)
{
	struct ubi_volume *vol = od_volume(name);
	struct mtd_info *mtd;

	if (!vol || lnum >= vol->reserved_pebs || offset >= OD_PEB_SIZE ||
	    vol->eba_tbl[lnum] < 0)
		return -ENOENT;
	mtd = ubi_devices[0]->mtd;

	return mtd->offset + vol->eba_tbl[lnum] * OD_PEB_SIZE + offset;
}

static int od_nand_fault(const char *name, ulong lnum, ulong offset,
			 const char *mode, uint count)
{
	long where = od_nand_page(name, lnum, offset);
	int i;

	if (where < 0)
		return where;
	if (od_fault_count == OD_FAULTS)
		return -ENOSPC;
	for (i = 0; i < ARRAY_SIZE(od_fault_names); i++) {
		if (strcmp(mode, od_fault_names[i]))
			continue;
		od_faults[od_fault_count].page = ALIGN_DOWN(where, OD_PAGE_SIZE);
		od_faults[od_fault_count].mode = i;
		od_faults[od_fault_count].left = count ? count : UINT_MAX;
		od_fault_count++;
		return 0;
	}

	return -EINVAL;
}

static int od_nand_flip(const char *name, ulong lnum, ulong offset)
{
	long where = od_nand_page(name, lnum, offset);

	if (where < 0)
		return where;
	od_flash[where] ^= 0x01;

	return 0;
}

static int od_nand_seal(void)
{
	ofnode node = ofnode_path("/od-test-nand");

	if (!ofnode_valid(node))
		return -ENODEV;
	ubi_exit();
	od_chip.flash_node = node;
	od_chip.flags &= ~MTD_WRITEABLE;
	od_chip.subpage_sft = 0;
	od_sealed = true;

	return 0;
}

static int do_od_nand(struct cmd_tbl *cmdtp, int flag, int argc,
		      char *const argv[])
{
	const char *op = argc > 1 ? argv[1] : "";
	ulong arg[7] = { 0 };
	int err = -EINVAL;
	int i;

	for (i = 2; i < argc && i < ARRAY_SIZE(arg); i++)
		arg[i] = simple_strtoul(argv[i], NULL, 0);

	if (od_sealed)
		err = -EROFS;
	else if (!strcmp(op, "new") && argc == 4)
		err = od_nand_new(arg[2], arg[3]);
	else if (!strcmp(op, "volume") && argc == 6)
		err = od_nand_volume(argv[2], arg[3], arg[4],
				     !strcmp(argv[5], "static"));
	else if (!strcmp(op, "update") && argc == 6)
		err = od_nand_update(argv[2], arg[3], arg[4], arg[5]);
	else if (!strcmp(op, "leb") && argc == 6)
		err = od_nand_leb(argv[2], arg[3], arg[4], arg[5]);
	else if (!strcmp(op, "fault") && argc == 7)
		err = od_nand_fault(argv[2], arg[3], arg[4], argv[5], arg[6]);
	else if (!strcmp(op, "flip") && argc == 5)
		err = od_nand_flip(argv[2], arg[3], arg[4]);
	else if (!strcmp(op, "seal") && argc == 2)
		err = od_nand_seal();

	if (err)
		printf("NAND-SETUP-FAILED %s: %d\n", op, err);

	return err ? CMD_RET_FAILURE : CMD_RET_SUCCESS;
}

U_BOOT_CMD(od_nand, 7, 0, do_od_nand, "", "");

static void od_test_guard_set(void)
{
	u8 *ram = map_sysmem(CONFIG_SYS_LOAD_ADDR - OD_GUARD,
			     OD_BOOT_MAX + 2 * OD_GUARD);

	memset(ram, OD_GUARD_BYTE, OD_BOOT_MAX + 2 * OD_GUARD);
	unmap_sysmem(ram);
}

static bool od_test_guard_kept(ulong from, ulong to)
{
	const u8 *ram = map_sysmem(from, to - from);
	bool kept = !memchr_inv(ram, OD_GUARD_BYTE, to - from);

	unmap_sysmem(ram);

	return kept;
}

static void od_test_begin(void)
{
	od_test_guard_set();
	od_reads = 0;
	od_read_bytes = 0;
	od_fault_hits = 0;
}

static void od_test_end(void)
{
	const ulong load = CONFIG_SYS_LOAD_ADDR;
	const ulong end = load + OD_BOOT_MAX;

	printf("NAND reads=%u bytes=%llu faults=%u writes=%u\n", od_reads,
	       od_read_bytes, od_fault_hits, od_late_writes);
	printf("GUARD outside=%s window=%s\n",
	       od_test_guard_kept(load - OD_GUARD, load) &&
	       od_test_guard_kept(end, end + OD_GUARD) ? "kept" : "BROKEN",
	       od_test_guard_kept(load, end) ? "untouched" : "written");
}

static int do_od_slot(struct cmd_tbl *cmdtp, int flag, int argc,
		      char *const argv[])
{
	struct ubi_volume_desc *desc;
	struct ubi_volume_info vi;
	char name[] = "boot_x";
	int err;

	if (argc != 2 || (strcmp(argv[1], "a") && strcmp(argv[1], "b")))
		return CMD_RET_USAGE;

	err = ubi_devices[0] ? 0 : od_ubi_attach();
	printf("ATTACH=%d\n", err);
	if (err)
		return CMD_RET_FAILURE;
	od_test_begin();
	err = od_load_slot(argv[1][0] == 'a' ? OD_SLOT_A : OD_SLOT_B);
	printf("SLOT=%d\n", err);
	od_test_end();

	name[5] = argv[1][0];
	desc = ubi_open_volume_nm(0, name, UBI_READONLY);
	if (!IS_ERR(desc)) {
		ubi_get_volume_info(desc, &vi);
		printf("VOLUME %s %s lebs=%d leb=%d used=%lld marker=%d corrupted=%d\n",
		       name, vi.vol_type == UBI_STATIC_VOLUME ? "static" :
		       "dynamic", vi.size, vi.usable_leb_size, vi.used_bytes,
		       vi.upd_marker, vi.corrupted);
		ubi_close_volume(desc);
	}

	return err ? CMD_RET_FAILURE : CMD_RET_SUCCESS;
}

U_BOOT_CMD(od_slot, 2, 0, do_od_slot, "", "");

static int do_od_late(struct cmd_tbl *cmdtp, int flag, int argc,
		      char *const argv[])
{
	if (argc != 2)
		return CMD_RET_USAGE;

	od_nonrst_reg2 = hextoul(argv[1], NULL);
	od_test_begin();
	printf("LATE=%d\n", od_board_late_init());
	printf("REG=%08x\n", od_nonrst_reg2);
	od_test_end();

	return CMD_RET_SUCCESS;
}

U_BOOT_CMD(od_late, 2, 0, do_od_late, "", "");
