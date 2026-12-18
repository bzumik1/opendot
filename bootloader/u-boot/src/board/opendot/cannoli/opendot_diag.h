/* SPDX-License-Identifier: GPL-2.0-only */

#ifndef OPENDOT_DIAG_H
#define OPENDOT_DIAG_H

#ifdef __UBOOT__
#include <linux/types.h>
#else
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#endif

#define OD_FB_MAX 59
#define OD_FB_SIZE (OD_FB_MAX + 1)
#define OD_LIST_MORE 5
#define OD_SHA256_LEN 32
#define OD_SHA_HALF_HEX 32
#define OD_NONRST2_LOW_MASK 0x0000ffffU
#define OD_NONRST2_HIGH_MAX 0xffffU
#define OD_UBI_VOL_MAX 128
#define OD_TRAIL_MORE '+'
#define OD_SNAND_PREFIX "SPI-NAND: "
#define OD_CLK26M_HZ 26000000U
#define OD_PSTORE_SIG 0x43474244U
#define OD_BOOTIMG_MAGIC "ANDROID!"
#define OD_BOOTIMG_MAGIC_LEN 8
#define OD_BOOTIMG_KERNEL_SIZE_OFF 0x08
#define OD_BOOTIMG_PAGE_SIZE_OFF 0x24
#define OD_BOOTIMG_VERSION_OFF 0x28
#define OD_BOOTIMG_HDR_MIN 0x2c
#define OD_BOOTIMG_VERSION_MAX 2
#define OD_AB_FAIL_COUNT_MAX 15

enum od_i2c_pwr_parent {
	OD_I2C_PWR_CLK26M,
	OD_I2C_PWR_SYS_26M_D2,
	OD_I2C_PWR_UNIVPLL3_D8,
	OD_I2C_PWR_UNIVPLL3_D4,
	OD_I2C_PWR_SYSPLL2_D8,
};

bool od_parse_hex32(const char *s, size_t len, uint32_t *out);
bool od_parse_nonrst_args(const char *arg, uint32_t *reg, uint32_t *high);
uint32_t od_nonrst2_compose(uint32_t old, uint32_t high);
int od_parse_vol_index(const char *s);
void od_sha_half(char *out, const uint8_t *digest, int half);
bool od_fmt_text(char *buf, const char *text);
bool od_fmt_nand_geom(char *buf, uint64_t size, uint32_t erasesize,
		      uint32_t writesize, uint32_t oobsize, unsigned int parts,
		      bool ro);
bool od_fmt_ubi_info(char *buf, bool ro, int vols, int pebs, int bad, int leb,
		     int minio);
bool od_fmt_ubi_vol(char *buf, int id, const char *name, bool is_static,
		    long long used, long long capacity, int pebs,
		    bool corrupted);
bool od_fmt_readlen(char *buf, long long len, int lebs, int errors,
		    int first_bad, int rc);
bool od_fmt_fit(char *buf, uint32_t totalsize, long long arb, long long ts,
		int images);
bool od_fmt_pstore(char *buf, uint32_t sig, uint32_t start, uint32_t size);
uint64_t od_bootimg_fit_addr(const uint8_t *buf, uint64_t buf_addr,
			     uint64_t buf_size);
bool od_list_add(char *buf, const char *item, char sep, bool last);
void od_list_more(char *buf, unsigned int omitted);
void od_trail_push(char *trail, size_t max, char mark);
int od_nand_id_line(char (*lines)[OD_FB_SIZE], int count);
bool od_oem_token(const char *cmd, const char *name, const char **arg);
bool od_no_args(const char *arg);
uint64_t od_mtk_pll_hz(uint32_t con1);
uint32_t od_i2c_pwr_hz(uint32_t clk_cfg, uint32_t univpll_con1);
bool od_fmt_ab(char *buf, char slot, const char *action, bool record_valid,
	       uint32_t seq, unsigned int fail_count, int fit_rc);
bool od_parse_ab_chosen(const char *arg, char *slot, uint8_t *fail_count);
bool od_fmt_ab_chosen(char *buf, char slot, uint8_t fail_count);

#endif
