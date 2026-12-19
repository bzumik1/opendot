#!/bin/sh
set -eu

TARGET=$1
OPENDOT=$(cd "$BR2_EXTERNAL_OPENDOT_PATH/.." && pwd)
LOCAL=${OPENDOT_LOCAL_DIR:-$OPENDOT/local}
RUST_TARGET=aarch64-unknown-linux-musl
AGENT_BUILD=$BUILD_DIR/opendot-agent

AGENT_HTTPS=${OPENDOT_AGENT_HTTPS-0}
case "$AGENT_HTTPS" in
0 | 1) ;;
*)
	echo "post-build: OPENDOT_AGENT_HTTPS must be 0 or 1" >&2
	exit 1
	;;
esac

set -- HOME="$HOME" PATH="$PATH" \
	RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" \
	CARGO_TARGET_DIR="$AGENT_BUILD" SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-0}" \
	RUSTFLAGS="--remap-path-prefix=$OPENDOT=/opendot --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo"
if [ "$AGENT_HTTPS" = 1 ]; then
	for tool in aarch64-linux-gcc aarch64-linux-ar; do
		[ -x "${HOST_DIR:-}/bin/$tool" ] || { echo "post-build: ${HOST_DIR:-HOST_DIR}/bin/$tool is missing; the HTTPS agent needs it for ring" >&2; exit 1; }
	done
	[ -n "${STAGING_DIR:-}" ] || { echo "post-build: STAGING_DIR is not set; the HTTPS agent needs it for ring" >&2; exit 1; }
	set -- "$@" \
		CC_aarch64_unknown_linux_musl="$HOST_DIR/bin/aarch64-linux-gcc" \
		AR_aarch64_unknown_linux_musl="$HOST_DIR/bin/aarch64-linux-ar" \
		CFLAGS_aarch64_unknown_linux_musl="--sysroot=$STAGING_DIR"
fi
set -- "$@" cargo build --release --locked --target "$RUST_TARGET" -p opendot-agent
if [ "$AGENT_HTTPS" = 1 ]; then
	set -- "$@" --features announce-https
fi

cd "$OPENDOT"
env -i "$@"
cd - > /dev/null
install -D -m 0755 "$AGENT_BUILD/$RUST_TARGET/release/opendot-agent" "$TARGET/usr/bin/opendot-agent"

for f in usr/bin/flock usr/bin/logger sbin/syslogd usr/sbin/opendot-agent-supervise etc/init.d/S60opendot-agent; do
	[ -x "$TARGET/$f" ] || { echo "post-build: $f is missing; the agent service needs it" >&2; exit 1; }
done
ls "$TARGET"/etc/init.d/S*syslogd > /dev/null 2>&1 || { echo "post-build: no syslogd start script" >&2; exit 1; }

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
