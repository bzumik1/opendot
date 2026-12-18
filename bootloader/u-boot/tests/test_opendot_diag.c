// SPDX-License-Identifier: GPL-2.0-only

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
	CHECK(od_fmt_ubi_vol(buf, 5, "bad\nname\x1b", false, 0, 0, 0, false) &&
		      !strcmp(buf, "5 bad?name? D 0 0 0"),
	      "control characters in name %s", buf);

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

	CHECK(od_fmt_pstore(buf, OD_PSTORE_SIG, 1234, 262132) &&
		      !strcmp(buf, "sig=0x43474244 start=1234 size=262132"),
	      "pstore %s", buf);
	CHECK(od_fmt_pstore(buf, 0xdeadbeef, 1, 2) &&
		      !strcmp(buf, "empty sig=0xdeadbeef"),
	      "pstore without signature %s", buf);
	CHECK(od_fmt_pstore(buf, 0, 0, 0) && !strcmp(buf, "empty sig=0x00000000"),
	      "pstore zeroed %s", buf);
	CHECK(od_fmt_pstore(buf, OD_PSTORE_SIG, 0xffffffffU, 0xffffffffU),
	      "pstore worst case %zu: %s", strlen(buf), buf);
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

static void test_trail(void)
{
	char trail[32] = "";
	char expect[32];
	int i;

	od_trail_push(trail, 31, 'i');
	od_trail_push(trail, 31, 'l');
	CHECK(!strcmp(trail, "il"), "short trail %s", trail);

	trail[0] = '\0';
	for (i = 0; i < 31; i++)
		od_trail_push(trail, 31, (char)('a' + i % 26));
	CHECK(strlen(trail) == 31 && trail[0] == 'a' && trail[30] == 'e',
	      "full trail %s", trail);

	od_trail_push(trail, 31, 'x');
	CHECK(strlen(trail) == 31 && trail[0] == OD_TRAIL_MORE &&
		      !strcmp(trail + 1, "cdefghijklmnopqrstuvwxyzabcdex"),
	      "first overflow %s", trail);

	od_trail_push(trail, 31, 'X');
	CHECK(strlen(trail) == 31 && trail[0] == OD_TRAIL_MORE &&
		      !strcmp(trail + 1, "defghijklmnopqrstuvwxyzabcdexX"),
	      "second overflow %s", trail);

	for (i = 0; i < 100; i++)
		od_trail_push(trail, 31, (char)('A' + i % 26));
	CHECK(strlen(trail) == 31 && trail[0] == OD_TRAIL_MORE &&
		      trail[30] == 'V',
	      "long session keeps newest %s", trail);

	trail[0] = '\0';
	for (i = 0; i < 6; i++)
		od_trail_push(trail, 4, (char)('a' + i));
	snprintf(expect, sizeof(expect), "%cdef", OD_TRAIL_MORE);
	CHECK(!strcmp(trail, expect), "small trail %s", trail);
}

static void test_nand_id(void)
{
	char lines[4][OD_FB_SIZE];

	strcpy(lines[0], "SPI-NAND: Failed to disable On-Die ECC engine");
	strcpy(lines[1], "SPI-NAND: W25N04KV (512MB)");
	strcpy(lines[2], "SPI-NAND: ECC: ECC engine is busy");
	CHECK(od_nand_id_line(lines, 3) == 1, "model after ECC warning");

	strcpy(lines[0], "SPI-NAND: Failed to disable On-Die ECC engine");
	strcpy(lines[1], "SPI-NAND: Unrecognized SPI-NAND ID: c2 26 03 00");
	CHECK(od_nand_id_line(lines, 2) == 1, "unrecognized after warning");

	strcpy(lines[0], "SPI-NAND: NFI: Failed to reset NFI");
	strcpy(lines[1], "OpenDot: something else");
	strcpy(lines[2], "SPI-NAND: Failed to reset SPI-NAND chip");
	strcpy(lines[3], "mtk-snand: probe failed");
	CHECK(od_nand_id_line(lines, 4) == 2, "last SPI-NAND line");

	strcpy(lines[0], "OpenDot: ubi0 is writeable (12MB)");
	CHECK(od_nand_id_line(lines, 1) == -1, "no SPI-NAND line");
	CHECK(od_nand_id_line(lines, 0) == -1, "no lines");
}

static void test_oem_token(void)
{
	const char *arg = NULL;

	CHECK(od_oem_token("nand-probe", "nand-probe", &arg) && !strcmp(arg, ""),
	      "bare command");
	CHECK(od_no_args(arg), "bare command has no arguments");
	CHECK(od_oem_token("nonrst-set 1 2", "nonrst-set", &arg) &&
		      !strcmp(arg, " 1 2"),
	      "command with arguments");
	CHECK(!od_no_args(arg), "arguments present");
	CHECK(od_oem_token("wdt-timeout   ", "wdt-timeout", &arg) &&
		      od_no_args(arg),
	      "trailing spaces only");
	CHECK(od_oem_token("ubi-attach now", "ubi-attach", &arg) &&
		      !od_no_args(arg),
	      "extra argument");
	CHECK(!od_oem_token("nand-probex", "nand-probe", &arg), "longer token");
	CHECK(!od_oem_token("nand", "nand-probe", &arg), "prefix token");
	CHECK(!od_oem_token(" nand-probe", "nand-probe", &arg), "leading space");
	CHECK(!od_oem_token("", "nand-probe", &arg), "empty");
	CHECK(!od_oem_token(NULL, "nand-probe", &arg), "null");
	CHECK(od_no_args(NULL), "null arguments");
}

static void test_clocks(void)
{
	CHECK(od_mtk_pll_hz(0x00180000) == 2496000000ULL, "univpll 2496 MHz");
	CHECK(od_mtk_pll_hz(0x80180000) == 2496000000ULL, "pcw change bit");
	CHECK(od_mtk_pll_hz(0x01180000) == 1248000000ULL, "postdiv 2");
	CHECK(od_mtk_pll_hz(0x00000001) == 1587, "fraction rounds up");
	CHECK(od_mtk_pll_hz(0) == 0, "no pcw");
	CHECK(od_i2c_pwr_hz(0x00000003, 0x00180000) == 124800000, "univpll3_d4");
	CHECK(od_i2c_pwr_hz(0x00000002, 0x00180000) == 62400000, "univpll3_d8");
	CHECK(od_i2c_pwr_hz(0x00000000, 0) == 26000000, "clk26m");
	CHECK(od_i2c_pwr_hz(0x00000001, 0) == 13000000, "sys_26m_d2");
	CHECK(od_i2c_pwr_hz(0x00000004, 0x00180000) == 0, "syspll2_d8 unknown");
	CHECK(od_i2c_pwr_hz(0x00000007, 0x00180000) == 0, "reserved");
	CHECK(od_i2c_pwr_hz(0x00000083, 0x00180000) == 124800000, "pdn bit ignored");
	CHECK(od_i2c_pwr_hz(0x00000003, 0x01180000) == 62400000, "slower univpll");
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
	test_trail();
	test_nand_id();
	test_oem_token();
	test_clocks();

	printf("test_opendot_diag: %lu checks, %lu failures\n", checks,
	       failures);

	return failures ? EXIT_FAILURE : EXIT_SUCCESS;
}
