#!/bin/sh
set -eu
if [ "${IMPROV_BTVIRT+x}" = x ]; then
    if ! { [ -f "$IMPROV_BTVIRT" ] && [ -s "$IMPROV_BTVIRT" ] && [ -x "$IMPROV_BTVIRT" ]; }; then
        echo 'IMPROV_BTVIRT must name a nonempty executable file' >&2
        exit 1
    fi
fi
work=$PWD/target/aloop-ci
root=$(mktemp -d "$work/improv.XXXXXX")
chmod 755 "$root"
trap 'rm -rf "$root"' EXIT
target=aarch64-unknown-linux-musl
CC_aarch64_unknown_linux_musl=aarch64-linux-gnu-gcc AR_aarch64_unknown_linux_musl=aarch64-linux-gnu-ar \
    cargo build --locked --target "$target" --release -p opendot-peripherals --lib --features improv-store \
    --message-format=json >"$root/peripheral-build.json"
deps=$(python3 "tools/improv-probe/libc-dir.py" <"$root/peripheral-build.json")
search=$(python3 -c 'import json,sys
from pathlib import Path
target = sys.argv[1]
paths = set()
for r in map(json.loads, sys.stdin):
    paths.update(r.get("linked_paths", []))
    if r.get("target", {}).get("name") != "opendot_peripherals":
        paths.update(
            "dependency=" + str(Path(f).parent)
            for f in r.get("filenames", [])
            if f.endswith(".rlib") and "/" + target + "/" in f
        )
assert paths and not any(c.isspace() for p in paths for c in p)
for p in sorted(paths):
    print("-L" + p)' "$target" <"$root/peripheral-build.json")
rm "$root/peripheral-build.json"
rustc --edition 2024 -O --target "$target" -C linker=rust-lld -C panic=abort -D warnings \
    -L dependency="$deps" $search --extern opendot_peripherals="target/$target/release/libopendot_peripherals.rlib" \
    tools/improv-probe/listen.rs -o "$root/listen"
if [ "${IMPROV_BTVIRT+x}" = x ]; then
    install -m 755 -- "$IMPROV_BTVIRT" "$root/btvirt"
fi
mkdir -p "$root/bin" "$root/lib" "$root/dev" "$root/proc" "$root/sys"
cp "$work/sysroot/bin/busybox" "$root/bin"
cp -a "$work/sysroot/lib/"*.so.1 "$root/lib"
ln -s busybox "$root/bin/sh"
for name in init managed default.script udhcpc; do
    install -m 755 "tools/improv-probe/$name" "$root/$name"
done
install -m 755 tools/improv-probe/wpa_cli "$root/bin/wpa_cli"
for name in cat date dd find rm mv awk chmod dirname grep cmp flock sleep tr usleep readlink mkdir sha256sum; do
    ln -s busybox "$root/bin/$name"
done
cargo build --locked --target "$target" --release -p opendot-agent
mkdir -p "$root/usr/bin"
CC_aarch64_unknown_linux_musl=aarch64-linux-gnu-gcc AR_aarch64_unknown_linux_musl=aarch64-linux-gnu-ar \
    cargo build --locked --target "$target" --release -p opendot-peripherals --features improv-store --bin opendot-improv
install -m 755 "target/$target/release/opendot-improv" "$root/usr/bin/opendot-improv"
mkdir -p "$root/newroot/usr/bin" "$root/newroot/etc/wpa_supplicant" "$root/mnt/data"
install -m 755 "target/$target/release/opendot-agent" "$root/newroot/usr/bin/opendot-agent"
board=buildroot/board/cannoli
sed "s|/sys/firmware/devicetree/base/chosen|/run/chosen|" "$board/S43opendot-improv" >"$root/service"
chmod 755 "$root/service"
sed -n '/^BLOCK_BYTES=/p; /^COPY_BLOCKS=/p; /^inside_data() {$/,/^}$/p; /^take_copy() {$/,/^}$/p; /^take() {$/,/^}$/p; /^take_wifi() {$/,/^}$/p' "$board/stage1/init" >"$root/boot-functions"
sed -n '/^[A-Z_]*=/p; /^build_conf() {$/,/^}$/p; /^empty_config() {$/,/^}$/p' "$board/rootfs-overlay/etc/init.d/S41wifi" >>"$root/boot-functions"
sed 's/^run) run ;;$/*) runtime_matches_file ;;/' "$board/rootfs-overlay/usr/sbin/opendot-wifi-recover" >"$root/compare"
grep -qxF '*) runtime_matches_file ;;' "$root/compare"
chmod 755 "$root/compare"
install -m 755 buildroot/board/cannoli/rootfs-overlay/usr/share/udhcpc/default.script.d/90-opendot-improv "$root/lease-hook"
aarch64-linux-gnu-gcc -static -O2 -Wall -Wextra -Werror tools/improv-probe/buttons.c -o "$root/buttons"
aarch64-linux-gnu-gcc -static -O2 -Wall -Wextra -Werror tools/improv-probe/volume.c -o "$root/volume"
CC_aarch64_unknown_linux_musl=aarch64-linux-gnu-gcc AR_aarch64_unknown_linux_musl=aarch64-linux-gnu-ar \
    cargo test --locked --target "$target" --release -p opendot-peripherals --features improv-store \
    --lib --no-run --message-format=json >"$root/build.json"
testbin=$(python3 -c 'import json,sys
exe, = [r["executable"] for r in map(json.loads,sys.stdin) if r.get("executable") and r["profile"]["test"]]
print(exe)' <"$root/build.json")
rm "$root/build.json"
install -m 755 "$testbin" "$root/store-test"
touch "$root/improv-lab"
image=${IMPROV_KERNEL:-$work/kernel/arch/arm64/boot/Image}
test -s "$image"
log=$root.log
status=0
docker run --rm --network=none --read-only --tmpfs /run:size=32m --cap-drop ALL --security-opt=no-new-privileges \
    -v "$root:/guest:ro" -v "$image:/Image:ro" "${ALOOP_IMAGE:?}" sh -euc '
    cd /guest
    find . | LC_ALL=C sort | cpio -o -H newc --quiet -R 0:0 > /run/root.cpio
    exec timeout -k 5 90 qemu-system-aarch64 -M virt,gic-version=3 -cpu cortex-a55 -smp 1 -m 256M \
        -no-reboot -nodefaults -no-user-config -nic none -display none -monitor none -serial stdio \
        -kernel /Image -initrd /run/root.cpio -append "console=ttyAMA0 loglevel=4 panic=-1 opendot.improv=1 dummy.numdummies=0 mtdram.total_size=16384 ubi.mtd=0"
' </dev/null >"$log.raw" || status=$?
tr -d '\r' <"$log.raw" >"$log"
cat "$log"
[ "$status" = 0 ]
mode=plain
if [ "${IMPROV_BTVIRT+x}" = x ]; then
    mode=btvirt
fi
sh tools/improv-probe/test-check.sh "$log" "$mode"
