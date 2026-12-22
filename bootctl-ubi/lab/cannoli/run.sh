#!/bin/sh
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../.." && pwd)
work=${LAB_CANNOLI_OUT:-$repo/out/ubi-lab-cannoli}
mkdir -p "$work"
log=$work/run.log
sh "$here/build-guest.sh"
(
	cd "$repo"
	CARGO_TARGET_DIR=$work/target-ota nice -n 19 cargo build --locked -p opendot-ota-controller --bin opendot-ota-controller
)
status=0
python3 -IB "$here/ota.py" "$@" > "$log" 2>&1 || status=$?
grep -a '^LAB cannoli' "$log" || status=1
exit "$status"
