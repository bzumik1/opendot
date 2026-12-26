#!/bin/sh
set -eu

board=$(cd "$(dirname "$0")/../buildroot/board/cannoli" && pwd)
cd "${1:?expected the Buildroot images directory}"
fit=cannoli-612-unsigned.itb
tmp=$(mktemp -d .fit.XXXXXX)
trap 'rm -rf "$tmp"' EXIT
cp "$board/cannoli-612.its" "$tmp/boot.its"
for file in cannoli-612-Image mt8519-amazon-cannoli-ro.dtb; do
    test -s "$file"
    ln -s "../$file" "$tmp/$file"
done
SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH:-0} mkimage -f "$tmp/boot.its" "$tmp/$fit" >/dev/null
bytes=$(wc -c < "$tmp/$fit")
if [ "$bytes" -gt 12697600 ]; then
    echo "FIT exceeds the 12697600-byte boot_a limit ($bytes bytes)" >&2
    exit 1
fi
mv "$tmp/$fit" "$fit"
echo "post-image: $fit $bytes bytes"
