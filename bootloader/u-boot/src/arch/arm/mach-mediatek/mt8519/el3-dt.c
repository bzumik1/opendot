// SPDX-License-Identifier: GPL-2.0-or-later

#include <asm/psci.h>
#include <asm/system.h>
#include <linux/libfdt.h>

static int mt8519_disable_node(void *fdt, const char *path)
{
	int node = fdt_path_offset(fdt, path);

	if (node == -FDT_ERR_NOTFOUND)
		return 0;
	if (node < 0)
		return node;

	return fdt_setprop_string(fdt, node, "status", "disabled");
}

int psci_update_dt(void *fdt)
{
	int err;

	if (current_el() != 3)
		return 0;

	err = mt8519_disable_node(fdt, "/psci");
	if (!err)
		err = mt8519_disable_node(fdt, "/firmware/optee");
	if (!err)
		err = fdt_add_mem_rsv(fdt, (unsigned long)__secure_start,
				      __secure_end - __secure_start);

	return err;
}
