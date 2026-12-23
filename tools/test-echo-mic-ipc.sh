#!/bin/sh
set -eu

HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(dirname "$HERE")
MIC=$ROOT/buildroot/board/cannoli/echo64/mic
PACKAGE=$ROOT/buildroot/package/opendot-echo64-mic
CROSS_CC=${CROSS_CC:-/workspace/opendot-buildroot/out/build/host/bin/aarch64-linux-gcc}
CROSS_SYSROOT=${CROSS_SYSROOT:-/workspace/opendot-buildroot/out/build/host/aarch64-buildroot-linux-musl/sysroot}
QEMU=${QEMU_AARCH64:-$(command -v qemu-aarch64 || true)}
TARGET=aarch64-unknown-linux-musl
STEPS_ALL="separation reset-host host identity reset-qemu qemu"
IDENTITY_IMAGE=${IDENTITY_IMAGE:-ubuntu:24.04}
SKIP_CODE=99

skip() {
	echo "SKIP: $*"
	exit "$SKIP_CODE"
}

fail() {
	echo "$*"
	exit 1
}

need_qemu() {
	[ -x "$CROSS_CC" ] || skip "CROSS_CC $CROSS_CC is missing"
	[ -d "$CROSS_SYSROOT" ] || skip "CROSS_SYSROOT $CROSS_SYSROOT is missing"
	[ -n "$QEMU" ] && [ -x "$QEMU" ] || skip "no QEMU_AARCH64 and no qemu-aarch64 on PATH"
}

sources() {
	mkdir "$TMP/$1"
	git -C "$MIC" ls-files -co --exclude-standard . | while IFS= read -r file; do
		[ ! -e "$MIC/$file" ] || printf '%s\n' "$file"
	done | tar -C "$MIC" -cf - -T - | tar -C "$TMP/$1" -xf -
}

none() {
	what=$1
	shift
	rc=0
	grep "$@" || rc=$?
	case $rc in
	0) fail "found $what" ;;
	1) echo "ok no $what" ;;
	*) fail "cannot look for $what" ;;
	esac
}

step_separation() {
	cd "$ROOT"
	none "echo64 names or headers in mic-ipc" -rnE 'echo_mic_|echo_mic\.|\.h"|#include|flushlock' mic-ipc
	none "native code in mic-ipc" -rnE 'extern "|include!|include_bytes!|#\[link|libloading|dlopen' mic-ipc
	none "build script or native library in mic-ipc" -nE '^(build|links) *=' mic-ipc/Cargo.toml
	[ -z "$(find mic-ipc -name '*.[chaS]' -o -name '*.so' -o -name build.rs)" ] || fail "native files in mic-ipc"
	echo "ok no native files in mic-ipc"
	git ls-files -co --exclude-standard -- '*.rs' '*.toml' ':!REUSE.toml' | while IFS= read -r file; do
		[ ! -e "$file" ] || printf '%s\n' "$file"
	done > "$TMP/rust-files"
	[ -s "$TMP/rust-files" ] || fail "no Rust files found"
	tar -cf - -T "$TMP/rust-files" | (mkdir "$TMP/rust" && tar -C "$TMP/rust" -xf -)
	none "Rust crate that names the GPL sources" -rnE 'echo_mic_(abi|client|ctl|decim|dsp|fl|flushlock|hw|ring)|cannoli/echo64/mic|libasound_module_pcm_echo_mic' "$TMP/rust"
	cargo tree --locked -q -p mic-ipc -e all --target all --prefix none > "$TMP/tree" || fail "cargo tree does not run"
	[ "$(wc -l < "$TMP/tree")" -eq 1 ] || fail "mic-ipc has dependencies"
	echo "ok mic-ipc has no dependencies"
	none "code from OpenDot's crates in the helper" -rnE 'mic-ipc/|mic_ipc|Apache' "$MIC" --include='*.[ch]'
	grep -q '^/\* SPDX-License-Identifier: GPL-2.0-only \*/$' "$MIC/opendot_echo_micd.c" || fail "the helper has no licence tag"
	cmp "$MIC/LICENSE" "$MIC/../LICENSE"
	grep -q '^OPENDOT_ECHO64_MIC_LICENSE = GPL-2.0-only$' "$PACKAGE/opendot-echo64-mic.mk" || fail "the package has another licence"
	none "default for the package" -nE '^[[:space:]]*(default|select)' "$PACKAGE/Config.in"
	none "defconfig with the package" -rn OPENDOT_ECHO64_MIC "$ROOT/buildroot/configs"
	none "sound library, device or file in the helper" -nE 'asound|snd_|/dev/(snd|input|mem|i2c)|fopen|mmap' "$MIC/opendot_echo_micd.c"
}

step_reset_host() {
	sources reset-host
	make -C "$TMP/reset-host" test-reset build/opendot_reset_zero build/opendot_reset_pattern RELEASE_CFLAGS=-O2
	"$TMP/reset-host/build/opendot_reset_zero" > "$TMP/zero"
	cat "$TMP/zero"
	"$TMP/reset-host/build/opendot_reset_pattern" > "$TMP/pattern"
	cat "$TMP/pattern"
	cmp "$TMP/zero" "$TMP/pattern"
}

suite() {
	cd "$ROOT"
	cargo build --locked -p mic-ipc --example faulty_peer "$@"
	cargo test --locked -p mic-ipc --test suite "$@" -- --include-ignored --nocapture 2>&1 | tee "$TMP/suite.log"
	grep -E '^test result: ok\. [1-9][0-9]* passed; 0 failed; 0 ignored;' "$TMP/suite.log" > /dev/null || fail "the suite did not pass"
}

step_host() {
	sources host
	make -C "$TMP/host" echo-micd
	ECHO_MICD=$TMP/host/echo-micd suite
	make -C "$TMP/host" release RELEASE_CFLAGS=-O2
	ECHO_MICD=$TMP/host/echo-micd suite
}

step_identity() {
	docker version > /dev/null 2>&1 || skip "no Docker for a test as root"
	sources identity
	make -C "$TMP/identity" release RELEASE_CFLAGS=-O2
	cd "$ROOT"
	cargo test --locked -p mic-ipc --test identity --no-run --message-format=json > "$TMP/build.json"
	test=$(sed -n 's/.*"executable":"\([^"]*\)".*/\1/p' "$TMP/build.json")
	[ -x "$test" ] || fail "no test program"
	docker run --rm --init --network none --group-add 5 --group-add 6 -e ECHO_MICD=/usr/bin/echo-micd \
		-v "$TMP/identity/echo-micd:/usr/bin/echo-micd:ro" -v "$test:/usr/bin/identity:ro" \
		"$IDENTITY_IMAGE" /usr/bin/identity --include-ignored --nocapture > "$TMP/root-test.log" 2>&1 || {
		cat "$TMP/root-test.log"
		fail "the identity test failed"
	}
	cat "$TMP/root-test.log"
	grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$TMP/root-test.log" || fail "the identity test did not run"
}

step_reset_qemu() {
	need_qemu
	sources reset-qemu
	make -C "$TMP/reset-qemu" CC="$CROSS_CC" LDLIBS=-static build/opendot_reset_zero build/opendot_reset_pattern
	"$QEMU" -cpu cortex-a55 "$TMP/reset-qemu/build/opendot_reset_zero" > "$TMP/zero"
	cat "$TMP/zero"
	"$QEMU" -cpu cortex-a55 "$TMP/reset-qemu/build/opendot_reset_pattern" > "$TMP/pattern"
	cat "$TMP/pattern"
	cmp "$TMP/zero" "$TMP/pattern"
}

step_qemu() {
	need_qemu
	sources qemu
	make -C "$TMP/qemu" CC="$CROSS_CC" release
	file "$TMP/qemu/echo-micd" | grep 'ARM aarch64' || fail "the helper is not aarch64"
	readelf -d "$TMP/qemu/echo-micd" | grep NEEDED > "$TMP/needed"
	if grep -vE '\[(libc\.so|libc\.so\.6|libm\.so\.6|ld-linux-aarch64\.so\.1)\]' "$TMP/needed"; then
		fail "the helper needs another library"
	fi
	echo "ok the helper needs only the C library"
	MIC_IPC_RUNNER="$QEMU -cpu cortex-a55 -L $CROSS_SYSROOT"
	CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUNNER="$QEMU -cpu cortex-a55"
	export MIC_IPC_RUNNER CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUNNER
	ECHO_MICD=$TMP/qemu/echo-micd suite --target "$TARGET"
}

if [ "${1:-}" = __step ]; then
	trap 'exit 130' INT TERM HUP
	"step_$(echo "$2" | tr - _)"
	exit 0
fi

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
trap 'exit 130' INT TERM HUP
export TMP CROSS_CC CROSS_SYSROOT QEMU
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"

pass=0
fail=0
nskip=0
for s in ${STEPS:-$STEPS_ALL}; do
	log=$TMP/$s.log
	rc=0
	sh "$0" __step "$s" > "$log" 2>&1 || rc=$?
	case $rc in
	0)
		echo "PASS $s"
		grep -E '^(ok |RESET|test result: ok\. [1-9]|energy )' "$log" | sed 's/^/  /' || true
		pass=$((pass + 1))
		;;
	"$SKIP_CODE")
		echo "SKIP $s: $(tail -n 1 "$log")"
		nskip=$((nskip + 1))
		;;
	*)
		echo "FAIL $s (exit $rc), last 60 lines:"
		tail -n 60 "$log"
		fail=$((fail + 1))
		;;
	esac
done
echo "passed $pass, failed $fail, skipped $nskip"
[ "$fail" -eq 0 ]
[ "${REQUIRE_ALL:-0}" = 0 ] || [ "$nskip" -eq 0 ]
