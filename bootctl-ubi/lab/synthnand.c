// SPDX-License-Identifier: GPL-2.0
#include <linux/crc32.h>
#include <linux/delay.h>
#include <linux/init.h>
#include <linux/io.h>
#include <linux/mtd/mtd.h>
#include <linux/mtd/partitions.h>
#include <linux/mutex.h>
#include <linux/of.h>
#include <linux/platform_device.h>
#include <linux/proc_fs.h>
#include <linux/reboot.h>
#include <linux/seq_file.h>
#include <linux/slab.h>
#include <linux/uaccess.h>
#include <linux/unaligned.h>
#include <linux/wait.h>

#define PG 4096
#define HALF 2048
#define PAGES 64
#define PEB (PAGES * PG)
#define HEAD 13
#define PEBS 2027
#define ALL_PEBS 2048
#define FLASH ((u64)ALL_PEBS * PEB)
#define HALVES (ALL_PEBS * PAGES * 2)
#define STATE 4096
#define LAYOUT 0x7fffefff
#define CACHE 11
#define MAGIC 0x53594e54
#define WRITTEN 0x80
#define TORN_ECC 0x7f
#define LOGS 32768

struct persist {
	u32 magic;
	u8 bad[ALL_PEBS];
	u8 half[HALVES];
	u8 state[STATE];
};

struct vol {
	const char *name;
	int lebs;
};

static const struct vol vols[] = {
	{"uboot_a", 4}, {"uboot_b", 4}, {"tee1", 3}, {"tee2", 3},
	{"idme_nand", 1}, {"persist", 20}, {"misc", 1},
	{"boot_a", 53}, {"boot_b", 53}, {"system_a", 508}, {"system_b", 508},
	{"cache", 20}, {"userdata", 791}, {"mcupm_a", 2}, {"mcupm_b", 2},
	{"scp_a", 5}, {"scp_b", 5},
};

enum flash_op { C_EC, C_VID, C_DATA, C_ERASE, C_READ, CLASSES, C_ANY = CLASSES, WORDS };
static const char * const classes[] = { "ec", "vid", "data", "erase", "read", "any" };
enum mode { M_NONE, M_CUT, M_RESET, M_FAIL, M_PARK, M_ECC };
static const char * const modes[] = { "none", "cut", "reset", "fail", "park", "ecc" };
enum torn { T_NONE, T_PART, T_PARITY, T_FULL };
static const char * const torns[] = { "none", "part", "parity", "full" };

struct entry {
	u8 class;
	u16 peb, page;
	u32 len;
	int vol, lnum;
};

static u64 phys;
static u8 *flash;
static struct persist *ps;
static struct mtd_info master;
static struct mtd_partition parts[8];
static char names[8][16];
static DEFINE_MUTEX(lock);
static DECLARE_WAIT_QUEUE_HEAD(parkq);
static int mode, fclass, fnth, ftorn, fcount, fvol = -1;
static int any;
static int seen[CLASSES], total[CLASSES];
static bool dead, parked, release;
static int fired, overwrites;
static struct entry logbuf[LOGS];
static int nlog;

static u8 *cell(int peb, int page)
{
	return flash + (u64)peb * PEB + page * PG;
}

static u8 *half(int peb, int page, int h)
{
	return &ps->half[(peb * PAGES + page) * 2 + h];
}

static void get(u8 *to, const u8 *from, size_t n)
{
	size_t i;

	for (i = 0; i < n; i++)
		to[i] = ~from[i];
}

static void program(int peb, int page, int col, const u8 *data, size_t n, int step)
{
	u8 *c = cell(peb, page) + col;
	size_t i;
	int h;

	for (h = col / HALF; h <= (col + n - 1) / HALF; h++) {
		if (*half(peb, page, h) & WRITTEN)
			overwrites++;
		*half(peb, page, h) |= WRITTEN;
	}
	for (i = step - 1; i < n; i += step)
		c[i] |= ~data[i];
}

static void wipe(int peb, int from, int to)
{
	int page, h;

	for (page = from; page < to; page++)
		for (h = 0; h < 2; h++) {
			if (*half(peb, page, h) & WRITTEN)
				memset(cell(peb, page) + h * HALF, 0, HALF);
			*half(peb, page, h) = 0;
		}
}

static void spoil(int peb, int page, int col, size_t n)
{
	int h;

	for (h = col / HALF; h <= (col + n - 1) / HALF; h++)
		*half(peb, page, h) = WRITTEN | TORN_ECC;
}

static bool is_record(int peb)
{
	u8 v[16];

	get(v, cell(peb, 0) + HALF, sizeof(v));
	return !memcmp(v, "UBI!", 4) && get_unaligned_be32(v + 8) == CACHE &&
	       get_unaligned_be32(v + 12) < 2;
}

static int be_id(const u8 *v, int at)
{
	return memcmp(v, "UBI!", 4) ? -1 : (int)get_unaligned_be32(v + at);
}

static void owner(int peb, const u8 *header, int *vol, int *lnum)
{
	u8 v[16];

	if (!header) {
		get(v, cell(peb, 0) + HALF, sizeof(v));
		header = v;
	}
	*vol = be_id(header, 8);
	*lnum = be_id(header, 12);
}

static int hit(int class, int vol)
{
	int n;

	total[class]++;
	if (mode == M_NONE || (fvol != -1 && vol != fvol))
		return M_NONE;
	if (fclass == C_ANY && class != C_READ)
		n = ++any;
	else if (class == fclass)
		n = ++seen[class];
	else
		return M_NONE;
	if (n < fnth || n >= fnth + fcount)
		return M_NONE;
	fired++;
	return mode;
}

static void note(int class, int peb, int page, u32 len, int vol, int lnum)
{
	if (nlog < LOGS)
		logbuf[nlog] = (struct entry){ class, peb, page, len, vol, lnum };
	nlog++;
}

static void park(void)
{
	parked = true;
	mutex_unlock(&lock);
	wake_up_all(&parkq);
	wait_event(parkq, release);
	mutex_lock(&lock);
	parked = false;
}

static int rd(struct mtd_info *mtd, loff_t from, struct mtd_oob_ops *ops)
{
	int max = 0, failed = 0, err = 0;

	ops->retlen = ops->oobretlen = 0;
	if (ops->oobbuf)
		memset(ops->oobbuf, 0xff, ops->ooblen);
	mutex_lock(&lock);
	while (ops->retlen < ops->len) {
		loff_t at = from + ops->retlen;
		int peb = at >> 18, page = (at >> 12) & 63, col = at & (PG - 1);
		size_t n = min_t(size_t, PG - col, ops->len - ops->retlen);
		int h, m = M_NONE;

		if (page && is_record(peb)) {
			m = hit(C_READ, CACHE);
		} else if (page && mode == M_PARK && fclass == C_READ) {
			int vol, lnum;

			owner(peb, NULL, &vol, &lnum);
			m = hit(C_READ, vol);
		}
		if (m == M_PARK)
			park();
		if (m == M_CUT)
			dead = true;
		if (dead || m == M_FAIL) {
			err = -EIO;
			break;
		}
		if (m == M_ECC)
			failed++;
		for (h = col / HALF; h <= (col + n - 1) / HALF; h++) {
			int bits = *half(peb, page, h) & 0x7f;

			if (bits == TORN_ECC)
				failed++;
			else if (bits)
				max = max(max, bits);
		}
		get(ops->datbuf + ops->retlen, cell(peb, page) + col, n);
		ops->retlen += n;
	}
	mtd->ecc_stats.failed += failed;
	mtd->ecc_stats.corrected += max;
	if (ops->stats) {
		ops->stats->uncorrectable_errors += failed;
		ops->stats->corrected_bitflips += max;
	}
	mutex_unlock(&lock);
	ops->oobretlen = ops->ooblen;
	if (err)
		return err;
	return failed ? -EBADMSG : max;
}

static int wr(struct mtd_info *m, loff_t to, struct mtd_oob_ops *ops)
{
	int err = 0, was;

	ops->retlen = ops->oobretlen = 0;
	mutex_lock(&lock);
	while (ops->retlen < ops->len) {
		loff_t at = to + ops->retlen;
		int peb = at >> 18, page = (at >> 12) & 63, col = at & (PG - 1);
		size_t n = min_t(size_t, PG - col, ops->len - ops->retlen);
		const u8 *data = ops->datbuf + ops->retlen;
		int class = page ? C_DATA : col ? C_VID : C_EC, vol, lnum;

		if (dead || (col | n) & (HALF - 1)) {
			err = dead ? -EIO : -EINVAL;
			break;
		}
		owner(peb, class == C_VID ? data : NULL, &vol, &lnum);
		note(class, peb, page, n, vol, lnum);
		was = hit(class, vol);
		if (was == M_PARK) {
			park();
			if (dead) {
				err = -EIO;
				break;
			}
		}
		if (was == M_CUT || was == M_RESET || was == M_FAIL) {
			if (ftorn != T_NONE)
				program(peb, page, col, data, n, ftorn == T_PART ? 2 : 1);
			if (ftorn == T_PART || ftorn == T_PARITY)
				spoil(peb, page, col, n);
			if (was == M_RESET)
				emergency_restart();
			dead |= was == M_CUT;
			err = -EIO;
			break;
		}
		program(peb, page, col, data, n, 1);
		ops->retlen += n;
	}
	mutex_unlock(&lock);
	return err;
}

static int er(struct mtd_info *m, struct erase_info *e)
{
	u64 at;
	int err = 0, was;

	mutex_lock(&lock);
	for (at = e->addr; at < e->addr + e->len; at += PEB) {
		int peb = at >> 18, page, vol, lnum;

		if (dead) {
			err = -EIO;
			e->fail_addr = at;
			break;
		}
		owner(peb, NULL, &vol, &lnum);
		note(C_ERASE, peb, 0, PEB, vol, lnum);
		was = hit(C_ERASE, vol);
		if (was == M_PARK)
			park();
		if (was == M_CUT || was == M_RESET || was == M_FAIL) {
			if (ftorn == T_PART) {
				wipe(peb, 0, PAGES / 2);
				for (page = 0; page < PAGES; page++)
					spoil(peb, page, 0, PG);
			} else if (ftorn == T_FULL) {
				wipe(peb, 0, PAGES);
			}
			if (was == M_RESET)
				emergency_restart();
			dead |= was == M_CUT;
			err = -EIO;
			e->fail_addr = at;
			break;
		}
		wipe(peb, 0, PAGES);
	}
	mutex_unlock(&lock);
	return err;
}

static int isbad(struct mtd_info *m, loff_t o)
{
	return ps->bad[o >> 18];
}

static int markbad(struct mtd_info *m, loff_t o)
{
	int err = -EIO;

	mutex_lock(&lock);
	if (!dead) {
		ps->bad[o >> 18] = 1;
		err = 0;
	}
	mutex_unlock(&lock);
	return err;
}

struct format {
	char name[16];
	int id, lebs, type, upd, align, extra, missing, vidoff;
};

static void put_half(int peb, int page, int col, const u8 *data, size_t n)
{
	static u8 b[HALF];

	memset(b, 0xff, sizeof(b));
	memcpy(b, data, n);
	program(peb, page, col, b, sizeof(b), 1);
}

static void put_ec(int peb, int vidoff)
{
	u8 p[64] = {};

	memcpy(p, "UBI#\x01", 5);
	put_unaligned_be64(4, p + 8);
	put_unaligned_be32(vidoff, p + 16);
	put_unaligned_be32(vidoff == HALF ? PG : 2 * PG, p + 20);
	put_unaligned_be32(0x12345678, p + 24);
	put_unaligned_be32(crc32_le(~0, p, 60), p + 60);
	put_half(peb, 0, 0, p, sizeof(p));
}

static void put_vid(int peb, int vidoff, u32 vol, u32 leb)
{
	static u64 sqnum = 100;
	u8 p[64] = {};

	memcpy(p, "UBI!\x01\x01\x00", 7);
	p[7] = vol == LAYOUT ? 5 : 0;
	put_unaligned_be32(vol, p + 8);
	put_unaligned_be32(leb, p + 12);
	put_unaligned_be64(sqnum++, p + 40);
	put_unaligned_be32(crc32_le(~0, p, 60), p + 60);
	put_half(peb, vidoff / PG, vidoff % PG, p, sizeof(p));
}

static void put_row(u8 *t, int id, const char *name, int lebs, int type,
		    int upd, int align)
{
	u8 *r = t + id * 172;

	put_unaligned_be32(lebs, r);
	put_unaligned_be32(align, r + 4);
	r[12] = type;
	r[13] = upd;
	put_unaligned_be16(strlen(name), r + 14);
	strscpy(r + 16, name, 128);
}

static void pattern(u8 *p, u32 vol, u32 leb, u32 page)
{
	u32 i;

	for (i = 0; i < PG; i += 4)
		put_unaligned_le32(((vol << 24) ^ (leb << 14) ^ (page << 8) ^
				    (i >> 2)) * 2654435761u, p + i);
}

static int make(struct format *f)
{
	int data = f->vidoff == HALF ? 1 : 2, peb, i, l, k = 0, page;
	u8 *t = kzalloc(6 * PG, GFP_KERNEL), *p = kmalloc(PG, GFP_KERNEL);

	if (!t || !p) {
		kfree(t);
		kfree(p);
		return -ENOMEM;
	}
	mutex_lock(&lock);
	for (peb = 0; peb < ALL_PEBS; peb++) {
		wipe(peb, 0, PAGES);
		ps->bad[peb] = 0;
	}
	for (i = 0; i < ARRAY_SIZE(vols); i++) {
		bool cache = i == CACHE;
		int id = cache ? f->id : i == f->id ? CACHE : i;

		if (i == f->missing)
			continue;
		put_row(t, id, cache ? f->name : vols[i].name,
			cache ? f->lebs : vols[i].lebs, cache ? f->type : 1,
			cache ? f->upd : 0, cache ? f->align : 1);
	}
	if (f->extra)
		put_row(t, ARRAY_SIZE(vols), "extra", 1, 1, 0, 1);
	for (i = 0; i < 128; i++)
		put_unaligned_be32(crc32_le(~0, t + i * 172, 168), t + i * 172 + 168);
	for (peb = HEAD; peb < HEAD + PEBS; peb++)
		put_ec(peb, f->vidoff);
	for (l = 0; l < 2; l++, k++) {
		peb = HEAD + (k * 7 + 3) % PEBS;
		put_vid(peb, f->vidoff, LAYOUT, l);
		for (page = 0; page < 6; page++)
			program(peb, data + page, 0, t + page * PG, PG, 1);
	}
	for (i = 0; i < ARRAY_SIZE(vols); i++) {
		bool cache = i == CACHE;
		int id = cache ? f->id : i == f->id ? CACHE : i;
		int lebs = cache ? f->lebs : vols[i].lebs;

		if (i == f->missing || (cache && f->type != 1))
			continue;
		for (l = 0; l < lebs; l++) {
			if (cache && (l < 2 || l == 5 || l == 19))
				continue;
			peb = HEAD + (k++ * 7 + 3) % PEBS;
			put_vid(peb, f->vidoff, id, l);
			for (page = data; page < PAGES; page++) {
				if (!cache && page != data && page != PAGES - 1)
					continue;
				pattern(p, id, l, page);
				program(peb, page, 0, p, PG, 1);
			}
		}
	}
	overwrites = 0;
	mutex_unlock(&lock);
	kfree(t);
	kfree(p);
	return 0;
}

static int attach_mtd(const char *name, int pebs, int ro)
{
	int i;

	for (i = 0; i < 7; i++) {
		snprintf(names[i], sizeof(names[i]), "part%d", i);
		parts[i] = (struct mtd_partition){ .name = names[i],
			.offset = i * PEB, .size = PEB, .mask_flags = MTD_WRITEABLE };
	}
	strscpy(names[7], name, sizeof(names[7]));
	parts[7] = (struct mtd_partition){ .name = names[7],
		.offset = (u64)HEAD * PEB, .size = (u64)pebs * PEB,
		.mask_flags = ro ? MTD_WRITEABLE : 0 };
	return mtd_device_register(&master, parts, 8);
}

static int lookup(const char * const *list, int n, const char *word)
{
	int i;

	for (i = 0; i < n; i++)
		if (!strcmp(list[i], word))
			return i;
	return -1;
}

static int command(char *b)
{
	struct format f;
	char w[3][16];
	int a, c, d, i, v = -1;

	if (sscanf(b, "format %15s %d %d %d %d %d %d %d %d", f.name, &f.id,
		   &f.lebs, &f.type, &f.upd, &f.align, &f.extra, &f.missing,
		   &f.vidoff) == 9)
		return make(&f);
	if (sscanf(b, "reg %15s %d %d", w[0], &a, &c) == 3) {
		if (a < 1 || a > PEBS)
			return -EINVAL;
		i = mtd_device_unregister(&master);
		return i ? i : attach_mtd(w[0], a, c);
	}
	if (sscanf(b, "arm %15s %15s %d %15s %d %d", w[0], w[1], &a, w[2], &c, &v) >= 5) {
		int m = lookup(modes, ARRAY_SIZE(modes), w[0]);
		int k = lookup(classes, WORDS, w[1]);
		int t = lookup(torns, ARRAY_SIZE(torns), w[2]);

		if (m < 0 || k < 0 || t < 0)
			return -EINVAL;
		mutex_lock(&lock);
		memset(seen, 0, sizeof(seen));
		any = 0;
		fvol = v;
		release = false;
		fired = 0;
		fclass = k;
		fnth = a;
		ftorn = t;
		fcount = c;
		mode = m;
		mutex_unlock(&lock);
		return 0;
	}
	if (sscanf(b, "mark %d %d %d", &a, &c, &d) == 3) {
		if (a < 0 || a >= ALL_PEBS || c < 0 || c >= PAGES)
			return -EINVAL;
		for (i = 0; i < 2; i++)
			*half(a, c, i) = (*half(a, c, i) & WRITTEN) | (d & 0x7f);
		return 0;
	}
	if (!strncmp(b, "die", 3)) {
		mutex_lock(&lock);
		dead = true;
		mutex_unlock(&lock);
		return 0;
	}
	if (!strncmp(b, "reset", 5)) {
		mutex_lock(&lock);
		emergency_restart();
	}
	if (!strncmp(b, "revive", 6)) {
		mutex_lock(&lock);
		mode = M_NONE;
		dead = false;
		mutex_unlock(&lock);
		return 0;
	}
	if (!strncmp(b, "release", 7)) {
		release = true;
		wake_up_all(&parkq);
		return 0;
	}
	if (!strncmp(b, "logreset", 8)) {
		mutex_lock(&lock);
		nlog = 0;
		memset(total, 0, sizeof(total));
		mutex_unlock(&lock);
		return 0;
	}
	return -EINVAL;
}

static int show(struct seq_file *s, void *v)
{
	int i;

	seq_printf(s, "dead %d\nparked %d\nfired %d\noverwrites %d\nlog %d\n",
		   dead, parked, fired, overwrites, nlog);
	for (i = 0; i < CLASSES; i++)
		seq_printf(s, "%s %d\n", classes[i], total[i]);
	return 0;
}

static int show_log(struct seq_file *s, void *v)
{
	int i;

	for (i = 0; i < min(nlog, LOGS); i++)
		seq_printf(s, "%s %d %d %u %d %d\n", classes[logbuf[i].class],
			   logbuf[i].peb - HEAD, logbuf[i].page, logbuf[i].len,
			   logbuf[i].vol, logbuf[i].lnum);
	return 0;
}

static int show_state(struct seq_file *s, void *v)
{
	return seq_write(s, ps->state, strnlen(ps->state, STATE));
}

static int open_ctl(struct inode *i, struct file *f)
{
	return single_open(f, show, NULL);
}

static int open_log(struct inode *i, struct file *f)
{
	return single_open_size(f, show_log, NULL, 128 * 1024);
}

static int open_state(struct inode *i, struct file *f)
{
	return single_open(f, show_state, NULL);
}

static ssize_t write_ctl(struct file *f, const char __user *u, size_t n, loff_t *o)
{
	char b[128] = {};
	int err;

	if (n >= sizeof(b) || copy_from_user(b, u, n))
		return -EFAULT;
	err = command(b);
	return err ? err : n;
}

static ssize_t write_state(struct file *f, const char __user *u, size_t n, loff_t *o)
{
	if (n >= STATE)
		return -EINVAL;
	memset(ps->state, 0, STATE);
	return copy_from_user(ps->state, u, n) ? -EFAULT : n;
}

static const struct proc_ops ctl_ops = {
	.proc_open = open_ctl, .proc_read = seq_read, .proc_lseek = seq_lseek,
	.proc_release = single_release, .proc_write = write_ctl,
};
static const struct proc_ops log_ops = {
	.proc_open = open_log, .proc_read = seq_read, .proc_lseek = seq_lseek,
	.proc_release = single_release,
};
static const struct proc_ops state_ops = {
	.proc_open = open_state, .proc_read = seq_read, .proc_lseek = seq_lseek,
	.proc_release = single_release, .proc_write = write_state,
};

static int __init set_phys(char *s)
{
	return kstrtou64(s, 0, &phys) == 0;
}
__setup("synthnand.phys=", set_phys);

static int __init synthnand_init(void)
{
	if (!phys || !of_machine_is_compatible("linux,dummy-virt"))
		return -ENODEV;
	flash = memremap(phys, FLASH + sizeof(*ps), MEMREMAP_WB);
	if (!flash)
		return -ENOMEM;
	ps = (struct persist *)(flash + FLASH);
	if (ps->magic != MAGIC) {
		memset(ps, 0, sizeof(*ps));
		ps->magic = MAGIC;
	}
	master.name = "synthnand";
	master.type = MTD_NANDFLASH;
	master.flags = MTD_CAP_NANDFLASH;
	master.size = FLASH;
	master.erasesize = PEB;
	master.writesize = master.writebufsize = PG;
	master.oobsize = 256;
	master.subpage_sft = 1;
	master.ecc_strength = 24;
	master.ecc_step_size = 1024;
	master.bitflip_threshold = 18;
	master._read_oob = rd;
	master._write_oob = wr;
	master._erase = er;
	master._block_isbad = isbad;
	master._block_markbad = markbad;
	master.owner = THIS_MODULE;
	master.dev.parent = &platform_device_register_simple("synthnand", -1, NULL, 0)->dev;
	proc_create("synthnand", 0600, NULL, &ctl_ops);
	proc_create("synthnand_log", 0400, NULL, &log_ops);
	proc_create("synthnand_state", 0600, NULL, &state_ops);
	return attach_mtd("ubi0", PEBS, 0);
}
device_initcall(synthnand_init);
