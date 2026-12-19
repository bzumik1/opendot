#!/bin/sh
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
STAGE1=$ROOT/buildroot/board/cannoli/stage1
FIXTURE=${FIXTURE:-$ROOT/bootctl/tests/data/handover.txt}
PAIR=${PAIR:-}
EXPORT=${EXPORT:-}
LINUX_FIT=${LINUX_FIT:-}
RUNS=${RUNS:-normal-a trial-b normal-b trial-failed-a trial-load-failed-a fallback-a fallback-b manual-a fallback-b-after-failures no-record-a replaced-b}
MODE=${1:-check}

fail() {
	echo "build-identity: $*" >&2
	exit 2
}

case "$MODE" in
check | write) ;;
*) fail "usage: $0 [check | write]" ;;
esac
[ -n "$PAIR" ] && [ -n "$EXPORT" ] || fail "PAIR and EXPORT must name the directories of one build (docs/bootctl.md)"
for tool in fdtget cpio zstd bwrap busybox; do
	command -v "$tool" > /dev/null || fail "$tool is missing"
done
for file in "$PAIR/cannoli-612-Image" "$PAIR/System.map" "$PAIR/initramfs.cpio.zst" "$PAIR/mt8519-amazon-cannoli-ro.dtb" \
	"$PAIR/system-cannoli-base.sqfs" "$PAIR/system-cannoli-base.manifest" "$EXPORT/rec-a" "$EXPORT/rec-b" ${LINUX_FIT:+"$LINUX_FIT"}; do
	[ -f "$file" ] || fail "$file is missing"
done

WORK=$(mktemp -d "${TMPDIR:-/tmp}/build-identity.XXXXXX")
trap 'rm -rf "${WORK:?}"' EXIT
mkdir "$WORK/runs"

sha() {
	digest=$(sha256sum < "$1")
	echo "${digest%% *}"
}

sized() {
	echo "$(($(wc -c < "$1"))) $(sha "$1")"
}

hexdump() {
	od -An -v -tx1 | tr -d ' \n'
}

component() {
	fdtget -t r "$1" "/images/$2" data > "$WORK/component"
	head -c -1 "$WORK/component" > "$WORK/component.data"
	sized "$WORK/component.data"
}

property() {
	for byte in $(fdtget -t bx "$1" /chosen "$2"); do
		printf "\\$(printf %03o "0x$byte")"
	done
}

sh "$STAGE1/check-binding.sh" "$PAIR/cannoli-612-Image" "$PAIR/System.map" "$PAIR/initramfs.cpio.zst" \
	"$PAIR/system-cannoli-base.sqfs" uboot || fail "the Image and the SquashFS of $PAIR are not a pair"
sh "$STAGE1/system-manifest.sh" "$PAIR/system-cannoli-base.sqfs" uboot | cmp - "$PAIR/system-cannoli-base.manifest" ||
	fail "the manifest of $PAIR is not the one of its SquashFS"
zstd -q -d -c < "$PAIR/initramfs.cpio.zst" > "$WORK/cpio"
cpio -i --quiet --to-stdout init < "$WORK/cpio" > "$WORK/pair-init"
[ -s "$WORK/pair-init" ] || fail "the initramfs of $PAIR has no /init"

init=$(sha "$STAGE1/init")
pair_init=$(sha "$WORK/pair-init")
image=$(sized "$PAIR/cannoli-612-Image")
dtb=$(sized "$PAIR/mt8519-amazon-cannoli-ro.dtb")

for fit in "$EXPORT"/*.itb ${LINUX_FIT:+"$LINUX_FIT"}; do
	echo "$(sha "$fit") $fit"
done > "$WORK/fits"

for run in $RUNS; do
	from=$EXPORT/runs/$run.dtb
	[ -f "$from" ] || fail "$from is missing"
	to=$WORK/runs/$run
	mkdir -p "$to/chosen"
	fdtget -p "$from" /chosen | grep -E '^(opendot,.*|bootargs)$' > "$to/names"
	while read -r name; do
		property "$from" "$name" > "$to/chosen/$name"
	done < "$to/names"
	id=$(printf 'opendot handover %s' "$run" | sha256sum)
	echo "$id" | sed -E 's/^(.{8})(.{4})(.{4})(.{4})(.{12}).*/\1-\2-\3-\4-\5/' > "$to/boot-id"
done

REAL_SQFS=$PAIR/system-cannoli-base.sqfs REAL_MANIFEST=$PAIR/system-cannoli-base.manifest IDENTITY_RUNS=$WORK/runs \
	sh "$ROOT/tools/test-rootfs-binding.sh" identity >&2 || fail "stage1 did not behave as expected"
for run in $RUNS; do
	[ -s "$WORK/runs/$run/running-system" ] || fail "the stage1 of this build left no running-system for $run"
done

{
	echo "stage1-init $init"
	echo "pair-init $pair_init"
	echo "pair-image $image"
	echo "pair-dtb $dtb"
	sed 's/^/pair-manifest /' "$PAIR/system-cannoli-base.manifest"
	for rec in rec-a rec-b; do
		echo "$rec $(head -c 64 "$EXPORT/$rec" | hexdump)"
	done
	for run in $RUNS; do
		dir=$WORK/runs/$run
		echo
		echo "run $run"
		echo "handed-dtb $(sha "$EXPORT/runs/$run.dtb")"
		one=no
		if [ -e "$dir/chosen/opendot,fit-sha256" ]; then
			id=$(hexdump < "$dir/chosen/opendot,fit-sha256")
			fit=$(sed -n "s/^$id //p" "$WORK/fits" | head -n 1)
			[ -n "$fit" ] || fail "run $run names the FIT $id, which is not among the files"
			kernel=$(component "$fit" kernel-1)
			fdt=$(component "$fit" fdt-1)
			echo "fit ${fit##*/} $(sized "$fit")"
			echo "fit-kernel $kernel"
			echo "fit-dtb $fdt"
			[ "$kernel $fdt $pair_init" != "$image $dtb $init" ] || one=yes
		fi
		echo "one-build $one"
		while read -r name; do
			[ "$name" = bootargs ] || echo "chosen $name $(hexdump < "$dir/chosen/$name")"
		done < "$dir/names"
		sed 's/^/boot-id /' "$dir/boot-id"
		sed 's/^/running-system /' "$dir/running-system"
	done
} > "$WORK/fixture"

grep -c '^one-build yes$' "$WORK/fixture" > "$WORK/count" || true
echo "$(cat "$WORK/count") of $(echo "$RUNS" | wc -w) exports are of a FIT with this Image, this DTB and this stage1" >&2
if [ "$MODE" = write ]; then
	cat "$WORK/fixture" > "$FIXTURE"
else
	diff -u "$FIXTURE" "$WORK/fixture" >&2 || {
		echo "build-identity: the inputs no longer give $FIXTURE" >&2
		exit 1
	}
	echo "the inputs give $FIXTURE" >&2
fi
