#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu

HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(dirname "$HERE")
SRC=$ROOT/buildroot/board/cannoli/echo64
HEAVY_LOCK=/workspace/.opendot-heavy.lock
CROSS_CC=${CROSS_CC:-/workspace/opendot-buildroot/out/build/host/bin/aarch64-linux-gcc}
CROSS_SYSROOT=${CROSS_SYSROOT:-/workspace/opendot-buildroot/out/build/host/aarch64-buildroot-linux-musl/sysroot}
QEMU=${QEMU_AARCH64:-$(command -v qemu-aarch64 || true)}
STEPS_ALL="mic-host cross qemu"
SKIP_CODE=99

skip() {
	echo "SKIP: $*"
	exit "$SKIP_CODE"
}

heavy() {
	if [ -d "$(dirname "$HEAVY_LOCK")" ]; then
		flock "$HEAVY_LOCK" "$@"
	else
		"$@"
	fi
}

fresh() {
	mkdir "$TMP/$2"
	git -C "$SRC/$1" ls-files -co --exclude-standard . | while IFS= read -r file; do
		[ ! -e "$SRC/$1/$file" ] || printf '%s\n' "$file"
	done | tar -C "$SRC/$1" -cf - -T - | tar -C "$TMP/$2" -xf -
}

tool() {
	case "$CROSS_CC" in
	*gcc) if [ -x "${CROSS_CC%gcc}$1" ]; then echo "${CROSS_CC%gcc}$1"; return; fi ;;
	esac
	echo "$1"
}

need_cross() {
	[ -x "$CROSS_CC" ] || skip "CROSS_CC $CROSS_CC is missing"
}

step_mic_host() {
	fresh mic mic-host
	cd "$TMP/mic-host"
	heavy make -j4 test golden test-release-math RELEASE_CFLAGS=-O2
}

step_cross() {
	need_cross
	fresh mic cross-mic
	heavy make -C "$TMP/cross-mic" CC="$CROSS_CC" release
	helper=$TMP/cross-mic/echo-micd
	file "$helper" | grep -q 'ARM aarch64' || { echo "the helper is not aarch64"; return 1; }
	"$(tool readelf)" -l "$helper" > "$TMP/segments"
	grep -q 'interpreter: /lib/ld-musl-aarch64.so.1' "$TMP/segments" || { echo "wrong loader"; return 1; }
	"$(tool readelf)" -d "$helper" | grep NEEDED > "$TMP/needed"
	if grep -v '\[libc\.so\]' "$TMP/needed"; then echo "the helper needs another library"; return 1; fi
	if grep -aqE '/dev/(snd|input|mem|i2c)|asound|\.ring' "$helper"; then echo "the helper names a device or ring"; return 1; fi
	echo "ok helper"
}

step_qemu() {
	need_cross
	[ -n "$QEMU" ] && [ -x "$QEMU" ] || skip "no QEMU_AARCH64 and no qemu-aarch64 on PATH"
	[ -d "$CROSS_SYSROOT" ] || skip "CROSS_SYSROOT $CROSS_SYSROOT is missing"
	fresh mic qemu-mic
	cd "$TMP/qemu-mic"
	heavy sh -euc '
		make CC="$1" release
		make CC="$1" SAN=-static CFLAGS="-O2 -mcpu=cortex-a55" \
			test_echo_mic_dsp build/test_w1_safety build/test_lk_conformer
	' sh "$CROSS_CC"
	for t in test_echo_mic_dsp build/test_w1_safety build/test_lk_conformer; do
		"$QEMU" -cpu cortex-a55 "./$t"
	done
	rc=0
	"$QEMU" -cpu cortex-a55 -L "$CROSS_SYSROOT" ./echo-micd < /dev/null || rc=$?
	[ "$rc" -eq 64 ] || { echo "echo-micd exited $rc, expected 64"; return 1; }
	echo "ok echo-micd exits 64 without a socket"
}

if [ "${1:-}" = __step ]; then
	set -e
	trap 'exit 130' INT TERM HUP
	"step_$(echo "$2" | tr - _)"
	exit 0
fi

TMP=$(mktemp -d)
cleanup() {
	rm -rf "$TMP"
}
trap cleanup EXIT
trap 'exit 130' INT TERM HUP
export TMP CROSS_CC CROSS_SYSROOT QEMU

pass=0
fail=0
skipped=
nskip=0
for s in ${STEPS:-$STEPS_ALL}; do
	log=$TMP/$s.log
	rc=0
	sh "$0" __step "$s" > "$log" 2>&1 || rc=$?
	case $rc in
	0)
		echo "PASS $s"
		pass=$((pass + 1))
		;;
	"$SKIP_CODE")
		echo "SKIP $s: $(tail -n 1 "$log")"
		skipped="$skipped $s"
		nskip=$((nskip + 1))
		;;
	*)
		echo "FAIL $s (exit $rc), last 40 lines of $s.log:"
		tail -n 40 "$log"
		fail=$((fail + 1))
		;;
	esac
done
echo "passed $pass, failed $fail, skipped $nskip${skipped:+ (}${skipped# }${skipped:+)}"
[ "$fail" -eq 0 ]
[ "${REQUIRE_ALL:-0}" = 0 ] || [ "$nskip" -eq 0 ]
