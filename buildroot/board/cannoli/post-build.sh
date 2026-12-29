#!/bin/sh
set -eu

TARGET=$1
OPENDOT=$(cd "$BR2_EXTERNAL_OPENDOT_PATH/.." && pwd)
LOCAL=${OPENDOT_LOCAL_DIR:-$OPENDOT/local}
RUST_TARGET=aarch64-unknown-linux-musl
AGENT_BUILD=$BUILD_DIR/opendot-agent
CARGO_LOG=$AGENT_BUILD/cargo-messages.json
CRATES_TXT=$AGENT_BUILD/crates.txt
NOTICES=$TARGET/usr/share/licenses/opendot-agent
REMAP_FLAGS="--remap-path-prefix=$OPENDOT=/opendot --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo"
UL9_BUILD=$BUILD_DIR/opendot-agent-ul9
UL9_BUILT=$UL9_BUILD/$RUST_TARGET/release/opendot-agent
UL9_BIN=$TARGET/usr/bin/opendot-agent-ul9
SATELLITE_BIN=$TARGET/usr/bin/opendot-agent-satellite
WAKE_BUILD=$BUILD_DIR/opendot-satellite/wake-word
WAKE_DIR=$TARGET/usr/share/opendot/wake-word
WAKE_LOCAL_BUILD=$BUILD_DIR/opendot-satellite/wake-word-local
MUTE_FRAGMENT=$OPENDOT/tools/micprobe/kernel/mute-diag.fragment
STOP_DIR=$TARGET/usr/share/opendot/stop-word
STOP_FROM=$LOCAL/stop-word
STOP_SHA256=b5a18c4ad681a89950dfade31011e1631bdcb333e93c84519a1a63ff4f071146

AGENT_HTTPS=${OPENDOT_AGENT_HTTPS-0}
IMPROV=${OPENDOT_IMPROV-0}
case "$IMPROV" in
0 | 1) ;;
*)
	echo "post-build: OPENDOT_IMPROV must be 0 or 1" >&2
	exit 1
	;;
esac
if [ "$IMPROV" = 1 ]; then
	[ -r "$BR2_CONFIG" ] || exit 1
	if grep -qx BR2_PACKAGE_OPENDOT_STAGE1_STOCK_LOADER=y "$BR2_CONFIG"; then
		echo "post-build: OPENDOT_IMPROV requires OpenDot U-Boot, incompatible with the stock loader" >&2
		exit 1
	fi
fi
case "$AGENT_HTTPS" in
0 | 1) ;;
*)
	echo "post-build: OPENDOT_AGENT_HTTPS must be 0 or 1" >&2
	exit 1
	;;
esac

BOOT_OBSERVER=${OPENDOT_BOOT_OBSERVER-0}
case "$BOOT_OBSERVER" in
0 | 1) ;;
*)
	echo "post-build: OPENDOT_BOOT_OBSERVER must be 0 or 1" >&2
	exit 1
	;;
esac
if [ "$BOOT_OBSERVER" = 1 ]; then
	[ -r "$BR2_CONFIG" ] || exit 1
	if grep -qx BR2_PACKAGE_OPENDOT_STAGE1_STOCK_LOADER=y "$BR2_CONFIG"; then
		echo "post-build: OPENDOT_BOOT_OBSERVER requires OpenDot U-Boot, incompatible with the stock loader" >&2
		exit 1
	fi
fi

OTA=${OPENDOT_OTA-0}
case "$OTA" in
0 | 1) ;;
*)
	echo "post-build: OPENDOT_OTA must be 0 or 1" >&2
	exit 1
	;;
esac
if [ "$OTA" = 1 ]; then
	[ -r "$BR2_CONFIG" ] || exit 1
	if grep -qx BR2_PACKAGE_OPENDOT_STAGE1_STOCK_LOADER=y "$BR2_CONFIG"; then
		echo "post-build: OPENDOT_OTA requires OpenDot U-Boot, incompatible with the stock loader" >&2
		exit 1
	fi
fi

WRITABLE_DATA=${OPENDOT_WRITABLE_DATA-0}
case "$WRITABLE_DATA" in
0 | 1) ;;
*)
	echo "post-build: OPENDOT_WRITABLE_DATA must be 0 or 1" >&2
	exit 1
	;;
esac
if [ "$WRITABLE_DATA" = 1 ]; then
	[ -r "$BR2_CONFIG" ] || exit 1
	if grep -qx BR2_PACKAGE_OPENDOT_STAGE1_STOCK_LOADER=y "$BR2_CONFIG"; then
		echo "post-build: OPENDOT_WRITABLE_DATA requires OpenDot U-Boot, incompatible with the stock loader" >&2
		exit 1
	fi
	for file in wpa_supplicant.conf authorized_keys; do
		if [ ! -s "$LOCAL/$file" ]; then
			echo "post-build: OPENDOT_WRITABLE_DATA needs $LOCAL/$file, so that the unit stays reachable without userdata" >&2
			exit 1
		fi
	done
fi

UL9_RING=${OPENDOT_UL9_RING-0}
case "$UL9_RING" in
0 | 1) ;;
*)
	echo "post-build: OPENDOT_UL9_RING must be 0 or 1" >&2
	exit 1
	;;
esac
if [ "$UL9_RING" = 1 ]; then
	[ -r "$BR2_CONFIG" ] || exit 1
	if grep -qx BR2_PACKAGE_OPENDOT_STAGE1_STOCK_LOADER=y "$BR2_CONFIG"; then
		echo "post-build: OPENDOT_UL9_RING requires OpenDot U-Boot, incompatible with the stock loader" >&2
		exit 1
	fi
fi

UL9_BUTTON=${OPENDOT_UL9_BUTTON-0}
case "$UL9_BUTTON" in
0 | 1) ;;
*)
	echo "post-build: OPENDOT_UL9_BUTTON must be 0 or 1" >&2
	exit 1
	;;
esac
if [ "$UL9_BUTTON" = 1 ]; then
	if [ "$UL9_RING" = 1 ]; then
		echo "post-build: OPENDOT_UL9_BUTTON is incompatible with OPENDOT_UL9_RING=1" >&2
		exit 1
	fi
	[ -r "$BR2_CONFIG" ] || exit 1
	if grep -qx BR2_PACKAGE_OPENDOT_STAGE1_STOCK_LOADER=y "$BR2_CONFIG"; then
		echo "post-build: OPENDOT_UL9_BUTTON requires OpenDot U-Boot, incompatible with the stock loader" >&2
		exit 1
	fi
fi

SATELLITE=${OPENDOT_SATELLITE-0}
case "$SATELLITE" in
0 | 1) ;;
*)
	echo "post-build: OPENDOT_SATELLITE must be 0 or 1" >&2
	exit 1
	;;
esac
WAKE_WORD=${OPENDOT_WAKE_WORD-stock}
case "$WAKE_WORD" in
stock)
	WAKE_NAME=okay_nabu
	WAKE_FROM=$WAKE_BUILD
	;;
local)
	WAKE_NAME=local
	WAKE_FROM=$WAKE_LOCAL_BUILD
	if [ "$SATELLITE" != 1 ]; then
		echo "post-build: OPENDOT_WAKE_WORD=local needs OPENDOT_SATELLITE=1" >&2
		exit 1
	fi
	;;
*)
	echo "post-build: OPENDOT_WAKE_WORD must be stock or local" >&2
	exit 1
	;;
esac
if [ "$SATELLITE" = 1 ]; then
	if [ "$UL9_RING" = 1 ] || [ "$UL9_BUTTON" = 1 ]; then
		echo "post-build: OPENDOT_SATELLITE is incompatible with OPENDOT_UL9_RING=1 and OPENDOT_UL9_BUTTON=1" >&2
		exit 1
	fi
	[ -r "$BR2_CONFIG" ] || exit 1
	if grep -qx BR2_PACKAGE_OPENDOT_STAGE1_STOCK_LOADER=y "$BR2_CONFIG"; then
		echo "post-build: OPENDOT_SATELLITE requires OpenDot U-Boot, incompatible with the stock loader" >&2
		exit 1
	fi
	if ! grep -q "^BR2_LINUX_KERNEL_CONFIG_FRAGMENT_FILES=.*[\" ]${MUTE_FRAGMENT}[ \"]" "$BR2_CONFIG"; then
		echo "post-build: OPENDOT_SATELLITE needs the kernel's mute diagnostics, but $MUTE_FRAGMENT is not in BR2_LINUX_KERNEL_CONFIG_FRAGMENT_FILES; build with tools/build-image.sh" >&2
		exit 1
	fi
fi

LOCAL_STOP=${OPENDOT_LOCAL_STOP-0}
case "$LOCAL_STOP" in
0) ;;
1)
	if [ "$SATELLITE" != 1 ]; then
		echo "post-build: OPENDOT_LOCAL_STOP=1 needs OPENDOT_SATELLITE=1" >&2
		exit 1
	fi
	for f in stop.tflite stop-PROVENANCE.json; do
		if [ -L "$STOP_FROM/$f" ] || [ ! -f "$STOP_FROM/$f" ] || [ ! -s "$STOP_FROM/$f" ]; then
			echo "post-build: $STOP_FROM/$f is missing, empty or a symlink; run tools/wake-word-models.sh --stop" >&2
			exit 1
		fi
	done
	if [ "$(sha256sum < "$STOP_FROM/stop.tflite" | cut -d' ' -f1)" != "$STOP_SHA256" ]; then
		echo "post-build: $STOP_FROM/stop.tflite does not have the pinned SHA-256 $STOP_SHA256" >&2
		exit 1
	fi
	;;
*)
	echo "post-build: OPENDOT_LOCAL_STOP must be 0 or 1" >&2
	exit 1
	;;
esac

UL9_PROFILE=
UL9_FEATURE=
UL9_OPTION=
UL9_NAME=opendot-agent-ul9
if [ "$UL9_RING" = 1 ]; then
	UL9_PROFILE=ul9-ring
	UL9_FEATURE=ul9-ring
	UL9_OPTION=OPENDOT_UL9_RING
elif [ "$UL9_BUTTON" = 1 ]; then
	UL9_PROFILE=ul9-button
	UL9_FEATURE=ul9-button
	UL9_OPTION=OPENDOT_UL9_BUTTON
elif [ "$SATELLITE" = 1 ]; then
	UL9_PROFILE=satellite
	UL9_FEATURE=satellite-ring,announce-https,speaker-output
	UL9_OPTION=OPENDOT_SATELLITE
	UL9_NAME=opendot-agent-satellite
	UL9_BIN=$SATELLITE_BIN
fi
UL9_LOG=$UL9_BUILD/$UL9_PROFILE-cargo.json
UL9_TXT=$UL9_BUILD/$UL9_PROFILE-crates.txt

for seed in etc/opendot/boot.seed etc/opendot/observe.key run/observe.key etc/opendot/ota.seed etc/opendot/approver.pub etc/opendot/controller.pub run/opendot/approved; do
	if [ -e "$TARGET/$seed" ] || [ -L "$TARGET/$seed" ]; then
		echo "post-build: unexpected boot seed at $seed" >&2
		exit 1
	fi
done

sh "$OPENDOT/buildroot/board/cannoli/check-dropbear.sh" "$TARGET/usr/sbin/dropbear"

ul9_fail() {
	echo "post-build: $1" >&2
	exit 1
}

ul9_present() {
	[ -e "$1" ] || [ -L "$1" ]
}

rm -f "$TARGET/usr/bin/opendot-agent-ul9" "$SATELLITE_BIN" "$WAKE_DIR/okay_nabu.tflite" "$WAKE_DIR/local.tflite" "$UL9_BUILD"/ul9-*-cargo.json "$UL9_BUILD"/ul9-*-crates.txt \
	"$UL9_BUILD"/satellite-cargo.json "$UL9_BUILD"/satellite-crates.txt \
	"$STOP_DIR/stop.tflite"
rmdir "$STOP_DIR" "$WAKE_DIR" "$TARGET/usr/share/opendot" 2> /dev/null || :
if [ -n "$UL9_PROFILE" ]; then
	UL9_CC=${HOST_DIR:-}/bin/aarch64-linux-gcc
	UL9_AR=${HOST_DIR:-}/bin/aarch64-linux-ar
	for tool in "$UL9_CC" "$UL9_AR"; do
		[ -x "$tool" ] || ul9_fail "${HOST_DIR:-HOST_DIR}/bin/$(basename "$tool") is missing; $UL9_OPTION needs it"
	done
	{ [ -n "${STAGING_DIR:-}" ] && [ -d "$STAGING_DIR" ]; } || ul9_fail "STAGING_DIR is not set to a directory; $UL9_OPTION needs it"
	UL9_SYSROOT=$("$UL9_CC" -print-sysroot) || ul9_fail "$UL9_CC -print-sysroot failed"
	{ [ -n "$UL9_SYSROOT" ] && [ -d "$UL9_SYSROOT" ]; } || ul9_fail "the cross compiler reports no sysroot directory"
	[ "$(cd "$UL9_SYSROOT" && pwd -P)" = "$(cd "$STAGING_DIR" && pwd -P)" ] || ul9_fail "the cross compiler sysroot $UL9_SYSROOT is not STAGING_DIR $STAGING_DIR"
	UL9_LIBGCC=$("$UL9_CC" -print-libgcc-file-name) || ul9_fail "$UL9_CC -print-libgcc-file-name failed"
	[ -f "$UL9_LIBGCC" ] || ul9_fail "libgcc $UL9_LIBGCC is missing"
	UL9_LINK="-Ctarget-feature=-crt-static -Lnative=$STAGING_DIR/usr/lib -Lnative=$STAGING_DIR/lib -Lnative=$(dirname "$UL9_LIBGCC")"
	for crt in Scrt1.o crti.o crtn.o; do
		UL9_OBJECT=$("$UL9_CC" -print-file-name="$crt") || ul9_fail "$UL9_CC -print-file-name=$crt failed"
		case "$UL9_OBJECT" in
		/*) ;;
		*) ul9_fail "$crt is not provided by the cross toolchain" ;;
		esac
		[ -f "$UL9_OBJECT" ] || ul9_fail "$UL9_OBJECT is missing"
		UL9_LINK="$UL9_LINK -Clink-arg=$UL9_OBJECT"
	done
	UL9_RUSTFLAGS="$REMAP_FLAGS --cfg opendot_ul9 $UL9_LINK -Clink-arg=--sysroot=$STAGING_DIR -Clink-arg=--dynamic-linker=/lib/ld-musl-aarch64.so.1"
	for f in usr/lib/libasound.so usr/lib/pkgconfig/alsa.pc; do
		[ -e "$STAGING_DIR/$f" ] || ul9_fail "$STAGING_DIR/$f is missing; the ul9 build needs ALSA"
	done
	ul9_present "$TARGET/lib/ld-musl-aarch64.so.1" || ul9_fail "lib/ld-musl-aarch64.so.1 is missing from the target; $UL9_NAME needs it"
	for lib in libasound.so.2 libgcc_s.so.1; do
		ul9_present "$TARGET/usr/lib/$lib" || ul9_present "$TARGET/lib/$lib" || ul9_fail "$lib is missing from the target; $UL9_NAME needs it"
	done
fi

set -- HOME="$HOME" PATH="$PATH" \
	RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" \
	CARGO_TARGET_DIR="$AGENT_BUILD" SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-0}" \
	RUSTFLAGS="$REMAP_FLAGS"
if [ "$AGENT_HTTPS" = 1 ] || [ "$IMPROV" = 1 ]; then
	for tool in aarch64-linux-gcc aarch64-linux-ar; do
		[ -x "${HOST_DIR:-}/bin/$tool" ] || { echo "post-build: ${HOST_DIR:-HOST_DIR}/bin/$tool is missing; the selected build needs it for ring" >&2; exit 1; }
	done
	[ -n "${STAGING_DIR:-}" ] || { echo "post-build: STAGING_DIR is not set; the selected build needs it for ring" >&2; exit 1; }
	set -- "$@" \
		CC_aarch64_unknown_linux_musl="$HOST_DIR/bin/aarch64-linux-gcc" \
		AR_aarch64_unknown_linux_musl="$HOST_DIR/bin/aarch64-linux-ar" \
		CFLAGS_aarch64_unknown_linux_musl="--sysroot=$STAGING_DIR"
fi
cd "$OPENDOT"
SYSROOT=$(env -i "$@" rustc --print sysroot)
cd - > /dev/null
[ -n "$SYSROOT" ] && [ -d "$SYSROOT" ] || { echo "post-build: rustc --print sysroot gave no directory" >&2; exit 1; }
OBSERVER_BIN=$TARGET/usr/bin/opendot-boot-observe
OBSERVER_LOG=$AGENT_BUILD/observer-cargo.json
OBSERVER_TXT=$AGENT_BUILD/observer-crates.txt
IMPROV_BIN=$TARGET/usr/bin/opendot-improv
IMPROV_INIT=$TARGET/etc/init.d/S43opendot-improv
IMPROV_LOG=$AGENT_BUILD/improv-cargo.json
IMPROV_TXT=$AGENT_BUILD/improv-crates.txt
OTA_BUILD=$BUILD_DIR/opendot-ota
OTA_LOG=$OTA_BUILD/cargo-messages.json
OTA_TXT=$OTA_BUILD/crates.txt
OTA_INIT=$TARGET/etc/init.d/S45opendot-ota
OTA_BINS="usr/bin/opendot-ubi-install usr/bin/opendot-ota-control usr/sbin/opendot-ota-restart"
install -d "$AGENT_BUILD"
for f in $OTA_BINS; do
	rm -f "$TARGET/$f"
done
rm -f "$OTA_INIT" "$OTA_LOG" "$OTA_TXT"
DATA_BIN=$TARGET/usr/bin/opendot-data-save
DATA_INIT=$TARGET/etc/init.d/S42opendot-data
DATA_MARKER=$TARGET/etc/opendot/writable-data
DATA_LOG=$AGENT_BUILD/datastore-cargo.json
DATA_TXT=$AGENT_BUILD/datastore-crates.txt
install -d "$AGENT_BUILD"
rm -f "$DATA_BIN" "$DATA_INIT" "$DATA_MARKER" "$DATA_LOG" "$DATA_TXT"
rm -f "$IMPROV_BIN" "$IMPROV_INIT" "$IMPROV_LOG" "$IMPROV_TXT"
rm -f "$OBSERVER_BIN" "$OBSERVER_LOG" "$OBSERVER_TXT"
if [ "$BOOT_OBSERVER" = 1 ]; then
	(
		cd "$OPENDOT"
		env -i "$@" cargo build --release --locked --target "$RUST_TARGET" \
			--manifest-path bootctl-ubi/Cargo.toml --features cannoli-read-only \
			--bin opendot-boot-observe --message-format=json-render-diagnostics > "$OBSERVER_LOG"
		python3 -I tools/agent-notices.py observer "$OBSERVER_LOG" "$OBSERVER_TXT"
	)
fi
if [ "$OTA" = 1 ]; then
	install -d "$OTA_BUILD"
	(
		cd "$OPENDOT"
		env -i "$@" CARGO_TARGET_DIR="$OTA_BUILD" cargo build --release --locked --target "$RUST_TARGET" \
			--manifest-path bootctl-ubi/Cargo.toml --no-default-features --features cannoli-install \
			--bin opendot-ubi-install --bin opendot-ota-control --bin opendot-ota-restart \
			--message-format=json-render-diagnostics > "$OTA_LOG"
		python3 -I tools/agent-notices.py ota "$OTA_LOG" "$OTA_TXT"
	)
fi
if [ "$IMPROV" = 1 ]; then
	(
		cd "$OPENDOT"
		env -i "$@" cargo build --release --locked --target "$RUST_TARGET" \
			--manifest-path peripherals/Cargo.toml --features improv-store \
			--bin opendot-improv --message-format=json-render-diagnostics > "$IMPROV_LOG"
		python3 -I tools/agent-notices.py improv "$IMPROV_LOG" "$IMPROV_TXT"
	)
fi
if [ "$WRITABLE_DATA" = 1 ]; then
	(
		cd "$OPENDOT"
		env -i "$@" cargo build --release --locked --target "$RUST_TARGET" \
			--manifest-path datastore/Cargo.toml \
			--bin opendot-data-save --message-format=json-render-diagnostics > "$DATA_LOG"
		python3 -I tools/agent-notices.py datastore "$DATA_LOG" "$DATA_TXT"
	)
fi
wake_pin() {
	wake_value=$(sed -n "s/^$1=//p" "$WAKE_FROM/PIN")
	[ -n "$wake_value" ] || ul9_fail "$WAKE_FROM/PIN has no $1"
	printf '%s\n' "$wake_value"
}
if [ "$SATELLITE" = 1 ]; then
	if [ "$WAKE_WORD" = local ]; then
		sh "$OPENDOT/tools/wake-word-models.sh" --local "$LOCAL/wake-word-local" "$WAKE_FROM" || ul9_fail "the wake word model in $LOCAL/wake-word-local was refused"
	else
		sh "$OPENDOT/tools/wake-word-models.sh" --okay-nabu "$WAKE_FROM" || ul9_fail "fetching the okay_nabu wake word model failed"
	fi
	for f in "$WAKE_NAME.tflite" LICENSE NOTICE PROVENANCE.json; do
		if [ -L "$WAKE_FROM/$f" ] || [ ! -f "$WAKE_FROM/$f" ] || [ ! -s "$WAKE_FROM/$f" ]; then
			ul9_fail "$WAKE_FROM/$f is missing, empty or a symlink; the satellite needs it"
		fi
	done
fi
if [ -n "$UL9_PROFILE" ]; then
	install -d "$UL9_BUILD"
	(
		cd "$OPENDOT"
		if [ "$WAKE_WORD" = local ]; then
			WAKE_SHA256=$(wake_pin sha256)
			WAKE_PIN_NAME=$(wake_pin name)
			WAKE_PHRASE=$(wake_pin phrase)
			WAKE_CUTOFF=$(wake_pin cutoff)
			set -- "$@" OPENDOT_WAKE_WORD_PIN_SHA256="$WAKE_SHA256" OPENDOT_WAKE_WORD_PIN_NAME="$WAKE_PIN_NAME" \
				OPENDOT_WAKE_WORD_PIN_PHRASE="$WAKE_PHRASE" OPENDOT_WAKE_WORD_PIN_CUTOFF="$WAKE_CUTOFF"
		fi
		env -i "$@" CARGO_TARGET_DIR="$UL9_BUILD" RUSTFLAGS="$UL9_RUSTFLAGS" \
			CC_aarch64_unknown_linux_musl="$UL9_CC" AR_aarch64_unknown_linux_musl="$UL9_AR" \
			CFLAGS_aarch64_unknown_linux_musl="--sysroot=$STAGING_DIR" \
			PKG_CONFIG_ALLOW_CROSS=1 PKG_CONFIG_SYSROOT_DIR="$STAGING_DIR" \
			PKG_CONFIG_LIBDIR="$STAGING_DIR/usr/lib/pkgconfig:$STAGING_DIR/usr/share/pkgconfig" \
			cargo build --release --locked --target "$RUST_TARGET" -p opendot-agent --bin opendot-agent \
			--features "$UL9_FEATURE" --message-format=json-render-diagnostics > "$UL9_LOG"
		python3 -I tools/agent-notices.py "$UL9_PROFILE" "$UL9_LOG" "$UL9_TXT"
	)
fi
set -- "$@" cargo build --release --locked --target "$RUST_TARGET" -p opendot-agent --message-format=json-render-diagnostics
if [ "$AGENT_HTTPS" = 1 ]; then
	set -- "$@" --features announce-https
fi

rm -f "$CARGO_LOG" "$CRATES_TXT"
cd "$OPENDOT"
env -i "$@" > "$CARGO_LOG"
cd - > /dev/null
install -D -m 0755 "$AGENT_BUILD/$RUST_TARGET/release/opendot-agent" "$TARGET/usr/bin/opendot-agent"

python3 -I "$OPENDOT/tools/agent-notices.py" "$AGENT_HTTPS" "$CARGO_LOG" "$CRATES_TXT"
RUST_DOC=$SYSROOT/share/doc/rust
RUST_LICENSES=$RUST_DOC/licenses
notice_input() {
	if [ -L "$1" ]; then
		echo "post-build: $1 is a symlink; the agent notices need a regular file" >&2
		exit 1
	fi
	[ -f "$1" ] && [ -s "$1" ] || { echo "post-build: $1 is missing or empty; the agent notices need it" >&2; exit 1; }
}
if [ -L "$RUST_LICENSES" ] || [ ! -d "$RUST_LICENSES" ]; then
	echo "post-build: $RUST_LICENSES is not a plain directory; the agent notices need it" >&2
	exit 1
fi
for f in "$CRATES_TXT" "$RUST_DOC/COPYRIGHT-library.html" "$OPENDOT/agent/licenses/musl-COPYRIGHT"; do
	notice_input "$f"
done
for name in Apache-2.0 BSD-2-Clause CC-BY-SA-4.0 GCC-exception-3.1 GPL-2.0-only GPL-3.0-or-later ISC LLVM-exception MIT NCSA OFL-1.1 Unicode-3.0; do
	notice_input "$RUST_LICENSES/$name.txt"
done
for f in "$RUST_LICENSES"/*.txt; do
	notice_input "$f"
done
for d in "$TARGET/usr/share" "$TARGET/usr/share/licenses" "$NOTICES" "$NOTICES/licenses"; do
	if [ -L "$d" ] || { [ -e "$d" ] && [ ! -d "$d" ]; }; then
		echo "post-build: $d is not a plain directory" >&2
		exit 1
	fi
done
install -d -m 0755 "$NOTICES" "$NOTICES/licenses"
find "$NOTICES" -mindepth 1 -maxdepth 1 \( -type f -o -type l \) -exec rm -f {} +
find "$NOTICES/licenses" -mindepth 1 -maxdepth 1 \( -type f -o -type l \) -exec rm -f {} +
if [ "$BOOT_OBSERVER" = 1 ]; then
	notice_input "$OBSERVER_TXT"
	install -T -m 0644 "$OBSERVER_TXT" "$NOTICES/observer-crates.txt"
	install -T -m 0755 "$AGENT_BUILD/$RUST_TARGET/release/opendot-boot-observe" "$OBSERVER_BIN"
fi
if [ "$OTA" = 1 ]; then
	notice_input "$OTA_TXT"
	notice_input "$OPENDOT/buildroot/board/cannoli/S45opendot-ota"
	for f in $OTA_BINS; do
		bin=$OTA_BUILD/$RUST_TARGET/release/$(basename "$f")
		if [ -L "$bin" ] || [ ! -f "$bin" ] || [ ! -s "$bin" ]; then
			echo "post-build: $bin is missing, empty or a symlink" >&2
			exit 1
		fi
	done
	sh "$OPENDOT/tools/check-slot-writer.sh" "$OTA_BUILD/$RUST_TARGET/release/opendot-ubi-install"
	install -T -m 0644 "$OTA_TXT" "$NOTICES/ota-crates.txt"
	for f in $OTA_BINS; do
		install -D -T -m 0755 "$OTA_BUILD/$RUST_TARGET/release/$(basename "$f")" "$TARGET/$f"
	done
	install -T -m 0755 "$OPENDOT/buildroot/board/cannoli/S45opendot-ota" "$OTA_INIT"
	[ -x "$TARGET/etc/init.d/S50dropbear" ] || { echo "post-build: etc/init.d/S50dropbear is missing; S45opendot-ota must run before it" >&2; exit 1; }
fi
if [ "$IMPROV" = 1 ]; then
	notice_input "$IMPROV_TXT"
	notice_input "$OPENDOT/buildroot/board/cannoli/S43opendot-improv"
	install -T -m 0644 "$IMPROV_TXT" "$NOTICES/improv-crates.txt"
	install -T -m 0755 "$AGENT_BUILD/$RUST_TARGET/release/opendot-improv" "$IMPROV_BIN"
	install -T -m 0755 "$OPENDOT/buildroot/board/cannoli/S43opendot-improv" "$IMPROV_INIT"
fi
if [ "$WRITABLE_DATA" = 1 ]; then
	notice_input "$DATA_TXT"
	notice_input "$OPENDOT/buildroot/board/cannoli/writable-data/S42opendot-data"
	install -T -m 0644 "$DATA_TXT" "$NOTICES/datastore-crates.txt"
	install -T -m 0755 "$AGENT_BUILD/$RUST_TARGET/release/opendot-data-save" "$DATA_BIN"
	install -T -m 0755 "$OPENDOT/buildroot/board/cannoli/writable-data/S42opendot-data" "$DATA_INIT"
	install -d -m 0755 "$TARGET/etc/opendot"
	echo 1 > "$DATA_MARKER"
	chmod 0644 "$DATA_MARKER"
fi
if [ -n "$UL9_PROFILE" ]; then
	notice_input "$UL9_TXT"
	if [ -L "$UL9_BUILT" ] || [ ! -f "$UL9_BUILT" ] || [ ! -s "$UL9_BUILT" ]; then
		ul9_fail "$UL9_BUILT is missing, empty or a symlink; the ul9 build needs a regular file"
	fi
	install -T -m 0644 "$UL9_TXT" "$NOTICES/$UL9_PROFILE-crates.txt"
	install -T -m 0755 "$UL9_BUILT" "$UL9_BIN"
fi
if [ "$SATELLITE" = 1 ]; then
	for d in "$TARGET/usr/share/opendot" "$WAKE_DIR"; do
		if [ -L "$d" ] || { [ -e "$d" ] && [ ! -d "$d" ]; }; then
			ul9_fail "$d is not a plain directory"
		fi
	done
	install -d -m 0755 "$WAKE_DIR"
	install -T -m 0644 "$WAKE_FROM/$WAKE_NAME.tflite" "$WAKE_DIR/$WAKE_NAME.tflite"
	for f in LICENSE NOTICE PROVENANCE.json; do
		install -T -m 0644 "$WAKE_FROM/$f" "$NOTICES/$WAKE_NAME-$f"
	done
fi
if [ "$LOCAL_STOP" = 1 ]; then
	if [ -L "$STOP_DIR" ] || { [ -e "$STOP_DIR" ] && [ ! -d "$STOP_DIR" ]; }; then
		ul9_fail "$STOP_DIR is not a plain directory"
	fi
	install -d -m 0755 "$STOP_DIR"
	install -T -m 0644 "$STOP_FROM/stop.tflite" "$STOP_DIR/stop.tflite"
	install -T -m 0644 "$STOP_FROM/stop-PROVENANCE.json" "$NOTICES/stop-PROVENANCE.json"
fi
install -T -m 0644 "$CRATES_TXT" "$NOTICES/crates.txt"
install -T -m 0644 "$RUST_DOC/COPYRIGHT-library.html" "$NOTICES/COPYRIGHT-library.html"
install -T -m 0644 "$OPENDOT/agent/licenses/musl-COPYRIGHT" "$NOTICES/musl-COPYRIGHT"
for f in "$RUST_LICENSES"/*.txt; do
	install -T -m 0644 "$f" "$NOTICES/licenses/$(basename "$f")"
done

for f in usr/bin/flock usr/bin/logger sbin/syslogd usr/sbin/opendot-agent-supervise etc/init.d/S60opendot-agent etc/init.d/S99opendot-boot; do
	[ -x "$TARGET/$f" ] || { echo "post-build: $f is missing; the agent service needs it" >&2; exit 1; }
done
ls "$TARGET"/etc/init.d/S*syslogd > /dev/null 2>&1 || { echo "post-build: no syslogd start script" >&2; exit 1; }

for script in "$TARGET"/etc/init.d/S??*; do
	[ ! -f "$script" ] || last=$script
done
[ "$last" = "$TARGET/etc/init.d/S99opendot-boot" ] || {
	echo "post-build: S99opendot-boot must run last" >&2
	exit 1
}

needed=$(find "$TARGET" -type f -exec readelf -d {} + 2>/dev/null | sed -n 's/.*(NEEDED).*\[\(.*\)\]$/\1/p' | sort -u)
for lib in libstdc++ libgomp; do
	if ! printf '%s\n' "$needed" | grep -q "^$lib\.so"; then
		find "$TARGET/lib" "$TARGET/usr/lib" -maxdepth 1 -name "$lib.so*" -exec rm -f {} +
	fi
done

if [ -L "$TARGET/etc/dropbear" ]; then
	rm "$TARGET/etc/dropbear"
fi
install -d -m 0700 "$TARGET/etc/dropbear"

rm -f "$TARGET/etc/wpa_supplicant/wpa_supplicant.conf" "$TARGET/etc/opendot-local" "$TARGET/etc/opendot/api.key" "$TARGET/etc/opendot/ha-ca.pem" "$TARGET/etc/opendot/name" "$TARGET/etc/opendot/satellite.args"
rm -rf "$TARGET/root/.ssh"
install -d -m 0755 "$TARGET/etc/wpa_supplicant"
sed -n 's/^BR2_TARGET_GENERIC_HOSTNAME="\(.*\)"$/\1/p' "$BR2_CONFIG" > "$TARGET/etc/hostname"

injected=
if [ -f "$LOCAL/wpa_supplicant.conf" ]; then
	install -m 0600 "$LOCAL/wpa_supplicant.conf" "$TARGET/etc/wpa_supplicant/wpa_supplicant.conf"
	injected="$injected wpa_supplicant.conf"
fi
if [ -f "$LOCAL/authorized_keys" ]; then
	install -d -m 0700 "$TARGET/root/.ssh"
	install -m 0600 "$LOCAL/authorized_keys" "$TARGET/root/.ssh/authorized_keys"
	injected="$injected authorized_keys"
fi
if [ -f "$LOCAL/hostname" ]; then
	tr -d '\r\n' < "$LOCAL/hostname" > "$TARGET/etc/hostname"
	echo >> "$TARGET/etc/hostname"
	injected="$injected hostname"
fi
if [ -n "$injected" ]; then
	echo "$injected" | tr ' ' '\n' | sed '/^$/d' > "$TARGET/etc/opendot-local"
	echo "post-build: per-device files from $LOCAL:$injected; do not publish this image" >&2
fi
