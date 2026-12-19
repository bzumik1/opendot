// SPDX-License-Identifier: GPL-2.0-or-later

#include <bootm.h>
#include <command.h>
#include <env.h>
#include <errno.h>
#include <image.h>
#include <mapmem.h>
#include <stdio.h>
#include <vsprintf.h>
#include <linux/libfdt.h>
#include <linux/string.h>

#include "fit_boot.h"
#include "opendot_fit.h"
#include "telemetry.h"

#define OD_TEST_MARKER_LEN 21

void od_telemetry_stage(const char *stage, char mark)
{
	printf("STAGE=%s %c\n", stage, mark);
}

static void od_test_tamper(void *blob)
{
	const char *what = env_get("od_test_tamper");

	if (!what)
		return;
	if (!strcmp(what, "conf"))
		images.fit_uname_cfg = "conf-other";
	else if (!strcmp(what, "kernel"))
		images.fit_noffset_os++;
	else if (!strcmp(what, "fdt"))
		images.fit_noffset_fdt++;
	else if (!strcmp(what, "entry"))
		images.ep += 4;
	else if (!strcmp(what, "end"))
		images.os.end++;
	else if (!strcmp(what, "ramdisk"))
		images.initrd_end++;
	else if (!strcmp(what, "verify"))
		images.verify = 0;
}

int ft_board_setup(void *blob, struct bd_info *bd)
{
	const char *conf;
	const char *kernel;
	int err;

	od_test_tamper(blob);
	err = od_fit_confirm(blob);
	if (err)
		return err;

	conf = fdt_getprop(blob, fdt_path_offset(blob, "/chosen"),
			   "u-boot,bootconf", NULL);
	kernel = map_sysmem(images.ep + OD_IMAGE_HEADER_SIZE,
			    OD_TEST_MARKER_LEN);
	printf("LOADED conf=%s kernel=%.*s model=%s initrd=%lx-%lx\n",
	       conf ? conf : "none", OD_TEST_MARKER_LEN, kernel,
	       (const char *)fdt_getprop(blob, 0, "model", NULL),
	       images.initrd_start, images.initrd_end);

	return 0;
}

static int do_od_fit_select(struct cmd_tbl *cmdtp, int flag, int argc,
			    char *const argv[])
{
	long long used;
	int err;

	if (argc != 3)
		return CMD_RET_USAGE;

	od_fit_forget();
	used = simple_strtoull(argv[2], NULL, 16);
	err = od_boot_volume_size(used, used);
	if (err > 0)
		err = od_fit_select(hextoul(argv[1], NULL), err);
	printf("\nSELECT=%d\n", err);

	return err ? CMD_RET_FAILURE : CMD_RET_SUCCESS;
}

U_BOOT_CMD(od_fit_select, 3, 0, do_od_fit_select, "", "");
