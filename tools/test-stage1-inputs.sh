#!/bin/sh
set -eu
src=$(cd "$(dirname "$0")/../buildroot/board/cannoli/stage1" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
trap 'exit 1' HUP INT TERM
cd "$tmp"
mkdir -p package/root/sbin
cp "$src/init" "$src/assemble.sh" "$src/opendot-watchdogd.c" package/
printf 'test watchdog\n' > package/opendot-watchdogd
(cd package && sha256sum opendot-watchdogd.c opendot-watchdogd > .opendot-watchdog)
cp package/init package/root/
cp package/opendot-watchdogd package/root/sbin/
cp -r package/root embedded

archive() {
	(cd embedded && printf '%s\n' "$@" | cpio --quiet -o -H newc) > image
}

check() {
	sh "$src/check-inputs.sh" package image
}

refuse() {
	if check >log 2>&1 || ! grep -Fq "stage 1: $1" log; then
		cat log >&2
		echo "expected refusal for $1" >&2
		exit 1
	fi
}

archive init sbin/opendot-watchdogd
sh "$src/check-inputs.sh" package
check
for file in init assemble.sh opendot-watchdogd.c opendot-watchdogd .opendot-watchdog root/init root/sbin/opendot-watchdogd; do
	cp "package/$file" saved
	printf x >>"package/$file"
	case "$file" in
	opendot-watchdogd|.opendot-watchdog) refuse "watchdog build mismatch" ;;
	root/init) refuse "stale staged init" ;;
	root/sbin/*) refuse "stale staged watchdog" ;;
	*) refuse "stale $file" ;;
	esac
	mv saved "package/$file"
done
for file in init sbin/opendot-watchdogd; do
	case "$file" in
	init) archive sbin/opendot-watchdogd ;;
	*) archive init ;;
	esac
	refuse "expected exactly one $file"
	archive init sbin/opendot-watchdogd "$file"
	refuse "expected exactly one $file"
	printf x >>"embedded/$file"
	archive init sbin/opendot-watchdogd
	refuse "stale embedded $file"
	cp "package/root/$file" "embedded/$file"
done
archive init sbin/opendot-watchdogd
check
echo "stage 1 input checks passed"
