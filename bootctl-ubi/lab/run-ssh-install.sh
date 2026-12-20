#!/bin/sh
set -eu
. "$(dirname "$0")/net-out.sh"
[ "$#" = 1 ] || { echo "usage: $0 CONTROLLER" >&2; exit 2; }
controller=$(realpath "$1")
root=$work/root-ssh-install
kernel=${LAB_NET_IMAGE:-$work/kernel/out/arch/arm64/boot/Image}
config=${LAB_NET_CONFIG:-$(dirname "$kernel")/../../../.config}
image=${LAB_QEMU_IMAGE:?set LAB_QEMU_IMAGE to the local lab image}
[ -x "$controller" ] && [ -x "$root/init" ] && [ -s "$kernel" ] || exit 1
sh "$(dirname "$0")/check-net-config.sh" "$config"
guest=
cleanup() {
    if [ -n "$guest" ]; then
        docker rm -f "$guest" >/dev/null
    fi
}
trap cleanup EXIT
guest=$(docker create -i --pull=never --network=none --cpus 1 --memory 1800m \
    --read-only --tmpfs /run:size=128m --cap-drop ALL --security-opt no-new-privileges --user 0 \
    -v "$root:/root-ro:ro" -v "$kernel:/Image:ro" \
    --entrypoint nice "$image" -n 19 sh -euc '
    (cd /root-ro && find . | LC_ALL=C sort | cpio -o -H newc --quiet --reproducible -R 0:0 > /run/initrd)
    exec timeout -k 10 300 qemu-system-aarch64 -M virt,gic-version=3 -cpu cortex-a55 -smp 1 -m 1088M \
        -nodefaults -no-user-config -nic none -display none -monitor none -serial stdio \
        -kernel /Image -initrd /run/initrd \
        -append "console=ttyAMA0 loglevel=0 panic=0 mem=256M synthnand.phys=0x60000000 OPENDOT_ORACLE=/oracle lab.groups=sshinstall"
')
timeout -k 10 330 python3 -IB "$repo/bootctl-ubi/lab/ssh-install.py" "$controller" "$guest"
[ "$(docker wait "$guest")" = 0 ]
