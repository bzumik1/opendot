#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
set -eu
export PYTHONDONTWRITEBYTECODE=1

[ $# -eq 4 ] || {
	echo "usage: $0 BUILDROOT_OUTPUT KIT_DIR LINUX_TARBALL JOBS" >&2
	exit 2
}
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
build=$(cd "$1" && pwd)
kit=$(cd "$2" && pwd)
tarball=$3
jobs=$4
fit=$kit/opendot-usb-flasher.itb
work=$kit/lab
abi=$repo/bootloader/u-boot/src/board/opendot/cannoli
mkdir -p "$work"

step() {
	echo "== $*"
}

step "scripts"
shellcheck -S warning "$here"/*.sh "$here"/lab/*.sh "$repo/tools/verify-option-b-kit.sh" "$repo/tools/make-ram-linux-fit.sh"
python3 "$here/test_scan.py"

step "reboot_arg"
"$here/build-reboot-arg.sh" "$work/reboot_arg"
cmp "$work/reboot_arg" "$kit/reboot_arg"
echo "static ARM64 program, the build gives the same bytes: $(sha256sum < "$kit/reboot_arg" | cut -c1-64)"

step "flasher FIT"
rm -rf "$work/parts"
python3 "$here/check_fit.py" --extract "$work/parts" "$fit" "$build" "$kit/reboot_arg"
OPENDOT_KIT_BUILD=$build OPENDOT_KIT_DIR=$kit python3 "$here/test_check_fit.py"

step "U-Boot containers"
python3 "$here/test_check_uboot.py"

step "slot records"
set -- -std=c11 -O2 -Wall -Wextra -Werror -I "$abi" "$repo/bootctl/tests/oracle/driver.c" "$abi/opendot_ab.c"
gcc "$@" -o "$work/oracle-host"
aarch64-linux-gnu-gcc -static "$@" -o "$work/oracle"
OPENDOT_ORACLE=$work/oracle-host python3 "$here/test_make_record.py"

step "the flasher in QEMU"
python3 "$here/lab/run.py" --only real "$work" "$build/images/system-cannoli-base.sqfs" "$work/oracle"

step "Option B on a synthetic NAND in QEMU"
"$here/lab/build-kernel.sh" "$tarball" "$work/kernel" "$jobs"
python3 "$here/lab/run.py" --only nand "$work" "$build/images/system-cannoli-base.sqfs" "$work/oracle"

step "result"
echo "$(wc -c < "$fit") bytes, SHA-256 $(sha256sum < "$fit" | cut -c1-64)"
echo "verify-option-b-kit: PASSED"
