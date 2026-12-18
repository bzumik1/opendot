// SPDX-License-Identifier: GPL-2.0-or-later

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "opendot_diag.h"

static unsigned long checks;
static unsigned long failures;

#define CHECK(cond, ...)                                                   \
	do {                                                               \
		checks++;                                                  \
		if (!(cond)) {                                             \
			failures++;                                        \
			if (failures <= 20) {                              \
				fprintf(stderr, "%s:%d: ", __FILE__,       \
					__LINE__);                         \
				fprintf(stderr, __VA_ARGS__);              \
				fputc('\n', stderr);                       \
			}                                                  \
		}                                                          \
	} while (0)

static void test_hex32(void)
{
	uint32_t v = 0;

	CHECK(od_parse_hex32("0x1234abcd", 10, &v) && v == 0x1234abcd, "0x");
	CHECK(od_parse_hex32("FFFFFFFF", 8, &v) && v == 0xffffffff, "upper");
	CHECK(od_parse_hex32("0", 1, &v) && v == 0, "zero");
	CHECK(od_parse_hex32("0X7", 3, &v) && v == 7, "0X");
	CHECK(!od_parse_hex32("", 0, &v), "empty");
	CHECK(!od_parse_hex32("0x", 2, &v), "bare prefix");
	CHECK(!od_parse_hex32("123456789", 9, &v), "nine digits");
	CHECK(!od_parse_hex32("12g4", 4, &v), "bad digit");
	CHECK(!od_parse_hex32("-1", 2, &v), "sign");
}

static void test_nonrst_args(void)
{
	uint32_t reg = 0;
	uint32_t high = 0;

	CHECK(od_parse_nonrst_args("0xa5a5a5a5 0x5a5a", &reg, &high) &&
		      reg == 0xa5a5a5a5 && high == 0x5a5a,
	      "two values");
	CHECK(od_parse_nonrst_args("  1   ffff  ", &reg, &high) && reg == 1 &&
		      high == 0xffff,
	      "spaces");
	CHECK(!od_parse_nonrst_args("1 10000", &reg, &high), "high > 16 bits");
	CHECK(!od_parse_nonrst_args("1", &reg, &high), "one value");
	CHECK(!od_parse_nonrst_args("1 2 3", &reg, &high), "three values");
	CHECK(!od_parse_nonrst_args("", &reg, &high), "empty");
	CHECK(!od_parse_nonrst_args(NULL, &reg, &high), "null");
	CHECK(!od_parse_nonrst_args("x 1", &reg, &high), "bad first");

	CHECK(od_nonrst2_compose(0x00000003, 0xa55a) == 0xa55a0003,
	      "low half kept");
	CHECK(od_nonrst2_compose(0xffffffff, 0) == 0x0000ffff, "high cleared");
	CHECK(od_nonrst2_compose(0x12345678, 0xabcd) == 0xabcd5678,
	      "high replaced");
	CHECK(od_nonrst2_compose(0, 0x1ffff) == 0xffff0000, "high masked");
}

static void test_vol_index(void)
{
	CHECK(od_parse_vol_index("0") == 0, "0");
	CHECK(od_parse_vol_index("16") == 16, "16");
	CHECK(od_parse_vol_index("127") == 127, "127");
	CHECK(od_parse_vol_index("128") == -1, "128");
	CHECK(od_parse_vol_index("1000") == -1, "1000");
	CHECK(od_parse_vol_index("boot_a") == -1, "name");
	CHECK(od_parse_vol_index("1a") == -1, "mixed");
	CHECK(od_parse_vol_index("") == -1, "empty");
	CHECK(od_parse_vol_index(NULL) == -1, "null");
}

static void test_sha_half(void)
{
	uint8_t d[OD_SHA256_LEN];
	char a[OD_SHA_HALF_HEX + 1];
	char b[OD_SHA_HALF_HEX + 1];
	int i;

	for (i = 0; i < OD_SHA256_LEN; i++)
		d[i] = (uint8_t)(i * 17);

	od_sha_half(a, d, 0);
	od_sha_half(b, d, 1);
	CHECK(strlen(a) == 32 && strlen(b) == 32, "half length");
	CHECK(!strcmp(a, "00112233445566778899aabbccddeeff"), "first half %s",
	      a);
	CHECK(!strcmp(b, "102132435465768798a9bacbdcedfe0f"), "second half %s",
	      b);
}

static void test_text(void)
{
	char buf[OD_FB_SIZE];
	char long_text[200];

	CHECK(od_fmt_text(buf, "SPI-NAND: W25N04KV (512MB)") &&
		      !strcmp(buf, "SPI-NAND: W25N04KV (512MB)"),
	      "plain");
	CHECK(od_fmt_text(buf, "a\tb\x7f") && !strcmp(buf, "a?b?"),
	      "control characters");

	memset(long_text, 'x', sizeof(long_text) - 1);
	long_text[sizeof(long_text) - 1] = '\0';
	CHECK(!od_fmt_text(buf, long_text) && strlen(buf) == OD_FB_MAX,
	      "truncated to %d", OD_FB_MAX);
}

static void test_formats(void)
{
	char buf[OD_FB_SIZE];

	CHECK(od_fmt_nand_geom(buf, 0x20000000ULL, 0x40000, 0x1000, 256, 8,
			       true),
	      "geom: %s", buf);
	CHECK(!strcmp(buf, "sz=0x20000000 eb=0x40000 pg=0x1000 oob=256 parts=8 ro=1"),
	      "geom text %s", buf);
	CHECK(od_fmt_nand_geom(buf, 0xffffffffULL, 0xffffff, 0xffff, 9999, 99,
			       false),
	      "geom worst case %zu: %s", strlen(buf), buf);

	CHECK(od_fmt_ubi_info(buf, true, 17, 2027, 0, 258048, 4096) &&
		      !strcmp(buf, "ro=1 vols=17 pebs=2027 bad=0 leb=258048 minio=4096"),
	      "ubi info %s", buf);
	CHECK(od_fmt_ubi_info(buf, false, 128, 99999, 9999, 9999999, 99999),
	      "ubi info worst case %zu: %s", strlen(buf), buf);

	CHECK(od_fmt_ubi_vol(buf, 3, "boot_a", false, 13676544, 13676544, 53,
			     false) &&
		      !strcmp(buf, "3 boot_a D 13676544 13676544 53"),
	      "vol %s", buf);
	CHECK(od_fmt_ubi_vol(buf, 0, "uboot_a", true, 988520, 1032192, 4,
			     true) &&
		      !strcmp(buf, "0 uboot_a S 988520 1032192 4 corrupt"),
	      "static corrupt vol %s", buf);
	CHECK(!od_fmt_ubi_vol(buf, 127,
			      "a_very_long_volume_name_that_does_not_fit_anywhere_at_all_0123456789",
			      false, 999999999999LL, 999999999999LL, 9999,
			      true) &&
		      strlen(buf) == OD_FB_MAX,
	      "long name truncated %zu: %s", strlen(buf), buf);

	CHECK(od_fmt_readlen(buf, 131072000, 508, 0, -1, 0) &&
		      !strcmp(buf, "len=131072000 lebs=508 err=0 first=-1 rc=0"),
	      "readlen %s", buf);
	CHECK(od_fmt_readlen(buf, 999999999999LL, 99999, 99999, 99999, -74),
	      "readlen worst case %zu: %s", strlen(buf), buf);

	CHECK(od_fmt_fit(buf, 991232, 2, 1700000000, 1) &&
		      !strcmp(buf, "size=991232 arb=2 ts=1700000000 images=1"),
	      "fit %s", buf);
	CHECK(od_fmt_fit(buf, 1024, -1, -1, 0) &&
		      !strcmp(buf, "size=1024 arb=- ts=- images=0"),
	      "fit without metadata %s", buf);
	CHECK(od_fmt_fit(buf, 0xffffffffU, 4294967295LL, 4294967295LL, 9999),
	      "fit worst case %zu: %s", strlen(buf), buf);
}

static void test_list(void)
{
	char buf[OD_FB_SIZE] = "";
	char item[4];
	unsigned int omitted = 0;
	int a;

	for (a = 0x08; a <= 0x77; a++) {
		snprintf(item, sizeof(item), "%02x", a);
		if (omitted || !od_list_add(buf, item, ' ', a == 0x77))
			omitted++;
	}
	od_list_more(buf, omitted);
	CHECK(strlen(buf) <= OD_FB_MAX, "full scan fits: %zu", strlen(buf));
	CHECK(!strncmp(buf, "08 09 0a", 8), "scan order %s", buf);
	CHECK(strstr(buf, " +") != NULL, "omitted marker %s", buf);

	buf[0] = '\0';
	CHECK(od_list_add(buf, "08", ' ', false), "first");
	CHECK(od_list_add(buf, "1c", ' ', true), "last");
	od_list_more(buf, 0);
	CHECK(!strcmp(buf, "08 1c"), "short list %s", buf);

	buf[0] = '\0';
	CHECK(od_list_add(buf, "kernel-1", ',', false), "kernel");
	CHECK(od_list_add(buf, "fdt-1", ',', true), "fdt");
	CHECK(!strcmp(buf, "kernel-1,fdt-1"), "names %s", buf);

	buf[0] = '\0';
	CHECK(!od_list_add(buf,
			   "a_name_far_longer_than_the_fastboot_response_limit_of_59_chars",
			   ',', true),
	      "oversized item");
	od_list_more(buf, 3);
	CHECK(!strcmp(buf, "+3"), "only marker %s", buf);
}

int main(void)
{
	test_hex32();
	test_nonrst_args();
	test_vol_index();
	test_sha_half();
	test_text();
	test_formats();
	test_list();

	printf("test_opendot_diag: %lu checks, %lu failures\n", checks,
	       failures);

	return failures ? EXIT_FAILURE : EXIT_SUCCESS;
}
