#!/bin/sh
set -eu

usage() {
	echo "usage: $0 OPENDOT_UBOOT_TOOL BOOTLOADER_OUT_DIR LABEL SEQUENCE NEW_DIR" >&2
	echo "BOOTLOADER_OUT_DIR is the output of tools/build-bootloader.sh with OPENDOT_FIT_PUBKEY, built from this commit." >&2
	exit 2
}

fail() {
	echo "make-uboot-pair: $*" >&2
	exit 1
}

[ $# -eq 5 ] || usage
repo=$(dirname "$(dirname "$(realpath "$0")")")
tool=$(realpath "$1")
prod=$(realpath "$2")/production
label=$3
sequence=$4
out=$5

[ -f "$tool" ] || fail "no such file: $tool"
[ -f "$prod/u-boot-signed.bin" ] || fail "$prod has no production loader; a loader without the FIT key is never packed"
dirty=$(git -C "$repo" status --porcelain) || fail "cannot read the state of the checkout"
[ -z "$dirty" ] || fail "the checkout has uncommitted changes"
(cd "$prod" && sha256sum -c --quiet SHA256SUMS >&2) || fail "the production loader differs from its SHA256SUMS"
source=$("$repo/tools/uboot-source-id.sh")
[ "$(cat "$prod/SOURCE" 2>/dev/null)" = "$source" ] || fail "the production loader was not built from this commit"
time=$(git -C "$repo" log -1 --format=%ct -- bootloader/u-boot tools/build-bootloader.sh)

"$tool" pack "$prod/u-boot-signed.bin" "$label" "$sequence" "$time" "$out"
{
	echo "commit $(git -C "$repo" rev-parse HEAD)"
	echo "source $source"
	echo "label $label"
	echo "sequence $sequence"
	echo "loader-sha256 $(sha256sum <"$prod/u-boot-signed.bin" | cut -d' ' -f1)"
	cat "$prod/KEY"
} >"$out/ORIGIN"
(cd "$out" && sha256sum uboot_a.fit uboot_b.fit ORIGIN >SHA256SUMS)
cat "$out/ORIGIN" "$out/SHA256SUMS"
