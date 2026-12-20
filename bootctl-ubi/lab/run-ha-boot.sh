#!/bin/sh
set -eu
. "$(dirname "$0")/net-out.sh"
bin=$(realpath "${1:?pass the directory with the static controller and simulators}")
mode=${2:-nand}
case "$#:$mode" in
1:nand|2:nand)
    root=$work/root-health
    groups='lab.groups=health opendot.health=1 lab.ha=1'
    guest_limit=240
    host_limit=300
    ;;
2:ubi-update)
    root=$work/root-pair
    groups='lab.groups=haupdate'
    guest_limit=900
    host_limit=960
    ;;
*) echo "usage: $0 BIN_DIR [nand|ubi-update]" >&2; exit 2 ;;
esac
kernel=${LAB_NET_IMAGE:-$work/kernel/out/arch/arm64/boot/Image}
config=${LAB_NET_CONFIG:-$(dirname "$kernel")/../../../.config}
image=${LAB_QEMU_IMAGE:?set LAB_QEMU_IMAGE to the local lab image}
[ -s "$kernel" ] && [ -x "$root/init" ] || exit 1
[ "$mode" != nand ] || [ -x "$root/observe" ] || exit 1
sh "$(dirname "$0")/check-net-config.sh" "$config"
log=$(mktemp "$work/.ha-boot.XXXXXXXX")
relay=$(docker volume create)
guest=
cleanup() {
    if [ -n "$guest" ]; then
        docker logs "$guest" >&2 || :
        docker rm -f "$guest" >/dev/null
    fi
    rm -f "$log"
    docker volume rm "$relay" >/dev/null
}
trap cleanup EXIT
guest=$(docker create --pull=never --network=none --cpus 1 --memory 1800m \
    --read-only --tmpfs /run:size=128m --cap-drop ALL --security-opt no-new-privileges --user 0 \
    -v "$root:/root-ro:ro" -v "$kernel:/Image:ro" \
    -e GROUPS_ARG="$groups" -e LIMIT="$guest_limit" \
    --mount "type=volume,src=$relay,dst=/relay" \
    --entrypoint nice "$image" -n 19 sh -euc '
    (cd /root-ro && find . | LC_ALL=C sort | cpio -o -H newc --quiet --reproducible -R 0:0 > /run/initrd)
    exec timeout -k 10 "$LIMIT" qemu-system-aarch64 -M virt,gic-version=3 -cpu cortex-a55 -smp 1 -m 1088M \
        -nodefaults -no-user-config -nic none -display none -monitor none \
        -serial unix:/relay/tty,server=on,wait=on \
        -kernel /Image -initrd /run/initrd \
        -append "console=ttyAMA0 loglevel=3 panic=0 mem=256M synthnand.phys=0x60000000 OPENDOT_ORACLE=/oracle $GROUPS_ARG"
')
docker start "$guest" >/dev/null
timeout -k 10 "$host_limit" "$repo/tools/ha-ota-check.sh" "$bin/opendot-ota-controller" "$bin/opendot-ota-sim" "$bin/ota-sim-supervisor" "$mode" "$relay" >"$log" 2>&1 || { cat "$log"; exit 1; }
cat "$log"
[ "$(docker wait "$guest")" = 0 ]
if [ "$mode" = ubi-update ]; then
    [ "$(grep -c '^LAB haupdate ok ' "$log")" -eq 1 ]
    grep -Eqx 'LAB haupdate ok installs=50 rollbacks=25 identical_rewrites=49 seq=177 detached=yes seconds=[0-9]+' "$log"
    grep -qx 'ok: 50 installs and 25 rollbacks reached the guest' "$log"
    grep -Eqx 'PASS: [1-9][0-9]* checks' "$log"
    exit 0
fi
grep -qx 'LAB bridge ok trials=2' "$log"
[ "$(grep -Ec '^LAB nand changes=2 other_data_pages=[1-9][0-9]* detached=yes$' "$log")" -eq 2 ]
for slot in a b; do
    result="LAB controller slot-check slot=$slot signed=yes damaged=refused writable=refused writes=0"
    [ "$(grep -Fxc "$result" "$log")" -eq 1 ]
    result="LAB controller cannoli slot=$slot writable=refused signed=yes changed=refused writes=0"
    [ "$(grep -Fxc "$result" "$log")" -eq 1 ]
    result="LAB controller persistent slot=$slot short=tolerated header=tolerated writable=refused restarted=26174 limit=16 writes=0"
    [ "$(grep -Fxc "$result" "$log")" -eq 1 ]
    result="LAB controller enrollment slot=$slot pin=verified short=refused long=refused mismatch=refused regular=refused writes=0"
    [ "$(grep -Fxc "$result" "$log")" -eq 1 ]
    result="LAB controller stdio slot=$slot signed=2 invalid=refused writable=refused writes=0"
    [ "$(grep -Fxc "$result" "$log")" -eq 1 ]
    result="LAB trial scenario=split writer=killed copies=2,3 early_settlement=refused watchdog_slot=$slot"
    [ "$(grep -Fxc "$result" "$log")" -eq 1 ]
done
grep -qx 'ok: 13 fresh challenges produced 11 signed answers and two refusals' "$log"
