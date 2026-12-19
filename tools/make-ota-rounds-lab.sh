#!/bin/sh
set -eu
umask 077
if [ "$#" -ne 5 ]; then
	echo "usage: $0 UBOOT_TOOLS PACKAGING DEFAULT_PAIR HTTPS_PAIR NEW_LAB_DIR" >&2
	exit 2
fi
root=$(dirname "$(dirname "$(realpath "$0")")")
commit=0f82422fe550b085abc379635358465ea6e943f6
uboot=$(realpath "$1")
packaging=$(realpath "$2")
plain=$(realpath "$3")
https=$(realpath "$4")
out=$(realpath -m "$5")
[ ! -e "$5" ] && [ ! -L "$5" ] || exit 1
work=$(mktemp -d "$(dirname "$out")/.rounds.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
trap 'exit 130' HUP INT TERM
mkdir "$work/kit" "$work/result"
git -C "$root" archive "$commit" tools/handover-tools.sh tools/linux-fit-inputs.txt \
	tools/make-ota-test-package.sh tools/approve-package.sh tools/make-ota-test-approvals.sh >"$work/kit.tar"
tar -xf "$work/kit.tar" -C "$work/kit"
tools=$work/kit/tools
sed -i "s/^TOOLS_COMMIT=.*/TOOLS_COMMIT=$commit/" "$tools/handover-tools.sh"
grep -qx "TOOLS_COMMIT=$commit" "$tools/handover-tools.sh"
mkdir -p "$work/cache/linux/packaging"
awk '$1 == "packaging" {print $4 "  linux/packaging/" $3}' "$tools/linux-fit-inputs.txt" >"$work/cache/SHA256SUMS"
while read -r hash file; do
	src=$packaging/${file#linux/packaging/}
	[ -f "$src" ] && [ ! -L "$src" ]
	install -D -m 755 "$src" "$work/cache/$file"
	[ "$(sha256sum <"$work/cache/$file" | cut -d' ' -f1)" = "$hash" ]
done <"$work/cache/SHA256SUMS"

pair() (
	dir=$work/$1
	mkdir "$dir"
	cd "$dir"
	for file in cannoli-612-Image mt8519-amazon-cannoli-ro.dtb system-cannoli-base.manifest system-cannoli-base.sqfs; do
		[ -f "$2/$file" ] && [ ! -L "$2/$file" ]
		cp "$2/$file" .
	done
	sha256sum -c --quiet -
	printf 'commit %s\nlab-profile %s\n' "$commit" "$1" >ORIGIN
	sha256sum ORIGIN cannoli-612-Image mt8519-amazon-cannoli-ro.dtb system-cannoli-base.* >SHA256SUMS
)

pair plain "$plain" <<'PLAIN'
a56bde3fee6c9dd060588419db7f122a99083ba209b1500db2df23ae999550cc  cannoli-612-Image
5a002bbf92e34a160133742876f8a14d1cfd68d793c63ad0e77f6d76b914a3d1  mt8519-amazon-cannoli-ro.dtb
d12da40b1547ac3d899c3e8ba22c5cf2f0aa7e1e9f32f6581b59fea0f11b4892  system-cannoli-base.manifest
41c77df8311ba968201b99bb3894ac159f0e04dc396055b85875ff7f2763b966  system-cannoli-base.sqfs
PLAIN
pair https "$https" <<'HTTPS'
b20c4c26eb01bc807843f4b18b9592feb1c39128588a1ec870a6203f58185e60  cannoli-612-Image
5a002bbf92e34a160133742876f8a14d1cfd68d793c63ad0e77f6d76b914a3d1  mt8519-amazon-cannoli-ro.dtb
714c268829fb10c3df17b21e020f39d5490d2f06bbcc00ca32832285af780328  system-cannoli-base.manifest
9e305e2eccb9f449597a33652b288a1eb92686cb49d1e671a24648a212879e58  system-cannoli-base.sqfs
HTTPS

result=$work/result
"$tools/make-ota-test-package.sh" "$root" "$uboot" "$work/cache" "$work/plain" "$work/https" "$result/package"
"$tools/make-ota-test-approvals.sh" "$result/package" "$root" "$uboot" "$result/approvals"
mkdir "$result/pairs"
cp -R "$result/approvals/second/builds" "$result/pairs/builds"
awk 'BEGIN {print "opendot-ota-approved 1"}
	$1 == "build" && ($2 == "1.0" || $2 == "1.1") {
		$2 = ($2 == "1.0" ? "old" : "new")
		print
	}' "$result/approvals/second/approved" >"$result/pairs/approved"
(
	cd "$result/pairs"
	[ "$(wc -l <approved)" -eq 3 ]
	awk '/^build / {print $4 "  builds/" $4 ".itb"; print $6 "  builds/" $6 ".sqfs"}' approved | sha256sum -c --quiet -
)
mv -nT "$result" "$out"
[ ! -d "$result" ]
echo "Made test fixtures for Home Assistant and the UBI guest"
