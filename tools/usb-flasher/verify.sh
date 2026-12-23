#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
set -eu
export PYTHONDONTWRITEBYTECODE=1

[ $# -eq 6 ] || {
	echo "usage: $0 BUILDROOT_OUTPUT KIT_DIR LINUX_TARBALL JOBS all|kit|nand SECONDS" >&2
	exit 2
}
here=$(cd "$(dirname "$0")" && pwd)
build=$(cd "$1" && pwd)
kit=$(cd "$2" && pwd)
tarball=$3
jobs=$4
part=$5
seconds=$6
fit=$kit/opendot-usb-flasher.itb
work=$kit/lab
sqfs=$build/images/system-cannoli-base.sqfs

step() {
	echo "== $*"
}

"$here/test-offline.sh" "$work"
cmp "$work/reboot_arg" "$kit/reboot_arg"
echo "static ARM64 program, the build gives the same bytes: $(sha256sum < "$kit/reboot_arg" | cut -c1-64)"

step "flasher FIT"
rm -rf "$work/parts"
python3 "$here/check_fit.py" --extract "$work/parts" "$fit" "$build" "$kit/reboot_arg"

if [ "$part" != nand ]; then
	OPENDOT_KIT_BUILD=$build OPENDOT_KIT_DIR=$kit python3 "$here/test_check_fit.py"
	step "the flasher in QEMU"
	python3 "$here/lab/run.py" --only real "$work" "$sqfs" "$work/oracle"
fi
if [ "$part" != kit ]; then
	step "Option B on a synthetic NAND in QEMU"
	"$here/lab/build-kernel.sh" "$tarball" "$work/kernel" "$jobs"
	python3 "$here/lab/run.py" --only nand --seconds "$seconds" "$work" "$sqfs" "$work/oracle"
fi

step "result"
echo "$(wc -c < "$fit") bytes, SHA-256 $(sha256sum < "$fit" | cut -c1-64)"
if [ "$part" = all ]; then
	echo "verify-option-b-kit: PASSED"
else
	echo "verify-option-b-kit: part $part PASSED"
fi
