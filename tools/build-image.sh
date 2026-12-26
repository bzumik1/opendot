#!/bin/sh
set -eu

BUILDROOT_VERSION=2026.02.3
BUILDROOT_COMMIT=679b9ead7620bbf193620d1ebf56f53c1764d37a
IMAGE=opendot-buildroot

repo=$(cd "$(dirname "$0")/.." && pwd)
out=${OPENDOT_OUT:-$repo/out}
jobs=${OPENDOT_JOBS:-8}
local_dir=${OPENDOT_LOCAL_DIR:-$repo/local}
targets=${*:-all}

set --
if [ -d "$local_dir" ]; then
	set -- -v "$(cd "$local_dir" && pwd):/local:ro"
fi
if [ "${OPENDOT_RECACHE:-}" = true ]; then
	set -- "$@" -e CCACHE_RECACHE=1
fi

mkdir -p "$out" "${OPENDOT_DL_DIR:-$out/dl}" "${OPENDOT_CCACHE_DIR:-$out/ccache}"
dl_dir=$(cd "${OPENDOT_DL_DIR:-$out/dl}" && pwd)
ccache_dir=$(cd "${OPENDOT_CCACHE_DIR:-$out/ccache}" && pwd)
docker build -q -t "$IMAGE" - < "$repo/buildroot/Containerfile" > /dev/null

docker run --rm \
	-v "$repo:/opendot:ro" \
	-v "$out:/out" \
	-v "$dl_dir:/dl" \
	-v "$ccache_dir:/ccache" \
	"$@" \
	-e OPENDOT_LOCAL_DIR=/local \
	-e BUILDROOT_VERSION="$BUILDROOT_VERSION" \
	-e BUILDROOT_COMMIT="$BUILDROOT_COMMIT" \
	-e BR2_DL_DIR=/dl \
	-e BR2_CCACHE_DIR=/ccache \
	-e CCACHE_MAXSIZE=1G \
	-e CCACHE_NODIRECT=1 \
	-e CCACHE_COMPILERCHECK=content \
	-e JOBS="$jobs" \
	-e TARGETS="$targets" \
	"$IMAGE" sh -euc '
		scripts="tools/build-image.sh tools/build-fit.sh tools/make-ram-linux-fit.sh tools/check-ram-linux-fit.sh buildroot/board/cannoli/post-image.sh"
		for s in $scripts; do
			sh -n "$s"
		done
		shellcheck -S warning $scripts
		src=/out/buildroot-$BUILDROOT_VERSION
		if [ ! -d "$src/.git" ]; then
			git clone -q --depth 1 --branch "$BUILDROOT_VERSION" https://gitlab.com/buildroot.org/buildroot.git "$src"
		fi
		[ "$(git -C "$src" rev-parse HEAD)" = "$BUILDROOT_COMMIT" ] || {
			echo "Buildroot $BUILDROOT_VERSION is not commit $BUILDROOT_COMMIT" >&2
			exit 1
		}
		make -s -C "$src" O=/out/build BR2_EXTERNAL=/opendot/buildroot opendot_cannoli_defconfig
		make -C "$src" O=/out/build BR2_JLEVEL="$JOBS" $TARGETS
		ccache=/out/build/host/bin/ccache
		if [ -x "$ccache" ]; then
			export BR_CACHE_DIR=/ccache
			"$ccache" --show-stats --zero-stats || echo "no ccache statistics" >&2
		fi
	'

case " $targets " in
*" all "*) ls -l "$out/build/images/cannoli-612-Image" "$out/build/images/mt8519-amazon-cannoli-ro.dtb" "$out/build/images/system-cannoli-base.sqfs" "$out/build/images/cannoli-612-ram-dryrun.itb" "$out/build/images/cannoli-612-unsigned.itb" ;;
esac
