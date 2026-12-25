#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
set -eu
export PYTHONDONTWRITEBYTECODE=1

[ $# -eq 1 ] || {
	echo "usage: $0 WORK_DIR" >&2
	exit 2
}
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
mkdir -p "$1"
work=$(cd "$1" && pwd)
abi=$repo/bootloader/u-boot/src/board/opendot/cannoli

step() {
	echo "== $*"
}

oracle() {
	compiler=$1
	name=$2
	shift 2
	"$compiler" "$@" -std=c11 -O2 -Wall -Wextra -Werror -I "$abi" "$repo/bootctl/tests/oracle/driver.c" "$abi/opendot_ab.c" -o "$work/$name"
}

step "scripts"
shellcheck -S warning "$here"/*.sh "$here"/lab/*.sh "$repo/tools/nand-checks/build.sh" "$repo/tools/verify-option-b-kit.sh" "$repo/tools/make-ram-linux-fit.sh"
for script in "$here/opendot-flash.sh" "$here"/lab/guest-*.sh; do
	busybox ash -n "$script"
done
python3 "$here/test_scan.py"

step "reboot_arg"
"$here/build-reboot-arg.sh" "$work/reboot_arg"

step "U-Boot containers"
python3 "$here/test_check_uboot.py"
python3 "$here/test_opendot_flash.py"

step "transfer"
python3 "$here/test_transfer.py"

step "access files"
python3 "$here/test_make_access.py"

step "NAND comparison"
python3 -I "$repo/tools/nand-checks/test_nand_dump_compare.py"

step "mutated inputs"
python3 "$here/test_check_fit.py"
python3 "$here/test_mutation.py"

step "slot records"
oracle gcc oracle-host
oracle aarch64-linux-gnu-gcc oracle -static
OPENDOT_ORACLE=$work/oracle-host python3 "$here/test_make_record.py"
echo "test-offline: PASSED"
