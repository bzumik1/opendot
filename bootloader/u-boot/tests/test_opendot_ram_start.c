// SPDX-License-Identifier: GPL-2.0-or-later

#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "opendot_diag.h"
#include "opendot_ram_image.h"

typedef unsigned long ulong;

#define ADDR 0x47000000UL
#define SIZE 0x10000UL
#define PAGE 2048
#define FIT_SIZE 400
#define STRINGS 300
#define OD_RAM_IMAGE_ADDR ADDR
#define OD_RAM_IMAGE_SIZE SIZE

static unsigned long checks;
static unsigned long failures;
static uint8_t ram[SIZE];
static char ran[64];
static unsigned int maps;
static unsigned int mapped;
static unsigned int runs;
static int result;

#define CHECK(cond, ...)                                             \
	do {                                                         \
		checks++;                                            \
		if (!(cond)) {                                       \
			failures++;                                  \
			fprintf(stderr, "%s:%d: ", __FILE__, __LINE__); \
			fprintf(stderr, __VA_ARGS__);                \
			fputc('\n', stderr);                         \
		}                                                    \
	} while (0)

static void *map_sysmem(ulong addr, ulong len)
{
	CHECK(addr == ADDR && len == SIZE, "map 0x%lx 0x%lx", addr, len);
	maps++;
	mapped++;

	return ram;
}

static void unmap_sysmem(const void *at)
{
	CHECK(at == ram && mapped == 1, "unmap");
	mapped--;
}

static int run_command(const char *command, int flag)
{
	CHECK(!mapped && !flag, "run with %u maps, flag %d", mapped, flag);
	snprintf(ran, sizeof(ran), "%s", command);
	runs++;

	return result;
}

bool od_ram_bootable(void *ctx, const uint8_t *image, size_t size);
int od_ram_start(size_t size);

#include "ram_start.inc"

static void be32(uint8_t *out, uint32_t v)
{
	int i;

	for (i = 0; i < 4; i++)
		out[i] = (uint8_t)(v >> (24 - 8 * i));
}

static size_t load(uint32_t page)
{
	uint8_t *fit = ram + page;

	memset(ram, 0, sizeof(ram));
	if (page) {
		memcpy(ram, OD_BOOTIMG_MAGIC, OD_BOOTIMG_MAGIC_LEN);
		ram[OD_BOOTIMG_KERNEL_SIZE_OFF] = FIT_SIZE & 0xff;
		ram[OD_BOOTIMG_KERNEL_SIZE_OFF + 1] = FIT_SIZE >> 8;
		ram[OD_BOOTIMG_PAGE_SIZE_OFF + 1] = (uint8_t)(page >> 8);
	}
	be32(fit, OD_FDT_MAGIC);
	be32(fit + 4, FIT_SIZE);
	be32(fit + 12, STRINGS);
	be32(fit + 20, OD_FDT_VERSION);
	be32(fit + 32, FIT_SIZE - STRINGS);

	return page + FIT_SIZE;
}

static int start(size_t size)
{
	maps = 0;
	runs = 0;
	ran[0] = '\0';

	return od_ram_start(size);
}

static void starts(size_t size, const char *command)
{
	int ret;

	CHECK(od_ram_bootable(NULL, ram, size), "%s: not bootable", command);
	result = 0;
	ret = start(size);
	CHECK(ret == 0 && runs == 1 && !strcmp(ran, command),
	      "%s: %d, %u runs, '%s'", command, ret, runs, ran);
	result = 1;
	ret = start(size);
	CHECK(ret == -EIO && runs == 1, "%s failed: %d, %u runs", command, ret,
	      runs);
	result = 0;
}

static void refuses(size_t size, int want, const char *name)
{
	int ret = start(size);

	CHECK(ret == want && !runs && !mapped, "%s: %d, %u runs", name, ret,
	      runs);
}

int main(void)
{
	size_t size;

	size = load(0);
	starts(size, "bootm 47000000");
	starts(SIZE, "bootm 47000000");
	refuses(size - 1, -ENOEXEC, "a cut FIT");
	refuses(0, -ENOEXEC, "nothing");
	refuses(SIZE + 1, -EINVAL, "one byte too many");
	CHECK(!maps, "one byte too many was mapped");
	refuses(SIZE_MAX, -EINVAL, "the largest size");

	CHECK(od_ram_bootable(NULL, ram, size), "before the change");
	memcpy(ram + STRINGS, "data-offset", sizeof("data-offset"));
	CHECK(!od_ram_bootable(NULL, ram, size), "data outside the FIT");
	refuses(size, -ENOEXEC, "a FIT that changed after the first check");

	size = load(PAGE);
	starts(size, "bootm 47000800");
	refuses(size - 1, -ENOEXEC, "a cut boot image");
	ram[PAGE] ^= 1;
	refuses(size, -ENOEXEC, "a boot image without a FIT");

	printf("test_opendot_ram_start: %lu checks, %lu failures\n", checks,
	       failures);

	return failures ? EXIT_FAILURE : EXIT_SUCCESS;
}
