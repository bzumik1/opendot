#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
set -eu

usage() {
	echo "usage: $0 [--build] [--part kit|nand] [--seconds N] BUILDROOT_OUTPUT KIT_DIR linux-6.12.120.tar.xz" >&2
	exit 2
}

fail() {
	echo "verify-option-b-kit: $*" >&2
	exit 1
}

make_kit=0
part=all
seconds=0
while [ $# -gt 3 ]; do
	case $1 in
	--build)
		make_kit=1
		shift
		;;
	--part)
		part=$2
		shift 2
		;;
	--seconds)
		seconds=$2
		shift 2
		;;
	*) usage ;;
	esac
done
[ $# -eq 3 ] || usage
case $part in
all | kit | nand) ;;
*) usage ;;
esac
case $seconds in
'' | *[!0-9]*) usage ;;
esac
repo=$(cd "$(dirname "$0")/.." && pwd)
build=$(cd "$1" && pwd)
mkdir -p "$2"
kit=$(cd "$2" && pwd)
tarball=$(cd "$(dirname "$3")" && pwd)/${3##*/}
[ -f "$tarball" ] || fail "$tarball is missing"
image=opendot-usb-flasher-tools

cd "$repo"
case $kit in
"$repo"/*) git check-ignore -q "$kit/opendot-usb-flasher.itb" || fail "$kit is not ignored by git" ;;
esac
tracked=$(git ls-files -- '*.itb' '*.sqfs' '*.dtb' '*.img' '*.bin' '*.cpio')
[ -z "$tracked" ] || fail "git tracks binaries: $tracked"
git ls-files -z -co --exclude-standard -- tools/usb-flasher tools/verify-option-b-kit.sh \
	docs/usb-flasher-kit.md docs/non-usb-update-plan.md .github/workflows/usb-flasher.yml |
	PYTHONDONTWRITEBYTECODE=1 xargs -0 python3 tools/usb-flasher/scan.py

docker build -q -t "$image" - < tools/usb-flasher/Dockerfile > /dev/null
box() {
	docker run --rm --init --network=none --cap-drop ALL --security-opt no-new-privileges \
		-v "$repo:/repo:ro" -v "$build:/build:ro" -v "$kit:/kit" -v "$tarball:/linux.tar.xz:ro" -w /repo "$image" "$@"
}
if [ "$make_kit" -eq 1 ]; then
	box tools/usb-flasher/build.sh /build /kit
fi
[ -f "$kit/opendot-usb-flasher.itb" ] || fail "there is no FIT in $kit, use --build"
box tools/usb-flasher/verify.sh /build /kit /linux.tar.xz "${JOBS:-4}" "$part" "$seconds"
