#!/bin/sh
set -eu
. "$(dirname "$0")/net-out.sh"
archive=${1:?pass linux-6.12.120.tar.xz}
hash=$(awk '$1 == "sha256" && $3 == "linux-6.12.120.tar.xz" {print $2}' "$repo/buildroot/patches/linux/linux.hash")
[ "$(sha256sum <"$archive" | cut -d" " -f1)" = "$hash" ] || { echo "wrong Linux archive" >&2; exit 1; }
mkdir -p "$work"
tree=$work/linux
mkdir "$tree"
tar -xf "$archive" --strip-components=1 -C "$tree"
cp "$repo/bootctl-ubi/lab/synthnand.c" "$tree/drivers/mtd/"
printf '\nobj-y += synthnand.o\n' >> "$tree/drivers/mtd/Makefile"
