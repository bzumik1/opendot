#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu
here=$(cd "$(dirname "$0")" && pwd)
"$here/build-kernel.sh" guarded unguarded
exec python3 -IB "$here/guard_test.py" "$@"
