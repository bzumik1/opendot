#!/bin/sh
set -eu
repo=$(cd "$(dirname "$0")/../.." && pwd)
from=${1:?usage: extract-transfer.sh OPENDOT_OTA_REPOSITORY}
commit=0de2f36961cefa2e619ec31b0bea688c107f2b18
out=$repo/out/ubi-lab/transfer
rm -rf "$out"
mkdir -p "$out"
while read -r blob path; do
	[ "$(git -C "$from" rev-parse "$commit:$path")" = "$blob" ]
	git -C "$from" cat-file blob "$blob" > "$out/$(basename "$path")"
	[ "$(git hash-object --no-filters "$out/$(basename "$path")")" = "$blob" ]
	echo "$blob $path"
done <<'FILES'
7ed315ba90ca49a595a5015133c8ca38b4c08c36 ota-sim/src/device.rs
93fc1cfd8b2ac97aa18477351ad9437b876a2af2 ota-sim/src/volumes.rs
a896e5a1910680f3b066a51135725b220f09a3ac ota/src/approved.rs
46adcadd4ce4f36ae47dc2e581c961c8b4aa00be ota/src/files.rs
e219696166514ed1981cbf8082bdb84360ec5973 ota/src/measure.rs
FILES
echo "commit $commit" > "$out/ORIGIN"
