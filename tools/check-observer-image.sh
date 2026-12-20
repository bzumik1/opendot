#!/bin/sh
set -eu
export LC_ALL=C

fail() {
	echo "check-observer-image: $*" >&2
	exit 1
}

improv=${3-0}
if [ "$#" -lt 2 ] || [ "$#" -gt 3 ] || { [ "$improv" != 0 ] && [ "$improv" != 1 ]; } || { [ "$2" != 0 ] && [ "$2" != 1 ]; }; then
	echo "usage: $0 BUILDROOT_OUTPUT_DIR 0|1 [0|1]" >&2
	exit 2
fi
build=$1
image=$build/images/system-cannoli-base.sqfs
reader=$build/host/bin/unsquashfs
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
root=$work/root
bin=usr/bin/opendot-boot-observe
notice=usr/share/licenses/opendot-agent/observer-crates.txt
"$reader" -ls "$image" > "$work/list"
grep -Fxq squashfs-root/usr/bin/opendot-agent "$work/list" || fail "missing agent"
if grep -Eq "/opendot-boot-reach$" "$work/list"; then fail "unexpected trial reachability helper"; fi
if grep -Eq "/opendot-ubi-install$" "$work/list"; then fail "lab installer in system image"; fi
if grep -E '^squashfs-root/(etc/opendot/(boot[.]seed|observe[.]key)|run/observe[.]key)$' "$work/list"; then
	echo "unexpected boot seed in system image" >&2
	exit 1
fi
"$reader" -no-progress -no-xattrs -d "$root" "$image" etc/init.d usr/bin usr/share/licenses/opendot-agent
test -x "$root/etc/init.d/S99opendot-boot" || fail "missing boot completion script"
if grep -rF opendot-boot-observe "$root/etc/init.d"; then
	echo "unexpected observer startup in system image" >&2
	exit 1
else
	[ "$?" = 1 ]
fi
for f in usr/bin/opendot-improv etc/init.d/S43opendot-improv usr/share/licenses/opendot-agent/improv-crates.txt; do
	if [ "$improv" = 0 ]; then
		[ ! -e "$root/$f" ] && [ ! -L "$root/$f" ] || fail "unexpected $f"
		continue
	fi
	mode=755
	case "$f" in
		usr/bin/*) src=$build/build/opendot-agent/aarch64-unknown-linux-musl/release/opendot-improv ;;
		etc/*) src=buildroot/board/cannoli/S43opendot-improv ;;
		*) src=$build/build/opendot-agent/improv-crates.txt; mode=644 ;;
	esac
	[ ! -L "$root/$f" ] && [ -f "$root/$f" ] && [ "$(stat -c %a "$root/$f")" = "$mode" ] || fail "wrong type or mode for $f"
	cmp "$src" "$root/$f"
done
if [ "$improv" = 1 ]; then
	grep -Fxq 'OpenDot Improv third-party notices, profile improv' "$root/usr/share/licenses/opendot-agent/improv-crates.txt" || fail "wrong Improv notices"
	status=0
	qemu-aarch64 "$root/usr/bin/opendot-improv" --invalid || status=$?
	[ "$status" = 2 ] || fail "invalid Improv argument returned $status"
fi
if [ "$2" = 0 ]; then
	for f in "$bin" "$notice"; do
		[ ! -e "$root/$f" ] && [ ! -L "$root/$f" ] || fail "unexpected $f in default image"
	done
	echo "No boot observer or observer notices"
	exit 0
fi
for f in "$bin" "$notice"; do
	[ ! -L "$root/$f" ] && [ -f "$root/$f" ] && [ -s "$root/$f" ] || fail "expected a nonempty regular file at $f"
done
test -x "$root/$bin" || fail "$bin is not executable"
cmp "$build/build/opendot-agent/aarch64-unknown-linux-musl/release/opendot-boot-observe" "$root/$bin"
cmp "$build/build/opendot-agent/observer-crates.txt" "$root/$notice"
grep -Fxq 'OpenDot boot observer third-party notices, profile observer' "$root/$notice" || fail "wrong notice profile"
readelf -h "$root/$bin" > "$work/header"
grep -Eq 'Machine: +AArch64' "$work/header" || fail "expected an ARM64 observer"
readelf -l "$root/$bin" > "$work/segments"
if grep -q INTERP "$work/segments"; then fail "observer requires an interpreter"; fi
status=0
qemu-aarch64 "$root/$bin" --cannoli-read-only /nonexistent --listen-loopback 0 > "$work/out" 2> "$work/error" || status=$?
test "$status" = 1 || fail "invalid port returned status $status"
test ! -s "$work/out" || fail "observer printed a port"
grep -Fq 'expected a loopback port' "$work/error" || fail "missing port refusal"
status=0
qemu-aarch64 "$root/$bin" --cannoli-read-only --verify-slot > "$work/out" 2> "$work/error" || status=$?
test "$status" = 1 || fail "incomplete slot check returned status $status"
test ! -s "$work/out" || fail "incomplete slot check printed a result"
grep -Fq -- '--verify-slot SLOT APPROVER_HEX SEQUENCE VERSION APPROVED_FILE' "$work/error" || fail "missing slot verification mode"
sha256sum "$root/$bin" "$root/$notice"
