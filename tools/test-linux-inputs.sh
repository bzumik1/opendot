#!/bin/sh
set -eu
export LC_ALL=C
src=$(cd "$(dirname "$0")/../buildroot" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
trap 'exit 1' HUP INT TERM
cd "$tmp"
board=board/cannoli
echo64=$board/echo64/patches/mt8519-612
mkdir -p baseline/linux
(cd "$src" && cp -R --parents "$board/linux-inputs.sh" "$board/linux.fragment" "$board/uboot-updates" "$board/writable-data/linux.fragment" "$board/echo64/configs" "$echo64" patches/linux "$tmp/baseline")
guard=$board/linux-inputs.sh
image_guard=$src/$board/check-mute-diag.sh
data_guard=$src/$board/check-writable-data.sh
unset OPENDOT_MUTE_DIAG OPENDOT_UBOOT_UPDATES OPENDOT_WRITABLE_DATA
list=linux/.applied_patches_list
stamp=linux/.opendot-linux-inputs
mkdir fixture
cd fixture
cp -R ../baseline/. .
base=$PWD/$board/linux.fragment
printf '%s\n' "$PWD"/patches/linux/*.patch >"$list"
sh "$guard" record linux "$base"
[ -f "$stamp" ] && [ ! -L "$stamp" ] || exit 1
sh "$guard" check linux "$base"
cp "$list" "$stamp" ../baseline/linux/
set -- patches/linux/*.patch
patch=$1
driver=$echo64/drivers/gpio/gpio-amzncpld.c
for case_name in absent stamp driver patch hash extra-patch extra-source removed config fragment missing duplicate order link; do
	case "$case_name" in
	absent) rm "$stamp" ;;
	stamp) printf x >>"$stamp" ;;
	driver) printf x >>"$driver" ;;
	patch) printf x >>"$patch" ;;
	hash) printf x >>patches/linux/linux.hash ;;
	extra-patch) cp "$patch" patches/linux/0099-extra.patch ;;
	extra-source) touch "$echo64/sound/extra.c" ;;
	removed) rm "$driver" ;;
	config) printf x >>"$board/echo64/configs/mt8519-612-base.config" ;;
	fragment) printf x >>"$board/linux.fragment" ;;
	missing) sed -i '$d' "$list" ;;
	duplicate) head -n 1 ../baseline/"$list" >>"$list" ;;
	order) sort -r -o "$list" "$list" ;;
	link) ln -sf "$tmp/baseline/$driver" "$driver" ;;
	esac
	if sh "$guard" check linux "$base" >log 2>&1 || ! grep -q '^OpenDot Linux inputs:' log; then
		cat log >&2
		echo "expected refusal for $case_name" >&2
		exit 1
	fi
	cd ..
	rm -r fixture
	cp -R baseline fixture
	cd fixture
done
sh "$guard" check linux "$base"

reject() {
	if "$@" >log 2>&1; then
		echo "unexpected success for $*" >&2
		exit 1
	fi
}

fragment=$tmp/tools/micprobe/kernel/mute-diag.fragment
mkdir -p "$(dirname "$fragment")"
cp "$src/../tools/micprobe/kernel/mute-diag.fragment" "$fragment"
both="$base $fragment"
reject sh "$guard" record linux "$both"
export OPENDOT_MUTE_DIAG=1
reject sh "$guard" record linux "$base"
reject sh "$guard" check linux "$both"
sh "$guard" record linux "$both"
sh "$guard" check linux "$both"
printf x >>"$fragment"
reject sh "$guard" check linux "$both"
rm "$fragment"
reject sh "$guard" check linux "$both"
export OPENDOT_MUTE_DIAG=0
reject sh "$guard" check linux "$base"
sh "$guard" record linux "$base"
sh "$guard" check linux "$base"

loader=$PWD/$board/uboot-updates/linux.fragment
both="$base $loader"
reject sh "$guard" record linux "$both"
export OPENDOT_UBOOT_UPDATES=1
reject sh "$guard" record linux "$base"
reject sh "$guard" check linux "$both"
sh "$guard" record linux "$both"
sh "$guard" check linux "$both"
printf x >>"$loader"
reject sh "$guard" check linux "$both"
export OPENDOT_UBOOT_UPDATES=yes
reject sh "$guard" record linux "$both"
export OPENDOT_UBOOT_UPDATES=0
fragment=$PWD/$board/writable-data/linux.fragment
both="$base $fragment"
reject sh "$guard" record linux "$both"
export OPENDOT_WRITABLE_DATA=1
reject sh "$guard" record linux "$base"
reject sh "$guard" check linux "$both"
sh "$guard" record linux "$both"
sh "$guard" check linux "$both"
printf x >>"$fragment"
reject sh "$guard" check linux "$both"
rm "$fragment"
reject sh "$guard" check linux "$both"
export OPENDOT_WRITABLE_DATA=2
reject sh "$guard" check linux "$base"
export OPENDOT_WRITABLE_DATA=0
reject sh "$guard" check linux "$base"
sh "$guard" record linux "$base"
sh "$guard" check linux "$base"

export BR2_CONFIG=$PWD/br.config
touch "$BR2_CONFIG"
symbol=CONFIG_GPIO_AMZNCPLD_MUTE_DIAG
echo "# $symbol is not set" >off
echo "$symbol=y" >on
printf 'kernel\000' >plain
attrs="mute_diag mute_irq_faults mute_gpio_fault mute_irq_meta"
printf '%s\000' $attrs >full
sh "$image_guard" off plain
reject sh "$image_guard" on plain
reject sh "$image_guard" off full
for attr in $attrs; do
	printf '%s\000' "$attr" >stale
	reject sh "$image_guard" off stale
done
export OPENDOT_MUTE_DIAG=1
sh "$image_guard" on full
reject sh "$image_guard" off full
reject sh "$image_guard" on plain
cat on off >duplicate
reject sh "$image_guard" duplicate full
for attr in $attrs; do
	sed "s/$attr/X/" full >partial
	reject sh "$image_guard" on partial
done
echo BR2_PACKAGE_OPENDOT_STAGE1_STOCK_LOADER=y >"$BR2_CONFIG"
reject sh "$image_guard" on full

loader_guard=$src/$board/check-uboot-updates.sh
symbol=CONFIG_MTD_UBI_OPENDOT_GUARD_UBOOT
echo "# $symbol is not set" >loader-off
echo "$symbol=y" >loader-on
texts="opendot_uboot opendot_uboot_reserve opendot,uboot-build"
printf '%s\000' $texts >loader-full
: >"$BR2_CONFIG"
sh "$loader_guard" loader-off plain
reject sh "$loader_guard" loader-on plain
reject sh "$loader_guard" loader-off loader-full
reject sh "$loader_guard" /dev/null plain
export OPENDOT_UBOOT_UPDATES=1
sh "$loader_guard" loader-on loader-full
reject sh "$loader_guard" loader-off loader-full
reject sh "$loader_guard" loader-on plain
for text in $texts; do
	printf '%s\000' "$text" >stale
	reject env OPENDOT_UBOOT_UPDATES=0 sh "$loader_guard" loader-off stale
	reject sh "$loader_guard" loader-on stale
done
echo BR2_PACKAGE_OPENDOT_STAGE1_STOCK_LOADER=y >"$BR2_CONFIG"
reject sh "$loader_guard" loader-on loader-full
export OPENDOT_UBOOT_UPDATES=yes
reject sh "$loader_guard" loader-off plain
export OPENDOT_UBOOT_UPDATES=0

echo 'BR2_LINUX_KERNEL_CUSTOM_VERSION_VALUE="fixture"' >"$BR2_CONFIG"
export BUILD_DIR=$PWD BINARIES_DIR=$PWD
mkdir linux-fixture
cp on linux-fixture/.config
cp plain Image
reject sh "$src/$board/post-image.sh"
grep -q 'unexpected mute_diag state' log
cp full Image
reject sh "$src/$board/post-image.sh"
grep -q 'CONFIG_SND_SOC_MT8519_MENDOCINO=y missing' log
export OPENDOT_MUTE_DIAG=0
cp off linux-fixture/.config
reject sh "$src/$board/post-image.sh"
grep -q 'unexpected mute_diag state' log
[ ! -e cannoli-612-Image ]

: >"$BR2_CONFIG"
symbol=CONFIG_MTD_UBI_OPENDOT_GUARD_USERDATA
echo "# $symbol is not set" >off
echo "$symbol=y" >on
: >absent
cat on off >duplicate
printf '%s\000' "cache boot_a system_a" "cache boot_b system_b" >plain
printf '%s\000' "cache boot_a system_a userdata" "cache boot_b system_b userdata" >full
printf '%s\000' "cache boot_a system_a userdata" "cache boot_b system_b" >mixed
printf 'kernel\000' >none
sh "$data_guard" off plain
for image in full mixed none missing-image; do
	reject sh "$data_guard" off "$image"
done
for config in on absent duplicate; do
	reject sh "$data_guard" "$config" plain
done
export OPENDOT_WRITABLE_DATA=1
sh "$data_guard" on full
for image in plain mixed none missing-image; do
	reject sh "$data_guard" on "$image"
done
for config in off absent duplicate; do
	reject sh "$data_guard" "$config" full
done
echo BR2_PACKAGE_OPENDOT_STAGE1_STOCK_LOADER=y >"$BR2_CONFIG"
reject sh "$data_guard" on full
export OPENDOT_WRITABLE_DATA=2
: >"$BR2_CONFIG"
reject sh "$data_guard" on full

dropbear_guard=$src/$board/check-dropbear.sh
printf '\000x\n(built with MAX_CHANNELS 32)\n\000' >dropbear
sh "$dropbear_guard" dropbear
printf '\000x\n(built with MAX_CHANNELS 1000)\n\000' >dropbear-unlimited
printf '\000x\n(built with MAX_CHANNELS 320)\n\000' >dropbear-longer
: >dropbear-empty
ln -s dropbear dropbear-link
for program in none dropbear-unlimited dropbear-longer dropbear-empty dropbear-link missing-program; do
	reject sh "$dropbear_guard" "$program"
	grep -q 'Run tools/build-image.sh dropbear-dirclean all' log
done
echo 'Linux input checks passed'
