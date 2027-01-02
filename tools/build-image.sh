#!/bin/sh
set -eu

BUILDROOT_VERSION=2026.02.3
BUILDROOT_COMMIT=679b9ead7620bbf193620d1ebf56f53c1764d37a
IMAGE=opendot-buildroot

repo=$(cd "$(dirname "$0")/.." && pwd)
out=${OPENDOT_OUT:-$repo/out}
jobs=${OPENDOT_JOBS:-8}
local_dir=${OPENDOT_LOCAL_DIR:-$repo/local}
stock_loader=${OPENDOT_STOCK_LOADER:-0}
agent_https=${OPENDOT_AGENT_HTTPS-0}
boot_observer=${OPENDOT_BOOT_OBSERVER-0}
improv=${OPENDOT_IMPROV-0}
ul9_ring=${OPENDOT_UL9_RING-0}
ul9_button=${OPENDOT_UL9_BUTTON-0}
mute_diag=${OPENDOT_MUTE_DIAG-0}
satellite=${OPENDOT_SATELLITE-0}
uboot_updates=${OPENDOT_UBOOT_UPDATES-0}
writable_data=${OPENDOT_WRITABLE_DATA-0}
wake_word=${OPENDOT_WAKE_WORD-stock}
installer_kernel=${OPENDOT_INSTALLER_KERNEL-0}
release=${OPENDOT_RELEASE-0}
targets=${*:-all}
revision=$(git -C "$repo" describe --always --dirty --abbrev=40 --exclude='*' 2> /dev/null || true)

case "$improv" in
0 | 1) ;;
*)
	echo "OPENDOT_IMPROV must be 0 or 1" >&2
	exit 1
	;;
esac
if [ "$improv" = 1 ] && [ "$stock_loader" = 1 ]; then
	echo "OPENDOT_IMPROV requires OpenDot U-Boot, incompatible with the stock loader" >&2
	exit 1
fi

case "$agent_https" in
0 | 1) ;;
*)
	echo "OPENDOT_AGENT_HTTPS must be 0 or 1" >&2
	exit 1
	;;
esac

case "$boot_observer" in
0 | 1) ;;
*)
	echo "OPENDOT_BOOT_OBSERVER must be 0 or 1" >&2
	exit 1
	;;
esac
if [ "$boot_observer" = 1 ] && [ "$stock_loader" = 1 ]; then
	echo "OPENDOT_BOOT_OBSERVER requires OpenDot U-Boot, incompatible with OPENDOT_STOCK_LOADER=1" >&2
	exit 1
fi

case "$ul9_ring" in
0 | 1) ;;
*)
	echo "OPENDOT_UL9_RING must be 0 or 1" >&2
	exit 1
	;;
esac
if [ "$ul9_ring" = 1 ] && [ "$stock_loader" = 1 ]; then
	echo "OPENDOT_UL9_RING requires OpenDot U-Boot, incompatible with OPENDOT_STOCK_LOADER=1" >&2
	exit 1
fi

case "$ul9_button" in
0 | 1) ;;
*)
	echo "OPENDOT_UL9_BUTTON must be 0 or 1" >&2
	exit 1
	;;
esac
if [ "$ul9_button" = 1 ] && [ "$stock_loader" = 1 ]; then
	echo "OPENDOT_UL9_BUTTON requires OpenDot U-Boot, incompatible with OPENDOT_STOCK_LOADER=1" >&2
	exit 1
fi
if [ "$ul9_button" = 1 ] && [ "$ul9_ring" = 1 ]; then
	echo "OPENDOT_UL9_BUTTON is incompatible with OPENDOT_UL9_RING=1" >&2
	exit 1
fi

case "$mute_diag" in
0 | 1) ;;
*)
	echo "OPENDOT_MUTE_DIAG must be 0 or 1" >&2
	exit 1
	;;
esac
if [ "$mute_diag" = 1 ] && [ "$stock_loader" = 1 ]; then
	echo "OPENDOT_MUTE_DIAG requires OpenDot U-Boot, incompatible with OPENDOT_STOCK_LOADER=1" >&2
	exit 1
fi

case "$satellite" in
0 | 1) ;;
*)
	echo "OPENDOT_SATELLITE must be 0 or 1" >&2
	exit 1
	;;
esac
if [ "$satellite" = 1 ] && [ "$stock_loader" = 1 ]; then
	echo "OPENDOT_SATELLITE requires OpenDot U-Boot, incompatible with OPENDOT_STOCK_LOADER=1" >&2
	exit 1
fi
if [ "$satellite" = 1 ] && { [ "$ul9_ring" = 1 ] || [ "$ul9_button" = 1 ]; }; then
	echo "OPENDOT_SATELLITE is incompatible with OPENDOT_UL9_RING=1 and OPENDOT_UL9_BUTTON=1" >&2
	exit 1
fi
if [ "$satellite" = 1 ]; then
	mute_diag=1
fi

case "$uboot_updates" in
0 | 1) ;;
*)
	echo "OPENDOT_UBOOT_UPDATES must be 0 or 1" >&2
	exit 1
	;;
esac
if [ "$uboot_updates" = 1 ] && [ "$stock_loader" = 1 ]; then
	echo "OPENDOT_UBOOT_UPDATES requires OpenDot U-Boot, incompatible with OPENDOT_STOCK_LOADER=1" >&2
	exit 1
fi
if [ "$uboot_updates" = 1 ] && [ "${OPENDOT_OTA-0}" != 1 ]; then
	echo "OPENDOT_UBOOT_UPDATES requires OPENDOT_OTA=1, whose programs write the loader" >&2
	exit 1
fi
case "$writable_data" in
0 | 1) ;;
*)
	echo "OPENDOT_WRITABLE_DATA must be 0 or 1" >&2
	exit 1
	;;
esac
if [ "$writable_data" = 1 ]; then
	if [ "$stock_loader" = 1 ]; then
		echo "OPENDOT_WRITABLE_DATA requires OpenDot U-Boot, incompatible with OPENDOT_STOCK_LOADER=1" >&2
		exit 1
	fi
	for file in wpa_supplicant.conf authorized_keys; do
		if [ ! -s "$local_dir/$file" ]; then
			echo "OPENDOT_WRITABLE_DATA needs $local_dir/$file, so that the unit stays reachable without userdata" >&2
			exit 1
		fi
	done
fi
case "$wake_word" in
stock) ;;
local)
	if [ "$satellite" != 1 ]; then
		echo "OPENDOT_WAKE_WORD=local needs OPENDOT_SATELLITE=1" >&2
		exit 1
	fi
	if [ ! -f "$local_dir/wake-word-local/provenance.json" ]; then
		echo "OPENDOT_WAKE_WORD=local needs a trained model in $local_dir/wake-word-local; see docs/wake-word-training.md" >&2
		exit 1
	fi
	;;
*)
	echo "OPENDOT_WAKE_WORD must be stock or local" >&2
	exit 1
	;;
esac

case "$installer_kernel" in
0 | 1) ;;
*)
	echo "OPENDOT_INSTALLER_KERNEL must be 0 or 1" >&2
	exit 1
	;;
esac
if [ "$installer_kernel" = 1 ] && [ "$stock_loader" = 1 ]; then
	echo "OPENDOT_INSTALLER_KERNEL requires OpenDot U-Boot, incompatible with OPENDOT_STOCK_LOADER=1" >&2
	exit 1
fi
case "$release" in
0) ;;
1) python3 -IB "$repo/tools/usb-ids.py" release ;;
*)
	echo "OPENDOT_RELEASE must be 0 or 1" >&2
	exit 1
	;;
esac

set --
if [ -d "$local_dir" ]; then
	set -- -v "$(cd "$local_dir" && pwd):/local:ro"
fi
if [ -n "${OPENDOT_OTA+x}" ]; then
	case "$OPENDOT_OTA" in
	0 | 1) ;;
	*)
		echo "OPENDOT_OTA must be 0 or 1" >&2
		exit 1
		;;
	esac
	set -- "$@" -e OPENDOT_OTA="$OPENDOT_OTA"
fi

mkdir -p "$out"
docker build -q -t "$IMAGE" - < "$repo/buildroot/Containerfile" > /dev/null

docker run --rm \
	-v "$repo:/opendot:ro" \
	-v "$out:/out" \
	"$@" \
	-e OPENDOT_LOCAL_DIR=/local \
	-e BUILDROOT_VERSION="$BUILDROOT_VERSION" \
	-e BUILDROOT_COMMIT="$BUILDROOT_COMMIT" \
	-e BR2_DL_DIR=/out/dl \
	-e JOBS="$jobs" \
	-e TARGETS="$targets" \
	-e STOCK_LOADER="$stock_loader" \
	-e OPENDOT_AGENT_HTTPS="$agent_https" \
	-e OPENDOT_BOOT_OBSERVER="$boot_observer" \
	-e OPENDOT_IMPROV="$improv" \
	-e OPENDOT_UL9_RING="$ul9_ring" \
	-e OPENDOT_UL9_BUTTON="$ul9_button" \
	-e OPENDOT_MUTE_DIAG="$mute_diag" \
	-e OPENDOT_SATELLITE="$satellite" \
	-e OPENDOT_UBOOT_UPDATES="$uboot_updates" \
	-e OPENDOT_WRITABLE_DATA="$writable_data" \
	-e OPENDOT_WAKE_WORD="$wake_word" \
	-e OPENDOT_INSTALLER_KERNEL="$installer_kernel" \
	-e OPENDOT_REVISION="$revision" \
	"$IMAGE" sh -euc '
		src=/out/buildroot-$BUILDROOT_VERSION
		if [ ! -d "$src/.git" ]; then
			git clone -q --depth 1 --branch "$BUILDROOT_VERSION" https://gitlab.com/buildroot.org/buildroot.git "$src"
		fi
		[ "$(git -C "$src" rev-parse HEAD)" = "$BUILDROOT_COMMIT" ] || {
			echo "Buildroot $BUILDROOT_VERSION is not commit $BUILDROOT_COMMIT" >&2
			exit 1
		}
		[ -z "$(git -C "$src" status --porcelain)" ] || {
			echo "Buildroot $BUILDROOT_VERSION in $src has local changes" >&2
			exit 1
		}
		make -s -C "$src" O=/out/build BR2_EXTERNAL=/opendot/buildroot opendot_cannoli_defconfig
		[ "$(make -s -C "$src" O=/out/build print-version)" = "$BUILDROOT_VERSION" ] || {
			echo "Buildroot does not report version $BUILDROOT_VERSION" >&2
			exit 1
		}
		set --
		if [ "$OPENDOT_MUTE_DIAG" = 1 ]; then
			set -- "$@" /opendot/tools/micprobe/kernel/mute-diag.fragment
		fi
		if [ "$OPENDOT_UBOOT_UPDATES" = 1 ]; then
			set -- "$@" /opendot/buildroot/board/cannoli/uboot-updates/linux.fragment
		fi
		if [ "$OPENDOT_WRITABLE_DATA" = 1 ]; then
			set -- "$@" /opendot/buildroot/board/cannoli/writable-data/linux.fragment
		fi
		for fragment; do
			test -f "$fragment"
			sed -i "/^BR2_LINUX_KERNEL_CONFIG_FRAGMENT_FILES=/s|\"$| $fragment\"|" /out/build/.config
			make -s -C "$src" O=/out/build olddefconfig
			grep -q "^BR2_LINUX_KERNEL_CONFIG_FRAGMENT_FILES=.* $fragment\"$" /out/build/.config
		done
		if [ "$STOCK_LOADER" = 1 ]; then
			echo BR2_PACKAGE_OPENDOT_STAGE1_STOCK_LOADER=y >> /out/build/.config
			make -s -C "$src" O=/out/build olddefconfig
			grep -qx BR2_PACKAGE_OPENDOT_STAGE1_STOCK_LOADER=y /out/build/.config
		fi
		make -C "$src" O=/out/build BR2_JLEVEL="$JOBS" $TARGETS
	'

case " $targets " in
*" all "*) ls -l "$out/build/images/cannoli-612-Image" "$out/build/images/mt8519-amazon-cannoli-ro.dtb" "$out/build/images/mt8519-amazon-cannoli-ram.dtb" "$out/build/images/system-cannoli-base.sqfs" ;;
esac
