// SPDX-License-Identifier: GPL-2.0-or-later

#include <fdtdec.h>
#include <init.h>
#include <stdio.h>
#include <asm/armv8/mmu.h>
#include <asm/global_data.h>
#include <linux/libfdt.h>
#include <linux/sizes.h>

DECLARE_GLOBAL_DATA_PTR;

#define MT8519_DEVICE_ATTRS (PTE_BLOCK_MEMTYPE(MT_DEVICE_NGNRNE) | \
			     PTE_BLOCK_NON_SHARE | PTE_BLOCK_PXN | \
			     PTE_BLOCK_UXN)
#define MT8519_DRAM_ATTRS (PTE_BLOCK_MEMTYPE(MT_NORMAL) | \
			   PTE_BLOCK_INNER_SHARE)
#define MT8519_RELOC_WINDOW SZ_64M

static struct mm_region mt8519_mem_map[] = {
	{
		.virt = 0x0c000000UL,
		.phys = 0x0c000000UL,
		.size = 0x06000000UL,
		.attrs = MT8519_DEVICE_ATTRS,
	}, {
		.virt = 0x40000000UL,
		.phys = 0x40000000UL,
		.size = 0x02fc0000UL,
		.attrs = MT8519_DRAM_ATTRS,
	}, {
		.virt = 0x43340000UL,
		.phys = 0x43340000UL,
		.size = 0x04cc0000UL,
		.attrs = MT8519_DRAM_ATTRS,
	}, {
		.virt = 0x48100000UL,
		.phys = 0x48100000UL,
		.size = 0x07f00000UL,
		.attrs = MT8519_DRAM_ATTRS,
	}, {
		.virt = 0x50f00000UL,
		.phys = 0x50f00000UL,
		.size = 0x0f100000UL,
		.attrs = MT8519_DRAM_ATTRS,
	}, {
	}
};

struct mm_region *mem_map = mt8519_mem_map;

int dram_init(void)
{
	return fdtdec_setup_mem_size_base();
}

int dram_init_banksize(void)
{
	return fdtdec_setup_memory_banksize();
}

static bool mt8519_lower_top(const void *blob, int parent, phys_addr_t *top)
{
	bool moved = false;
	fdt_size_t size;
	fdt_addr_t base;
	int node;

	fdt_for_each_subnode(node, blob, parent) {
		base = fdtdec_get_addr_size_auto_parent(blob, parent, node,
							"reg", 0, &size, false);
		if (base == FDT_ADDR_T_NONE || !size)
			continue;
		if (base < *top && base + size > *top - MT8519_RELOC_WINDOW) {
			*top = base;
			moved = true;
		}
	}

	return moved;
}

phys_addr_t board_get_usable_ram_top(phys_size_t total_size)
{
	const void *blob = gd->fdt_blob;
	phys_addr_t top = gd->ram_top;
	int parent;

	parent = fdt_path_offset(blob, "/reserved-memory");
	if (parent < 0)
		return top;

	while (top > gd->ram_base + MT8519_RELOC_WINDOW &&
	       mt8519_lower_top(blob, parent, &top))
		;

	return top;
}

int print_cpuinfo(void)
{
	printf("CPU:   MediaTek MT8519\n");

	return 0;
}
