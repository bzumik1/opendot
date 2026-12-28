#!/bin/sh
set -eu
dir=$(dirname "$0")
work=$PWD/target/aloop-ci
mode=single
groups=
if [ $# -eq 1 ] && [ "$1" = --split ]; then
    mode=grouped
    groups=$(sh "$dir/check.sh" --groups)
elif [ $# -ne 0 ]; then
    exit 2
fi
root=$(mktemp -d "$work/guest.XXXXXX")
chmod 755 "$root"
mkdir -p "$root"/bin "$root"/lib "$root"/usr/bin "$root"/usr/lib "$root"/usr/share "$root"/dev "$root"/proc "$root"/sys "$root"/tmp
cp "$work/sysroot/bin/busybox" "$root/bin"
ln -s busybox "$root/bin/sh"
cp -a "$work/sysroot/lib/"*.so.1 "$root/lib"
cp -a "$work/sysroot/usr/lib/"libasound.so.2* "$work/sysroot/usr/lib/libgcc_s.so.1" "$root/usr/lib"
cp -R "$work/sysroot/usr/share/alsa" "$root/usr/share"
cp "$work/sysroot/usr/bin/aplay" "$root/usr/bin"
ln -s aplay "$root/usr/bin/arecord"
ln -s /bin/busybox "$root/usr/bin/sha256sum"
cp "$work/agent-ul9" "$work/agent-ul9-ring" "$work/opendot-agent" "$root/"
cp "$work/test-ul9" "$work/test-agent" "$work/word.pcm" "$work/command.pcm" "$work/okay_nabu.tflite" "$dir/init" "$dir/cases" "$root"
chmod +x "$root/init"
image=$work/kernel/arch/arm64/boot/Image
test -s "$image"
guest_script='
    cd /guest
    find . | LC_ALL=C sort | cpio -o -H newc --quiet -R 0:0 > /run/root.cpio
    exec timeout -k 10 180 qemu-system-aarch64 -M virt,gic-version=3 -cpu cortex-a55 -smp 1 -m 384M \
        -nodefaults -no-user-config -nic none -display none -monitor none -serial stdio \
        -kernel /Image -initrd /run/root.cpio \
        -append "console=ttyAMA0 loglevel=4 panic=-1 opendot.player_loop=1 opendot.ul9_loop=1 dummy.numdummies=0"
'

boot() {
    log=$1
    status=0
    docker run --rm --network=none --read-only --tmpfs /run:size=64m --cap-drop ALL --security-opt=no-new-privileges \
        -v "$root:/guest:ro" -v "$image:/Image:ro" "${ALOOP_IMAGE:?}" sh -euc "$guest_script" </dev/null >"$log.raw" || status=$?
    tr -d '\r' <"$log.raw" >"$log"
    cat "$log"
    [ "$status" = 0 ]
}

if [ "$mode" = single ]; then
    boot "$root.log"
    sh "$dir/test-check.sh" "$root.log"
else
    set --
    n=0
    for range in $groups; do
        n=$((n + 1))
        sed -n "${range%,*},${range#*,}p" "$dir/cases" >"$root/cases"
        boot "$root.$n.log"
        set -- "$@" "$root.$n.log"
    done
    sh "$dir/test-check.sh" --split "$@"
fi
