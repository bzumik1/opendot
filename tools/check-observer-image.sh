#!/bin/sh
set -eu
export LC_ALL=C

fail() {
	echo "check-observer-image: $*" >&2
	exit 1
}

startup_only=0
ota=0
if [ "$#" = 2 ] && [ "$1" = --ul9-startup-only ]; then
	startup_only=1
	build=$2
else
	improv=${3-0}
	ul9_ring=${4-0}
	ota=${5-0}
	satellite=${6-0}
	writable_data=${7-0}
	local_stop=${8-0}
	if [ "$#" -lt 2 ] || [ "$#" -gt 8 ] || { [ "$local_stop" != 0 ] && [ "$local_stop" != 1 ]; } || { [ "$writable_data" != 0 ] && [ "$writable_data" != 1 ]; } || { [ "$satellite" != 0 ] && [ "$satellite" != 1 ] && [ "$satellite" != local ]; } || { [ "$ota" != 0 ] && [ "$ota" != 1 ]; } || { [ "$ul9_ring" != 0 ] && [ "$ul9_ring" != 1 ]; } || { [ "$improv" != 0 ] && [ "$improv" != 1 ]; } || { [ "$2" != 0 ] && [ "$2" != 1 ]; }; then
		echo "usage: $0 BUILDROOT_OUTPUT_DIR OBSERVER [IMPROV] [UL9_RING] [OTA] [SATELLITE] [WRITABLE_DATA] [LOCAL_STOP], each 0 or 1 (SATELLITE also local), or $0 --ul9-startup-only BUILDROOT_OUTPUT_DIR" >&2
		exit 2
	fi
	build=$1
	observer=$2
	wake_word=none
	case "$satellite" in
	1) wake_word=stock ;;
	local)
		wake_word=local
		satellite=1
		;;
	esac
fi
image=$build/images/system-cannoli-base.sqfs
reader=$build/host/bin/unsquashfs
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
root=$work/root
bin=usr/bin/opendot-boot-observe
notice=usr/share/licenses/opendot-agent/observer-crates.txt
"$reader" -ls "$image" > "$work/list"
"$reader" -lls "$image" > "$work/llist"
grep -Fxq squashfs-root/usr/bin/opendot-agent "$work/list" || fail "missing agent"
if grep -Eq "/opendot-boot-reach$" "$work/list"; then fail "unexpected trial reachability helper"; fi
if [ "$ota" = 0 ]; then
	if grep -Eq "/opendot-ubi-install$" "$work/list"; then fail "lab installer in system image"; fi
	if grep -Eq "/(opendot-ota-control|opendot-ota-restart|S45opendot-ota)$" "$work/list"; then fail "unexpected OTA component in system image"; fi
else
	if grep -E "/(opendot-ubi-install|opendot-ota-control|opendot-ota-restart|S45opendot-ota)$" "$work/list" | grep -Evx 'squashfs-root/(usr/bin/(opendot-ubi-install|opendot-ota-control)|usr/sbin/opendot-ota-restart|etc/init[.]d/S45opendot-ota)' | grep -q .; then
		fail "an installer or OTA component outside its packaged path"
	fi
fi
if grep -E '^squashfs-root/(etc/opendot/(boot[.]seed|observe[.]key|ota[.]seed|approver[.]pub|controller[.]pub)|run/observe[.]key|run/opendot/approved)$' "$work/list"; then
	echo "unexpected boot seed or OTA key material in system image" >&2
	exit 1
fi
set -- etc sbin usr/sbin
if [ "$startup_only" = 0 ]; then
	set -- "$@" usr/bin usr/share/licenses/opendot-agent usr/share/opendot
	if [ "$ul9_ring" = 1 ] || [ "$satellite" = 1 ]; then
		set -- "$@" lib usr/lib
	fi
fi
"$reader" -no-progress -no-xattrs -d "$root" "$image" "$@"
(
	cd "$root"
	find -P . \
		\! \( -path . -o -path ./usr \
		-o -path ./etc -o -path './etc/*' \
		-o -path ./sbin -o -path './sbin/*' \
		-o -path ./usr/sbin -o -path './usr/sbin/*' \) -prune -o \
		\( -type f -exec sh -c '
			grep -IlE "opendot-agent-ul9|serve-ul9" "$@"
			[ "$?" -le 1 ]
		' sh {} + \
		-o \( -lname opendot-agent-ul9 -o -lname '*/opendot-agent-ul9' \) -print \)
) > "$work/startup-matches" || fail "could not scan UL9 startup"
[ ! -s "$work/startup-matches" ] || fail "unexpected UL9 startup in system image"
[ "$startup_only" = 0 ] || exit 0
[ ! -L "$root/etc" ] && [ ! -L "$root/etc/init.d" ] &&
	test -x "$root/etc/init.d/S99opendot-boot" || fail "missing boot completion script"
if grep -rIlF --devices=skip opendot-boot-observe "$root/etc/init.d" > "$work/startup-matches"; then
	fail "unexpected observer startup in system image"
else
	[ "$?" = 1 ] || fail "could not scan observer startup"
fi
if [ "$ota" = 1 ]; then
	for f in usr/bin/opendot-ubi-install usr/bin/opendot-ota-control usr/sbin/opendot-ota-restart etc/init.d/S45opendot-ota; do
		[ ! -L "$root/$f" ] && [ -f "$root/$f" ] && [ -s "$root/$f" ] || fail "expected a nonempty regular file at $f"
		grep -Eq "^-rwxr-xr-x root/root .* squashfs-root/$f\$" "$work/llist" || fail "$f is not root-owned with mode 0755"
	done
	cmp buildroot/board/cannoli/S45opendot-ota "$root/etc/init.d/S45opendot-ota" || fail "S45opendot-ota differs from the source"
	for f in usr/bin/opendot-ubi-install usr/bin/opendot-ota-control usr/sbin/opendot-ota-restart; do
		cmp "$build/build/opendot-ota/aarch64-unknown-linux-musl/release/${f##*/}" "$root/$f" || fail "$f differs from the build output"
		readelf -h "$root/$f" > "$work/header" || fail "$f is not an ELF file"
		grep -Eq 'Machine: +AArch64' "$work/header" || fail "expected an ARM64 $f"
		readelf -lW "$root/$f" > "$work/segments"
		if grep -q INTERP "$work/segments"; then fail "$f is not static"; fi
		readelf -dW "$root/$f" > "$work/dynamic" 2> /dev/null || true
		if grep -q '(NEEDED)' "$work/dynamic"; then fail "$f is not static"; fi
		for lab in /proc/synthnand dummy-virt; do
			if grep -aqF "$lab" "$root/$f"; then fail "$f is a lab build, it contains $lab"; fi
		done
	done
	for f in usr/bin/opendot-ubi-install usr/bin/opendot-ota-control; do
		grep -aqF amazon,cannoli "$root/$f" || fail "$f does not check for amazon,cannoli"
	done
	cmp "$build/build/opendot-ota/crates.txt" "$root/usr/share/licenses/opendot-agent/ota-crates.txt" || fail "the OTA notices differ from the build output"
	grep -Fxq 'OpenDot OTA third-party notices, profile ota' "$root/usr/share/licenses/opendot-agent/ota-crates.txt" || fail "wrong OTA notice profile"
else
	for f in usr/bin/opendot-ubi-install usr/bin/opendot-ota-control usr/sbin/opendot-ota-restart etc/init.d/S45opendot-ota usr/share/licenses/opendot-agent/ota-crates.txt; do
		[ ! -e "$root/$f" ] && [ ! -L "$root/$f" ] || fail "unexpected $f"
	done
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
for f in usr/bin/opendot-data-save etc/init.d/S42opendot-data etc/opendot/writable-data usr/share/licenses/opendot-agent/datastore-crates.txt; do
	if [ "$writable_data" = 0 ]; then
		[ ! -e "$root/$f" ] && [ ! -L "$root/$f" ] || fail "unexpected $f in an image without OPENDOT_WRITABLE_DATA"
		continue
	fi
	mode=-rwxr-xr-x
	case "$f" in
		usr/bin/*) src=$build/build/opendot-agent/aarch64-unknown-linux-musl/release/opendot-data-save ;;
		etc/init.d/*) src=buildroot/board/cannoli/writable-data/S42opendot-data ;;
		etc/opendot/*) src=$work/writable-data; echo 1 > "$src"; mode=-rw-r--r-- ;;
		*) src=$build/build/opendot-agent/datastore-crates.txt; mode=-rw-r--r-- ;;
	esac
	[ ! -L "$root/$f" ] && [ -f "$root/$f" ] && [ -s "$root/$f" ] || fail "expected a nonempty regular file at $f"
	grep -Eq "^$mode root/root .* squashfs-root/$f\$" "$work/llist" || fail "$f is not root-owned with mode $mode"
	cmp "$src" "$root/$f" || fail "$f differs from its source"
done
if [ "$writable_data" = 1 ]; then
	readelf -h "$root/usr/bin/opendot-data-save" > "$work/header" || fail "opendot-data-save is not an ELF file"
	grep -Eq 'Machine: +AArch64' "$work/header" || fail "expected an ARM64 opendot-data-save"
	readelf -lW "$root/usr/bin/opendot-data-save" > "$work/segments"
	if grep -q INTERP "$work/segments"; then fail "opendot-data-save is not static"; fi
	readelf -dW "$root/usr/bin/opendot-data-save" > "$work/dynamic" 2> /dev/null || true
	if grep -q '(NEEDED)' "$work/dynamic"; then fail "opendot-data-save is not static"; fi
	grep -Fxq 'OpenDot data store third-party notices, profile datastore' "$root/usr/share/licenses/opendot-agent/datastore-crates.txt" || fail "wrong data store notice profile"
fi
ul9_bin=usr/bin/opendot-agent-ul9
ul9_notice=usr/share/licenses/opendot-agent/ul9-ring-crates.txt
if [ "$ul9_ring" = 0 ]; then
	for f in "$ul9_bin" "$ul9_notice"; do
		[ ! -e "$root/$f" ] && [ ! -L "$root/$f" ] || fail "unexpected $f"
	done
else
	for f in "$ul9_bin" "$ul9_notice"; do
		mode=644
		if [ "$f" = "$ul9_bin" ]; then mode=755; fi
		[ ! -L "$root/$f" ] && [ -f "$root/$f" ] && [ -s "$root/$f" ] &&
			[ "$(stat -c %a "$root/$f")" = "$mode" ] || fail "wrong type, size or mode for $f"
	done
	grep -Fxq 'OpenDot agent third-party notices, profile ul9-ring' "$root/$ul9_notice" || fail "wrong UL9 ring notice profile"
	grep -Fxq 'wake-word 0.1.0' "$root/$ul9_notice" || fail "missing wake-word attribution"
	for f in wake-word/NOTICE wake-word/LICENSES/Apache-2.0.txt wake-word/LICENSES/BSD-3-Clause.txt; do
		grep -Fxq "File: $f" "$root/$ul9_notice" || fail "missing attribution for $f"
	done
	while IFS= read -r line; do
		[ -z "$line" ] || grep -Fxq "$line" "$root/$ul9_notice" || fail "incomplete wake-word attribution"
	done < wake-word/NOTICE

	loader=/lib/ld-musl-aarch64.so.1
	readelf -h "$root/$ul9_bin" > "$work/header"
	grep -Eq 'Machine: +AArch64' "$work/header" || fail "expected an ARM64 UL9 agent"
	readelf -lW "$root/$ul9_bin" > "$work/segments"
	grep -Fq "[Requesting program interpreter: $loader]" "$work/segments" || fail "expected the AArch64 musl interpreter"
	readelf -dW "$root/$ul9_bin" > "$work/dynamic"
	for lib in libasound.so.2 libc.so; do
		awk -v lib="[$lib]" '$2 == "(NEEDED)" && $NF == lib { found = 1 } END { exit !found }' "$work/dynamic" || fail "missing UL9 dependency $lib"
	done
	[ -f "$root$loader" ] || fail "missing packaged AArch64 musl loader"
	qemu-aarch64 -L "$root" "$root$loader" --list "$root/$ul9_bin"
	qemu-aarch64 -L "$root" "$root/$ul9_bin" serve-ul9 --help > "$work/ul9-help"
	grep -Fq 'serve-ul9 LISTEN MAC KEY_FILE MODEL SKU MIC EVENT CPLD' "$work/ul9-help" || fail "missing serve-ul9 usage"
fi
sat_bin=usr/bin/opendot-agent-satellite
sat_notice=usr/share/licenses/opendot-agent/satellite-crates.txt
sh "$(dirname "$0")/check-wake-word-image.sh" "$root" "$wake_word" "$local_stop"
if [ "$satellite" = 0 ]; then
	for f in "$sat_bin" "$sat_notice"; do
		[ ! -e "$root/$f" ] && [ ! -L "$root/$f" ] || fail "unexpected $f"
	done
else
	for f in "$sat_bin" "$sat_notice"; do
		mode=644
		if [ "$f" = "$sat_bin" ]; then mode=755; fi
		[ ! -L "$root/$f" ] && [ -f "$root/$f" ] && [ -s "$root/$f" ] &&
			[ "$(stat -c %a "$root/$f")" = "$mode" ] || fail "wrong type, size or mode for $f"
	done
	grep -Fxq 'OpenDot agent third-party notices, profile satellite' "$root/$sat_notice" || fail "wrong satellite notice profile"
	grep -Fxq 'wake-word 0.1.0' "$root/$sat_notice" || fail "missing wake-word attribution"
	for f in wake-word/NOTICE wake-word/LICENSES/Apache-2.0.txt wake-word/LICENSES/BSD-3-Clause.txt; do
		grep -Fxq "File: $f" "$root/$sat_notice" || fail "missing attribution for $f"
	done
	loader=/lib/ld-musl-aarch64.so.1
	readelf -h "$root/$sat_bin" > "$work/header"
	grep -Eq 'Machine: +AArch64' "$work/header" || fail "expected an ARM64 satellite agent"
	readelf -lW "$root/$sat_bin" > "$work/segments"
	grep -Fq "[Requesting program interpreter: $loader]" "$work/segments" || fail "expected the AArch64 musl interpreter"
	readelf -dW "$root/$sat_bin" > "$work/dynamic"
	for lib in libasound.so.2 libc.so; do
		awk -v lib="[$lib]" '$2 == "(NEEDED)" && $NF == lib { found = 1 } END { exit !found }' "$work/dynamic" || fail "missing satellite dependency $lib"
	done
	[ -f "$root$loader" ] || fail "missing packaged AArch64 musl loader"
	qemu-aarch64 -L "$root" "$root$loader" --list "$root/$sat_bin"
	grep -Fq opendot-agent-satellite "$root/usr/sbin/opendot-agent-supervise" || fail "the supervisor does not know the satellite agent"
fi
if [ "$observer" = 0 ]; then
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
