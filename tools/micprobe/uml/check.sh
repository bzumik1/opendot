#!/bin/bash
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../.." && pwd)
driver=drivers/gpio/gpio-amzncpld.c
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

die() { echo "check.sh: $*" >&2; exit 1; }

shellcheck -S warning "$here/run.sh" "$here/check.sh"
rustfmt --edition 2024 --check "$here/guest.rs"
rustc --edition 2024 --crate-name micprobe --crate-type lib --emit=metadata -D warnings \
	-o "$tmp/libmicprobe.rmeta" "$here/../src/lib.rs"
rustc --edition 2024 --emit=metadata -D warnings --extern "micprobe=$tmp/libmicprobe.rmeta" \
	-o "$tmp/guest.rmeta" "$here/guest.rs"

mkdir -p "$tmp/$(dirname "$driver")"
cp "$repo/buildroot/board/cannoli/echo64/patches/mt8519-612/$driver" "$tmp/$driver"
cd "$tmp"
export GIT_CEILING_DIRECTORIES=$tmp
for p in "$repo"/buildroot/patches/linux/*.patch; do
	if grep -qx "+++ b/$driver" "$p"; then
		git apply --include="$driver" "$p"
	fi
done
grep -q mute_diag "$driver" || die "the driver has no diagnostic"
for p in "$here"/mutants/*.patch; do
	git apply --check "$p" || die "$(basename "$p") does not apply"
	patch --dry-run -s -F0 --batch "$driver" < "$p" || die "$(basename "$p") fails with GNU patch"
	awk -v n="$(basename "$p" .patch)" '$1 == n && NF > 1 { f = 1 } END { exit !f }' \
		"$here/mutants/expected" || die "$(basename "$p") has no expected failures"
done

! grep -rnE '^[^#]*(MUTE_DIAG|CPLDSIM)[^=]*=[ym]' "$repo/buildroot" --include='*config*' --include='*.fragment' ||
	die "an image configuration turns the diagnostic or the simulator on"
echo "checks passed"
