#!/bin/bash
set -euo pipefail

version=6.12.120
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../.." && pwd)
tarball=${OPENDOT_LINUX_TARBALL:-$repo/out/dl/linux/linux-$version.tar.xz}
work=${OPENDOT_UML_WORK:-$repo/out/micprobe-uml}
echo64=$repo/buildroot/board/cannoli/echo64/patches/mt8519-612
patches=$repo/buildroot/patches/linux
driver=drivers/gpio/gpio-amzncpld.c
jobs_cpu=${OPENDOT_UML_CPU:-$(taskset -pc $$ | sed 's/.*: //; s/[,-].*//')}

if [ -z "${OPENDOT_UML_ISOLATED:-}" ]; then
	exec env OPENDOT_UML_ISOLATED=1 unshare -rn \
		taskset -c "$jobs_cpu" nice -n 19 "$here/run.sh" "$@"
fi

die() { echo "run.sh: $*" >&2; exit 1; }

[ -f "$tarball" ] || die "no kernel source at $tarball; set OPENDOT_LINUX_TARBALL"
mkdir -p "$work"
work=$(cd "$work" && pwd)
exec 9> "$work/lock"
flock -n 9 || die "another run uses $work"
tree=$work/linux-$version
build=$work/build
logs=$work/logs
mkdir -p "$build" "$logs" "$work/tmp"
export ARCH=um SUBARCH=x86_64 CROSS_COMPILE='' KBUILD_BUILD_USER=opendot KBUILD_BUILD_HOST=uml
export CARGO_NET_OFFLINE=true TMPDIR=$work/tmp LC_ALL=C

prepare_tree() {
	local stamp
	stamp=$({ sha256sum < "$patches/linux.hash"
		cat "$here/um-build.patch" "$patches"/*.patch
		find "$echo64" -type f -print0 | sort -z | xargs -0 cat; } | sha256sum)
	[ "$(cat "$work/tree.stamp" 2> /dev/null || true)" != "$stamp" ] || return 0
	echo "preparing the kernel tree"
	local want
	want=$(awk -v f="linux-$version.tar.xz" '$1 == "sha256" && $3 == f { print $2 }' "$patches/linux.hash")
	echo "$want  $tarball" | sha256sum --check --status || die "the kernel source does not match linux.hash"
	rm -rf "$tree" "$work/tree.stamp"
	tar -C "$work" -xf "$tarball"
	for sub in drivers include sound; do
		cp -a "$echo64/$sub/." "$tree/$sub/"
	done
	for p in "$echo64"/[0-9][0-9][0-9][0-9]-*.patch; do
		patch -s -d "$tree" -p1 --batch --forward --no-backup-if-mismatch < "$p"
	done
	for p in "$patches"/*.patch "$here/um-build.patch"; do
		patch -s -d "$tree" -p1 -F0 --batch --forward < "$p"
	done
	cp "$tree/$driver" "$work/driver.c"
	echo "$stamp" > "$work/tree.stamp"
}

configure() {
	local line
	make -s -C "$tree" O="$build" KCONFIG_ALLCONFIG="$here/kernel.config" allnoconfig > "$logs/config.txt" 2>&1 ||
		{ tail -n 30 "$logs/config.txt" >&2; die "the kernel configuration failed"; }
	while read -r line; do
		case $line in
		"# "*" is not set")
			line=${line#"# "}
			! grep -q "^${line%% *}=" "$build/.config" || die "${line%% *} is set"
			;;
		*) grep -qx "$line" "$build/.config" || die "$line did not survive" ;;
		esac
	done < "$here/kernel.config"
}

build_kernel() {
	make -C "$tree" O="$build" -j1 linux > "$logs/build-$1.txt" 2>&1 ||
		{ tail -n 30 "$logs/build-$1.txt" >&2; die "the kernel build failed ($1)"; }
	! grep -E '(gpio-amzncpld|cpldsim)\.c.*warning' "$logs/build-$1.txt" || die "compiler warnings ($1)"
}

use_driver() {
	cmp -s "$1" "$tree/$driver" || cp "$1" "$tree/$driver"
}

build_userspace() {
	local target=x86_64-unknown-linux-gnu
	RUSTFLAGS="-C target-feature=+crt-static" cargo build -q --locked --release -j1 \
		--manifest-path "$here/../Cargo.toml" --target "$target" --target-dir "$work/cargo"
	rustc --edition 2024 -O -D warnings -C target-feature=+crt-static --target "$target" \
		-C panic=abort --extern "micprobe=$work/cargo/$target/release/libmicprobe.rlib" \
		-o "$work/init" "$here/guest.rs"
	"$build/scripts/dtc/dtc" -q -O dtb -o "$work/board.dtb" "$here/board.dts"
	cat > "$work/initramfs.list" <<-LIST
		dir /dev 0755 0 0
		nod /dev/console 0600 0 0 c 5 1
		dir /proc 0755 0 0
		dir /sys 0755 0 0
		file /init $work/init 0755 0 0
		file /micprobe $work/cargo/$target/release/micprobe 0755 0 0
	LIST
	"$build/usr/gen_init_cpio" "$work/initramfs.list" > "$work/initramfs.cpio"
}

boot() {
	local status=0
	timeout -k 10 "${OPENDOT_UML_TIMEOUT:-600}" "$build/linux" mem=128M \
		initrd="$work/initramfs.cpio" dtb="$work/board.dtb" rdinit=/init \
		"${OPENDOT_UML_CLOCK:-time-travel=inf-cpu}" \
		con=null con0=null,fd:1 console=tty0 loglevel=2 panic=-1 \
		< /dev/null 2> "$logs/$1.host.txt" | tr -d '\r' > "$logs/$1.txt" || status=$?
	[ "$status" = 0 ] && grep -q '^result: ' "$logs/$1.txt" && grep -qx 'reboot: Power down' "$logs/$1.txt" || {
		tail -n 30 "$logs/$1.txt" "$logs/$1.host.txt" >&2
		die "the guest did not finish ($1, status $status)"
	}
}

failed() { sed -n 's/^FAIL \([^:]*\):.*/\1/p' "$logs/$1.txt" | sort; }
result() { sed -n 's/^result: //p' "$logs/$1.txt"; }

mutant() {
	local name=$1 expected patch=$here/mutants/$1.patch got missing
	expected=$(awk -v n="$name" '$1 == n { for (i = 2; i <= NF; i++) { print $i "[cpld45575]"; print $i "[cpld45165]" } }' "$here/mutants/expected" | sort)
	[ -n "$expected" ] || die "no expected failures for $name"
	cp "$work/driver.c" "$work/mutant.c"
	patch -s -F0 --batch "$work/mutant.c" < "$patch" || die "cannot apply $name"
	use_driver "$work/mutant.c"
	build_kernel "$name"
	boot "$name"
	got=$(failed "$name")
	missing=$(comm -23 <(echo "$expected") <(echo "$got") | paste -sd' ')
	[ -z "$missing" ] || { echo "mutant $name SURVIVED: $missing passed"; return 1; }
	echo "mutant $name caught: $(echo "$got" | paste -sd' ')"
}

what=${1:-all}
case $what in
all | driver) ;;
*) [ -f "$here/mutants/$what.patch" ] || die "usage: run.sh [all|driver|MUTANT]" ;;
esac

prepare_tree
cmp -s "$here/cpldsim.c" "$tree/drivers/gpio/cpldsim.c" || cp "$here/cpldsim.c" "$tree/drivers/gpio/cpldsim.c"
configure
status=0
if [ "$what" = all ] || [ "$what" = driver ]; then
	use_driver "$work/driver.c"
	build_kernel driver
	build_userspace
	boot driver
	echo "kernel $(make -s -C "$tree" O="$build" kernelrelease) driver-sha256 $(sha256sum < "$tree/$driver" | cut -c1-64)"
	echo "micprobe-src-sha256 $(cd "$here/.." && find src Cargo.lock -type f -print0 | sort -z | xargs -0 sha256sum | sha256sum | cut -c1-64)"
	echo "test-src-sha256 $(cd "$here" && find . -type f ! -name evidence.txt ! -name README.md -print0 | sort -z | xargs -0 sha256sum | sha256sum | cut -c1-64)"
	cat "$logs/driver.txt"
	[ -z "$(failed driver)" ] && result driver | grep -q ' 0 failed$' || status=1
fi
if [ "$what" = all ]; then
	for p in "$here"/mutants/*.patch; do
		mutant "$(basename "$p" .patch)" || status=1
	done
elif [ "$what" != driver ]; then
	build_kernel "$what"
	build_userspace
	mutant "$what" || status=1
fi
use_driver "$work/driver.c"
[ "$status" = 0 ] && echo "PASS" || echo "FAIL"
exit "$status"
