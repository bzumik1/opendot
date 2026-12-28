#!/bin/sh
set -eu
. "$(dirname "$0")/net-out.sh"
group=sshinstall
limit=300
if [ "$#" = 2 ] && [ "$2" = --core ]; then
    group=hassh
    limit=1200
elif [ "$#" = 2 ] && [ "$2" = --core-rounds ]; then
    group=hasshrounds
    limit=3600
elif [ "$#" != 1 ]; then
    echo "usage: $0 CONTROLLER [--core|--core-rounds]" >&2
    exit 2
fi
controller=$(realpath "$1")
shift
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
user=$(id -u):$(id -g)
if docker info --format '{{json .SecurityOptions}}' | grep -q rootless; then user=0:0; fi
guest=$(docker create -i --pull=never --network=none --cpus 1 --memory 1800m \
    --read-only --tmpfs /run:size=128m,mode=1777 --cap-drop ALL --security-opt no-new-privileges --user "$user" \
    -e LIMIT="$limit" -e GROUP="$group" -v "$root:/root-ro:ro" -v "$kernel:/Image:ro" \
    --entrypoint nice "$image" -n 19 sh -euc '
    (cd /root-ro && find . | LC_ALL=C sort | cpio -o -H newc --quiet --reproducible -R 0:0 > /run/initrd)
    exec timeout -k 10 "$LIMIT" qemu-system-aarch64 -M virt,gic-version=3 -cpu cortex-a55 -smp 1 -m 1088M \
        -nodefaults -no-user-config -nic none -display none -monitor none -serial stdio \
        -kernel /Image -initrd /run/initrd \
        -append "console=ttyAMA0 loglevel=0 panic=0 mem=256M synthnand.phys=0x60000000 OPENDOT_ORACLE=/oracle lab.groups=$GROUP"
')
timeout -k 10 "$((limit + 30))" python3 -IB "$repo/bootctl-ubi/lab/ssh-install.py" "$controller" "$guest" "$@"
[ "$(docker wait "$guest")" = 0 ]
