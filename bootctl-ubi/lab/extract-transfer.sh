#!/bin/sh
set -eu
repo=$(cd "$(dirname "$0")/../.." && pwd)
from=${1:?usage: extract-transfer.sh OPENDOT_OTA_REPOSITORY [--head]}
commit=38ac3a1f586460d89b40b9853528c4e3e5a034dc
case $# in
1) ;;
2) [ "$2" = --head ] || exit 2
   commit=$(git -C "$from" rev-parse --verify HEAD) ;;
*) exit 2 ;;
esac
out=$repo/out/ubi-lab/transfer
rm -rf "$out"
mkdir -p "$out"
while read -r blob path; do
	[ "$(git -C "$from" rev-parse "$commit:$path")" = "$blob" ]
	git -C "$from" cat-file blob "$blob" > "$out/$(basename "$path")"
	[ "$(git hash-object --no-filters "$out/$(basename "$path")")" = "$blob" ]
	echo "$blob $path"
done <<'FILES'
942bea6c0e80b85ed6297637f9cd0ded3c1ca5d2 ota-sim/src/conditions.rs
ee0b8858d3cf25a4a9b43b4b0beb7ddee51fb901 ota-sim/src/device.rs
84e614aca659fb057a6b334db05726221103890a ota-sim/src/faults.rs
81533d80e25f96a5188586bdadb4c799e348ff49 ota-sim/src/supervision.rs
93fc1cfd8b2ac97aa18477351ad9437b876a2af2 ota-sim/src/volumes.rs
635908673d5dde0b1bd639808668174897ab8935 ota/src/approved.rs
4fa7c40238a70eed31a3b7404b4ce60bfb8dc0ce ota/src/files.rs
e219696166514ed1981cbf8082bdb84360ec5973 ota/src/measure.rs
FILES
echo "commit $commit" > "$out/ORIGIN"
