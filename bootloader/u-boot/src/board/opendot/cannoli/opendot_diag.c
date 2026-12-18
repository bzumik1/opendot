// SPDX-License-Identifier: GPL-2.0-only

#ifdef __UBOOT__
#include <stdio.h>
#include <linux/string.h>
#else
#include <stdio.h>
#include <string.h>
#endif

#include "opendot_diag.h"

#define OD_PLL_PCW_MASK 0x003fffffU
#define OD_PLL_PCW_FBITS 14
#define OD_PLL_POSTDIV_SHIFT 24
#define OD_PLL_POSTDIV_MASK 0x7U
#define OD_I2C_PWR_SEL_MASK 0x7U

static int od_hex_digit(char c)
{
	if (c >= '0' && c <= '9')
		return c - '0';
	if (c >= 'a' && c <= 'f')
		return c - 'a' + 10;
	if (c >= 'A' && c <= 'F')
		return c - 'A' + 10;

	return -1;
}

bool od_parse_hex32(const char *s, size_t len, uint32_t *out)
{
	uint32_t v = 0;
	size_t i;

	if (len >= 2 && s[0] == '0' && (s[1] == 'x' || s[1] == 'X')) {
		s += 2;
		len -= 2;
	}
	if (!len || len > 8)
		return false;

	for (i = 0; i < len; i++) {
		int d = od_hex_digit(s[i]);

		if (d < 0)
			return false;
		v = v << 4 | (uint32_t)d;
	}
	*out = v;

	return true;
}

static const char *od_skip_spaces(const char *s)
{
	while (*s == ' ')
		s++;

	return s;
}

static size_t od_token_len(const char *s)
{
	size_t n = 0;

	while (s[n] && s[n] != ' ')
		n++;

	return n;
}

bool od_parse_nonrst_args(const char *arg, uint32_t *reg, uint32_t *high)
{
	uint32_t a;
	uint32_t b;
	size_t n;

	if (!arg)
		return false;

	arg = od_skip_spaces(arg);
	n = od_token_len(arg);
	if (!od_parse_hex32(arg, n, &a))
		return false;

	arg = od_skip_spaces(arg + n);
	n = od_token_len(arg);
	if (!od_parse_hex32(arg, n, &b) || b > OD_NONRST2_HIGH_MAX)
		return false;

	if (*od_skip_spaces(arg + n))
		return false;

	*reg = a;
	*high = b;

	return true;
}

uint32_t od_nonrst2_compose(uint32_t old, uint32_t high)
{
	return (old & OD_NONRST2_LOW_MASK) | (high & OD_NONRST2_HIGH_MAX) << 16;
}

int od_parse_vol_index(const char *s)
{
	int v = 0;
	int i;

	if (!s || !s[0])
		return -1;

	for (i = 0; s[i]; i++) {
		if (s[i] < '0' || s[i] > '9' || i >= 3)
			return -1;
		v = v * 10 + (s[i] - '0');
	}

	return v < OD_UBI_VOL_MAX ? v : -1;
}

void od_sha_half(char *out, const uint8_t *digest, int half)
{
	static const char hex[] = "0123456789abcdef";
	const uint8_t *p = digest + (half ? OD_SHA256_LEN / 2 : 0);
	int i;

	for (i = 0; i < OD_SHA256_LEN / 2; i++) {
		out[2 * i] = hex[p[i] >> 4];
		out[2 * i + 1] = hex[p[i] & 0xf];
	}
	out[OD_SHA_HALF_HEX] = '\0';
}

static int od_dec_width(long long v)
{
	int n = v < 0 ? 2 : 1;

	while (v <= -10 || v >= 10) {
		v /= 10;
		n++;
	}

	return n;
}

static bool od_fits(int n)
{
	return n >= 0 && n <= OD_FB_MAX;
}

bool od_fmt_text(char *buf, const char *text)
{
	size_t n = 0;

	while (text[n] && n < OD_FB_MAX) {
		char c = text[n];

		buf[n] = (c >= 0x20 && c < 0x7f) ? c : '?';
		n++;
	}
	buf[n] = '\0';

	return !text[n];
}

bool od_fmt_nand_geom(char *buf, uint64_t size, uint32_t erasesize,
		      uint32_t writesize, uint32_t oobsize, unsigned int parts,
		      bool ro)
{
	return od_fits(snprintf(buf, OD_FB_SIZE,
				"sz=0x%llx eb=0x%x pg=0x%x oob=%u parts=%u ro=%d",
				(unsigned long long)size, erasesize, writesize,
				oobsize, parts, ro));
}

bool od_fmt_ubi_info(char *buf, bool ro, int vols, int pebs, int bad, int leb,
		     int minio)
{
	return od_fits(snprintf(buf, OD_FB_SIZE,
				"ro=%d vols=%d pebs=%d bad=%d leb=%d minio=%d",
				ro, vols, pebs, bad, leb, minio));
}

bool od_fmt_ubi_vol(char *buf, int id, const char *name, bool is_static,
		    long long used, long long capacity, int pebs,
		    bool corrupted)
{
	char clean[OD_FB_SIZE];
	char tail[OD_FB_SIZE];
	bool whole;
	int room;
	int n;

	whole = od_fmt_text(clean, name);

	n = snprintf(tail, sizeof(tail), " %c %lld %lld %d%s",
		     is_static ? 'S' : 'D', used, capacity, pebs,
		     corrupted ? " corrupt" : "");
	if (!od_fits(n))
		return false;

	room = OD_FB_MAX - n - od_dec_width(id) - 1;
	if (room < 1)
		return false;

	n = snprintf(buf, OD_FB_SIZE, "%d %.*s%s", id, room, clean, tail);

	return od_fits(n) && whole && (int)strlen(clean) <= room;
}

bool od_fmt_readlen(char *buf, long long len, int lebs, int errors,
		    int first_bad, int rc)
{
	return od_fits(snprintf(buf, OD_FB_SIZE,
				"len=%lld lebs=%d err=%d first=%d rc=%d", len,
				lebs, errors, first_bad, rc));
}

bool od_fmt_fit(char *buf, uint32_t totalsize, long long arb, long long ts,
		int images)
{
	char a[24] = "-";
	char t[24] = "-";

	if (arb >= 0)
		snprintf(a, sizeof(a), "%lld", arb);
	if (ts >= 0)
		snprintf(t, sizeof(t), "%lld", ts);

	return od_fits(snprintf(buf, OD_FB_SIZE,
				"size=%u arb=%s ts=%s images=%d", totalsize, a,
				t, images));
}

bool od_fmt_pstore(char *buf, uint32_t sig, uint32_t start, uint32_t size)
{
	if (sig != OD_PSTORE_SIG)
		return od_fits(snprintf(buf, OD_FB_SIZE, "empty sig=0x%08x",
					(unsigned int)sig));

	return od_fits(snprintf(buf, OD_FB_SIZE, "sig=0x%08x start=%u size=%u",
				(unsigned int)sig, (unsigned int)start,
				(unsigned int)size));
}

static uint32_t od_le32(const uint8_t *p)
{
	return (uint32_t)p[0] | (uint32_t)p[1] << 8 | (uint32_t)p[2] << 16 |
	       (uint32_t)p[3] << 24;
}

static bool od_bootimg_page_ok(uint32_t page_size)
{
	return page_size == 2048 || page_size == 4096 || page_size == 16384;
}

uint64_t od_bootimg_fit_addr(const uint8_t *buf, uint64_t buf_addr,
			     uint64_t buf_size)
{
	uint32_t kernel_size;
	uint32_t page_size;

	if (!buf || buf_size < OD_BOOTIMG_HDR_MIN ||
	    memcmp(buf, OD_BOOTIMG_MAGIC, OD_BOOTIMG_MAGIC_LEN))
		return buf_addr;

	kernel_size = od_le32(buf + OD_BOOTIMG_KERNEL_SIZE_OFF);
	page_size = od_le32(buf + OD_BOOTIMG_PAGE_SIZE_OFF);
	if (od_le32(buf + OD_BOOTIMG_VERSION_OFF) > OD_BOOTIMG_VERSION_MAX ||
	    !od_bootimg_page_ok(page_size) || !kernel_size ||
	    page_size > buf_size || kernel_size > buf_size - page_size)
		return buf_addr;

	return buf_addr + page_size;
}

bool od_list_add(char *buf, const char *item, char sep, bool last)
{
	size_t len = strlen(buf);
	size_t need = len + (len ? 1 : 0) + strlen(item);
	size_t limit = last ? OD_FB_MAX : OD_FB_MAX - OD_LIST_MORE;

	if (need > limit)
		return false;

	if (len)
		buf[len++] = sep;
	strcpy(buf + len, item);

	return true;
}

void od_list_more(char *buf, unsigned int omitted)
{
	size_t len = strlen(buf);

	if (!omitted)
		return;
	if (omitted > 999)
		omitted = 999;

	snprintf(buf + len, OD_FB_SIZE - len, "%s+%u", len ? " " : "",
		 omitted);
}

void od_trail_push(char *trail, size_t max, char mark)
{
	size_t n = strlen(trail);

	if (n >= max) {
		memmove(trail + 1, trail + 2, max - 2);
		trail[0] = OD_TRAIL_MORE;
		n = max - 1;
	}
	trail[n] = mark;
	trail[n + 1] = '\0';
}

int od_nand_id_line(char (*lines)[OD_FB_SIZE], int count)
{
	const size_t prefix = strlen(OD_SNAND_PREFIX);
	int last = -1;
	int i;

	for (i = 0; i < count; i++) {
		if (strncmp(lines[i], OD_SNAND_PREFIX, prefix))
			continue;
		if (strstr(lines[i], "MB)") ||
		    strstr(lines[i], "Unrecognized SPI-NAND ID"))
			return i;
		last = i;
	}

	return last;
}

bool od_oem_token(const char *cmd, const char *name, const char **arg)
{
	size_t n;

	if (!cmd)
		return false;

	n = od_token_len(cmd);
	if (n != strlen(name) || strncmp(cmd, name, n))
		return false;

	*arg = cmd + n;

	return true;
}

bool od_no_args(const char *arg)
{
	return !arg || !*od_skip_spaces(arg);
}

uint64_t od_mtk_pll_hz(uint32_t con1)
{
	uint32_t pcw = con1 & OD_PLL_PCW_MASK;
	uint32_t postdiv = 1U << ((con1 >> OD_PLL_POSTDIV_SHIFT) &
				  OD_PLL_POSTDIV_MASK);
	uint64_t vco = (uint64_t)OD_CLK26M_HZ * pcw;
	bool fraction = vco & ((1U << OD_PLL_PCW_FBITS) - 1);

	vco >>= OD_PLL_PCW_FBITS;
	if (fraction)
		vco++;

	return (vco + postdiv - 1) / postdiv;
}

uint32_t od_i2c_pwr_hz(uint32_t clk_cfg, uint32_t univpll_con1)
{
	uint64_t univpll_d5 = od_mtk_pll_hz(univpll_con1) / 5;

	switch (clk_cfg & OD_I2C_PWR_SEL_MASK) {
	case OD_I2C_PWR_CLK26M:
		return OD_CLK26M_HZ;
	case OD_I2C_PWR_SYS_26M_D2:
		return OD_CLK26M_HZ / 2;
	case OD_I2C_PWR_UNIVPLL3_D8:
		return univpll_d5 / 8;
	case OD_I2C_PWR_UNIVPLL3_D4:
		return univpll_d5 / 4;
	default:
		return 0;
	}
}

bool od_fmt_ab(char *buf, char slot, const char *action, bool record_valid,
	       uint32_t seq, unsigned int fail_count, int fit_rc)
{
	char rec[12] = "none";
	char fit[16] = "ok";

	if (record_valid)
		snprintf(rec, sizeof(rec), "%u", (unsigned int)seq);
	if (fit_rc)
		snprintf(fit, sizeof(fit), "err:%d", fit_rc);

	return od_fits(snprintf(buf, OD_FB_SIZE,
				"slot=%c act=%s rec=%s fc=%u fit=%s", slot,
				action, rec, fail_count, fit));
}

static bool od_parse_dec(const char *s, size_t len, unsigned int max,
			 unsigned int *out)
{
	unsigned int v = 0;
	size_t i;

	if (!len || len > 2)
		return false;

	for (i = 0; i < len; i++) {
		if (s[i] < '0' || s[i] > '9')
			return false;
		v = v * 10 + (unsigned int)(s[i] - '0');
	}
	if (v > max)
		return false;
	*out = v;

	return true;
}

bool od_parse_ab_chosen(const char *arg, char *slot, uint8_t *fail_count)
{
	unsigned int fc;
	char letter;
	size_t n;

	if (!arg)
		return false;

	arg = od_skip_spaces(arg);
	n = od_token_len(arg);
	if (n == 3 && !strncmp(arg, "off", 3)) {
		if (*od_skip_spaces(arg + n))
			return false;
		*slot = '\0';
		*fail_count = 0;
		return true;
	}
	if (n != 1 || (arg[0] != 'a' && arg[0] != 'b'))
		return false;
	letter = arg[0];

	arg = od_skip_spaces(arg + n);
	n = od_token_len(arg);
	if (!od_parse_dec(arg, n, OD_AB_FAIL_COUNT_MAX, &fc))
		return false;
	if (*od_skip_spaces(arg + n))
		return false;

	*slot = letter;
	*fail_count = (uint8_t)fc;

	return true;
}

bool od_fmt_ab_chosen(char *buf, char slot, uint8_t fail_count)
{
	if (!slot)
		return od_fits(snprintf(buf, OD_FB_SIZE, "chosen=off"));

	return od_fits(snprintf(buf, OD_FB_SIZE, "chosen=%c fc=%u", slot,
				(unsigned int)fail_count));
}
