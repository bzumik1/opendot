#!/bin/sh
set -eu
repo=$(cd "$(dirname "$0")/../.." && pwd)
from=${1:?usage: extract-transfer.sh OPENDOT_OTA_REPOSITORY [--head]}
commit=838d973630d703fcaaa3ec043c3d335abec63fc9
case $# in
1) ;;
2) [ "$2" = --head ] || exit 2
   commit=$(git -C "$from" rev-parse --verify HEAD) ;;
*) exit 2 ;;
esac
fail() {
	echo "extract-transfer.sh: $1" >&2
	exit 1
}
changed() {
	fail "$1 changed: review bootctl-ubi/pair/ against it, then update the blob ID in this script"
}
approval=02dcfd7e4db4b39a4a3525c487d3fd8667427644
[ "$(git -C "$from" rev-parse "$commit:bootctl/src/approved.rs")" = "$approval" ] || changed bootctl/src/approved.rs
[ "$(git hash-object --no-filters "$repo/bootctl/src/approved.rs")" = "$approval" ] || changed bootctl/src/approved.rs
out=$repo/out/ubi-lab/transfer
rm -rf "$out"
mkdir -p "$out"
while read -r blob path; do
	[ "$(git -C "$from" rev-parse "$commit:$path")" = "$blob" ] || changed "$path"
	git -C "$from" cat-file blob "$blob" > "$out/$(basename "$path")"
	[ "$(git hash-object --no-filters "$out/$(basename "$path")")" = "$blob" ] || fail "$path was not copied unchanged"
	echo "$blob $path"
done <<'FILES'
942bea6c0e80b85ed6297637f9cd0ded3c1ca5d2 ota-sim/src/conditions.rs
70cabc78920d7b54c164d047107a59692d6096cb ota-sim/src/device.rs
345f59bf3507df135f613232bae67d6cba67555f ota-sim/src/faults.rs
8d93f0e5e662ed29bc61d7c337e48cf1d0140890 ota-sim/src/server.rs
81533d80e25f96a5188586bdadb4c799e348ff49 ota-sim/src/supervision.rs
2b99cfe3170757487d2a9ba83dd540881c44a263 ota-sim/src/volumes.rs
2eab6042c88048f2e96f51048fe398ba806a01d7 ota/src/approved.rs
763bcc518977b95f059725e9cfefbe7d9b302f85 ota/src/files.rs
e219696166514ed1981cbf8082bdb84360ec5973 ota/src/measure.rs
FILES
echo "commit $commit" > "$out/ORIGIN"
