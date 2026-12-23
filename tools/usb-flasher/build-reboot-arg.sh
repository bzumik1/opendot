#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu

here=$(cd "$(dirname "$0")" && pwd)
[ "$#" -eq 1 ] || {
	echo "usage: $0 OUT" >&2
	exit 2
}
out=$1
cross=${CROSS_COMPILE:-aarch64-linux-gnu-}

"${cross}gcc" -std=gnu11 -Os -Wall -Wextra -Werror -ffreestanding -fno-builtin -fno-pie \
	-fno-stack-protector -fno-asynchronous-unwind-tables -mgeneral-regs-only -static -no-pie \
	-nostdlib -nostartfiles -Wl,--build-id=none -Wl,-z,noexecstack -Wl,-z,max-page-size=65536 \
	-Wl,-s -o "$out" "$here/reboot_arg.c"
elf=$("${cross}readelf" -W -h -l -d "$out")
echo "$elf" | grep -q 'Class: *ELF64$'
echo "$elf" | grep -q 'Machine: *AArch64$'
echo "$elf" | grep -q 'Type: *EXEC '
echo "$elf" | grep -q 'There is no dynamic section in this file'
if echo "$elf" | grep -qE 'INTERP|DYNAMIC| RWE '; then
	echo "$out is not a plain static program" >&2
	exit 1
fi
