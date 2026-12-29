#!/bin/sh
set -eu

if [ "$#" -ne 1 ]; then
	echo "usage: $0 NEW_DIR" >&2
	exit 2
fi

repo=$(cd "$(dirname "$0")/.." && pwd)
out=${OPENDOT_OUT:-$repo/out}
new=$1
images=$out/build/images
legal=$out/build/legal-info
root=system-cannoli-base.sqfs

fail() {
	echo "make-source-bundle: $1" >&2
	exit 1
}

[ ! -e "$new" ] || fail "$new exists"
[ -z "$(git -C "$repo" status --porcelain)" ] || fail "the tree has uncommitted changes, so no commit is its source"
[ -s "$images/SHA256SUMS" ] || fail "no finished image in $images"
revision=$(git -C "$repo" rev-parse HEAD)
(cd "$images" && sha256sum --quiet -c SHA256SUMS) || fail "the images differ from their SHA256SUMS"

"$repo/tools/build-image.sh" legal-info
(cd "$images" && sha256sum --quiet -c SHA256SUMS) || fail "the images changed"
(cd "$legal" && sha256sum --quiet -c legal-info.sha256) || fail "legal-info is damaged"

for part in manifest.csv host-manifest.csv buildroot.config; do
	[ -s "$legal/$part" ] || fail "legal-info has no $part"
done
if grep -E '^"?opendot-' "$legal/manifest.csv" | sed 's/,"[^"]*"$//' | grep -iE 'unknown|not saved'; then
	fail "an OpenDot package has no licence or licence file"
fi
set -- "$legal"/sources/linux-[0-9]*
[ "$#" -eq 1 ] && [ -d "$1" ] || fail "legal-info has no Linux source"
linux=$1
ls "$linux"/linux-*.tar.* > /dev/null || fail "legal-info has no Linux archive"
diff -r "$repo/buildroot/board/cannoli/echo64/patches/mt8519-612" "$linux/echo64-mt8519-612" > "$legal/echo64.diff" || [ $? -eq 1 ] || fail "cannot compare the echo64 kernel sources"
if grep -vxF -e "Only in $linux/echo64-mt8519-612: LICENSE" -e "Only in $linux/echo64-mt8519-612: NOTICE" "$legal/echo64.diff"; then
	fail "the echo64 kernel sources differ from the repository"
fi
rm "$legal/echo64.diff"
for patch in "$repo"/buildroot/patches/linux/*.patch; do
	cmp "$patch" "$linux/$(basename "$patch")" || fail "a Linux patch is missing"
	grep -qxF "$(basename "$patch")" "$linux/series" || fail "$(basename "$patch") is not in the series"
done

mkdir -p "$new"
cp -a "$legal" "$new/legal-info"
git -C "$repo" archive --format=tar --prefix="opendot-$revision/" "$revision" | gzip -n -9 > "$new/opendot-$revision.tar.gz"
"$out/build/host/bin/unsquashfs" -q -n -d "$new/notices" "$images/$root" usr/share/licenses lib/firmware/LICENCE.mediatek > /dev/null
for part in usr/share/licenses/opendot-agent/crates.txt lib/firmware/LICENCE.mediatek; do
	[ -s "$new/notices/$part" ] || fail "the image has no $part"
done
cp "$images/SHA256SUMS" "$new/IMAGES.SHA256SUMS"
(
	cd "$new"
	sums=$(find . -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum)
	printf '%s\n' "$sums" > SHA256SUMS
)
echo "sources and notices of $revision are in $new"
