#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
"$here/build-kernel.sh"
if [ -z "${USERDATA_HELPER:-}" ]; then
	(cd "$repo" && CARGO_TARGET_DIR="$repo/out/cargo-datastore" cargo build --locked --release \
		--target aarch64-unknown-linux-musl -p opendot-datastore)
fi
python3 -IB "$here/userdata_test.py" "$@"
exec python3 -IB "$here/system_test.py" "$@"
