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
cp "$here/../../buildroot/board/cannoli/echo64/patches/mt8519-612/drivers/leds/leds-is31fl3246.c" "$tree/drivers/leds/"
patch -s --batch -F0 -d "$tree" -p1 <"$here/../../buildroot/board/cannoli/echo64/patches/mt8519-612/0010-thermal-mediatek-add-mt8519.patch"
patch -s --batch -F0 -d "$tree" -p1 <"$here/../../buildroot/board/cannoli/echo64/patches/mt8519-612/0013-iio-light-add-ams-tsl2540.patch"
for patchfile in "$patches"/000[679]-asoc-max98396-*.patch "$patches"/001[02]-asoc-max98396-*.patch "$patches"/0013-leds-multicolor-*.patch "$patches"/0014-leds-cannoli-*.patch "$patches"/0015-iio-tsl2540-*.patch "$patches"/0016-thermal-mt8519-*.patch; do
	patch -s --batch -F0 -d "$tree" -p1 <"$patchfile"
done
cat "$here/../thermal-probe/fixture.c" >>"$tree/drivers/thermal/mediatek/auxadc_thermal.c"
cp "$tree/sound/soc/codecs/max98396.h" "$tree/lib/"
sed -n '/^static void max98396_cancel_monitor(/,/^static int max98396_dai_set_fmt(/{ /^static int max98396_dai_set_fmt(/!p; }
	/^static int max98396_init_monitor(/,/^}/p' "$tree/sound/soc/codecs/max98396.c" >"$tree/lib/monitor.inc"
cp "$here/workqueue.c" "$tree/lib/amp-monitor.c"
cp "$here/../led-probe/ring.c" "$tree/lib/led-ring.c"
cp "$here/../input-probe/keys.c" "$tree/lib/key-lab.c"
cp "$here/../light-probe/bus.c" "$tree/lib/light-lab.c"
cp "$here/../led-probe/probe.c" "$tree/lib/led-probe.c"
cp "$here/../led-probe/bus.c" "$tree/lib/led-bus.c"
sed -n '/^#define LP50XX_DEV_CFG0/,/^static int lp50xx_set_banks(/{ /^static int lp50xx_set_banks(/!p; }' "$tree/drivers/leds/leds-lp50xx.c" >"$tree/lib/lp.inc"
sed -n '/^#define IS31FL3246_I2C_NAME/,/^static int is31fl3246_frame_brightness_set(/{ /^static int is31fl3246_frame_brightness_set(/!p; }' "$tree/drivers/leds/leds-is31fl3246.c" >"$tree/lib/is.inc"
mkdir -p "$tree/root/dev" "$tree/root/sys"
target=aarch64-unknown-linux-musl
cargo build --locked --target "$target" --target-dir "$work/rust" --release -p opendot-peripherals --lib --bin opendot-peripherals
cp "$work/rust/$target/release/opendot-peripherals" "$tree/root/"
rustc --edition 2024 -O --target "$target" -C linker=rust-lld -C panic=abort -D warnings --cfg bench_ring "$here/../bench-supervise.rs" -o "$tree/root/bench-ring"
cargo build --locked --target "$target" --target-dir "$work/rust" --release --manifest-path "$here/../micprobe/Cargo.toml" --lib
for probe in led-probe/ring input-probe/keys light-probe/registers thermal-probe/thermal; do
	rustc --edition 2024 -O --target "$target" -C linker=rust-lld -C panic=abort -D warnings \
		--extern micprobe="$work/rust/$target/release/libmicprobe.rlib" \
		--extern opendot_peripherals="$work/rust/$target/release/libopendot_peripherals.rlib" \
		"$here/../$probe.rs" -o "$tree/root/${probe##*/}"
done
aarch64-linux-gnu-gcc -static -O2 -Wall -Wextra -Werror "$here/../led-probe/init.c" -o "$tree/root/init"
printf '\nobj-y += amp-monitor.o led-probe.o led-bus.o led-ring.o key-lab.o light-lab.o\n' >>"$tree/lib/Makefile"
printf '\nconfig AMP_LAB\n\tdef_bool y\n\tselect REGMAP\n' >>"$tree/lib/Kconfig"
docker run --rm --network=none --cap-drop ALL --security-opt=no-new-privileges \
	-u 0 -v "$tree:/linux" -v "$here/../../bootctl-ubi/lab/kernel.config:/base.config:ro" \
	"${ALOOP_IMAGE:?}" sh -euc '
	cd /linux
	export ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- KBUILD_BUILD_TIMESTAMP=@0 KBUILD_BUILD_USER=lab KBUILD_BUILD_HOST=lab KBUILD_BUILD_VERSION=1
	grep -vE "^CONFIG_(MTD|LOCALVERSION)" /base.config >amp.config
	printf "%s\n" CONFIG_ARCH_MEDIATEK=y CONFIG_THERMAL=y CONFIG_THERMAL_OF=y CONFIG_MTK_THERMAL=y CONFIG_MTK_SOC_THERMAL=y CONFIG_IIO=y CONFIG_I2C=y CONFIG_TSL2540=y CONFIG_HZ_250=y CONFIG_NET=y CONFIG_UNIX=y CONFIG_INPUT=y CONFIG_INPUT_EVDEV=y CONFIG_NEW_LEDS=y CONFIG_LEDS_CLASS=y CONFIG_LEDS_CLASS_MULTICOLOR=y >>amp.config
	make -s KCONFIG_ALLCONFIG=amp.config allnoconfig
	grep -qx CONFIG_INPUT_EVDEV=y .config
	grep -qx CONFIG_UNIX=y .config
	grep -qx CONFIG_TSL2540=y .config
	grep -qx CONFIG_MTK_SOC_THERMAL=y .config
	grep -qx CONFIG_HZ=250 .config
	grep -qx CONFIG_SMP=y .config
	grep -qx CONFIG_REGMAP=y .config
	grep -qx CONFIG_LEDS_CLASS_MULTICOLOR=y .config
	make -s -j4 Image
	(cd root; printf "%s\n" dev sys init ring keys registers thermal bench-ring opendot-peripherals | cpio --quiet -o -H newc -R 0:0 > /linux/initrd)
	exec timeout -k 5 60 qemu-system-aarch64 -M virt,gic-version=3 -cpu cortex-a55 -smp 2 -m 256M \
		-no-reboot -nodefaults -no-user-config -nic none -display none -monitor none -serial stdio \
		-initrd initrd -kernel arch/arm64/boot/Image -append "console=ttyAMA0 loglevel=6 panic=-1"
' </dev/null >"$work/serial" || { tail -50 "$work/serial"; exit 1; }
tr -d '\r' <"$work/serial" >"$work/log"
cat "$work/log"
if grep -E 'Kernel panic|BUG:|WARNING:|No cache used|AMP-FAIL|LED-FAIL' "$work/log"; then exit 1; fi
test "$(grep -c 'amp-lab: speaker monitor failed, reset requested: -5$' "$work/log")" = 1
test "$(grep -c 'amp-lab: speaker monitor failed, reset requested: -121$' "$work/log")" = 1
test "$(grep -cx 'AMP-PASS regcache=1 drift=1 io=1 stop=1 stale=1 detach=1' "$work/log")" = 1
grep -qx 'reboot: Power down' "$work/log"
test "$(grep -cx 'LED-PASS max=255,31' "$work/log")" = 1
test "$(grep -cx 'LED-SYNC errors=4 retries=4 refused=5' "$work/log")" = 1
for width in 3 4; do
	test "$(grep -cx "LED-BUS width=$width complete" "$work/log")" = 1
done
for chip in lp5036 is31fl3246; do
	test "$(grep -cx "LED-RING chip=$chip modules=12 errors=36 recovered=12 foreign=1" "$work/log")" = 1
done
test "$(grep -cx 'INPUT-PASS clients=3 overflow=2 removed=3' "$work/log")" = 1
test "$(grep -cx 'INPUT-MUTE key=1 held=refused revoked=1 missing_edge=blocked' "$work/log")" = 1
test "$(grep -cx 'INPUT-VOICE streaming=2 lost=1 recovered=1 removed=1' "$work/log")" = 1
test "$(grep -cx 'INPUT-EDGES short=1 lost=1 unverified=1' "$work/log")" = 1
test "$(grep -cx 'LIGHT-PASS settings=16 channels=2 recovered=18' "$work/log")" = 1
test "$(grep -cx 'LIGHT-REGISTERS gains=6 times=6 pairs=36' "$work/log")" = 1
test "$(grep -cx 'THERMAL-PASS invalid=728 recovered=728 hot=2' "$work/log")" = 1
test "$(grep -cx 'INPUT-RING taps=4 unchanged=1 changed=1 restored=1 probe_writes=0 refused=1' "$work/log")" = 1
awk '
/^bench-supervise:/ {
	if (!child) {
		if ($0 !~ /^bench-supervise: child [0-9]+ of supervisor [0-9]+, lifetime 75 s, then TERM, KILL after 5 s$/) exit 1
		child = $3
	} else {
		status = done == 0 ? 1 : 0
		if ($0 != "bench-supervise: child " child " reaped: exit status: " status) exit 1
		done++
		child = 0
	}
}
END { if (child || done != 3) exit 1 }
' "$work/log"
