// SPDX-License-Identifier: GPL-2.0-or-later

#include <command.h>
#include <cpu_func.h>
#include <env.h>
#include <g_dnl.h>
#include <image.h>
#include <mapmem.h>
#include <stdio.h>
#include <time.h>
#include <version.h>
#include <vsprintf.h>
#include <asm/global_data.h>
#include <asm/io.h>
#include <asm/system.h>
#include <linux/kernel.h>
#include <linux/string.h>
#include <linux/types.h>
#include <u-boot/crc.h>

#include "opendot_diag.h"
#include "telemetry.h"

DECLARE_GLOBAL_DATA_PTR;

#define OD_TEL_MAGIC "opendot-telemetry 1\n"
#define OD_TEL_CRC_KEY "crc32"
#define OD_TEL_CRC_LINE 16
#if IS_ENABLED(CONFIG_MT8519_RAM_LOADER) && \
	!IS_ENABLED(CONFIG_USB_FUNCTION_FASTBOOT)
#define OD_TEL_VARIANT "web-loader"
#define OD_TEL_SERIAL "OPENDOT-INSTALLER"
#elif IS_ENABLED(OD_DIAG) && IS_ENABLED(CONFIG_MT8519_EL3_LINUX)
#define OD_TEL_VARIANT "phase3-ram-linux"
#define OD_TEL_SERIAL "opendot-phase3"
#elif IS_ENABLED(OD_DIAG)
#define OD_TEL_VARIANT "phase2-ro-ubi"
#define OD_TEL_SERIAL "opendot-phase2"
#elif IS_ENABLED(CONFIG_USB_FUNCTION_FASTBOOT)
#define OD_TEL_VARIANT "phase1-usb"
#define OD_TEL_SERIAL "opendot-phase1"
#elif IS_ENABLED(CONFIG_MTD_UBI)
#define OD_TEL_VARIANT "main"
#else
#define OD_TEL_VARIANT "ram-bringup"
#endif
#define OD_TEL_BUILD OD_TEL_VARIANT " " PLAIN_VERSION
#define OD_TEL_PRODUCT "cannoli"
#define OD_TEL_TRAIL_MAX 31
#define OD_TEL_VALUE_MAX 40
#define OD_TEL_ENV_MAX 48

#define OD_WDT_STA 0x1000700cUL
#define OD_NONRST_REG 0x10007020UL
#define OD_NONRST_REG2 0x10007024UL
#define OD_TOPCKGEN 0x10000000UL
#define OD_INFRACFG_AO 0x10001000UL
#define OD_SPM 0x10006000UL

struct od_telemetry {
	ulong boot;
	const char *stage;
	char trail[OD_TEL_TRAIL_MAX + 1];
	char prev_trail[OD_TEL_VALUE_MAX];
	char prev_stage[OD_TEL_VALUE_MAX];
	char prev_wdt_sta[OD_TEL_VALUE_MAX];
	char prev_nonrst_reg[OD_TEL_VALUE_MAX];
	char prev_nonrst_reg2[OD_TEL_VALUE_MAX];
	unsigned int el;
	ulong cntfrq;
	ulong dram;
	ulong relocaddr;
	u32 wdt_sta;
	u32 nonrst_reg;
	u32 nonrst_reg2;
	bool usb_read;
	u32 usb_spm[3];
	u32 usb_infra[3];
	u32 usb_top[3];
};

static struct od_telemetry od_tel;

static u32 od_read(ulong addr)
{
	return readl((void __iomem *)addr);
}

static const char *od_tel_value(const char *rec, const char *key)
{
	size_t n = strlen(key);
	const char *p = rec;

	while ((p = strchr(p, '\n'))) {
		p++;
		if (!strncmp(p, key, n) && p[n] == ' ')
			return p + n + 1;
	}

	return NULL;
}

static void od_tel_copy(char *dst, size_t size, const char *rec,
			const char *key)
{
	const char *v = rec ? od_tel_value(rec, key) : NULL;
	size_t n = 0;

	while (v && n + 1 < size && v[n] && v[n] != '\n') {
		dst[n] = v[n];
		n++;
	}
	if (!n)
		dst[n++] = '-';
	dst[n] = '\0';
}

static bool od_tel_valid(const char *rec)
{
	const char *crc = od_tel_value(rec, OD_TEL_CRC_KEY);
	size_t len;

	if (strncmp(rec, OD_TEL_MAGIC, strlen(OD_TEL_MAGIC)) || !crc)
		return false;

	len = crc - rec - strlen(OD_TEL_CRC_KEY " ");

	return simple_strtoul(crc, NULL, 16) == crc32(0, (const u8 *)rec, len);
}

static size_t od_tel_triple(char *buf, size_t size, const char *key,
			    const u32 *v)
{
	return scnprintf(buf, size, "%s 0x%08x 0x%08x 0x%08x\n", key, v[0],
			 v[1], v[2]);
}

static void od_tel_write(void)
{
	static char buf[OD_TELEMETRY_SIZE];
	const size_t body = sizeof(buf) - OD_TEL_CRC_LINE;
	const struct od_telemetry *t = &od_tel;
	size_t len = 0;

	memset(buf, 0, sizeof(buf));
	len += scnprintf(buf + len, body - len, OD_TEL_MAGIC);
	len += scnprintf(buf + len, body - len, "boot %lu\n", t->boot);
	len += scnprintf(buf + len, body - len, "stage %s\n", t->stage);
	len += scnprintf(buf + len, body - len, "trail %s\n", t->trail);
	len += scnprintf(buf + len, body - len, "build %s\n", OD_TEL_BUILD);
	len += scnprintf(buf + len, body - len, "el %u\n", t->el);
	len += scnprintf(buf + len, body - len, "cntfrq %lu\n", t->cntfrq);
	len += scnprintf(buf + len, body - len, "dram 0x%lx\n", t->dram);
	len += scnprintf(buf + len, body - len, "relocaddr 0x%lx\n",
			 t->relocaddr);
	len += scnprintf(buf + len, body - len, "wdt_sta 0x%08x\n", t->wdt_sta);
	len += scnprintf(buf + len, body - len, "nonrst_reg 0x%08x\n",
			 t->nonrst_reg);
	len += scnprintf(buf + len, body - len, "nonrst_reg2 0x%08x\n",
			 t->nonrst_reg2);
	if (t->usb_read) {
		len += od_tel_triple(buf + len, body - len, "usb_spm",
				     t->usb_spm);
		len += od_tel_triple(buf + len, body - len, "usb_infra",
				     t->usb_infra);
		len += od_tel_triple(buf + len, body - len, "usb_top",
				     t->usb_top);
	}
	len += scnprintf(buf + len, body - len, "prev_trail %s\n",
			 t->prev_trail);
	len += scnprintf(buf + len, body - len, "prev_stage %s\n",
			 t->prev_stage);
	len += scnprintf(buf + len, body - len, "prev_wdt_sta %s\n",
			 t->prev_wdt_sta);
	len += scnprintf(buf + len, body - len, "prev_nonrst_reg %s\n",
			 t->prev_nonrst_reg);
	len += scnprintf(buf + len, body - len, "prev_nonrst_reg2 %s\n",
			 t->prev_nonrst_reg2);
	scnprintf(buf + len, sizeof(buf) - len, OD_TEL_CRC_KEY " %08x\n",
		  crc32(0, (const u8 *)buf, len));

	memcpy(map_sysmem(OD_TELEMETRY_ADDR, OD_TELEMETRY_SIZE), buf,
	       sizeof(buf));
	flush_dcache_range(OD_TELEMETRY_ADDR,
			   OD_TELEMETRY_ADDR + OD_TELEMETRY_SIZE);
}

void od_telemetry_stage(const char *stage, char mark)
{
	if (!od_tel.boot)
		return;

	od_tel.stage = stage;
	od_trail_push(od_tel.trail, OD_TEL_TRAIL_MAX, mark);
	od_tel_write();
}

void od_telemetry_init(void)
{
	char old[OD_TELEMETRY_SIZE + 1];
	const char *boot;
	bool valid;

	memcpy(old, map_sysmem(OD_TELEMETRY_ADDR, OD_TELEMETRY_SIZE),
	       OD_TELEMETRY_SIZE);
	old[OD_TELEMETRY_SIZE] = '\0';
	valid = od_tel_valid(old);
	boot = valid ? od_tel_value(old, "boot") : NULL;

	od_tel.boot = (boot ? simple_strtoul(boot, NULL, 10) : 0) + 1;
	od_tel_copy(od_tel.prev_trail, OD_TEL_VALUE_MAX, valid ? old : NULL,
		    "trail");
	od_tel_copy(od_tel.prev_stage, OD_TEL_VALUE_MAX, valid ? old : NULL,
		    "stage");
	od_tel_copy(od_tel.prev_wdt_sta, OD_TEL_VALUE_MAX, valid ? old : NULL,
		    "wdt_sta");
	od_tel_copy(od_tel.prev_nonrst_reg, OD_TEL_VALUE_MAX,
		    valid ? old : NULL, "nonrst_reg");
	od_tel_copy(od_tel.prev_nonrst_reg2, OD_TEL_VALUE_MAX,
		    valid ? old : NULL, "nonrst_reg2");

	od_tel.el = current_el();
	od_tel.cntfrq = get_tbclk();
	od_tel.dram = gd->ram_size;
	od_tel.relocaddr = gd->relocaddr;
	od_tel.wdt_sta = od_read(OD_WDT_STA);
	od_tel.nonrst_reg = od_read(OD_NONRST_REG);
	od_tel.nonrst_reg2 = od_read(OD_NONRST_REG2);

	od_telemetry_stage("init", 'i');
	printf("OpenDot: telemetry 0x%lx boot %lu prev %s\n", OD_TELEMETRY_ADDR,
	       od_tel.boot, od_tel.prev_trail);
}

unsigned int od_telemetry_el(void)
{
	return od_tel.el;
}

ulong od_telemetry_cntfrq(void)
{
	return od_tel.cntfrq;
}

#if IS_ENABLED(CONFIG_MT8519_RAM_LOADER)
static void od_tel_env(const char *name, const char *value)
{
	char var[OD_TEL_ENV_MAX];

	if (!IS_ENABLED(CONFIG_USB_FUNCTION_FASTBOOT))
		return;

	snprintf(var, sizeof(var), "fastboot.%s", name);
	env_set(var, value);
}

static void od_tel_env_hex(const char *name, ulong value)
{
	char buf[OD_TEL_VALUE_MAX];

	snprintf(buf, sizeof(buf), "0x%08lx", value);
	od_tel_env(name, buf);
}

static void od_tel_env_triple(const char *name, const u32 *v)
{
	char buf[OD_TEL_ENV_MAX];

	snprintf(buf, sizeof(buf), "0x%08x 0x%08x 0x%08x", v[0], v[1], v[2]);
	od_tel_env(name, buf);
}

static void od_tel_usb_stage(const char *stage, char mark)
{
	od_tel.usb_spm[0] = od_read(OD_SPM + 0xeec);
	od_tel.usb_spm[1] = od_read(OD_SPM + 0xef0);
	od_tel.usb_spm[2] = od_read(OD_SPM + 0xe3c);
	od_tel.usb_infra[0] = od_read(OD_INFRACFG_AO + 0x090);
	od_tel.usb_infra[1] = od_read(OD_INFRACFG_AO + 0x0d8);
	od_tel.usb_infra[2] = od_read(OD_INFRACFG_AO + 0x428);
	od_tel.usb_top[0] = od_read(OD_TOPCKGEN + 0x090);
	od_tel.usb_top[1] = od_read(OD_TOPCKGEN + 0x104);
	od_tel.usb_top[2] = od_read(OD_TOPCKGEN + 0x360);
	od_tel.usb_read = true;

	od_tel_env_triple("opendot-usb-spm", od_tel.usb_spm);
	od_tel_env_triple("opendot-usb-infra", od_tel.usb_infra);
	od_tel_env_triple("opendot-usb-top", od_tel.usb_top);
	od_telemetry_stage(stage, mark);
}

void od_telemetry_late(void)
{
	char buf[OD_TEL_VALUE_MAX];
	const char *delay = env_get("bootdelay");

	snprintf(buf, sizeof(buf), "%u", od_tel.el);
	od_tel_env("opendot-el", buf);
	snprintf(buf, sizeof(buf), "%lu", od_tel.cntfrq);
	od_tel_env("opendot-cntfrq", buf);
	snprintf(buf, sizeof(buf), "%lu", od_tel.boot);
	od_tel_env("opendot-boot", buf);
	od_tel_env_hex("opendot-dram", od_tel.dram);
	od_tel_env_hex("opendot-relocaddr", od_tel.relocaddr);
	od_tel_env_hex("opendot-wdt-sta", od_tel.wdt_sta);
	od_tel_env_hex("opendot-nonrst-reg", od_tel.nonrst_reg);
	od_tel_env_hex("opendot-nonrst-reg2", od_tel.nonrst_reg2);
	od_tel_env_hex("opendot-telemetry", OD_TELEMETRY_ADDR);
	od_tel_env("opendot-prev-trail", od_tel.prev_trail);
	od_tel_env("opendot-prev-stage", od_tel.prev_stage);
	od_tel_env("opendot-bootdelay", delay ? delay : "-");
	od_tel_env("opendot-build", OD_TEL_BUILD);
	od_tel_env("product", OD_TEL_PRODUCT);
	env_set("serial#", OD_TEL_SERIAL);

	od_tel_usb_stage("late", 'l');
}

int g_dnl_bind_fixup(struct usb_device_descriptor *dev, const char *name)
{
	od_tel_usb_stage("gadget", 'g');

	return 0;
}

static int do_opendot_telem(struct cmd_tbl *cmdtp, int flag, int argc,
			    char *const argv[])
{
	if (argc != 2)
		return CMD_RET_USAGE;

	if (!strcmp(argv[1], "bootcmd"))
		od_telemetry_stage("bootcmd", 'c');
	else if (!strcmp(argv[1], "post-usb"))
		od_tel_usb_stage("post-usb", 'f');
	else
		return CMD_RET_USAGE;

	return CMD_RET_SUCCESS;
}

U_BOOT_CMD(opendot_telem, 2, 0, do_opendot_telem,
	   "record an OpenDot telemetry stage",
	   "bootcmd - bootcmd has started\n"
	   "opendot_telem post-usb - fastboot usb has returned; re-read the USB registers");
#endif

void board_prep_linux(struct bootm_headers *images)
{
	od_telemetry_stage("linux", 'b');
}
