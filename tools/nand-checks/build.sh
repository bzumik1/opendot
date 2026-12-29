#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu

here=$(cd "$(dirname "$0")" && pwd)
[ "$#" -eq 1 ] || {
	echo "usage: $0 OUT_DIR" >&2
	exit 2
}
mkdir -p "$1"
out=$(cd "$1" && pwd)
image=${NAND_CHECK_IMAGE:-opendot-usb-flasher-tools}
name=nand-check-build-$$
trap 'docker rm -f "$name" > /dev/null 2>&1 || :' EXIT INT TERM HUP
user=$(id -u):$(id -g)
if docker info --format '{{json .SecurityOptions}}' | grep -q rootless; then user=0:0; fi

docker run --rm --init --name "$name" --pull=never --network=none --cap-drop ALL \
	--security-opt no-new-privileges --user "$user" -v "$here:/src:ro" -v "$out:/out" "$image" sh -euc '
	cross=aarch64-linux-gnu-
	build() {
		"${cross}gcc" -std=gnu11 -Os -Wall -Wextra -Werror -fno-pie -static -no-pie \
			-ffile-prefix-map=/src=. -Wl,--build-id=none -Wl,-z,noexecstack -Wl,-s \
			-o "$1" /src/nand-check.c
	}
	build /tmp/first
	build /out/nand-check
	cmp /tmp/first /out/nand-check
	elf=$("${cross}readelf" -W -h -l -d /out/nand-check)
	echo "$elf" | grep -q "Class: *ELF64$"
	echo "$elf" | grep -q "Machine: *AArch64$"
	echo "$elf" | grep -q "Type: *EXEC "
	echo "$elf" | grep -q "There is no dynamic section in this file"
	if echo "$elf" | grep -qE "INTERP|DYNAMIC| RWE "; then
		echo "nand-check is not a plain static program" >&2
		exit 1
	fi
'
sha256sum "$out/nand-check"
