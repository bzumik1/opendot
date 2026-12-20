#!/bin/sh
set -eu
[ "$#" = 2 ] || { echo "usage: $0 LINUX_TAR_XZ NEW_WORK_DIR" >&2; exit 2; }
lab=$(cd "$(dirname "$0")" && pwd)
image=${LAB_QEMU_IMAGE:?set LAB_QEMU_IMAGE to the lab tools image}
hash=$(awk '$1 == "sha256" && $3 == "linux-6.12.120.tar.xz" {print $2}' "$lab/../../buildroot/patches/linux/linux.hash")
[ "$(sha256sum <"$1" | cut -d" " -f1)" = "$hash" ] || { echo "wrong kernel archive" >&2; exit 1; }
mkdir "$2"
work=$(realpath "$2")
mkdir -p "$work/root/dev" "$work/out" "$work/linux"
board=$lab/../../buildroot/board/cannoli
cp "$lab"/../../bootloader/u-boot/src/board/opendot/cannoli/opendot_ab.[ch] "$work/"
sed -n '/^[[:space:]]*reboot-mode-opendot {$/,/^	};$/p' "$board/mt8519-amazon-cannoli-ro.dts" | sed 's/status = "disabled"/status = "okay"/' >"$work/modes.dtsi"
sed -n '/^[[:space:]]*reboot-mode {$/,/^[[:space:]]*};$/p' "$board/echo64/dts/mt8519.dtsi" >>"$work/modes.dtsi"
grep -q 'mode-try-b' "$work/modes.dtsi"
grep -q 'mode-bootloader = <0x03>' "$work/modes.dtsi"
aarch64-linux-gnu-gcc -static -O2 -Wall -Wextra -Werror -o "$work/root/init" "$lab/init.c"
tar -xf "$1" --strip-components=1 -C "$work/linux"
uid=$(id -u):$(id -g)
if docker info --format '{{json .SecurityOptions}}' | grep -q rootless; then uid=0:0; fi
exec docker run --rm --pull=never --network none --read-only --tmpfs /tmp:size=256m \
    --cap-drop ALL --security-opt no-new-privileges --memory 4g --user "$uid" \
    -v "$work:/work" -v "$lab:/lab:ro" --entrypoint sh "$image" /lab/guest.sh
