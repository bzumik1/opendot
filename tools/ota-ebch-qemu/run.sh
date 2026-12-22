#!/bin/sh
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
out=${EBCH_OUT:-$repo/out/ota-ebch-qemu}
writers=${EBCH_WRITERS:-leb-change volume-update}
guard=${EBCH_GUARD_KERNEL:-$out/kernel-guard/kernel/out/arch/arm64/boot/Image}
plain=${EBCH_PLAIN_KERNEL:-$out/kernel-plain/kernel/out/arch/arm64/boot/Image}
: "${LAB_QEMU_IMAGE:?set LAB_QEMU_IMAGE}"
: "${LAB_DROPBEAR_ROOT:?set LAB_DROPBEAR_ROOT}"
for image in "$guard" "$plain"; do
	[ -f "$image" ] || {
		echo "missing $image, run build-kernel.sh first" >&2
		exit 1
	}
done
mkdir -p "$out"
(
	cd "$repo"
	CARGO_TARGET_DIR=$out/target-ota nice -n 19 cargo build --locked -p opendot-ota-controller --bin opendot-ota-controller
)
status=0
for writer in $writers; do
	work=$out/$writer
	mkdir -p "$work"
	LAB_WRITER=$writer LAB_CANNOLI_OUT=$work sh "$repo/bootctl-ubi/lab/cannoli/build-guest.sh" > "$work/build.log" 2>&1
	LAB_CANNOLI_OUT=$work LAB_CANNOLI_KERNEL=$guard LAB_NET_IMAGE=$plain \
		LAB_CONTROLLER=$out/target-ota/debug/opendot-ota-controller \
		python3 -IB "$here/lab.py" "$writer" "$@" > "$work/run.log" 2>&1 || status=1
	grep -a '^LAB ebch' "$work/run.log" || status=1
done
exit "$status"
