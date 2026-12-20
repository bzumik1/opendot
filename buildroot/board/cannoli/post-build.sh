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

for seed in etc/opendot/boot.seed etc/opendot/observe.key run/observe.key; do
	if [ -e "$TARGET/$seed" ] || [ -L "$TARGET/$seed" ]; then
		echo "post-build: unexpected boot seed at $seed" >&2
		exit 1
	fi
done

set -- HOME="$HOME" PATH="$PATH" \
	RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" \
	CARGO_TARGET_DIR="$AGENT_BUILD" SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-0}" \
	RUSTFLAGS="--remap-path-prefix=$OPENDOT=/opendot --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo"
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
install -d "$AGENT_BUILD"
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
if [ "$IMPROV" = 1 ]; then
	(
		cd "$OPENDOT"
		env -i "$@" cargo build --release --locked --target "$RUST_TARGET" \
			--manifest-path peripherals/Cargo.toml --features improv-store \
			--bin opendot-improv --message-format=json-render-diagnostics > "$IMPROV_LOG"
		python3 -I tools/agent-notices.py improv "$IMPROV_LOG" "$IMPROV_TXT"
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
if [ "$IMPROV" = 1 ]; then
	notice_input "$IMPROV_TXT"
	notice_input "$OPENDOT/buildroot/board/cannoli/S43opendot-improv"
	install -T -m 0644 "$IMPROV_TXT" "$NOTICES/improv-crates.txt"
	install -T -m 0755 "$AGENT_BUILD/$RUST_TARGET/release/opendot-improv" "$IMPROV_BIN"
	install -T -m 0755 "$OPENDOT/buildroot/board/cannoli/S43opendot-improv" "$IMPROV_INIT"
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

rm -f "$TARGET/etc/wpa_supplicant/wpa_supplicant.conf" "$TARGET/etc/opendot-local" "$TARGET/etc/opendot/api.key" "$TARGET/etc/opendot/ha-ca.pem"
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
