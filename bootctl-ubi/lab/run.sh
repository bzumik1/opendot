#!/bin/sh
set -eu
repo=$(cd "$(dirname "$0")/../.." && pwd)
work=$repo/out/ubi-lab
image=${LAB_QEMU_IMAGE:-sha256:90330e94263f7f3ff9f2ebbf8d4df58430cc487bdd18fb0305890ec03692e43e}
name=${LAB_NAME:-ubilab-guest}
log=$work/${LAB_LOG:-serial.txt}
groups=${1:+lab.groups=$1}
docker run --rm --name "$name" --pull=never --network=none --cpus 1 --memory 1800m \
	--read-only --tmpfs /run:size=128m --cap-drop ALL --security-opt no-new-privileges --user 0 \
	-v "$work/${LAB_ROOT:-root}:/root-ro:ro" -v "$work/kernel/out/arch/arm64/boot/Image:/Image:ro" \
	-e GROUPS_ARG="$groups" -e LAB_LOGLEVEL="${LAB_LOGLEVEL:-3}" -e LIMIT="${LAB_TIMEOUT:-14400}" \
	--entrypoint nice "$image" -n 19 sh -euc '
	(cd /root-ro && find . | LC_ALL=C sort | cpio -o -H newc --quiet --reproducible -R 0:0 > /run/initrd)
	exec timeout -k 10 "$LIMIT" qemu-system-aarch64 -M virt,gic-version=3 -cpu cortex-a55 -smp 1 -m 1088M \
		-nodefaults -no-user-config -nic none -display none -monitor none -serial stdio \
		-kernel /Image -initrd /run/initrd \
		-append "console=ttyAMA0 loglevel=${LAB_LOGLEVEL:-3} panic=0 mem=256M synthnand.phys=0x60000000 OPENDOT_ORACLE=/oracle $GROUPS_ARG"
' < /dev/null | tr -d '\r' > "$log"
tail -n 3 "$log"
grep -qx 'LAB PASSED' "$log"
! grep -qE 'LAB FAILED|panicked|Kernel panic' "$log"
