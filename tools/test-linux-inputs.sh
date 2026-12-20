#!/bin/sh
set -eu
export LC_ALL=C
src=$(cd "$(dirname "$0")/../buildroot" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
trap 'exit 1' HUP INT TERM
cd "$tmp"
board=board/cannoli
echo64=$board/echo64/patches/mt8519-612
mkdir -p baseline/linux
(cd "$src" && cp -R --parents "$board/linux-inputs.sh" "$board/linux.fragment" "$board/echo64/configs" "$echo64" patches/linux "$tmp/baseline")
guard=$board/linux-inputs.sh
list=linux/.applied_patches_list
stamp=linux/.opendot-linux-inputs
mkdir fixture
cd fixture
cp -R ../baseline/. .
printf '%s\n' "$PWD"/patches/linux/*.patch >"$list"
sh "$guard" record linux
[ -f "$stamp" ] && [ ! -L "$stamp" ] || exit 1
sh "$guard" check linux
cp "$list" "$stamp" ../baseline/linux/
set -- patches/linux/*.patch
patch=$1
driver=$echo64/drivers/gpio/gpio-amzncpld.c
for case_name in absent stamp driver patch hash extra-patch extra-source removed config fragment missing duplicate order link; do
	case "$case_name" in
	absent) rm "$stamp" ;;
	stamp) printf x >>"$stamp" ;;
	driver) printf x >>"$driver" ;;
	patch) printf x >>"$patch" ;;
	hash) printf x >>patches/linux/linux.hash ;;
	extra-patch) cp "$patch" patches/linux/0099-extra.patch ;;
	extra-source) touch "$echo64/sound/extra.c" ;;
	removed) rm "$driver" ;;
	config) printf x >>"$board/echo64/configs/mt8519-612-base.config" ;;
	fragment) printf x >>"$board/linux.fragment" ;;
	missing) sed -i '$d' "$list" ;;
	duplicate) head -n 1 ../baseline/"$list" >>"$list" ;;
	order) sort -r -o "$list" "$list" ;;
	link) ln -sf "$tmp/baseline/$driver" "$driver" ;;
	esac
	if sh "$guard" check linux >log 2>&1 || ! grep -q '^OpenDot Linux inputs:' log; then
		cat log >&2
		echo "expected refusal for $case_name" >&2
		exit 1
	fi
	cd ..
	rm -r fixture
	cp -R baseline fixture
	cd fixture
done
sh "$guard" check linux
echo 'Linux input checks passed'
