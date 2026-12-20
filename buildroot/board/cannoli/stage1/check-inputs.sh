#!/bin/sh
set -eu
[ "$#" -eq 1 ] || [ "$#" -eq 2 ] || exit 2
here=$(cd "$(dirname "$0")" && pwd)
package=$1
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
trap 'exit 1' HUP INT TERM

fail() {
	echo "stage 1: $1. Run tools/build-image.sh opendot-stage1-dirclean and rebuild." >&2
	exit 1
}

for file in init assemble.sh opendot-watchdogd.c; do
	cmp -s "$here/$file" "$package/$file" || fail "stale $file"
done
(cd "$package" && sha256sum opendot-watchdogd.c opendot-watchdogd) > "$tmp/watchdog"
cmp -s "$tmp/watchdog" "$package/.opendot-watchdog" || fail "watchdog build mismatch"
cmp -s "$here/init" "$package/root/init" || fail "stale staged init"
cmp -s "$package/opendot-watchdogd" "$package/root/sbin/opendot-watchdogd" || fail "stale staged watchdog"
if [ "$#" -eq 2 ]; then
	cpio -it --quiet < "$2" > "$tmp/names"
	for file in init sbin/opendot-watchdogd; do
		[ "$(grep -Fxc "$file" "$tmp/names")" = 1 ] || fail "expected exactly one $file"
		cpio -i --quiet --to-stdout "$file" < "$2" > "$tmp/embedded"
		cmp -s "$tmp/embedded" "$package/root/$file" || fail "stale embedded $file"
	done
fi
