// SPDX-License-Identifier: GPL-2.0-only

#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "opendot_ab.h"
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

#define TEST_FB_ADDR 0x47000000ULL
#define TEST_FB_SIZE 0x1000000ULL

static void put_le32(uint8_t *p, uint32_t v)
{
	p[0] = (uint8_t)v;
	p[1] = (uint8_t)(v >> 8);
	p[2] = (uint8_t)(v >> 16);
	p[3] = (uint8_t)(v >> 24);
}

static void make_bootimg(uint8_t *hdr, uint32_t version, uint32_t page_size,
			 uint32_t kernel_size)
{
	memset(hdr, 0, 64);
	memcpy(hdr, OD_BOOTIMG_MAGIC, OD_BOOTIMG_MAGIC_LEN);
	put_le32(hdr + OD_BOOTIMG_KERNEL_SIZE_OFF, kernel_size);
	put_le32(hdr + OD_BOOTIMG_PAGE_SIZE_OFF, page_size);
	put_le32(hdr + OD_BOOTIMG_VERSION_OFF, version);
}

static uint64_t fit_addr(const uint8_t *hdr, uint64_t size)
{
	return od_bootimg_fit_addr(hdr, TEST_FB_ADDR, size);
}

static void test_bootimg(void)
{
	static const uint32_t pages[] = { 2048, 4096, 16384 };
	static const uint32_t bad_pages[] = { 0, 1, 512, 1024, 2047, 2049,
					      8192, 32768, 65536,
					      0xffffffffU };
	static const uint32_t bad_versions[] = { 3, 4, 5, 0x100, 0xffffffffU };
	uint8_t hdr[64];
	uint32_t version;
	size_t i;

	for (version = 0; version <= 2; version++) {
		for (i = 0; i < sizeof(pages) / sizeof(pages[0]); i++) {
			make_bootimg(hdr, version, pages[i], 5700000);
			CHECK(fit_addr(hdr, TEST_FB_SIZE) ==
				      TEST_FB_ADDR + pages[i],
			      "v%u page %u", version, pages[i]);
			make_bootimg(hdr, version, pages[i],
				     (uint32_t)TEST_FB_SIZE - pages[i]);
			CHECK(fit_addr(hdr, TEST_FB_SIZE) ==
				      TEST_FB_ADDR + pages[i],
			      "v%u page %u fills the buffer", version,
			      pages[i]);
			make_bootimg(hdr, version, pages[i],
				     (uint32_t)TEST_FB_SIZE - pages[i] + 1);
			CHECK(fit_addr(hdr, TEST_FB_SIZE) == TEST_FB_ADDR,
			      "v%u page %u one byte past the buffer", version,
			      pages[i]);
			make_bootimg(hdr, version, pages[i], 1);
			CHECK(fit_addr(hdr, OD_BOOTIMG_HDR_MIN) == TEST_FB_ADDR,
			      "v%u page %u larger than a short buffer",
			      version, pages[i]);
		}
	}

	make_bootimg(hdr, 0, 2048, 0x1234);
	CHECK(fit_addr(hdr, 2048 + 0x1234) == TEST_FB_ADDR + 2048,
	      "kernel ends at the buffer end");
	CHECK(fit_addr(hdr, 2048 + 0x1233) == TEST_FB_ADDR,
	      "kernel one byte past the buffer end");
	CHECK(fit_addr(hdr, OD_BOOTIMG_HDR_MIN) == TEST_FB_ADDR,
	      "page larger than the buffer");
	CHECK(fit_addr(hdr, OD_BOOTIMG_HDR_MIN - 1) == TEST_FB_ADDR,
	      "buffer shorter than the header");
	CHECK(fit_addr(hdr, 0) == TEST_FB_ADDR, "empty buffer");
	CHECK(od_bootimg_fit_addr(NULL, TEST_FB_ADDR, TEST_FB_SIZE) ==
		      TEST_FB_ADDR,
	      "no buffer");

	make_bootimg(hdr, 0, 2048, 0xffffffffU);
	CHECK(fit_addr(hdr, TEST_FB_SIZE) == TEST_FB_ADDR,
	      "kernel_size 0xffffffff");
	CHECK(fit_addr(hdr, 0xffffffffULL) == TEST_FB_ADDR,
	      "page + kernel_size past a 4 GiB buffer");
	CHECK(fit_addr(hdr, 0x100000000ULL + 2047) ==
		      TEST_FB_ADDR + 2048,
	      "page + kernel_size inside a large buffer");
	make_bootimg(hdr, 2, 16384, 0xffffffffU - 16384);
	CHECK(fit_addr(hdr, 0xffffffffULL) == TEST_FB_ADDR + 16384,
	      "page + kernel_size fills a 4 GiB - 1 buffer");
	CHECK(fit_addr(hdr, 0xfffffffeULL) == TEST_FB_ADDR,
	      "page + kernel_size one byte past a 4 GiB - 2 buffer");
	make_bootimg(hdr, 2, 16384, 0xffffffffU - 16383);
	CHECK(fit_addr(hdr, 0xffffffffULL) == TEST_FB_ADDR,
	      "page + kernel_size is 4 GiB, past a 4 GiB - 1 buffer");

	make_bootimg(hdr, 0, 2048, 0);
	CHECK(fit_addr(hdr, TEST_FB_SIZE) == TEST_FB_ADDR, "zero kernel_size");

	for (i = 0; i < sizeof(bad_pages) / sizeof(bad_pages[0]); i++) {
		make_bootimg(hdr, 0, bad_pages[i], 0x1000);
		CHECK(fit_addr(hdr, TEST_FB_SIZE) == TEST_FB_ADDR,
		      "page_size %u", bad_pages[i]);
	}

	for (i = 0; i < sizeof(bad_versions) / sizeof(bad_versions[0]); i++) {
		make_bootimg(hdr, bad_versions[i], 4096, 0x1000);
		CHECK(fit_addr(hdr, TEST_FB_SIZE) == TEST_FB_ADDR,
		      "header version %u", bad_versions[i]);
	}

	make_bootimg(hdr, 0, 2048, 0x1000);
	hdr[7] = '?';
	CHECK(fit_addr(hdr, TEST_FB_SIZE) == TEST_FB_ADDR, "bad magic");
	make_bootimg(hdr, 0, 2048, 0x1000);
	hdr[0] = 'a';
	CHECK(fit_addr(hdr, TEST_FB_SIZE) == TEST_FB_ADDR, "lower-case magic");

	memset(hdr, 0, sizeof(hdr));
	hdr[0] = 0xd0;
	hdr[1] = 0x0d;
	hdr[2] = 0xfe;
	hdr[3] = 0xed;
	put_le32(hdr + OD_BOOTIMG_PAGE_SIZE_OFF, 2048);
	put_le32(hdr + OD_BOOTIMG_KERNEL_SIZE_OFF, 0x1000);
	CHECK(fit_addr(hdr, TEST_FB_SIZE) == TEST_FB_ADDR, "raw FIT");
	memset(hdr, 0, sizeof(hdr));
	CHECK(fit_addr(hdr, TEST_FB_SIZE) == TEST_FB_ADDR, "zeroed buffer");
}

static void test_ab_format(void)
{
	static const char *const actions[] = { "DIAG", "MANUAL", "BOTH",
						"BOOT", "STOP", "unknown" };
	char buf[OD_FB_SIZE];
	size_t i;

	CHECK(od_fmt_ab(buf, 'a', "BOOT", false, 0, 0, 0) &&
		      !strcmp(buf, "slot=a act=BOOT rec=none fc=0 fit=ok"),
	      "ab stock %s", buf);
	CHECK(od_fmt_ab(buf, 'b', "BOOT", true, 7, 4, -2) &&
		      !strcmp(buf, "slot=b act=BOOT rec=7 fc=4 fit=err:-2"),
	      "ab fallback %s", buf);
	CHECK(od_fmt_ab(buf, 'a', "MANUAL", true, 1, 0, -126) &&
		      !strcmp(buf, "slot=a act=MANUAL rec=1 fc=0 fit=err:-126"),
	      "ab manual %s", buf);
	for (i = 0; i < sizeof(actions) / sizeof(actions[0]); i++) {
		CHECK(od_fmt_ab(buf, 'b', actions[i], true, 0xffffffffU, 15,
				INT_MIN) &&
			      strlen(buf) <= OD_FB_MAX,
		      "ab worst case %zu: %s", strlen(buf), buf);
	}
}

static struct od_decision dryrun(uint32_t reg, int active, uint8_t flags,
				 uint32_t seq)
{
	struct od_inputs in = { 0 };
	struct od_decision d;

	in.el = 2;
	in.reg = reg;
	in.key = OD_KEY_NONE;
	if (active >= 0) {
		in.record_valid = true;
		in.record.seq = seq;
		in.record.active_slot = (uint8_t)active;
		in.record.flags = flags;
		in.record.max_fail = OD_MAX_FAIL_DEFAULT;
	}
	od_decide(&in, &d);

	return d;
}

static void dryrun_fmt(char *buf, const struct od_decision *d, int fit_rc)
{
	od_fmt_ab(buf, od_slot_letter(d->slot), od_action_name(d->action),
		  d->record_valid, d->seq, d->fail_count, fit_rc);
}

static void test_ab_dryrun(void)
{
	char buf[OD_FB_SIZE];
	struct od_decision d;

	d = dryrun(0x00000003U, -1, 0, 0);
	dryrun_fmt(buf, &d, 0);
	CHECK(!strcmp(buf, "slot=a act=BOOT rec=none fc=0 fit=ok"),
	      "stock Fire OS, BL2 reboot mode 3: %s", buf);

	d = dryrun(0x0000c103U, -1, 0, 0);
	dryrun_fmt(buf, &d, 0);
	CHECK(!strcmp(buf, "slot=a act=MANUAL rec=none fc=0 fit=ok"),
	      "reboot bootloader from OpenDot Linux: %s", buf);

	d = dryrun(0x0000c100U, OD_SLOT_B, 0x07, 9);
	dryrun_fmt(buf, &d, 0);
	CHECK(!strcmp(buf, "slot=b act=MANUAL rec=9 fc=0 fit=ok"),
	      "reboot bootloader without reboot mode 3: %s", buf);

	d = dryrun(0x0000c003U, -1, 0, 0);
	dryrun_fmt(buf, &d, 0);
	CHECK(!strcmp(buf, "slot=a act=BOOT rec=none fc=0 fit=ok"),
	      "plain reboot with reboot mode 3 left by BL2: %s", buf);

	d = dryrun(0x0003a203U, OD_SLOT_A, 0x07, 42);
	dryrun_fmt(buf, &d, -2);
	CHECK(!strcmp(buf, "slot=b act=BOOT rec=42 fc=4 fit=err:-2"),
	      "reboot mode 3 keeps F2: %s", buf);

	d = dryrun(0x0005a203U, OD_SLOT_A, 0x07, 42);
	dryrun_fmt(buf, &d, 0);
	CHECK(!strcmp(buf, "slot=b act=BOTH rec=42 fc=6 fit=ok"),
	      "reboot mode 3 keeps F1: %s", buf);
}

static void test_ab_chosen(void)
{
	static const char *const bad[] = {
		"", " ", "a", "b", "c 1", "A 1", "ab 1", "a -1", "a +1",
		"a 16", "a 100", "a 1 2", "a 1x", "a x", "off 1", "offx",
		"of", "a\t1",
	};
	const char *arg = NULL;
	char buf[OD_FB_SIZE];
	uint8_t fc = 99;
	char slot = 'x';
	size_t i;

	CHECK(od_parse_ab_chosen("a 0", &slot, &fc) && slot == 'a' && fc == 0,
	      "a 0");
	CHECK(od_parse_ab_chosen(" b 15 ", &slot, &fc) && slot == 'b' &&
		      fc == 15,
	      "b 15");
	CHECK(od_parse_ab_chosen("a 07", &slot, &fc) && slot == 'a' && fc == 7,
	      "a 07");
	CHECK(od_parse_ab_chosen("  off", &slot, &fc) && slot == '\0' &&
		      fc == 0,
	      "off");
	CHECK(!od_parse_ab_chosen(NULL, &slot, &fc), "null");
	for (i = 0; i < sizeof(bad) / sizeof(bad[0]); i++) {
		slot = 'x';
		fc = 99;
		CHECK(!od_parse_ab_chosen(bad[i], &slot, &fc) && slot == 'x' &&
			      fc == 99,
		      "rejects '%s'", bad[i]);
	}

	CHECK(od_oem_token("ab-chosen b 3", "ab-chosen", &arg) &&
		      od_parse_ab_chosen(arg, &slot, &fc) && slot == 'b' &&
		      fc == 3,
	      "ab-chosen through the token parser");
	CHECK(od_oem_token("ab-chosen", "ab-chosen", &arg) &&
		      !od_parse_ab_chosen(arg, &slot, &fc),
	      "ab-chosen without arguments");
	CHECK(!od_oem_token("ab-chosenx a 1", "ab-chosen", &arg),
	      "longer token");
	CHECK(od_oem_token("ab-dryrun", "ab-dryrun", &arg) && od_no_args(arg),
	      "ab-dryrun takes no argument");
	CHECK(od_oem_token("ab-dryrun x", "ab-dryrun", &arg) && !od_no_args(arg),
	      "ab-dryrun rejects an argument");

	CHECK(od_fmt_ab_chosen(buf, 'a', 3) && !strcmp(buf, "chosen=a fc=3"),
	      "chosen a %s", buf);
	CHECK(od_fmt_ab_chosen(buf, 'b', 15) && !strcmp(buf, "chosen=b fc=15"),
	      "chosen b %s", buf);
	CHECK(od_fmt_ab_chosen(buf, '\0', 0) && !strcmp(buf, "chosen=off"),
	      "chosen off %s", buf);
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
	test_bootimg();
	test_ab_format();
	test_ab_dryrun();
	test_ab_chosen();

	printf("test_opendot_diag: %lu checks, %lu failures\n", checks,
	       failures);

	return failures ? EXIT_FAILURE : EXIT_SUCCESS;
}
