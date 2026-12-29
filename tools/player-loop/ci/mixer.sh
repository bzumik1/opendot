#!/bin/sh
set -eu
work=$PWD/target/aloop-ci
root=$(mktemp -d "$work/mixer.XXXXXX")
chmod 755 "$root"
dir=$(dirname "$0")
trap 'rm -rf "$root"' EXIT
for dest in "$root" "$root/lab"; do
	mkdir -p "$dest/bin" "$dest/lib"
	src=$work/sysroot
	if [ "$dest" = "$root/lab" ] && [ -n "${MIXER_STAGE1:-}" ]; then
		src=$MIXER_STAGE1
	fi
	cp "$src/bin/busybox" "$dest/bin"
	cp -a "$src/lib/"*.so.1 "$dest/lib"
	ln -s busybox "$dest/bin/sh"
done
for name in cat grep sleep rm; do
	ln -s busybox "$root/lab/bin/$name"
done
printf '#!/bin/sh\nexit 0\n' >"$root/lab/bin/mount"
cp "$dir/mixer-init" "$root/init"
cc=${MIXER_CC:-aarch64-linux-gnu-gcc}
sound=$root/lab/proc/device-tree/sound
mkdir -p "$root/lab/usr/sbin" "$sound"
helper=$root/lab/usr/sbin/od-alsactl-ro
if [ -n "${MIXER_OVERLAY:-}" ]; then
	cmp tools/ram-audio-init.sh "$MIXER_OVERLAY/init"
	for prop in control-max amp-registers; do
		cp "$MIXER_OVERLAY/opendot,$prop" "$sound/"
	done
	cp "$MIXER_OVERLAY/init" "$root/lab/init"
	cp "$MIXER_OVERLAY/usr/sbin/od-alsactl-ro" "$helper"
else
	printf '\000\000\000\103\000\000\000\001\000\000\000\001\000\000\000\001\000\000\000\001' >"$sound/opendot,control-max"
	printf '\000\000\041\377\000\000\000\377\000\000\000\101\000\000\040\257\000\000\000\001\000\000\000\000\000\000\041\017\000\000\000\001\000\000\000\000' >"$sound/opendot,amp-registers"
	cp tools/ram-audio-init.sh "$root/lab/init"
	"$cc" -O2 -Wall -Wextra -Werror -static -DOD_READ_ONLY tools/od-alsactl.c -o "$helper"
fi
chmod +x "$root/init" "$root/lab/init" "$root/lab/bin/mount"
"$cc" -O2 -Wall -Wextra -Werror -static "$dir/mixer.c" -o "$root/mixer-test"
image=$work/kernel/arch/arm64/boot/Image
test -s "$image"
log=$root.log
status=0
docker run --rm --network=none --read-only --tmpfs /run:size=64m --cap-drop ALL --security-opt=no-new-privileges \
	-v "$root:/guest:ro" -v "$image:/Image:ro" "${ALOOP_IMAGE:?}" sh -euc '
	cd /guest
	find . | LC_ALL=C sort | cpio -o -H newc --quiet -R 0:0 > /run/root.cpio
	exec timeout -k 5 180 qemu-system-aarch64 -M virt,gic-version=3 -cpu cortex-a55 -smp 1 -m 256M \
		-nodefaults -no-user-config -nic none -display none -monitor none -serial stdio \
		-kernel /Image -initrd /run/root.cpio \
		-append "console=ttyAMA0 loglevel=4 panic=-1 opendot.player_loop=1 dummy.numdummies=0"
' </dev/null >"$log.raw" || status=$?
tr -d '\r' <"$log.raw" >"$log"
cat "$log"
[ "$status" = 0 ]
if grep -E 'MIXER-FAIL|Kernel panic|BUG:|WARNING:' "$log"; then exit 1; fi
grep -E '^(MIXER|reboot:)' "$log" | diff -u "$dir/mixer.expected" -
