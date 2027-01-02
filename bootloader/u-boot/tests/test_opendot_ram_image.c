// SPDX-License-Identifier: GPL-2.0-or-later

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "opendot_diag.h"
#include "opendot_ram_image.h"

#define FIT_SIZE 400
#define STRINGS 300

static unsigned long checks;
static unsigned long failures;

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

static void le32(uint8_t *out, uint32_t v)
{
	int i;

	for (i = 0; i < 4; i++)
		out[i] = (uint8_t)(v >> (8 * i));
}

static void be32(uint8_t *out, uint32_t v)
{
	int i;

	for (i = 0; i < 4; i++)
		out[i] = (uint8_t)(v >> (24 - 8 * i));
}

static void make_fit(uint8_t *fit)
{
	memset(fit, 0x11, FIT_SIZE);
	be32(fit, OD_FDT_MAGIC);
	be32(fit + 4, FIT_SIZE);
	be32(fit + 12, STRINGS);
	be32(fit + 20, OD_FDT_VERSION);
	be32(fit + 32, FIT_SIZE - STRINGS);
}

static void make_header(uint8_t *image, uint32_t page, uint32_t kernel)
{
	memset(image, 0, page);
	memcpy(image, OD_BOOTIMG_MAGIC, OD_BOOTIMG_MAGIC_LEN);
	le32(image + OD_BOOTIMG_KERNEL_SIZE_OFF, kernel);
	le32(image + OD_BOOTIMG_PAGE_SIZE_OFF, page);
}

static bool fits(const uint8_t *image, size_t size, uint64_t want)
{
	uint8_t *copy = malloc(size ? size : 1);
	uint64_t fit = UINT64_MAX;
	bool ok;

	if (!copy)
		abort();
	memcpy(copy, image, size);
	ok = od_ram_image_fit(copy, size, &fit);
	free(copy);
	CHECK(fit == (ok ? want : UINT64_MAX), "offset %llu",
	      (unsigned long long)fit);

	return ok;
}

static void test_raw(void)
{
	static const char *const names[] = { "data-offset", "data-position" };
	static const char *const others[] = { "data-size", "data-offse",
					      "data-offsets", "data" };
	static const uint32_t versions[] = { 0, 1, 15, 16, 18, 19, 32, 33, 273,
					     0x11000000, UINT32_MAX };
	uint8_t image[2 * FIT_SIZE] = { 0 };
	size_t len;
	size_t i;

	make_fit(image);
	for (i = 0; i <= sizeof(image); i++)
		CHECK(fits(image, i, 0) == (i >= FIT_SIZE), "%zu bytes", i);

	for (i = 0; i < 40; i++) {
		make_fit(image);
		be32(image + 4, (uint32_t)i);
		CHECK(!fits(image, FIT_SIZE, 0), "totalsize %zu", i);
		be32(image + 12, 0);
		be32(image + 32, 0);
		CHECK(!fits(image, FIT_SIZE, 0), "totalsize %zu, no strings", i);
	}
	make_fit(image);
	be32(image + 4, UINT32_MAX);
	CHECK(!fits(image, FIT_SIZE, 0), "largest totalsize");
	make_fit(image);
	image[0] ^= 1;
	CHECK(!fits(image, FIT_SIZE, 0), "magic");
	for (i = 0; i < sizeof(versions) / sizeof(versions[0]); i++) {
		make_fit(image);
		be32(image + 20, versions[i]);
		CHECK(!fits(image, FIT_SIZE, 0), "version %u", versions[i]);
	}
	make_fit(image);
	be32(image + 4, OD_FDT_HEADER_SIZE);
	be32(image + 12, OD_FDT_HEADER_SIZE);
	be32(image + 32, 0);
	CHECK(fits(image, OD_FDT_HEADER_SIZE, 0), "a header alone");
	CHECK(!fits(image, OD_FDT_HEADER_SIZE - 1, 0), "a cut header");
	make_fit(image);
	be32(image + 12, FIT_SIZE + 1);
	be32(image + 32, 0);
	CHECK(!fits(image, FIT_SIZE, 0), "strings after the end");
	CHECK(!fits(image, sizeof(image), 0), "strings after totalsize");
	be32(image + 12, FIT_SIZE);
	CHECK(fits(image, FIT_SIZE, 0), "no strings at the end");
	make_fit(image);
	be32(image + 32, FIT_SIZE - STRINGS + 1);
	CHECK(!fits(image, FIT_SIZE, 0), "strings past the end");
	CHECK(!fits(image, sizeof(image), 0), "strings past totalsize");
	be32(image + 32, UINT32_MAX);
	CHECK(!fits(image, FIT_SIZE, 0), "largest strings");

	for (i = 0; i < 2; i++) {
		len = strlen(names[i]) + 1;
		make_fit(image);
		memcpy(image + STRINGS, names[i], len);
		CHECK(!fits(image, FIT_SIZE, 0), "%s first", names[i]);
		make_fit(image);
		memcpy(image + FIT_SIZE - len, names[i], len);
		CHECK(!fits(image, FIT_SIZE, 0), "%s last", names[i]);
		make_fit(image);
		memcpy(image + STRINGS - len, names[i], len);
		CHECK(fits(image, FIT_SIZE, 0), "%s before the strings",
		      names[i]);
	}
	for (i = 0; i < sizeof(others) / sizeof(others[0]); i++) {
		make_fit(image);
		strcpy((char *)image + STRINGS, others[i]);
		CHECK(fits(image, FIT_SIZE, 0), "%s", others[i]);
	}
}

static void test_boot_image(void)
{
	static const uint32_t pages[] = { 2048, 4096, 16384 };
	static uint8_t image[16384 + 2 * FIT_SIZE];
	uint32_t page;
	size_t ran = 0;
	size_t whole;
	size_t len;
	size_t i;

	for (i = 0; i < sizeof(pages) / sizeof(pages[0]); i++) {
		page = pages[i];
		whole = page + FIT_SIZE;
		memset(image, 0, sizeof(image));
		make_header(image, page, FIT_SIZE);
		make_fit(image + page);
		CHECK(fits(image, whole, page), "page %u", page);
		CHECK(fits(image, whole + 1, page), "page %u, padded", page);
		CHECK(!fits(image, whole - 1, 0), "page %u, cut", page);
		CHECK(!fits(image, page + 40, 0), "page %u, FIT header", page);
		CHECK(!fits(image, page, 0), "page %u alone", page);
		make_header(image, page, OD_FDT_HEADER_SIZE);
		be32(image + page + 4, OD_FDT_HEADER_SIZE);
		be32(image + page + 12, OD_FDT_HEADER_SIZE);
		be32(image + page + 32, 0);
		CHECK(fits(image, page + OD_FDT_HEADER_SIZE, page),
		      "page %u, a header alone", page);
		for (len = 1; len < OD_FDT_HEADER_SIZE; len++) {
			make_header(image, page, len);
			CHECK(!fits(image, page + len, 0),
			      "page %u, %zu bytes of a header", page, len);
		}
		make_header(image, page, FIT_SIZE);
		make_fit(image + page);
		CHECK(!fits(image, 64, 0), "header alone, page %u", page);
		CHECK(!fits(image, 40, 0), "part of a header, page %u", page);

		make_header(image, page, FIT_SIZE + 1);
		CHECK(!fits(image, whole, 0),
		      "page %u, kernel past the end", page);
		make_header(image, page, FIT_SIZE - 1);
		be32(image + page + 4, FIT_SIZE + 1);
		CHECK(!fits(image, whole, 0), "page %u, FIT past the end",
		      page);
		make_header(image, page, 0);
		make_fit(image + page);
		CHECK(!fits(image, whole, 0), "page %u, no kernel", page);
		make_header(image, page, FIT_SIZE);
		le32(image + OD_BOOTIMG_VERSION_OFF, 3);
		CHECK(!fits(image, whole, 0), "page %u, version 3", page);
		ran++;
	}
	CHECK(ran == 3, "%zu of 3 page sizes", ran);
}

int main(void)
{
	test_raw();
	test_boot_image();

	printf("test_opendot_ram_image: %lu checks, %lu failures\n", checks,
	       failures);

	return failures ? EXIT_FAILURE : EXIT_SUCCESS;
}
