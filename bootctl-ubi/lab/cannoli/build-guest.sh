#!/bin/sh
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../.." && pwd)
work=${LAB_CANNOLI_OUT:-$repo/out/ubi-lab-cannoli}
case $(realpath -m "$work") in
"$repo/out/ubi-lab" | "$repo/out/ubi-lab/"*)
	echo "the Cannoli lab never writes into out/ubi-lab" >&2
	exit 1
	;;
esac
source_root=${LAB_DROPBEAR_ROOT:?set LAB_DROPBEAR_ROOT}
writer=${LAB_WRITER:-leb-change}
case $writer in
leb-change) more= ;;
volume-update) more=,volume-update-writer ;;
*)
	echo "the slot writer is leb-change or volume-update" >&2
	exit 2
	;;
esac
writable=${LAB_WRITABLE_DATA:-0}
case $writable in
0 | 1) ;;
*)
	echo "LAB_WRITABLE_DATA is 0 or 1" >&2
	exit 2
	;;
esac
board=$repo/bootloader/u-boot/src/board/opendot/cannoli
stage1=$repo/buildroot/board/cannoli/stage1
root=$work/root
export CARGO_NET_OFFLINE=true
mkdir -p "$work"
rm -rf "$root"
mkdir -p "$root/dev" "$root/proc" "$root/sys" "$root/tmp" "$root/run" "$root/lab" "$root/bin" "$root/sbin" \
	"$root/etc/init.d" "$root/usr/bin" "$root/usr/sbin" "$root/lib" "$root/mnt/data" "$root/var/log"
install -d -m 0700 "$root/root" "$root/root/.ssh" "$root/etc/dropbear"

(
	cd "$repo/bootctl-ubi/pair"
	CARGO_TARGET_DIR=$work/target-pair nice -n 19 cargo test --locked --target aarch64-unknown-linux-musl \
		--test cannoli --no-run --message-format=json > "$work/build-pair.json"
)
guest=$(jq -r 'select(.target.name? == "cannoli" and .executable != null) | .executable' "$work/build-pair.json" | tail -n 1)
aarch64-linux-gnu-strip -o "$root/init" "$guest"
ln -s /init "$root/lab/ctl"

bins=$work/target-bins
build() {
	CARGO_TARGET_DIR=$bins nice -n 19 cargo build --manifest-path "$repo/bootctl-ubi/Cargo.toml" --locked \
		--target aarch64-unknown-linux-musl "$@"
}
out=$bins/aarch64-unknown-linux-musl/debug
build --features "lab-install$more" --bin opendot-ubi-install
aarch64-linux-gnu-strip -o "$root/lab/lab-install" "$out/opendot-ubi-install"
out=$bins/aarch64-unknown-linux-musl/release
build --release --features "cannoli-install$more" --bin opendot-ubi-install --bin opendot-ota-control --bin opendot-ota-restart
aarch64-linux-gnu-strip -o "$root/usr/bin/opendot-ubi-install" "$out/opendot-ubi-install"
aarch64-linux-gnu-strip -o "$root/usr/bin/opendot-ota-control" "$out/opendot-ota-control"
aarch64-linux-gnu-strip -o "$root/usr/sbin/opendot-ota-restart" "$out/opendot-ota-restart"
for program in "$root/lab/lab-install" "$root/usr/bin/opendot-ubi-install"; do
	built=$(qemu-aarch64 "$program" --writer)
	[ "$built" = "$writer" ] || {
		echo "$program writes slots with $built, not $writer" >&2
		exit 1
	}
done

aarch64-linux-gnu-gcc -static -std=c11 -O2 -Wall -Wextra -Werror -I "$board" \
	"$repo/bootctl/tests/oracle/driver.c" "$board/opendot_ab.c" -o "$root/oracle"
aarch64-linux-gnu-strip "$root/oracle"
aarch64-linux-gnu-gcc -c -O2 -Wall -Wextra -Werror -o "$work/shim.o" "$here/watchdog-shim.c"
aarch64-linux-gnu-gcc -c -O2 -Wall -Wextra -U_FORTIFY_SOURCE -D_FORTIFY_SOURCE=0 -Dopen=lab_open -Dioctl=lab_ioctl -o "$work/watchdogd.o" "$stage1/opendot-watchdogd.c"
aarch64-linux-gnu-gcc -static -o "$work/watchdogd" "$work/watchdogd.o" "$work/shim.o"
aarch64-linux-gnu-strip -o "$root/usr/sbin/opendot-watchdogd" "$work/watchdogd"

for file in bin/busybox usr/sbin/ubiupdatevol usr/sbin/dropbear usr/bin/dropbearkey etc/passwd etc/shells lib/libc.so lib/ld-musl-aarch64.so.1 etc/init.d/S99opendot-boot; do
	cp -a "$source_root/$file" "$root/$file"
done
applets=$(qemu-aarch64 -L "$source_root" "$source_root/bin/busybox" --list)
for applet in $applets; do
	[ -e "$root/bin/$applet" ] || ln -s busybox "$root/bin/$applet"
done
cp "$repo/buildroot/board/cannoli/S45opendot-ota" "$root/etc/init.d/S45opendot-ota"
if [ "$writable" = 1 ]; then
	(
		cd "$repo"
		CARGO_TARGET_DIR=$bins nice -n 19 cargo build --release --locked --target aarch64-unknown-linux-musl \
			-p opendot-datastore --bin opendot-data-save
	)
	aarch64-linux-gnu-strip -o "$root/usr/bin/opendot-data-save" "$out/opendot-data-save"
	install -m 0755 "$repo/buildroot/board/cannoli/writable-data/S42opendot-data" "$root/etc/init.d/S42opendot-data"
	install -m 0755 "$here/guest/saver.sh" "$root/lab/saver.sh"
	mkdir -p "$root/data"
	sha256sum "$root/usr/bin/opendot-data-save" "$root/etc/init.d/S42opendot-data"
fi
printf '%s\n' "127.0.0.1 localhost" > "$root/etc/hosts"
for f in boot.sh provision.sh provision-keys.sh loader.sh system.sh; do
	install -m 0755 "$here/guest/$f" "$root/lab/$f"
done
printf '#!/bin/sh\nexit 0\n' > "$root/usr/sbin/opendot-agent-supervise"
for name in wpa_supplicant udhcpc; do
	printf '#!/bin/sh\nwhile :; do sleep 3600; done\n' > "$root/lab/$name"
done
chmod 0755 "$root/usr/sbin/opendot-agent-supervise" "$root/lab/wpa_supplicant" "$root/lab/udhcpc"
find "$root" -exec touch -h -d @0 {} +
sha256sum "$root/init" "$root/usr/bin/opendot-ubi-install" "$root/usr/bin/opendot-ota-control" \
	"$root/usr/sbin/opendot-ota-restart" "$root/lab/lab-install" "$root/oracle" "$root/usr/sbin/opendot-watchdogd"
