#!/bin/sh
set -eu
cd /work
export ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- KBUILD_BUILD_TIMESTAMP=@0 KBUILD_BUILD_USER=lab KBUILD_BUILD_HOST=lab
aarch64-linux-gnu-gcc -static -O2 -Wall -Wextra -Werror -o root/init /lab/init.c
cp /lab/monitor.c linux/drivers/watchdog/lab-monitor.c
printf '\nobj-y += lab-monitor.o\n' >>linux/drivers/watchdog/Makefile
KCONFIG_ALLCONFIG=/lab/kernel.config make -s -C linux O=/work/out allnoconfig
for option in SMP TRACEPOINTS SYSCON_REBOOT_MODE WATCHDOG WATCHDOG_CORE WATCHDOG_SYSFS MEDIATEK_WATCHDOG WATCHDOG_NOWAYOUT WATCHDOG_HANDLE_BOOT_ENABLED; do
    grep -qx "CONFIG_$option=y" out/.config
done
grep -qx 'CONFIG_WATCHDOG_OPEN_TIMEOUT=120' out/.config
if grep -Eq '^CONFIG_(NET|MODULES|CMDLINE_FORCE)=y' out/.config; then exit 1; fi
build() {
    make -s -C linux O=/work/out -j4 Image
    cp out/arch/arm64/boot/Image "$1"
    sha256sum "$1"
}
build baseline
(cd linux && patch --batch -F0 -p1 < /lab/mt8519.patch)
build keep
(cd linux && patch --batch -F0 -p1 < /lab/stop-feeding.patch)
build candidate
(cd root; printf '%s\n' dev init | cpio --quiet -o -H newc -R 0:0 > /work/initrd)
machine() {
    qemu-system-aarch64 -M "virt,gic-version=3$1" -cpu cortex-a55 -smp "$2" -m 384M -nodefaults -no-user-config -nic none -display none -monitor none -serial stdio
}
dtc=out/scripts/dtc/dtc
machine ,dumpdtb=virt.dtb 1
"$dtc" -q -I dtb -O dts -o base.dts virt.dtb
cat >watchdog.dtsi <<'DTS'
/ {
    watchdog@50000000 {
        compatible = "mediatek,mt8519-wdt", "mediatek,mt6589-wdt", "syscon", "simple-mfd";
        reg = <0 0x50000000 0 0x1000>;
        interrupts = <0 65 4>;
        /include/ "modes.dtsi"
    };
};
DTS
cat watchdog.dtsi >>base.dts
machine ,dumpdtb=dual.dtb 2
"$dtc" -q -I dtb -O dts -o dual.dts dual.dtb
cat watchdog.dtsi >>dual.dts
"$dtc" -q -I dts -O dtb -o smp.dtb dual.dts
"$dtc" -q -I dts -O dtb -o lab.dtb base.dts
sed 's/"mediatek,mt8519-wdt", //' base.dts > other.dts
"$dtc" -q -I dts -O dtb -o other.dtb other.dts
sh /lab/matrix.sh
