#!/bin/sh
set -u

ROOT=$(cd "$(dirname "$0")/.." && pwd)
BUILD_IMAGE=$ROOT/tools/build-image.sh
SHELL_UNDER_TEST=${1:-sh}
WORK=$(mktemp -d "${TMPDIR:-/tmp}/opendot-image-pin-test.XXXXXX")
COMMIT=679b9ead7620bbf193620d1ebf56f53c1764d37a
failures=0
checks=0

trap 'rm -rf "$WORK"' EXIT
trap 'exit 130' INT TERM

check() {
	checks=$((checks + 1))
	if eval "$1"; then
		echo "ok   $2"
	else
		echo "FAIL $2"
		failures=$((failures + 1))
	fi
}

mkdir -p "$WORK/bin" "$WORK/out"
cat > "$WORK/bin/docker" <<'STUB'
#!/bin/sh
[ "$1" = run ] || exit 0
shift
while [ "$#" -gt 0 ]; do
	case $1 in
	--rm) shift ;;
	-v) shift 2 ;;
	-e)
		export "$2"
		shift 2
		;;
	*) break ;;
	esac
done
[ "$2" = sh ] && [ "$3" = -euc ] || exit 97
exec sh -euc "$4"
STUB
cat > "$WORK/bin/git" <<'STUB'
#!/bin/sh
echo "git $*" >> "$FAKE_DIR/calls.log"
case "$*" in
*"rev-parse HEAD") echo "$FAKE_HEAD" ;;
*"status --porcelain") printf '%s' "$FAKE_STATUS" ;;
esac
STUB
cat > "$WORK/bin/make" <<'STUB'
#!/bin/sh
echo "make $*" >> "$FAKE_DIR/calls.log"
case "$*" in
*print-version) echo "$FAKE_VERSION" ;;
esac
STUB
chmod 755 "$WORK/bin/docker" "$WORK/bin/git" "$WORK/bin/make"

run() {
	rm -f "$WORK/calls.log"
	env PATH="$WORK/bin:$PATH" FAKE_DIR="$WORK" FAKE_HEAD="$1" FAKE_STATUS="$2" FAKE_VERSION="$3" \
		OPENDOT_OUT="$WORK/out" OPENDOT_LOCAL_DIR="$WORK/none" OPENDOT_JOBS=2 \
		"$SHELL_UNDER_TEST" "$BUILD_IMAGE" legal-info > "$WORK/image.out" 2>&1
	status=$?
}

passed() {
	[ "$status" = 0 ]
}

refused() {
	[ "$status" != 0 ]
}

built() {
	grep -q "^make -C /out/buildroot-2026.02.3 O=/out/build BR2_JLEVEL=2 legal-info$" "$WORK/calls.log"
}

configured() {
	grep -q "opendot_cannoli_defconfig$" "$WORK/calls.log"
}

run "$COMMIT" "" 2026.02.3
check 'passed && built' "a clean Buildroot checkout at the pinned commit builds"
check 'grep -qx "git -C /out/buildroot-2026.02.3 status --porcelain" "$WORK/calls.log"' "the checkout is asked for local changes"
check 'grep -qx "make -s -C /out/buildroot-2026.02.3 O=/out/build print-version" "$WORK/calls.log"' "Buildroot is asked for its version inside the output directory"

run 0000000000000000000000000000000000000000 "" 2026.02.3
check 'refused && ! configured && ! built && grep -q "is not commit $COMMIT" "$WORK/image.out"' "another commit is refused before the configuration"

run "$COMMIT" " M package/busybox/busybox.mk
" 2026.02.3
check 'refused && ! configured && ! built && grep -q "has local changes" "$WORK/image.out"' "a modified tracked file is refused before the configuration"

run "$COMMIT" "?? package/extra/
" 2026.02.3
check 'refused && ! configured && ! built && grep -q "has local changes" "$WORK/image.out"' "an untracked file is refused before the configuration"

for version in 2026.02.3-dirty -g679b9ead76 -g679b9ead76-dirty 2026.02.2 ""; do
	run "$COMMIT" "" "$version"
	check 'refused && ! built && grep -q "does not report version 2026.02.3" "$WORK/image.out"' "the version '$version' is refused before the build"
done

echo "$checks checks, $failures failures"
[ "$failures" = 0 ]
