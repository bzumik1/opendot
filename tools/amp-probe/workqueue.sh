#!/bin/sh
set -eu
here=$(cd "$(dirname "$0")" && pwd)
patches=$here/../../buildroot/patches/linux
src=linux-6.12.120
hash=$(awk -v tar="$src.tar.xz" '$1=="sha256" && $3==tar { print $2 }' "$patches/linux.hash")
printf '%s  %s\n' "$hash" "$1" | sha256sum --check --status
mkdir -p target
work=$(mktemp -d "$PWD/target/amp-workqueue.XXXXXX")
trap 'rm -rf "$work"' EXIT
tar -xJf "$1" -C "$work"
tree=$work/$src
for patchfile in "$patches"/000[679]-asoc-max98396-*.patch "$patches"/001[02]-asoc-max98396-*.patch; do
	patch -s --batch -F0 -d "$tree" -p1 <"$patchfile"
done
cp "$tree/sound/soc/codecs/max98396.h" "$tree/lib/"
sed -n '/^static void max98396_cancel_monitor(/,/^static int max98396_dai_set_fmt(/{ /^static int max98396_dai_set_fmt(/!p; }
	/^static int max98396_init_monitor(/,/^}/p' "$tree/sound/soc/codecs/max98396.c" >"$tree/lib/monitor.inc"
cp "$here/workqueue.c" "$tree/lib/amp-monitor.c"
printf '\nobj-y += amp-monitor.o\n' >>"$tree/lib/Makefile"
printf '\nconfig AMP_LAB\n\tdef_bool y\n\tselect REGMAP\n' >>"$tree/lib/Kconfig"
docker run --rm --network=none --cap-drop ALL --security-opt=no-new-privileges \
	-u 0 -v "$tree:/linux" -v "$here/../../bootctl-ubi/lab/kernel.config:/base.config:ro" \
	"${ALOOP_IMAGE:?}" sh -euc '
	cd /linux
	export ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- KBUILD_BUILD_TIMESTAMP=@0 KBUILD_BUILD_USER=lab KBUILD_BUILD_HOST=lab KBUILD_BUILD_VERSION=1
	grep -vE "^CONFIG_(MTD|LOCALVERSION)" /base.config >amp.config
	echo CONFIG_HZ_250=y >>amp.config
	make -s KCONFIG_ALLCONFIG=amp.config allnoconfig
	grep -qx CONFIG_HZ=250 .config
	grep -qx CONFIG_SMP=y .config
	grep -qx CONFIG_REGMAP=y .config
	make -s -j4 Image
	exec timeout -k 5 60 qemu-system-aarch64 -M virt,gic-version=3 -cpu cortex-a55 -smp 2 -m 256M \
		-nodefaults -no-user-config -nic none -display none -monitor none -serial stdio \
		-kernel arch/arm64/boot/Image -append "console=ttyAMA0 loglevel=6 panic=-1"
' </dev/null >"$work/serial" || { tail -50 "$work/serial"; exit 1; }
tr -d '\r' <"$work/serial" >"$work/log"
cat "$work/log"
if grep -E 'Kernel panic|BUG:|WARNING:|AMP-FAIL' "$work/log"; then exit 1; fi
test "$(grep -c 'amp-lab: speaker monitor failed, reset requested: -5$' "$work/log")" = 1
test "$(grep -c 'amp-lab: speaker monitor failed, reset requested: -121$' "$work/log")" = 1
test "$(grep -cx 'AMP-PASS regcache=1 drift=1 io=1 stop=1 stale=1 detach=1' "$work/log")" = 1
grep -qx 'reboot: Power down' "$work/log"
