#!/bin/sh
set -eu

cd "$(dirname "$0")/.."
find bootloader/u-boot tools/build-bootloader.sh -type f ! -path '*/__pycache__/*' | LC_ALL=C sort |
	while IFS= read -r file; do
		sha256sum "$file"
	done | sha256sum | cut -d' ' -f1
