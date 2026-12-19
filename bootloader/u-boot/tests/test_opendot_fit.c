// SPDX-License-Identifier: GPL-2.0-or-later

#include <errno.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "opendot_fit.h"

static unsigned long checks;
static unsigned long failures;

#define CHECK(cond)                                                        \
	do {                                                               \
		checks++;                                                  \
		if (!(cond)) {                                             \
			failures++;                                        \
			fprintf(stderr, "%s:%d: %s\n", __FILE__, __LINE__, \
				#cond);                                    \
		}                                                          \
	} while (0)

static bool name_ok(const char *name)
{
	return od_conf_name_valid(name, (int)strlen(name));
}

static void test_names(void)
{
	static const char *const bad[] = {
		"", "-recovery", ".", "_a", "a b", "a;reset", "a#b", "a$b",
		"a\"b", "a'b", "a/b", "a@1", "a\nb", "a&b", "a\\b", "\xc3\xa9",
	};
	char longest[OD_CONF_NAME_MAX + 2];
	size_t i;
	int c;

	CHECK(name_ok("conf-1"));
	CHECK(name_ok("cannoli-pvt-aluminum-recovery"));
	CHECK(name_ok("A_1.b"));
	for (i = 0; i < sizeof(bad) / sizeof(bad[0]); i++)
		CHECK(!name_ok(bad[i]));
	for (c = 1; c < 256; c++) {
		char name[] = { 'a', (char)c, 0 };
		bool good = (c >= '0' && c <= '9') || (c >= 'a' && c <= 'z') ||
			    (c >= 'A' && c <= 'Z') || c == '-' || c == '_' ||
			    c == '.';

		CHECK(name_ok(name) == good);
	}
	CHECK(!od_conf_name_valid(NULL, 3));
	CHECK(!od_conf_name_valid("conf-1", -1));
	CHECK(!od_conf_name_valid("conf-1", 4));

	memset(longest, 'a', sizeof(longest));
	longest[OD_CONF_NAME_MAX] = 0;
	CHECK(name_ok(longest));
	longest[OD_CONF_NAME_MAX] = 'a';
	longest[OD_CONF_NAME_MAX + 1] = 0;
	CHECK(!name_ok(longest));
}

static void test_ranges(void)
{
	CHECK(od_range_inside(0x1000, 0x1000, 0x1000, 0x2000));
	CHECK(!od_range_inside(0x1000, 0x1001, 0x1000, 0x2000));
	CHECK(!od_range_inside(0xfff, 0x10, 0x1000, 0x2000));
	CHECK(!od_range_inside(0x2000, 1, 0x1000, 0x2000));
	CHECK(!od_range_inside(0x1000, 0, 0x1000, 0x2000));
	CHECK(!od_range_inside(0x1800, UINT64_MAX, 0x1000, 0x2000));
	CHECK(!od_range_inside(UINT64_MAX, 2, 0x1000, 0x2000));
}

static void test_volume_size(void)
{
	CHECK(od_boot_volume_size(53 * 258048, 53 * 258048) == OD_BOOT_MAX);
	CHECK(od_boot_volume_size(1, OD_BOOT_MAX) == 1);
	CHECK(od_boot_volume_size(0, OD_BOOT_MAX) == -ENODATA);
	CHECK(od_boot_volume_size(-1, OD_BOOT_MAX) == -ENODATA);
	CHECK(od_boot_volume_size(OD_BOOT_MAX + 1LL, 1LL << 32) == -EFBIG);
	CHECK(od_boot_volume_size(1LL << 32, 1LL << 33) == -EFBIG);
	CHECK(od_boot_volume_size(LLONG_MAX, LLONG_MAX) == -EFBIG);
	CHECK(od_boot_volume_size(4097, 4096) == -EINVAL);
}

static void put_le64(uint8_t *p, uint64_t v)
{
	int i;

	for (i = 0; i < 8; i++)
		p[i] = (v >> (i * 8)) & 0xff;
}

static int image(uint64_t text_offset, uint64_t size, uint64_t flags,
		 const char *magic, uint64_t len)
{
	uint8_t header[OD_IMAGE_HEADER_SIZE] = { 0 };
	uint64_t got = 0;
	int err;

	put_le64(header + 8, text_offset);
	put_le64(header + 16, size);
	put_le64(header + 24, flags);
	memcpy(header + 56, magic, 4);
	err = od_image_check(header, len, OD_KERNEL_ADDR, OD_KERNEL_END, &got);
	CHECK(err ? !got : got == size);

	return err;
}

static void test_image(void)
{
	const uint64_t window = OD_KERNEL_END - OD_KERNEL_ADDR;

	CHECK(!image(0, 0x100000, 0xa, "ARMd", 4096));
	CHECK(!image(0, window, 0xa, "ARMd", window));
	CHECK(image(0, window + 1, 0xa, "ARMd", 4096) == -ERANGE);
	CHECK(image(0, UINT64_MAX, 0xa, "ARMd", 4096) == -ERANGE);
	CHECK(image(0, 4096, 0xa, "ARMd", window + 1) == -ERANGE);
	CHECK(image(0, 0, 0xa, "ARMd", 4096) == -ENOEXEC);
	CHECK(image(0x80000, 4096, 0xa, "ARMd", 4096) == -ENOEXEC);
	CHECK(image(0, 4096, 0x2, "ARMd", 4096) == -ENOEXEC);
	CHECK(image(0, 4096, 0xa, "ARMx", 4096) == -ENOEXEC);
	CHECK(image(0, 4096, 0xa, "ARMd", 63) == -ENOEXEC);
}

static void test_bootm_arg(void)
{
	char arg[OD_BOOTM_ARG_SIZE];
	char longest[OD_CONF_NAME_MAX + 1];

	CHECK(!od_bootm_arg(arg, sizeof(arg), 0x48200000,
			    "cannoli-pvt-aluminum"));
	CHECK(!strcmp(arg, "48200000#cannoli-pvt-aluminum"));
	CHECK(od_bootm_arg(arg, sizeof(arg), 0x48200000, "") == -EINVAL);
	CHECK(od_bootm_arg(arg, sizeof(arg), 0x48200000, "a;b") == -EINVAL);
	CHECK(od_bootm_arg(arg, 10, 0x48200000, "conf-1") == -ENOSPC);
	memset(longest, 'a', sizeof(longest));
	longest[OD_CONF_NAME_MAX] = 0;
	CHECK(!od_bootm_arg(arg, sizeof(arg), ULONG_MAX, longest));
}

int main(void)
{
	test_names();
	test_ranges();
	test_volume_size();
	test_image();
	test_bootm_arg();

	printf("test_opendot_fit: %lu checks, %lu failures\n", checks,
	       failures);

	return failures ? EXIT_FAILURE : EXIT_SUCCESS;
}
