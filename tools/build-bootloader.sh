#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu

usage() {
	echo "usage: [UBOOT_TRIAL_PATCH='file ...'] [UBOOT_FRAGMENT=file] [OPENDOT_SRC_CACHE=dir] $0 OUT_DIR [UBOOT_GIT] [SNAND_GIT]" >&2
	exit 2
}

if [ "$#" -lt 1 ]; then
	echo "optional production build: OPENDOT_FIT_PUBKEY=name.crt OPENDOT_FIT_PUBKEY_SHA256=modulus-sha256" >&2
	usage
fi

UBOOT_TAG=v2026.10
UBOOT_COMMIT=5508406582f6f7120dce0c4b3059819a41788db2
SNAND_COMMIT=99042fe2c08ef835b088e906d07495ab74324ed0

TEXT_BASE=0x44e00000
SIZE_LIMIT=921600
UBOOT_VOLUME_SIZE=1032192
BSS_LIMIT=0x44f40000
EARLY_STACK_LIMIT=0x47000000
CFG_SDRAM_BASE=0x40000000
RAM_END=0x60000000
RELOC_BASE=0x5c000000
RELOC_SLACK=0x200000
LOAD_SIZE=0x7c00000
KERNEL_SIZE=0x2dc0000
FDT_SIZE=0x800000
BASE_SOC="i2c@11008000 interrupt-controller@c000000 serial@11002000 snand@11018000 watchdog@10007000"
USB_SOC="syscon@10000000 syscon@10001000 syscon@10006000 t-phy@11e00000 usb@11211000"
DTB_POINTER=0x444f0020
DTB_POINTER_END=0x444f0028
FIT_ALGO=sha256,rsa4096

repo=$(cd "$(dirname "$0")/.." && pwd)
bl=$repo/bootloader/u-boot
out=$1
uboot_git=${2:-https://source.denx.de/u-boot/u-boot.git}
snand_git=${3:-https://github.com/mtk-openwrt/u-boot.git}
cpu_count() {
	cpus=$(nproc)
	if {
		read -r quota period <"$1" &&
			[ "$quota" != max ] && [ "$quota" -gt 0 ] && [ "$period" -gt 0 ]
	} 2>/dev/null; then
		allowed=$((1 + (quota - 1) / period))
		[ "$allowed" -ge "$cpus" ] || cpus=$allowed
	fi
	echo "$cpus"
}

jobs=${OPENDOT_JOBS:-$(cpu_count /sys/fs/cgroup/cpu.max)}
cross=${CROSS_COMPILE:-aarch64-linux-gnu-}

fail() {
	echo "gate failed: $*" >&2
	exit 1
}

absolute() {
	[ -f "$1" ] || fail "no such file: $1"
	echo "$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
}

[ -n "$out" ] || usage
mkdir -p "$out"
out=$(cd "$out" && pwd -P)
[ "$out" != / ] || fail "OUT_DIR must not be the filesystem root"
prod=$out/production
[ ! -L "$prod" ] || fail "refusing a symlink at $prod"
if [ -d "$prod" ]; then
	rm -f "$prod/u-boot-signed.bin" "$prod/u-boot-signed.dtb" "$prod/KEY" "$prod/SHA256SUMS"
	rmdir "$prod" || fail "unexpected files in $prod"
fi
rm -f "$out/u-boot-signed.bin" "$out/u-boot-signed.dtb" "$out/SHA256SUMS-signed" "$out/main-signed.log"

trial_patches=
for p in ${UBOOT_TRIAL_PATCH:-}; do
	trial_patches="$trial_patches $(absolute "$p")" || exit 1
done
fragment_main=
if [ -n "${UBOOT_FRAGMENT:-}" ]; then
	fragment_main=$(absolute "$UBOOT_FRAGMENT") || exit 1
fi

fit_pubkey=
if [ -n "${OPENDOT_FIT_PUBKEY:-}" ]; then
	fit_pubkey=$(absolute "$OPENDOT_FIT_PUBKEY") || exit 1
	case $(basename "$fit_pubkey") in
	*.crt) ;;
	*) fail "OPENDOT_FIT_PUBKEY is not a .crt file: $fit_pubkey" ;;
	esac
fi

if [ -z "$fit_pubkey" ] && [ -n "${OPENDOT_FIT_PUBKEY_SHA256:-}" ]; then
	fail "OPENDOT_FIT_PUBKEY_SHA256 needs OPENDOT_FIT_PUBKEY"
fi
if [ -n "$fit_pubkey" ]; then
	want=${OPENDOT_FIT_PUBKEY_SHA256:-}
	case $want in
	'') fail "OPENDOT_FIT_PUBKEY needs OPENDOT_FIT_PUBKEY_SHA256, the expected modulus SHA-256 (tools/fit-key.sh fingerprint)" ;;
	*[!0-9a-f]*) fail "OPENDOT_FIT_PUBKEY_SHA256 is not lowercase hex: $want" ;;
	esac
	[ ${#want} -eq 64 ] || fail "OPENDOT_FIT_PUBKEY_SHA256 is not 64 hex digits: $want"
	got=$(OPENSSL=openssl "$repo/tools/fit-key.sh" fingerprint "$fit_pubkey") || fail "cannot read the modulus of $fit_pubkey"
	[ "$got" = "$want" ] || fail "$fit_pubkey has modulus SHA-256 $got, not the expected $want"
fi

work=$out/work
rm -rf "$work"
mkdir -p "$work/src"

export TZ=UTC LC_ALL=C KBUILD_BUILD_USER=opendot KBUILD_BUILD_HOST=opendot

hex() {
	printf '0x%08x' "$1"
}

step() {
	echo ">>> $*"
}

step "host tests"
cc -std=c11 -O2 -Wall -Wextra -Werror -I "$bl/src/board/opendot/cannoli" \
	-o "$work/test_opendot_ab" "$bl/tests/test_opendot_ab.c" \
	"$bl/src/board/opendot/cannoli/opendot_ab.c"
"$work/test_opendot_ab"
cc -std=c11 -O2 -Wall -Wextra -Werror -I "$bl/src/board/opendot/cannoli" \
	-o "$work/test_opendot_diag" "$bl/tests/test_opendot_diag.c" \
	"$bl/src/board/opendot/cannoli/opendot_diag.c" \
	"$bl/src/board/opendot/cannoli/opendot_ab.c"
"$work/test_opendot_diag"

step "fetch U-Boot $UBOOT_TAG"
cache=${OPENDOT_SRC_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/opendot}
mirror=$cache/u-boot-$UBOOT_COMMIT.git
if [ ! -d "$mirror" ]; then
	mkdir -p "$cache"
	(
		fill=$(mktemp -d "$cache/fill.XXXXXX")
		trap 'rm -rf "$fill"' EXIT
		git init -q --bare "$fill"
		git --git-dir="$fill" fetch -q --depth 1 -- "$uboot_git" "refs/tags/$UBOOT_TAG:refs/tags/$UBOOT_TAG"
		[ "$(git -C "$fill" rev-parse "refs/tags/$UBOOT_TAG^{commit}")" = "$UBOOT_COMMIT" ] ||
			fail "U-Boot mirror: $UBOOT_TAG is not $UBOOT_COMMIT"
		python3 -c 'import os, sys
try:
    os.rename(sys.argv[1], sys.argv[2])
except OSError:
    if not os.path.isdir(sys.argv[2]):
        raise' "$fill" "$mirror"
	)
fi
git -C "$mirror" fsck --no-dangling --no-progress || fail "$mirror is damaged, remove it and build again"
git -c advice.detachedHead=false clone -q --branch "$UBOOT_TAG" "$mirror" "$work/src/u-boot"
[ "$(git -C "$work/src/u-boot" rev-parse HEAD)" = "$UBOOT_COMMIT" ] ||
	fail "U-Boot $UBOOT_TAG is not $UBOOT_COMMIT"

step "fetch mtk-snand $SNAND_COMMIT"
snand=$work/src/mtk-openwrt
git init -q "$snand"
git -C "$snand" remote add origin "$snand_git"
git -C "$snand" fetch -q --depth 1 --filter=blob:none origin "$SNAND_COMMIT"
[ "$(git -C "$snand" rev-parse FETCH_HEAD)" = "$SNAND_COMMIT" ] ||
	fail "mtk-snand is not $SNAND_COMMIT"
git -C "$snand" checkout -q FETCH_HEAD -- drivers/mtd/mtk-snand

SOURCE_DATE_EPOCH=$(git -C "$work/src/u-boot" log -1 --format=%ct)
export SOURCE_DATE_EPOCH

build() {
	name=$1
	shift
	ub=$work/$name
	log=$out/$name.log

	step "build $name"
	cp -R "$work/src/u-boot" "$ub"
	cp -R "$snand/drivers/mtd/mtk-snand" "$ub/drivers/mtd/"
	cp -R "$bl/src/." "$ub/"
	cp "$bl"/dts/*.dts "$ub/arch/arm/dts/"
	cp "$bl/configs/opendot_cannoli_defconfig" "$ub/configs/"
	for p in "$bl"/patches/*.patch $trial_patches; do
		git -C "$ub" apply --whitespace=nowarn "$p"
	done
	: >"$ub/.scmversion"

	make -C "$ub" CROSS_COMPILE="$cross" opendot_cannoli_defconfig >"$log" 2>&1
	if [ $# -gt 0 ]; then
		for f in "$@"; do
			cat "$f"
		done >>"$ub/.config"
		make -C "$ub" CROSS_COMPILE="$cross" olddefconfig >>"$log" 2>&1
		for f in "$@"; do
			grep -v '^$' "$f" | while IFS= read -r line; do
				grep -qxF "$line" "$ub/.config" ||
					fail "fragment line not in .config: $line"
			done
		done
	fi
	make -C "$ub" -j"$jobs" CROSS_COMPILE="$cross" </dev/null >>"$log" 2>&1 || {
		tail -60 "$log" >&2
		exit 1
	}
}

symbol() {
	"${cross}nm" "$1" | awk -v s="$2" '$3 == s { print "0x" $1; exit }'
}

intersects() {
	[ "$(($1))" -lt "$(($4))" ] && [ "$(($3))" -lt "$(($2))" ]
}

config_value() {
	sed -n "s/^CONFIG_$2=//p" "$1/.config"
}

config_hex() {
	v=$(config_value "$1" "$2")
	case $v in
	0x[0-9a-fA-F]*) echo "$v" ;;
	*) fail "$1: CONFIG_$2 is not a hex value: '$v'" ;;
	esac
}

env_addr() {
	v=$(sed -n "s/^.*\"$2=\(0x[0-9a-fA-F]*\)\\\\0\".*$/\1/p" "$1/include/configs/mt8519.h")
	[ "$(echo "$v" | wc -w)" -eq 1 ] || fail "$1: $2 not found once in mt8519.h"
	echo "$v"
}

early_stack_top() {
	ub=$1
	grep -qx 'CONFIG_INIT_SP_RELATIVE=y' "$ub/.config" ||
		fail "$ub: CONFIG_INIT_SP_RELATIVE is not y"
	sp_offset=$(config_hex "$ub" SYS_INIT_SP_BSS_OFFSET) || exit 1
	bss_start=$(symbol "$ub/u-boot" __bss_start)
	[ -n "$bss_start" ] || fail "$ub: no __bss_start"
	hex $((bss_start + sp_offset))
}

gate_entry() {
	ub=$1
	entry=$("${cross}readelf" -h "$ub/u-boot" | awk '/Entry point address/ { print $4 }')
	[ "$((entry))" -eq "$((TEXT_BASE))" ] || fail "$ub: ELF entry $entry"
	start=$(symbol "$ub/u-boot" _start)
	[ -n "$start" ] && [ "$((start))" -eq "$((TEXT_BASE))" ] ||
		fail "$ub: _start at $start"
	word=0x$(od -An -tx4 -N4 "$ub/u-boot.bin" | tr -d ' ')
	[ "$((word & 0xfc000000))" -eq "$((0x14000000))" ] ||
		fail "$ub: first word $word is not a branch"
	[ "$((word & 0x02000000))" -eq 0 ] || fail "$ub: first word $word branches backwards"
	target=$(((word & 0x03ffffff) * 4))
	size=$(wc -c <"$ub/u-boot.bin")
	[ "$target" -ge 64 ] && [ "$target" -lt "$size" ] ||
		fail "$ub: first branch target $(hex "$target") is not past the 64-byte Image header inside u-boot.bin"
	magic=$(od -An -c -j56 -N4 "$ub/u-boot.bin" | tr -d ' ')
	[ "$magic" = "ARMd" ] || fail "$ub: no arm64 Image magic"
	echo "entry $entry, first word $word branches to _start + $(hex "$target"), past the Image header"
}

gate_size() {
	ub=$1
	size=$(wc -c <"$ub/u-boot.bin")
	[ "$size" -le "$SIZE_LIMIT" ] || fail "$ub: u-boot.bin is $size B"
	bss_start=$(symbol "$ub/u-boot" __bss_start)
	bss_end=$(symbol "$ub/u-boot" __bss_end)
	[ -n "$bss_start" ] && [ -n "$bss_end" ] || fail "$ub: no BSS symbols"
	[ "$((bss_end))" -lt "$((BSS_LIMIT))" ] || fail "$ub: __bss_end $bss_end"
	early_top=$(early_stack_top "$ub") || exit 1
	[ "$((early_top))" -lt "$((EARLY_STACK_LIMIT))" ] ||
		fail "$ub: early stack top $early_top"
	echo "u-boot.bin $size B (limit $SIZE_LIMIT), __bss_end $bss_end, INIT_SP_RELATIVE, early stack top $early_top"
}

gate_dtb() {
	ub=$1
	extra_soc=$2
	dtb=$ub/u-boot.dtb
	dtb_size=$(wc -c <"$dtb")
	tail -c "$dtb_size" "$ub/u-boot.bin" | cmp -s - "$dtb" ||
		fail "$ub: u-boot.dtb is not the tail of u-boot.bin"

	nand=/soc/snand@11018000
	[ "$(fdtget -t s "$dtb" "$nand" reg-names)" = "nfi ecc" ] ||
		fail "snand reg-names"
	[ "$(fdtget -t s "$dtb" "$nand/partitions" compatible)" = fixed-partitions ] ||
		fail "snand partitions are not fixed-partitions"
	parts=$(fdtget -l "$dtb" "$nand/partitions" | sort | tr '\n' ' ')
	[ "$parts" = "partition@0 partition@100000 partition@140000 partition@200000 partition@240000 partition@300000 partition@340000 partition@40000 " ] ||
		fail "partitions: $parts"
	for p in $parts; do
		fdtget -p "$dtb" "$nand/partitions/$p" | grep -qx read-only ||
			fail "$p is not read-only"
	done
	[ "$(fdtget -t s "$dtb" "$nand/partitions/partition@340000" label)" = ubi0 ] ||
		fail "partition@340000 is not ubi0"

	for n in /soc /oscillator-26m /soc/serial@11002000; do
		fdtget -p "$dtb" "$n" | grep -qx bootph-all || fail "$n has no bootph-all"
	done
	soc=$(fdtget -l "$dtb" /soc | sort | tr '\n' ' ')
	expected=$(printf '%s\n' $BASE_SOC $extra_soc | sort | tr '\n' ' ')
	[ "$soc" = "$expected" ] || fail "soc nodes: $soc"
	for n in $soc; do
		status=$(fdtget -t s -d okay "$dtb" "/soc/$n" status)
		[ "$status" = okay ] || fail "/soc/$n status $status"
	done

	reserved=$(fdtget -l "$dtb" /reserved-memory | tr '\n' ' ')
	[ "$reserved" = "atf-logbuf@42fc0000 atf@43000000 optee@43040000 mboot-params@44400000 ramoops@44410000 minidump@444f0000 mrdump-cb@44500000 kedump@44502000 tinysys@48000000 tinysys-ipc-rx@480e0000 tinysys-ipc-tx@480f0000 adsp@50000000 " ] ||
		fail "reserved-memory: $reserved"
	for r in $reserved; do
		fdtget -p "$dtb" "/reserved-memory/$r" | grep -qx no-map || fail "$r is not no-map"
	done
	echo "DTB appended, 8 read-only fixed-partitions, ubi0 read-only, nfi/ecc, bootph-all, 12 no-map reserved regions, /soc: $soc"
}

gate_usb_dtb() {
	ub=$1
	dtb=$ub/u-boot.dtb
	usb=/soc/usb@11211000
	fdtget -t s "$dtb" "$usb" compatible | tr ' ' '\n' | grep -qx mediatek,mtu3 ||
		fail "$usb is not mediatek,mtu3"
	[ "$(fdtget -t s "$dtb" "$usb" reg-names)" = "mac ippc" ] || fail "$usb reg-names"
	[ "$(fdtget -t s "$dtb" "$usb" dr_mode)" = peripheral ] || fail "$usb dr_mode"
	[ "$(fdtget -t s "$dtb" "$usb" maximum-speed)" = high-speed ] || fail "$usb maximum-speed"
	fdtget -p "$dtb" "$usb" | grep -qx mediatek,force-vbus || fail "$usb has no mediatek,force-vbus"
	fdtget -p "$dtb" "$usb" | grep -qx power-domains || fail "$usb has no power-domains"
	fdtget -t s "$dtb" /soc/t-phy@11e00000 compatible | tr ' ' '\n' | grep -qx mediatek,generic-tphy-v2 ||
		fail "t-phy is not mediatek,generic-tphy-v2"
	[ "$(fdtget -t s "$dtb" /soc/syscon@10006000/power-controller compatible)" = mediatek,mt8519-power-controller ] ||
		fail "no mediatek,mt8519-power-controller"
	[ "$(fdtget -t u "$dtb" /soc/syscon@10006000/power-controller/power-domain@7 reg)" = 7 ] ||
		fail "no SSUSBX power domain"
	echo "mtu3 peripheral, high-speed, force-vbus, SSUSBX power domain, generic-tphy-v2"
}

gate_i2c4_dtb() {
	ub=$1
	dtb=$ub/u-boot.dtb
	[ "$(fdtget -t s "$dtb" /soc/i2c@11008000 compatible)" = mediatek,mt8519-i2c ] ||
		fail "$ub: i2c4 is not mediatek,mt8519-i2c"
	[ "$(fdtget -t s "$dtb" /soc/i2c@11008000 clock-names)" = "main dma" ] ||
		fail "$ub: i2c4 clock-names"
	[ "$(fdtget -t s "$dtb" /aliases i2c4)" = /soc/i2c@11008000 ] || fail "$ub: no i2c4 alias"
	[ "$(fdtget -t x "$dtb" /soc/i2c@11008000 clocks | cut -d' ' -f1)" = "$(fdtget -t x "$dtb" /oscillator-i2c-pwr phandle)" ] ||
		fail "$ub: i2c4 main clock is not the i2c_pwr_sel stand-in"
	[ "$(fdtget -t s "$dtb" /oscillator-i2c-pwr clock-output-names)" = univpll3_d4 ] ||
		fail "$ub: i2c_pwr_sel stand-in is not univpll3_d4"
	src_hz=$(sed -n 's/^#define OD_I2C4_SRC_HZ \([0-9][0-9]*\)U$/\1/p' "$ub/board/opendot/cannoli/cannoli.h")
	[ -n "$src_hz" ] || fail "$ub: no OD_I2C4_SRC_HZ in cannoli.h"
	[ "$(fdtget -t u "$dtb" /oscillator-i2c-pwr clock-frequency)" = "$src_hz" ] ||
		fail "$ub: i2c_pwr_sel stand-in is not OD_I2C4_SRC_HZ ($src_hz Hz)"
}

gate_main() {
	ub=$1
	for s in CLK DM_I2C SYS_I2C_MTK OF_BOARD_SETUP GZIP FIT SHA256 CMD_BOOTM CMD_BOOTI; do
		grep -qx "CONFIG_$s=y" "$ub/.config" || fail "$ub: CONFIG_$s is not y"
	done
	for line in 'CONFIG_BOOTDELAY=-2' 'CONFIG_AUTOBOOT_KEYED=y' '# CONFIG_AUTOBOOT_KEYED_CTRLC is not set' 'CONFIG_AUTOBOOT_STOP_STR=""' 'CONFIG_AUTOBOOT_DELAY_STR=""' 'CONFIG_SYS_BOOTM_LEN=0x8000000'; do
		grep -qxF "$line" "$ub/.config" || fail "$ub: missing '$line'"
	done
	bad=$(grep -E '^CONFIG_(CMD_I2C|USB_FUNCTION_FASTBOOT|FASTBOOT_OEM_BOARD|AUTOBOOT_KEYED_CTRLC|AUTOBOOT_ENCRYPTION|AUTOBOOT_MENU_SHOW|USE_BOOTCOMMAND)=' "$ub/.config" || true)
	[ -z "$bad" ] || fail "$ub: forbidden options: $bad"
	fdtget -l "$ub/u-boot.dtb" / >"$work/root-main.txt" || fail "$ub: cannot list the control DTB root"
	! grep -qx signature "$work/root-main.txt" || fail "$ub: control DTB has a /signature node"
	gate_i2c4_dtb "$ub"
	"${cross}nm" "$ub/u-boot" | awk '{ print $3 }' >"$work/nm-main.txt"
	grep -qx _u_boot_list_2_driver_2_mtk_i2c "$work/nm-main.txt" || fail "$ub: mtk_i2c is not linked"
	for s in 'OpenDot: I2C4 clocks off, Vol+ released' /soc/watchdog@10007000/reboot-mode-opendot /soc/watchdog@10007000/bootstate opendot,fail-count opendot,el opendot,cntfrq 'opendot-telemetry 1' 'bootm ${loadaddr}; reset'; do
		grep -aqF "$s" "$ub/u-boot.bin" || fail "$ub: '$s' not in u-boot.bin"
	done
	for s in opendot-phase1 opendot-phase2 opendot-phase3 opendot_telem; do
		! grep -aqF "$s" "$ub/u-boot.bin" || fail "$ub: carries the USB build string '$s'"
	done
	echo "I2C4 with mtk_i2c and the univpll3_d4 stand-in at OD_I2C4_SRC_HZ ($src_hz Hz), Vol+ behind the I2C4 clock guard, no CMD_I2C, BOOTDELAY=-2 keyed without Ctrl-C, GZIP, FIT with SHA256 and no /signature node, bootm and booti, SYS_BOOTM_LEN 0x8000000, bootcmd 'bootm \${loadaddr}; reset', RAM telemetry linked without the USB identities or opendot_telem, ft_board_setup enables reboot-mode-opendot and bootstate and writes opendot,el and opendot,cntfrq"
}

gate_phase1() {
	ub=$1
	bad=$(grep -E '^CONFIG_(MTK_SPI_NAND|MTD_UBI|DM_I2C|SYS_I2C_MTK|FASTBOOT_FLASH|FASTBOOT_OEM_RUN|FASTBOOT_UUU_SUPPORT)=y' "$ub/.config" || true)
	[ -z "$bad" ] || fail "$ub: forbidden options: $bad"
	grep -qx '# CONFIG_FASTBOOT_FLASH is not set' "$ub/.config" || fail "$ub: FASTBOOT_FLASH is not explicitly off"
	for s in USB_FUNCTION_FASTBOOT CMD_FASTBOOT USB_MTU3_GADGET PHY_MTK_TPHY MT8519_POWER_DOMAIN; do
		grep -qx "CONFIG_$s=y" "$ub/.config" || fail "$ub: CONFIG_$s is not y"
	done
	"${cross}nm" "$ub/u-boot" | awk '{ print $3 }' >"$work/nm-phase1.txt"
	bad=$(grep -E '^(mtk_snand_|ubi_|bcb_store|fastboot_(mmc|nand|block|spi_flash)_|fb_(mmc|nand)_)' "$work/nm-phase1.txt" | sort -u | tr '\n' ' ' || true)
	[ -z "$bad" ] || fail "$ub: NAND, UBI or fastboot storage symbols: $bad"
	grep -aq 'opendot-telemetry 1' "$ub/u-boot.bin" || fail "$ub: no telemetry record format in u-boot.bin"
	! grep -aq 'opendot-phase2' "$ub/u-boot.bin" || fail "$ub: carries the Phase 2 identity"
	echo "no SPI-NAND, no UBI, no I2C, no fastboot flash/erase/oem run/UUU, no NAND/UBI/fastboot storage symbols, telemetry linked"
}

gate_phase2() {
	ub=$1
	variant=$2
	serial=$3
	dtb=$ub/u-boot.dtb
	bad=$(grep -E '^CONFIG_(FASTBOOT_FLASH|FASTBOOT_OEM_RUN|FASTBOOT_UUU_SUPPORT|FASTBOOT_CMD_OEM_FORMAT|FASTBOOT_CMD_OEM_PARTCONF|FASTBOOT_CMD_OEM_BOOTBUS|FASTBOOT_CMD_OEM_CONSOLE|CONSOLE_RECORD_INIT_F|CMD_I2C|AUTOBOOT_KEYED_CTRLC)=y' "$ub/.config" || true)
	[ -z "$bad" ] || fail "$ub: forbidden options: $bad"
	for line in '# CONFIG_FASTBOOT_FLASH is not set' 'CONFIG_BOOTDELAY=-2' 'CONFIG_AUTOBOOT_KEYED=y' '# CONFIG_AUTOBOOT_KEYED_CTRLC is not set'; do
		grep -qxF "$line" "$ub/.config" || fail "$ub: missing '$line'"
	done
	for s in USB_FUNCTION_FASTBOOT CMD_FASTBOOT USB_MTU3_GADGET PHY_MTK_TPHY MT8519_POWER_DOMAIN FASTBOOT_OEM_BOARD MTK_SPI_NAND MTD_UBI SHA256 DM_I2C SYS_I2C_MTK CONSOLE_RECORD; do
		grep -qx "CONFIG_$s=y" "$ub/.config" || fail "$ub: CONFIG_$s is not y"
	done
	"${cross}nm" "$ub/u-boot" | awk '{ print $3 }' >"$work/nm-phase2.txt"
	bad=$(grep -E '^(bcb_store|fastboot_(mmc|nand|block|spi_flash)_|fb_(mmc|nand)_)' "$work/nm-phase2.txt" | sort -u | tr '\n' ' ' || true)
	[ -z "$bad" ] || fail "$ub: fastboot storage symbols: $bad"
	for s in 'opendot-telemetry 1' "$variant" "$serial" 'opendot-ubi-sha1' 'opendot-pstore' 'nonrst-set' 'wdt-timeout'; do
		grep -aqF "$s" "$ub/u-boot.bin" || fail "$ub: '$s' not in u-boot.bin"
	done
	for s in opendot-phase1 opendot-phase2 opendot-phase3; do
		[ "$s" = "$serial" ] || ! grep -aqF "$s" "$ub/u-boot.bin" ||
			fail "$ub: carries the identity $s"
	done
	gate_i2c4_dtb "$ub"
	echo "fastboot boot-only plus board OEM, no flash/erase/oem run/console/format/UUU, BOOTDELAY=-2 keyed without Ctrl-C, read-only SPI-NAND and UBI without CMD_UBI, I2C4 with the univpll3_d4 stand-in at OD_I2C4_SRC_HZ ($src_hz Hz), $variant identity $serial linked"
}

gate_no_el3() {
	ub=$1
	for s in ab-dryrun ab-chosen opendot-ab; do
		! grep -aqF "$s" "$ub/u-boot.bin" || fail "$ub: carries the Phase 3 hook '$s'"
	done
	bad=$(grep -E '^CONFIG_(ARMV8_PSCI|MT8519_EL3_LINUX|GICV2|GICV3|GICV3_SUPPORT_GIC600|ARMV8_MULTIENTRY|ARMV8_SPIN_TABLE)=y' "$ub/.config" || true)
	[ -z "$bad" ] || fail "$ub: EL3 handoff options: $bad"
	bad=$("${cross}nm" "$ub/u-boot" | awk '{ print $3 }' | grep -E '^(el3_exception_vectors|psci_setup_vectors|gic_init_secure|gic_init_secure_percpu|_u_boot_list_2_cmd_2_opendot_fit_addr)$' | tr '\n' ' ' || true)
	[ -z "$bad" ] || fail "$ub: EL3 handoff symbols: $bad"
	echo "no ARMV8_PSCI, no GICv3 secure init, no EL3 vectors, no opendot_fit_addr, no ab-dryrun, ab-chosen or opendot-ab"
}

config_lines() {
	grep -E '^(CONFIG_[A-Za-z0-9_]+=|# CONFIG_[A-Za-z0-9_]+ is not set$)' "$1/.config" | sort
}

gate_phase3() {
	ub=$1
	base=$2
	dtb=$ub/u-boot.dtb
	for s in EXPERT ARMV8_PSCI MT8519_EL3_LINUX GICV3 GICV3_SUPPORT_GIC600 GZIP FIT SHA256 CMD_BOOTM CMD_BOOTI; do
		grep -qx "CONFIG_$s=y" "$ub/.config" || fail "$ub: CONFIG_$s is not y"
	done
	bad=$(grep -E '^CONFIG_(ARMV8_PSCI_RELOCATE|ARMV8_SECURE_BASE|ARMV8_MULTIENTRY|ARMV8_SPIN_TABLE|ARMV8_SWITCH_TO_EL1|ARMV8_EA_EL3_FIRST|SKIP_LOWLEVEL_INIT|OPTEE_LIB)=' "$ub/.config" || true)
	[ -z "$bad" ] || fail "$ub: forbidden options: $bad"
	config_lines "$base" >"$work/config-base.txt"
	config_lines "$ub" >"$work/config-phase3.txt"
	delta=$({
		comm -23 "$work/config-base.txt" "$work/config-phase3.txt" | sed 's/^/-/'
		comm -13 "$work/config-base.txt" "$work/config-phase3.txt" | sed 's/^/+/'
	} | sort)
	expected=$(printf '%s\n' \
		'-# CONFIG_ARMV8_PSCI is not set' \
		'-# CONFIG_GICV3_SUPPORT_GIC600 is not set' \
		'+CONFIG_ARMV8_PSCI=y' \
		'+CONFIG_ARMV8_PSCI_CPUS_PER_CLUSTER=0' \
		'+CONFIG_ARMV8_PSCI_NR_CPUS=4' \
		'+CONFIG_GICV3=y' \
		'+CONFIG_GICV3_SUPPORT_GIC600=y' \
		'+CONFIG_MT8519_EL3_LINUX=y' | sort)
	[ "$delta" = "$expected" ] ||
		fail "$ub: .config differs from $base beyond the EL3 handoff: $(echo "$delta" | tr '\n' ' ')"
	bootm_len=$(config_hex "$ub" SYS_BOOTM_LEN) || exit 1
	[ "$((bootm_len))" -ge "$((0x4000000))" ] || fail "$ub: SYS_BOOTM_LEN $bootm_len is below 64 MiB"
	"${cross}nm" "$ub/u-boot" >"$work/nm-phase3.txt"
	for s in el3_exception_vectors psci_setup_vectors gic_init_secure gic_init_secure_percpu; do
		awk -v s="$s" '$3 == s { f = 1 } END { exit !f }' "$work/nm-phase3.txt" || fail "$ub: no $s"
	done
	for s in lowlevel_init armv8_switch_to_el2_prep; do
		awk -v s="$s" '$3 == s && $2 == "T" { f = 1 } END { exit !f }' "$work/nm-phase3.txt" ||
			fail "$ub: $s is not the strong MT8519 definition"
	done
	! awk '$3 == "psci_update_dt" && $2 ~ /^[VvWw]$/ { f = 1 } END { exit !f }' "$work/nm-phase3.txt" ||
		fail "$ub: psci_update_dt is the weak default"
	! awk '$3 == "fdt_psci" || index($3, "fdt_psci.") == 1 { f = 1 } END { exit !f }' "$work/nm-phase3.txt" ||
		fail "$ub: fdt_psci of the weak psci_update_dt is linked"
	! grep -aqF "couldn't find /cpus" "$ub/u-boot.bin" ||
		fail "$ub: the fdt_psci body of the weak psci_update_dt is linked"
	grep -aqF /firmware/optee "$ub/u-boot.bin" || fail "$ub: the MT8519 psci_update_dt is not linked"
	awk '$3 == "_u_boot_list_2_cmd_2_opendot_fit_addr" { f = 1 } END { exit !f }' "$work/nm-phase3.txt" ||
		fail "$ub: no opendot_fit_addr command"
	grep -aqF 'opendot_fit_addr; bootm ${od_fit}' "$ub/u-boot.bin" || fail "$ub: no fastboot_bootcmd for a boot image"
	grep -qx CONFIG_OF_BOARD_SETUP=y "$ub/.config" || fail "$ub: CONFIG_OF_BOARD_SETUP is not y"
	for s in ab-dryrun ab-chosen opendot-ab chosen=off ab-dryrun-done /soc/watchdog@10007000/reboot-mode-opendot /soc/watchdog@10007000/bootstate opendot,el opendot,cntfrq; do
		grep -aqF "$s" "$ub/u-boot.bin" || fail "$ub: '$s' not in u-boot.bin"
	done
	secure_start=$(symbol "$ub/u-boot" __secure_start)
	secure_end=$(symbol "$ub/u-boot" __secure_end)
	[ -n "$secure_start" ] && [ -n "$secure_end" ] || fail "$ub: no secure section symbols"
	[ "$((secure_start & 0xfff))" -eq 0 ] && [ "$((secure_end & 0xfff))" -eq 0 ] &&
		[ "$((secure_start))" -lt "$((secure_end))" ] ||
		fail "$ub: secure section [$secure_start, $secure_end) is not page-aligned"
	fdtget -l "$dtb" / >"$work/root-phase3.txt" || fail "$ub: cannot list the control DTB root"
	! grep -qx signature "$work/root-phase3.txt" || fail "$ub: control DTB has a /signature node"
	echo "ARMV8_PSCI with the secure section [$secure_start, $secure_end) in U-Boot's DRAM image, EL3-only GICv3 (GIC-600) lowlevel_init, MDCR_EL3 cleared before the EL2 drop, MT8519 psci_update_dt without the weak default or fdt_psci, SYS_BOOTM_LEN $bootm_len, unsigned FIT accepted with hashes, fastboot_bootcmd boots the FIT inside a checked boot image header, ab-dryrun, ab-chosen and opendot-ab linked, ft_board_setup enables reboot-mode-opendot and bootstate, .config is $(basename "$base") plus exactly: $(echo "$expected" | tr '\n' ' ')"
}

le64_bytes() {
	i=0
	while [ "$i" -lt 8 ]; do
		printf "\\$(printf '%03o' $(($1 >> (i * 8) & 255)))"
		i=$((i + 1))
	done
}

arm64_image() {
	{
		le64_bytes 0
		le64_bytes "$2"
		le64_bytes 4096
		le64_bytes "$3"
		le64_bytes 0
		le64_bytes 0
		le64_bytes 0
		printf 'ARMd\000\000\000\000'
		head -c 4032 /dev/zero
	} >"$1"
}

gate_ram_linux_fit() {
	ub=$1
	fit=$work/fit
	mkdir -p "$fit"
	tools_path=$ub/tools:$ub/scripts/dtc:$PATH
	arm64_image "$fit/Image" 0 10
	PATH=$tools_path sh "$repo/tools/make-ram-linux-fit.sh" --image "$fit/Image" --dtb "$ub/u-boot.dtb" --out "$fit/ram-linux.itb" >"$fit/log" 2>&1 ||
		fail "make-ram-linux-fit.sh failed on a valid Image: $(cat "$fit/log")"
	[ "$(fdtget -t s "$fit/ram-linux.itb" /configurations default)" = conf-1 ] || fail "FIT default is not conf-1"
	[ "$(fdtget -t x "$fit/ram-linux.itb" /images/kernel-1 load)" = 40200000 ] || fail "FIT kernel load is not 0x40200000"
	[ "$(fdtget -t s "$fit/ram-linux.itb" /images/kernel-1 compression)" = gzip ] || fail "FIT kernel is not gzip"
	[ "$(fdtget -t x "$fit/ram-linux.itb" /images/fdt-1 load)" = 46000000 ] || fail "FIT fdt load is not 0x46000000"
	[ "$(fdtget -t x "$fit/ram-linux.itb" /images/ramdisk-1 load)" = 52000000 ] || fail "FIT ramdisk load is not 0x52000000"
	for i in kernel-1 fdt-1 ramdisk-1; do
		[ "$(fdtget -t s "$fit/ram-linux.itb" "/images/$i/hash-1" algo)" = sha256 ] || fail "FIT $i has no sha256"
	done
	PATH=$tools_path sh "$repo/tools/make-ram-linux-fit.sh" --image "$fit/Image" --dtb "$ub/u-boot.dtb" --out "$fit/again.itb" >/dev/null 2>&1 ||
		fail "make-ram-linux-fit.sh failed on its second run"
	cmp -s "$fit/ram-linux.itb" "$fit/again.itb" || fail "two FITs from the same inputs differ"
	for bad in "0x80000 10" "0 2" "0 0"; do
		set -- $bad
		arm64_image "$fit/bad" "$1" "$2"
		! PATH=$tools_path sh "$repo/tools/make-ram-linux-fit.sh" --image "$fit/bad" --dtb "$ub/u-boot.dtb" --out "$fit/bad.itb" >/dev/null 2>&1 ||
			fail "make-ram-linux-fit.sh accepted text_offset $1 flags $2"
	done
	"$ub/tools/dumpimage" -T flat_dt -p 2 -o "$fit/plain.cpio.gz" "$fit/ram-linux.itb" >/dev/null || fail "no ramdisk in the FIT"
	gzip -dc "$fit/plain.cpio.gz" >"$fit/plain.cpio" || fail "the FIT ramdisk is not gzip"
	for s in keepalive sysrq-trigger 'reboot -f' ubiupdatevol; do
		! grep -aqF "$s" "$fit/plain.cpio" || fail "the overlay without --deadman or --extra-bin carries '$s'"
	done
	printf 'opendot-extra-bin\n' >"$fit/extra"
	for f in deadman.itb deadman-again.itb; do
		PATH=$tools_path sh "$repo/tools/make-ram-linux-fit.sh" --image "$fit/Image" --dtb "$ub/u-boot.dtb" --out "$fit/$f" --deadman 300 --extra-bin "$fit/extra:/usr/sbin/ubiupdatevol" >"$fit/log" 2>&1 ||
			fail "make-ram-linux-fit.sh failed with --deadman and --extra-bin: $(cat "$fit/log")"
	done
	cmp -s "$fit/deadman.itb" "$fit/deadman-again.itb" || fail "two FITs with --deadman and --extra-bin differ"
	"$ub/tools/dumpimage" -T flat_dt -p 2 -o "$fit/overlay.cpio.gz" "$fit/deadman.itb" >/dev/null || fail "no ramdisk in the --deadman FIT"
	gzip -dc "$fit/overlay.cpio.gz" >"$fit/overlay.cpio" || fail "the --deadman FIT ramdisk is not gzip"
	for s in 'sleep 300' '[ -e /keepalive ] && exit 0' 'echo b > /proc/sysrq-trigger' "run ': > /keepalive' to stay" opendot-extra-bin; do
		grep -aqF "$s" "$fit/overlay.cpio" || fail "the --deadman overlay has no '$s'"
	done
	for s in 'reboot -f' /tmp/keepalive 'mkdir -p /tmp' touch; do
		! grep -aqF "$s" "$fit/overlay.cpio" || fail "the --deadman overlay carries '$s'"
	done
	for e in '000041ED[0-9A-F]{72}00000004[0-9A-F]{8}usr' '000041ED[0-9A-F]{72}00000009[0-9A-F]{8}usr/sbin' '000081ED[0-9A-F]{32}00000012[0-9A-F]{32}00000016[0-9A-F]{8}usr/sbin/ubiupdatevol'; do
		grep -aqE "070701[0-9A-F]{8}$e" "$fit/overlay.cpio" || fail "the --extra-bin overlay has no newc entry $e"
	done
	printf 'void _start(void) { for (;;) ; }\n' >"$fit/static.c"
	printf 'int od_libc(void) { return 0; }\n' >"$fit/lib.c"
	printf 'int od_libc(void);\nvoid _start(void) { od_libc(); for (;;) ; }\n' >"$fit/dynamic.c"
	"${cross}gcc" -nostdlib -static -no-pie -o "$fit/elf-static" "$fit/static.c" || fail "cannot build the static ELF fixture"
	for l in libc libz; do
		"${cross}gcc" -nostdlib -shared -fPIC -Wl,-soname,$l.so -o "$fit/$l.so" "$fit/lib.c" || fail "cannot build the $l.so fixture"
	done
	"${cross}gcc" -nostdlib -fPIE -pie -Wl,--dynamic-linker=/lib/ld-musl-aarch64.so.1 -Wl,--no-as-needed -o "$fit/elf-musl" "$fit/dynamic.c" "$fit/libc.so" ||
		fail "cannot build the musl ELF fixture"
	"${cross}gcc" -nostdlib -fPIE -pie -Wl,--dynamic-linker=/lib/ld-musl-aarch64.so.1 -Wl,--no-as-needed -o "$fit/elf-libz" "$fit/dynamic.c" "$fit/libc.so" "$fit/libz.so" ||
		fail "cannot build the libz ELF fixture"
	"${cross}gcc" -nostdlib -fPIE -pie -Wl,--dynamic-linker=/lib/ld-linux-aarch64.so.1 -Wl,--no-as-needed -o "$fit/elf-glibc" "$fit/dynamic.c" "$fit/libc.so" ||
		fail "cannot build the glibc ELF fixture"
	PATH=$tools_path sh "$repo/tools/make-ram-linux-fit.sh" --image "$fit/Image" --dtb "$ub/u-boot.dtb" --out "$fit/elf.itb" --extra-bin "$fit/elf-static:/usr/sbin/static" --extra-bin "$fit/elf-musl:/usr/sbin/musl" >"$fit/log" 2>&1 ||
		fail "make-ram-linux-fit.sh refused a static or musl libc.so-only ELF: $(cat "$fit/log")"
	for bad in "--deadman 1x" "--deadman -1" "--deadman 030" "--deadman 1" "--deadman 29" "--deadman 86401" "--deadman 999999999999999999999" "--extra-bin $fit/extra:usr/sbin/x" "--extra-bin $fit/extra:/usr/../x" "--extra-bin $fit/extra:/init" "--extra-bin $fit/extra:/init/x" "--extra-bin $fit/extra:/usr/sbin/" "--extra-bin $fit/missing:/usr/sbin/x" "--extra-bin $fit/extra:/usr/sbin/x --extra-bin $fit/extra:/usr/sbin/x" "--extra-bin $fit/extra:/usr/sbin --extra-bin $fit/extra:/usr/sbin/x" "--extra-bin $fit/extra:/usr/sbin/x --extra-bin $fit/extra:/usr/sbin" "--extra-bin $fit/elf-libz:/usr/sbin/x" "--extra-bin $fit/elf-glibc:/usr/sbin/x" "--extra-bin $ub/tools/mkimage:/usr/sbin/x"; do
		! PATH=$tools_path sh "$repo/tools/make-ram-linux-fit.sh" --image "$fit/Image" --dtb "$ub/u-boot.dtb" --out "$fit/bad.itb" $bad >/dev/null 2>&1 ||
			fail "make-ram-linux-fit.sh accepted $bad"
	done
	echo "make-ram-linux-fit.sh with the built mkimage: conf-1, kernel gzip at 0x40200000, fdt at 0x46000000, ramdisk at 0x52000000, SHA-256 on each, reproducible; rejects text_offset 0x80000 and flags without bit 3; --deadman 300 adds the /keepalive timer with a sysrq reset to /init, --extra-bin packs usr, usr/sbin (0755) and usr/sbin/ubiupdatevol (0100755), both reproducible, and takes a static ELF and a musl ELF that needs only libc.so; rejects --deadman outside 0 and 30 to 86400, bad, repeated and colliding guest paths, and ELFs needing another interpreter or library"
}

reject_uboot_fit() {
	what=$1
	reason=$2
	shift 2
	rm -f "$fit/bad.img"
	! sh "$pack" "$@" --out "$fit/bad.img" >"$fit/log" 2>&1 || fail "pack-uboot-fit.sh accepted $what"
	grep -qF "$reason" "$fit/log" || fail "pack-uboot-fit.sh rejected $what for another reason: $(cat "$fit/log")"
	[ ! -e "$fit/bad.img" ] || fail "pack-uboot-fit.sh left an image for $what"
}

pack_uboot_fit() {
	ub=$1
	again=$2
	image=$3
	fit=$work/uboot-fit
	mkdir -p "$fit"
	pack=$repo/tools/pack-uboot-fit.sh
	sh "$pack" --uboot "$ub/u-boot.bin" --mkimage "$ub/tools/mkimage" --out "$fit/$image" >"$fit/log" 2>&1 ||
		fail "pack-uboot-fit.sh failed on $ub/u-boot.bin: $(cat "$fit/log")"
	[ "$(wc -c <"$fit/$image")" -eq "$UBOOT_VOLUME_SIZE" ] || fail "$image is not $UBOOT_VOLUME_SIZE B"
	[ "$(fdtget -t bx "$fit/$image" /configurations/conf-1 anti-rollback-version)" = "0 0 0 2" ] ||
		fail "$image anti-rollback-version is not exactly 2"
	for p in load entry; do
		[ "0x$(fdtget -t x "$fit/$image" /images/kernel-1 "$p")" = "$TEXT_BASE" ] || fail "$image $p is not $TEXT_BASE"
	done
	"$ub/tools/dumpimage" -T flat_dt -p 0 -o "$fit/payload" "$fit/$image" >/dev/null || fail "no payload in $image"
	cmp -s "$fit/payload" "$ub/u-boot.bin" || fail "the $image payload is not $ub/u-boot.bin"
	sh "$pack" --uboot "$again/u-boot.bin" --mkimage "$again/tools/mkimage" --out "$fit/again.img" >/dev/null 2>&1 ||
		fail "pack-uboot-fit.sh failed on $again/u-boot.bin"
	cmp -s "$fit/$image" "$fit/again.img" || fail "the $image FITs of two clean builds differ"
	echo "$image: $UBOOT_VOLUME_SIZE B, anti-rollback-version exactly 2, load and entry $TEXT_BASE, payload identical to $(basename "$ub")/u-boot.bin, identical for two clean builds"
}

gate_uboot_fit() {
	pack_uboot_fit "$1" "$2" u-boot-fit.img
	its=$bl/its/opendot-uboot.its

	while IFS='|' read -r edit reason; do
		sed "$edit" "$its" >"$fit/bad.its"
		! cmp -s "$its" "$fit/bad.its" || fail "'$edit' does not change $its"
		reject_uboot_fit "template edit '$edit'" "$reason" --uboot "$ub/u-boot.bin" --mkimage "$ub/tools/mkimage" --its "$fit/bad.its"
	done <<'EOF'
s/anti-rollback-version = <2>/anti-rollback-version = <1>/|anti-rollback-version is '1'
s/anti-rollback-version = <2>/anti-rollback-version = <3>/|anti-rollback-version is '3'
s/anti-rollback-version = <2>/anti-rollback-version = <2 2>/|anti-rollback-version is '2 2'
s/anti-rollback-version = <2>/anti-rollback-version = [02]/|anti-rollback-version is '2', not '0 0 0 2'
/anti-rollback-version/d|/configurations/conf-1 properties
s/load = <0x44e00000>/load = <0x40200000>/|/images/kernel-1 load is '40200000'
s/entry = <0x44e00000>/entry = <0x44e00040>/|/images/kernel-1 entry is '44e00040'
s/arch = "arm64"/arch = "arm"/|/images/kernel-1 arch is 'arm'
s/os = "linux"/os = "u-boot"/|/images/kernel-1 os is 'u-boot'
s/compression = "none"/compression = "gzip"/|/images/kernel-1 compression is 'gzip'
s/algo = "sha256"/algo = "sha1"/|/images/kernel-1/hash-1 algo is 'sha1'
/hash-1 {/,/};/d|/images/kernel-1 subnodes
EOF
	head -c 4096 /dev/zero >"$fit/not-image"
	reject_uboot_fit "a payload without an Image header" "no arm64 Image header" --uboot "$fit/not-image" --mkimage "$ub/tools/mkimage"
	: >"$fit/empty"
	reject_uboot_fit "an empty payload" "no such u-boot.bin" --uboot "$fit/empty" --mkimage "$ub/tools/mkimage"
	payload=$(wc -c <"$ub/u-boot.bin")
	fit_size=$(od -An -tu1 -j4 -N4 "$fit/u-boot-fit.img" | awk 'NF { print (($1 * 256 + $2) * 256 + $3) * 256 + $4 }')
	largest=$(((UBOOT_VOLUME_SIZE - (fit_size - (payload + 3) / 4 * 4)) / 4 * 4))
	{
		cat "$ub/u-boot.bin"
		head -c "$UBOOT_VOLUME_SIZE" /dev/zero
	} >"$fit/long"
	head -c "$largest" "$fit/long" >"$fit/largest"
	sh "$pack" --uboot "$fit/largest" --mkimage "$ub/tools/mkimage" --out "$fit/largest.img" >"$fit/log" 2>&1 ||
		fail "pack-uboot-fit.sh refused a $largest B payload: $(cat "$fit/log")"
	head -c $((largest + 1)) "$fit/long" >"$fit/oversize"
	reject_uboot_fit "a payload of $((largest + 1)) B" "more than the $UBOOT_VOLUME_SIZE B volume" --uboot "$fit/oversize" --mkimage "$ub/tools/mkimage"
	echo "pack-uboot-fit.sh with the built mkimage: conf-1 with anti-rollback-version exactly 2, kernel-1 arm64, uncompressed, load and entry $TEXT_BASE, SHA-256, payload identical to u-boot.bin, FIT $fit_size B zero-padded to $UBOOT_VOLUME_SIZE B, identical for two clean builds; rejects anti-rollback-version 1, 3, two cells, one byte or none, a wrong load, entry, arch, os, compression or hash algorithm, no hash, a payload without an Image header, an empty payload and one of $((largest + 1)) B, one byte too long"
}

gate_telemetry() {
	ub=$1
	dtb=$ub/u-boot.dtb
	h=$ub/board/opendot/cannoli/telemetry.h
	addr=$(sed -n 's/^#define OD_TELEMETRY_ADDR \(0x[0-9a-fA-F]*\)UL$/\1/p' "$h")
	size=$(sed -n 's/^#define OD_TELEMETRY_SIZE \(0x[0-9a-fA-F]*\)UL$/\1/p' "$h")
	[ -n "$addr" ] && [ -n "$size" ] || fail "$h: no OD_TELEMETRY_ADDR or OD_TELEMETRY_SIZE"
	end=$((addr + size))
	reg=$(fdtget -t x "$dtb" /reserved-memory/minidump@444f0000 reg) || fail "no minidump@444f0000"
	set -- $reg
	[ $# -eq 4 ] || fail "minidump reg is not <base size> with two cells each"
	base=$((0x$1 << 32 | 0x$2))
	limit=$((base + (0x$3 << 32 | 0x$4)))
	[ "$((addr))" -ge "$base" ] && [ "$end" -le "$limit" ] ||
		fail "telemetry [$addr, $(hex "$end")) is outside minidump@444f0000"
	! intersects "$addr" "$end" "$DTB_POINTER" "$DTB_POINTER_END" ||
		fail "telemetry [$addr, $(hex "$end")) intersects the DTB pointer at $DTB_POINTER"
	echo "telemetry record [$addr, $(hex "$end")) inside minidump@444f0000, clear of the DTB pointer at $DTB_POINTER"
}

gate_memory() {
	ub=$1
	dtb=$ub/u-boot.dtb
	bss_end=$(symbol "$ub/u-boot" __bss_end)
	early_top=$(early_stack_top "$ub") || exit 1
	[ "$((early_top))" -gt "$((bss_end))" ] || early_top=$bss_end
	load_addr=$(config_hex "$ub" SYS_LOAD_ADDR) || exit 1
	malloc_len=$(config_hex "$ub" SYS_MALLOC_LEN) || exit 1
	env_size=$(config_hex "$ub" ENV_SIZE) || exit 1
	stack_size=$(config_hex "$ub" STACK_SIZE) || exit 1
	kernel_addr=$(env_addr "$ub" kernel_addr_r) || exit 1
	fdt_addr=$(env_addr "$ub" fdt_addr_r) || exit 1
	ramdisk_addr=$(env_addr "$ub" ramdisk_addr_r) || exit 1
	fb_addr=
	if grep -q '^CONFIG_FASTBOOT_BUF_ADDR=' "$ub/.config"; then
		fb_addr=$(config_hex "$ub" FASTBOOT_BUF_ADDR) || exit 1
		fb_size=$(config_hex "$ub" FASTBOOT_BUF_SIZE) || exit 1
		fb_end=$(hex $((fb_addr + fb_size)))
	fi
	reloc_need=$((malloc_len + env_size + stack_size + bss_end - TEXT_BASE + RELOC_SLACK))
	[ $((RAM_END - reloc_need)) -ge "$((RELOC_BASE))" ] ||
		fail "$ub: relocation needs $(hex "$reloc_need") B, more than [$RELOC_BASE, $RAM_END)"
	windows="u-boot:$TEXT_BASE:$early_top
relocation:$RELOC_BASE:$RAM_END
loadaddr:$load_addr:$(hex $((load_addr + LOAD_SIZE)))
kernel:$kernel_addr:$(hex $((kernel_addr + KERNEL_SIZE)))
fdt:$fdt_addr:$(hex $((fdt_addr + FDT_SIZE)))
initramfs:$ramdisk_addr:$RELOC_BASE"
	if [ -n "$fb_addr" ]; then
		echo "$windows" | while IFS=: read -r what from to; do
			! intersects "$from" "$to" "$fb_addr" "$fb_end" ||
				fail "fastboot buffer [$fb_addr, $fb_end) intersects the $what window [$from, $to)"
		done
		windows="$windows
fastboot:$fb_addr:$fb_end"
	fi
	echo "$windows" | while IFS=: read -r what from to; do
		[ "$((from))" -lt "$((to))" ] || fail "$what window [$from, $to) is empty"
		[ "$((from))" -ge "$((CFG_SDRAM_BASE))" ] && [ "$((to))" -le "$((RAM_END))" ] ||
			fail "$what window [$from, $to) is outside DRAM"
	done
	for r in $(fdtget -l "$dtb" /reserved-memory); do
		reg=$(fdtget -t x "$dtb" "/reserved-memory/$r" reg 2>/dev/null) ||
			fail "$r has no reg"
		set -- $reg
		[ $# -eq 4 ] || fail "$r reg is not <base size> with two cells each"
		base=$((0x$1 << 32 | 0x$2))
		end=$((base + (0x$3 << 32 | 0x$4)))
		echo "$windows" | while IFS=: read -r what from to; do
			! intersects "$from" "$to" "$base" "$end" ||
				fail "$what [$from, $to) intersects $r"
		done
	done
	echo "$windows" | tr '\n' ' '
	echo "clear of reserved-memory; relocation needs $(hex "$reloc_need") B"
}

make_signed() {
	ub=$1
	crt=$2
	signed=$work/main-signed
	name=$(basename "$crt" .crt)
	case $name in
	'' | *[!A-Za-z0-9_-]*) fail "key name '$name' is not [A-Za-z0-9_-]+" ;;
	esac
	rm -rf "$signed"
	mkdir -p "$signed/keys"
	cp "$crt" "$signed/keys/$name.crt"
	cat "$ub/u-boot-nodtb.bin" "$ub/u-boot.dtb" | cmp -s - "$ub/u-boot.bin" ||
		fail "$ub: u-boot.bin is not u-boot-nodtb.bin followed by u-boot.dtb"
	cp "$ub/u-boot.dtb" "$signed/u-boot.dtb"
	"$ub/tools/fdt_add_pubkey" -a "$FIT_ALGO" -k "$signed/keys" -n "$name" -r conf \
		"$signed/u-boot.dtb" >"$signed/fdt_add_pubkey.log" 2>&1 || {
		cat "$signed/fdt_add_pubkey.log" >&2
		fail "fdt_add_pubkey failed"
	}
	cat "$ub/u-boot-nodtb.bin" "$signed/u-boot.dtb" >"$signed/u-boot.bin"
}

gate_signed() {
	ub=$1
	signed=$2
	crt=$3
	name=$(basename "$crt" .crt)
	dtb=$signed/u-boot.dtb
	size=$(wc -c <"$signed/u-boot.bin")
	[ "$size" -le "$SIZE_LIMIT" ] || fail "$signed: u-boot.bin is $size B"
	nodtb=$(wc -c <"$ub/u-boot-nodtb.bin")
	head -c "$nodtb" "$signed/u-boot.bin" | cmp -s - "$ub/u-boot-nodtb.bin" ||
		fail "$signed: code differs from the development build"
	early_top=$(early_stack_top "$ub") || exit 1
	malloc_f=$(config_hex "$ub" SYS_MALLOC_F_LEN) || exit 1
	dtb_end=$((TEXT_BASE + size))
	[ "$dtb_end" -lt $((early_top - malloc_f)) ] ||
		fail "$signed: the control DTB ends at $(hex "$dtb_end"), into the early stack and malloc_f below $early_top"
	[ "$(fdtget -l "$dtb" /signature)" = "key-$name" ] ||
		fail "$signed: /signature is not exactly key-$name"
	key=/signature/key-$name
	[ "$(fdtget -t s "$dtb" "$key" required)" = conf ] || fail "$signed: $key is not required = conf"
	[ "$(fdtget -t s "$dtb" "$key" algo)" = "$FIT_ALGO" ] || fail "$signed: $key algo is not $FIT_ALGO"
	[ "$(fdtget -t s "$dtb" "$key" key-name-hint)" = "$name" ] || fail "$signed: $key key-name-hint"
	[ "$(fdtget -t u "$dtb" "$key" rsa,num-bits)" = 4096 ] || fail "$signed: $key is not RSA-4096"
	! fdtget -p "$dtb" /signature | grep -qx required-mode || fail "$signed: /signature has a required-mode"
	fdtget -t x "$dtb" "$key" rsa,modulus >"$work/modulus.txt" || fail "$signed: cannot read $key rsa,modulus"
	modulus=$(tr ' ' '\n' <"$work/modulus.txt" | while read -r w; do printf '%08x' "0x$w"; done)
	expected=$(openssl x509 -noout -modulus -in "$crt" | sed 's/^Modulus=//' | tr 'A-F' 'a-f')
	[ "$modulus" = "$expected" ] || fail "$signed: $key modulus is not the modulus of $crt"
	cp "$dtb" "$work/signed-stripped.dtb"
	fdtput -r "$work/signed-stripped.dtb" /signature
	dtc -I dtb -O dts -o "$work/signed-stripped.dts" "$work/signed-stripped.dtb" 2>/dev/null
	dtc -I dtb -O dts -o "$work/main.dts" "$ub/u-boot.dtb" 2>/dev/null
	cmp -s "$work/signed-stripped.dts" "$work/main.dts" ||
		fail "$signed: the control DTB differs from the development one in more than /signature"
	fingerprint=$(printf '%s' "$expected" | sha256sum | cut -d' ' -f1)
	[ "$fingerprint" = "$OPENDOT_FIT_PUBKEY_SHA256" ] ||
		fail "$signed: key modulus SHA-256 $fingerprint is not the expected $OPENDOT_FIT_PUBKEY_SHA256"
	echo "u-boot-signed.bin $size B: the development code and control DTB plus /signature/key-$name (required = conf, $FIT_ALGO), DTB ends at $(hex "$dtb_end"); modulus SHA-256 $fingerprint"
}

gate_read_only() {
	ub=$1
	bad=$(grep -E '^CONFIG_(ENV_IS_IN_UBI|ENV_IS_IN_MTD|CMD_SAVEENV|BOOTCOUNT_ENV|CMD_NAND|CMD_MTD|CMD_UBI|CMD_UBIFS|MTD_UBI_FASTMAP|FASTBOOT_FLASH|MTK_SPI_NAND_WRITE|MTD_SPI_NAND|MTD_RAW_NAND)=y' "$ub/.config" || true)
	[ -z "$bad" ] || fail "$ub: forbidden options: $bad"
	"${cross}nm" "$ub/u-boot" >"$work/nm.txt"
	[ "$(wc -l <"$work/nm.txt")" -gt 1000 ] || fail "$ub: symbol table too small"
	bad=$(awk '{ print $3 }' "$work/nm.txt" | grep -E '^(mtk_snand_(do_write_page|write_page|write_page_auto_oob|erase_block|block_markbad|block_markbad_std|block_markbad_mtk|program_load|write_enable|write_fdm|unlock)|mtk_snand_mtd_(write|write_oob|write_data|erase|block_markbad)|do_ubi|ubi_create_volume|ubi_remove_volume|ubi_rename_volumes|ubi_volume_write|ubi_volume_begin_write|ubi_volume_continue_write|ubi_leb_write|ubi_leb_change|ubi_leb_erase|ubi_leb_unmap|ubi_leb_map|do_mtd|do_nand|do_env_save|saveenv)([.].*)?$' || true)
	[ -z "$bad" ] || fail "$ub: forbidden symbols: $bad"
	core=$(awk '{ print $3 }' "$work/nm.txt" | grep -E '^(mtd_write|mtd_write_oob|mtd_erase|mtd_block_markbad|ubi_io_write|ubi_io_sync_erase)([.].*)?$' | tr '\n' ' ' || true)
	echo "no forbidden options or driver/command write symbols; MTD/UBI core entry points present (return -EROFS on read-only MTD): ${core:-none}"
}

build main-a ${fragment_main:+"$fragment_main"}
build main-b ${fragment_main:+"$fragment_main"}
build ram-bringup "$bl/fragments/ram-bringup.config"
build phase1-usb "$bl/fragments/phase1-usb.config"
build phase2-ro-ubi "$bl/fragments/phase2-ro-ubi.config"
build phase3-ram-linux "$bl/fragments/phase2-ro-ubi.config" "$bl/fragments/phase3-ram-linux.config"
build phase3-ram-linux-b "$bl/fragments/phase2-ro-ubi.config" "$bl/fragments/phase3-ram-linux.config"

for v in main-a ram-bringup phase1-usb phase2-ro-ubi phase3-ram-linux; do
	step "gates $v"
	extra_soc=
	[ "$v" = main-a ] || [ "$v" = ram-bringup ] || extra_soc=$USB_SOC
	gate_entry "$work/$v"
	gate_size "$work/$v"
	gate_dtb "$work/$v" "$extra_soc"
	gate_memory "$work/$v"
	gate_read_only "$work/$v"
	[ "$v" = phase3-ram-linux ] || gate_no_el3 "$work/$v"
done

step "gates main-a I2C4, autoboot, telemetry and Linux DT"
gate_main "$work/main-a"
gate_telemetry "$work/main-a"
"$repo/tools/check-uboot-fit-signature.sh" "$work/main-a/.config" "$work/main-a/u-boot-nodtb.bin"

step "gates ram-bringup telemetry"
gate_telemetry "$work/ram-bringup"

step "gates phase1-usb USB"
gate_usb_dtb "$work/phase1-usb"
gate_phase1 "$work/phase1-usb"
gate_telemetry "$work/phase1-usb"

step "gates phase2-ro-ubi USB, NAND, UBI and I2C4"
gate_usb_dtb "$work/phase2-ro-ubi"
gate_phase2 "$work/phase2-ro-ubi" phase2-ro-ubi opendot-phase2
gate_telemetry "$work/phase2-ro-ubi"

step "gates phase3-ram-linux USB, NAND, UBI, I2C4 and EL3 handoff"
gate_usb_dtb "$work/phase3-ram-linux"
gate_phase2 "$work/phase3-ram-linux" phase3-ram-linux opendot-phase3
gate_telemetry "$work/phase3-ram-linux"
gate_phase3 "$work/phase3-ram-linux" "$work/phase2-ro-ubi"
gate_ram_linux_fit "$work/phase3-ram-linux"

grep -qx 'CONFIG_MTK_SPI_NAND=y' "$work/main-a/.config" || fail "main build has no SPI-NAND"
grep -qx 'CONFIG_MTD_UBI=y' "$work/main-a/.config" || fail "main build has no UBI"
for v in main-a phase2-ro-ubi phase3-ram-linux; do
	grep -aqF MT29F4G01ABBFD "$work/$v/u-boot.bin" || fail "$v: no MT29F4G01ABBFD in the SPI-NAND table"
done

step "reproducibility"
cmp "$work/main-a/u-boot.bin" "$work/main-b/u-boot.bin" ||
	fail "two clean builds differ"
echo "main-a and main-b u-boot.bin are identical"
cmp "$work/phase3-ram-linux/u-boot.bin" "$work/phase3-ram-linux-b/u-boot.bin" ||
	fail "two clean phase3-ram-linux builds differ"
echo "phase3-ram-linux and phase3-ram-linux-b u-boot.bin are identical"

step "gates main-a BL2 FIT"
gate_uboot_fit "$work/main-a" "$work/main-b"

step "gates phase3-ram-linux BL2 FIT"
pack_uboot_fit "$work/phase3-ram-linux" "$work/phase3-ram-linux-b" u-boot-phase3-ram-linux-fit.img

if [ -n "$fit_pubkey" ]; then
	step "production main-signed with $(basename "$fit_pubkey")"
	make_signed "$work/main-a" "$fit_pubkey"
	gate_dtb "$work/main-signed" ""
	gate_signed "$work/main-a" "$work/main-signed" "$fit_pubkey"
fi

cp "$work/main-a/u-boot.bin" "$out/u-boot.bin"
cp "$work/uboot-fit/u-boot-fit.img" "$out/u-boot-fit.img"
cp "$work/main-a/u-boot" "$out/u-boot.elf"
cp "$work/main-a/u-boot.dtb" "$out/u-boot.dtb"
cp "$work/main-a/.config" "$out/u-boot.config"
cp "$work/ram-bringup/u-boot.bin" "$out/u-boot-ram-bringup.bin"
cp "$work/ram-bringup/.config" "$out/u-boot-ram-bringup.config"
cp "$work/phase1-usb/u-boot.bin" "$out/u-boot-phase1-usb.bin"
cp "$work/phase1-usb/.config" "$out/u-boot-phase1-usb.config"
cp "$work/phase2-ro-ubi/u-boot.bin" "$out/u-boot-phase2-ro-ubi.bin"
cp "$work/phase2-ro-ubi/u-boot.dtb" "$out/u-boot-phase2-ro-ubi.dtb"
cp "$work/phase2-ro-ubi/.config" "$out/u-boot-phase2-ro-ubi.config"
cp "$work/phase3-ram-linux/u-boot.bin" "$out/u-boot-phase3-ram-linux.bin"
cp "$work/uboot-fit/u-boot-phase3-ram-linux-fit.img" "$out/u-boot-phase3-ram-linux-fit.img"
cp "$work/phase3-ram-linux/u-boot.dtb" "$out/u-boot-phase3-ram-linux.dtb"
cp "$work/phase3-ram-linux/.config" "$out/u-boot-phase3-ram-linux.config"
(cd "$out" && sha256sum u-boot.bin u-boot-fit.img u-boot-ram-bringup.bin u-boot-phase1-usb.bin u-boot-phase2-ro-ubi.bin u-boot-phase3-ram-linux.bin u-boot-phase3-ram-linux-fit.img u-boot.dtb u-boot-phase2-ro-ubi.dtb u-boot-phase3-ram-linux.dtb u-boot.config u-boot-ram-bringup.config u-boot-phase1-usb.config u-boot-phase2-ro-ubi.config u-boot-phase3-ram-linux.config >SHA256SUMS)
cat "$out/SHA256SUMS"
if [ -n "$fit_pubkey" ]; then
	prod=$out/production
	mkdir "$prod"
	cp "$work/main-signed/u-boot.bin" "$prod/u-boot-signed.bin"
	cp "$work/main-signed/u-boot.dtb" "$prod/u-boot-signed.dtb"
	printf 'key-name %s\nmodulus-sha256 %s\nrequired conf\nalgo %s\n' \
		"$(basename "$fit_pubkey" .crt)" "$OPENDOT_FIT_PUBKEY_SHA256" "$FIT_ALGO" >"$prod/KEY"
	(cd "$prod" && sha256sum u-boot-signed.bin u-boot-signed.dtb KEY >SHA256SUMS)
	echo "production:"
	cat "$prod/SHA256SUMS"
fi
