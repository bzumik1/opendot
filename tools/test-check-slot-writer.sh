#!/bin/sh
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
CHECK=$ROOT/tools/check-slot-writer.sh
WORK=$(mktemp -d "${TMPDIR:-/tmp}/opendot-slot-writer.XXXXXX")
trap 'rm -rf "$WORK"' EXIT
trap 'exit 130' INT TERM

cat > "$WORK/qemu" <<'STUB'
#!/bin/sh
[ "$#" -eq 2 ] && [ "$2" = --writer ] || exit 9
exec sh "$1"
STUB
chmod 755 "$WORK/qemu"

expect() {
	want=$1
	name=$2
	shift 2
	if env OPENDOT_QEMU_AARCH64="$WORK/qemu" "$@" sh "$CHECK" "$WORK/installer" > "$WORK/out" 2>&1; then got=accepted; else got=refused; fi
	[ "$got" = "$want" ] || { echo "FAIL $name: $got"; cat "$WORK/out"; exit 1; }
	echo "ok   $name"
}

echo 'echo leb-change' > "$WORK/installer"
expect accepted "the eraseblock writer"
echo 'echo volume-update' > "$WORK/installer"
expect refused "the volume update writer"
grep -q "volume-update" "$WORK/out"
echo ':' > "$WORK/installer"
expect refused "an installer that names no writer"
printf 'echo leb-change\necho volume-update\n' > "$WORK/installer"
expect refused "an installer that names two writers"
printf 'echo leb-change\nexit 1\n' > "$WORK/installer"
expect refused "an installer that fails"
: > "$WORK/installer"
expect refused "an empty installer"
echo 'echo leb-change' > "$WORK/real"
rm "$WORK/installer"
expect refused "a missing installer"
ln -s real "$WORK/installer"
expect refused "a symlink"
rm "$WORK/installer"
echo 'echo leb-change' > "$WORK/installer"
expect refused "a missing emulator" OPENDOT_QEMU_AARCH64="$WORK/none"

grep -q 'tools/check-slot-writer.sh' "$ROOT/buildroot/board/cannoli/post-build.sh" || { echo "FAIL the image build does not run the check"; exit 1; }
grep -q 'qemu-user-static' "$ROOT/buildroot/Containerfile" || { echo "FAIL the build container has no emulator"; exit 1; }
echo "ok   the image build runs the check"
