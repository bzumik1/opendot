#!/bin/sh
set -eu
target=aarch64-unknown-linux-musl
export CARGO_TARGET_DIR=/out/target CARGO_HOME=/out/cargo-home HOME=/out/home
mkdir -p "$HOME" "$CARGO_HOME"
log=/out/arm64
mkdir -p "$log"

case "$1" in
fetch)
	cargo fetch --locked --target "$target"
	exit 0
	;;
run) ;;
*) exit 2 ;;
esac

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' improv-ble/Cargo.toml | head -n 1)
failures=0

verdict() {
	if [ "$2" = ok ]; then
		echo "ok $1"
	else
		failures=$((failures + 1))
		echo "FAIL $1: $3"
	fi
}

cargo build --locked --release --target "$target" -p improv-ble --bin opendot-improv-ble
bin=$CARGO_TARGET_DIR/$target/release/opendot-improv-ble

file "$bin" > "$log/file.txt"
cat "$log/file.txt"
readelf -h "$bin" > "$log/header.txt"
readelf -lW "$bin" > "$log/program.txt"
readelf -d "$bin" > "$log/dynamic.txt" 2>&1 || true
is_aarch64() {
	grep -q 'ELF64' "$log/header.txt" && grep -q 'Machine:.*AArch64' "$log/header.txt"
}

is_static() {
	grep -q 'statically linked\|static-pie linked' "$log/file.txt"
}

has_no_interp() {
	! grep -q 'INTERP' "$log/program.txt"
}

has_no_needed() {
	! grep -q 'NEEDED' "$log/dynamic.txt"
}

check() {
	name=$1
	shift
	if "$@"; then verdict "$name" ok; else verdict "$name" bad "failed"; fi
}

check "ELF64 AArch64" is_aarch64
check "file reports static" is_static
check "no interpreter" has_no_interp
check "no needed libraries" has_no_needed

cargo test --locked --target "$target" -p improv-ble > "$log/test.txt" 2>&1 || {
	tail -60 "$log/test.txt"
	verdict "tests under qemu-aarch64" bad "cargo test failed"
	echo "arm64 failures $failures"
	exit 1
}
grep '^test result' "$log/test.txt" | awk '
	{ p += $4; f += $6; i += $8 }
	END { printf "tests under qemu-aarch64: %d passed, %d failed, %d ignored\n", p, f, i }'
verdict "tests under qemu-aarch64" ok

version_ok() {
	rc=0
	out=$(qemu-aarch64 "$bin" --version 2> "$log/version.err") || rc=$?
	[ "$rc" = 0 ] && [ "$out" = "opendot-improv-ble $version" ] && [ ! -s "$log/version.err" ]
}

unknown_ok() {
	rc=0
	qemu-aarch64 "$bin" --frobnicate > "$log/unknown.out" 2> "$log/unknown.err" || rc=$?
	[ "$rc" = 2 ] && [ ! -s "$log/unknown.out" ]
}

check "--version prints the package version and exits 0" version_ok
check "unknown option exits 2" unknown_ok

unavailable() {
	rc=0
	qemu-aarch64 "$bin" "$@" > "$log/u.out" 2> "$log/u.err" < /dev/null || rc=$?
	[ "$rc" = 1 ] && [ ! -s "$log/u.out" ] && [ "$(wc -l < "$log/u.err")" = 1 ] &&
		grep -q '^opendot-improv-ble: unavailable, [a-z][a-z ]*$' "$log/u.err"
}

if unavailable --check-store; then
	verdict "--check-store unavailable" ok
else
	verdict "--check-store unavailable" bad "rc $rc stderr '$(cat "$log/u.err")'"
fi
echo "stderr: $(cat "$log/u.err")"
if unavailable; then
	verdict "no arguments unavailable" ok
else
	verdict "no arguments unavailable" bad "rc $rc stderr '$(cat "$log/u.err")'"
fi
echo "stderr: $(cat "$log/u.err")"
echo "arm64 failures $failures"
[ "$failures" = 0 ]
