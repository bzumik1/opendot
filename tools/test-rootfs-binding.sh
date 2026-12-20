#!/bin/sh
set -u

ROOT=$(cd "$(dirname "$0")/.." && pwd)
STAGE1=$ROOT/buildroot/board/cannoli/stage1
FIXTURE=$ROOT/bootctl/tests/data/running-system
BOOT_ID=$(sed -n 's/^boot-id //p' "$FIXTURE")
INIT=${INIT:-$STAGE1/init}
BUSYBOX=${BUSYBOX:-$(command -v busybox)}
PARTS=${*:-init build}
FAILS=0
TESTS=0
WORK=$(mktemp -d "${TMPDIR:-/tmp}/rootfs-binding-test.XXXXXX")
trap 'rm -rf "${WORK:?}"' EXIT

result() {
	TESTS=$((TESTS + 1))
	if [ "$1" = 0 ]; then
		printf "ok   %s\n" "$2"
	else
		FAILS=$((FAILS + 1))
		printf "FAIL %s\n" "$2"
	fi
}

octal() {
	printf "\\$(printf %03o "$1")"
}

make_sqfs() {
	used=$3
	{
		printf 'hsqs'
		head -c 36 /dev/zero
		octal $((used & 255))
		octal $((used >> 8 & 255))
		octal $((used >> 16 & 255))
		head -c 5 /dev/zero
		yes "$2" | head -c $((used - 48))
		head -c $(((4096 - used % 4096) % 4096)) /dev/zero
	} > "$1"
}

libs() {
	for lib in $(ldd "$1" 2> /dev/null | grep -o '/[^ ]*'); do
		mkdir -p "$2$(dirname "$lib")"
		cp -L "$lib" "$2$lib"
	done
}

stub() {
	cat > "$BASE/usr/sbin/$1"
	chmod 0755 "$BASE/usr/sbin/$1"
}

base_tree() {
	BASE=$WORK/base
	mkdir -p "$BASE/bin" "$BASE/sbin" "$BASE/usr/sbin" "$BASE/etc/opendot" "$BASE/dev" "$BASE/sys/class/mtd/mtd7" \
		"$BASE/proc" "$BASE/realproc" "$BASE/mnt/data" "$BASE/mnt/lower" "$BASE/mnt/overlay" "$BASE/newroot" \
		"$BASE/sys/firmware/devicetree/base/chosen" "$BASE/nand" "$BASE/tmp"
	cp "$BUSYBOX" "$BASE/bin/busybox"
	libs "$BUSYBOX" "$BASE"
	for a in sh awk cat chmod dirname grep mkdir rm sort tr touch cp ln kill head; do
		ln -s busybox "$BASE/bin/$a"
	done
	printf 'dev:    size   erasesize  name\nmtd7: 1f000000 00020000 "ubi0"\n' > "$BASE/proc/mtd"
	mkdir -p "$BASE/proc/sys/kernel/random"
	echo "$BOOT_ID" > "$BASE/proc/sys/kernel/random/boot_id"
	echo 0x800 > "$BASE/sys/class/mtd/mtd7/flags"
	: > "$BASE/proc/sysrq-trigger"
	stub sleep <<'S'
#!/bin/sh
exit 0
S
	cp "$BASE/usr/sbin/sleep" "$BASE/usr/sbin/usleep"
	stub reboot <<'S'
#!/bin/sh
echo reboot >> /events
S
	stub ubiattach <<'S'
#!/bin/sh
echo ubiattach >> /events
[ -e /nand/attach_fails ] && exit 1
mkdir -p /sys/class/ubi
cp -r /nand/ubi0 /sys/class/ubi/ubi0
S
	stub ubiblock <<'S'
#!/bin/sh
echo "ubiblock $*" >> /events
v=${2##*/ubi}
[ -e /nand/ubiblock_fails ] && exit 1
[ -e /nand/no_device ] && exit 0
ln -s "/nand/data$v" "/dev/ubiblock$v"
S
	stub dd <<'S'
#!/bin/sh
case "$1" in
if=/dev/ubiblock*) ;;
*)
	case "$*" in
	*ha-ca.pem.new*)
		echo "copy $*" >> /events
		[ ! -e /nand/ca_copy_fails ] || {
			head -c 10 "${1#if=}" > "${2#of=}"
			exit 1
		}
		;;
	esac
	exec /bin/busybox dd "$@"
	;;
esac
echo "read $1" >> /events
[ ! -e /nand/at_open ] || . /nand/at_open
if [ -e /nand/late_error ]; then
	head -c 8192 "${1#if=}"
	echo "dd: error reading '${1#if=}': I/O error" >&2
	exit 1
fi
exec /bin/busybox dd "$@"
S
	stub find <<'S'
#!/bin/sh
[ ! -e /nand/find_fails ] || exit 1
[ ! -e /nand/find_missing ] || exit 127
exec /bin/busybox find "$@"
S
	stub mv <<'S'
#!/bin/sh
case "$*" in
*ha-ca.pem.new*)
	echo "rename $*" >> /events
	[ ! -e /nand/ca_rename_fails ] || exit 1
	;;
esac
exec /bin/busybox mv "$@"
S
	stub sha256sum <<'S'
#!/bin/sh
[ -e /nand/no_sha256sum ] && exit 127
/bin/busybox sha256sum "$@"
echo hashed >> /events
[ ! -e /nand/after_hash ] || . /nand/after_hash
S
	stub mount <<'S'
#!/bin/sh
echo "mount $*" >> /events
case "$*" in
*"-t overlay"*)
	mkdir -p /newroot/sbin /newroot/etc/wpa_supplicant /newroot/etc/dropbear
	[ ! -e /nand/at_overlay ] || . /nand/at_overlay
	echo init > /newroot/sbin/init
	chmod 0755 /newroot/sbin/init
	;;
*"-t ubifs"*)
	mkdir -p /mnt/data/techo5-linux
	echo network > /mnt/data/techo5-linux/wpa_supplicant.conf
	echo key > /mnt/data/techo5-linux/authorized_keys
	[ ! -e /nand/at_userdata ] || . /nand/at_userdata
	;;
"--move "*)
	[ ! -e "/nand/stuck${2}" ] || exit 1
	[ "$2" != /proc ] || [ ! -e /nand/stuck ] || {
		mkdir /proc.moved
		mv /proc/* /proc.moved
	}
	;;
"-t proc proc /proc")
	[ ! -e /proc.moved ] || [ -e /nand/no_proc ] || : > /proc/sysrq-trigger
	;;
esac
exit 0
S
	stub umount <<'S'
#!/bin/sh
exit 0
S
	stub switch_root <<'S'
#!/bin/sh
echo "switch_root $*" >> /events
S
	cat > "$BASE/sbin/opendot-watchdogd" <<'S'
#!/bin/sh
echo watchdog >> /events
[ ! -e /nand/no_watchdog ] || exit 1
[ -e /nand/feeder ] || exit 0
while :; do
	echo fed >> /feeds
	/bin/busybox sleep 0.1
done &
S
	chmod 0755 "$BASE/sbin/opendot-watchdogd"
	cat "$INIT" > "$BASE/init"
	chmod 0755 "$BASE/init"
	mkfifo "$BASE/dev/kmsg"
	if [ -n "${REAL_SQFS:-}" ]; then
		cat "$REAL_SQFS" > "$WORK/a.sqfs"
		cat "$REAL_MANIFEST" > "$WORK/a.manifest"
	else
		make_sqfs "$WORK/a.sqfs" system-one 70001
		sh "$STAGE1/system-manifest.sh" "$WORK/a.sqfs" uboot > "$WORK/a.manifest"
	fi
	make_sqfs "$WORK/other.sqfs" system-two 70001
}

volume() {
	d=$T/nand/ubi0/ubi0_$1
	mkdir -p "$d"
	echo "$2" > "$d/name"
	echo dynamic > "$d/type"
	echo 0 > "$d/corrupted"
	echo 0 > "$d/upd_marker"
	cat "$3" > "$T/nand/data0_$1"
	head -c 12288 /dev/zero | tr '\0' '\377' >> "$T/nand/data0_$1"
	echo $(($(wc -c < "$T/nand/data0_$1"))) > "$d/data_bytes"
}

chosen() {
	printf "$2" > "$CHOSEN/$1"
}

case_tree() {
	T=$WORK/t
	rm -rf "${WORK:?}/t"
	cp -a "$BASE" "$T"
	CHOSEN=$T/sys/firmware/devicetree/base/chosen
	MANIFEST=$T/etc/opendot/system.manifest
	VOL=$T/nand/ubi0/ubi0_5
	mkdir -p "$T/nand/ubi0"
	echo 1 > "$T/nand/ubi0/ro_mode"
	volume 4 system_a "$WORK/a.sqfs"
	volume 5 system_b "$WORK/a.sqfs"
	volume 6 userdata "$WORK/other.sqfs"
	cat "$WORK/a.manifest" > "$MANIFEST"
	chosen opendot,slot "$1\\000"
	chosen opendot,trial "\\000\\000\\000\\00$2"
	chosen bootargs "androidboot.slot_suffix=_$1\\000"
}

no_handoff() {
	rm -f "${CHOSEN:?}/opendot,slot" "${CHOSEN:?}/opendot,trial" "${CHOSEN:?}/bootargs"
}

stock_tree() {
	case_tree a 0
	no_handoff
	sed -i 's/^slot-policy .*/slot-policy stock-loader/' "$MANIFEST"
}

run() {
	: > "$T/events"
	exec 3<> "$T/dev/kmsg"
	timeout 60 bwrap --unshare-all --as-pid-1 --die-with-parent --bind "$T" / --proc /realproc --clearenv /init < /dev/null > "$T/out" 2>&1 3<&-
	code=$?
	echo END >&3
	timeout 10 sed '/^END$/q' <&3 > "$T/log"
	exec 3<&-
}

verdict() {
	result "$1" "$2"
	[ "$1" = 0 ] || cat "$T/log" "$T/events" "$T/out"
}

expect_test() {
	msg=$1
	shift
	if test "$@"; then
		verdict 0 "$msg"
	else
		verdict 1 "$msg"
	fi
}

boots() {
	run
	want="read if=/dev/ubiblock0_$2
hashed
mount -t squashfs -o ro /dev/ubiblock0_$2 /mnt/lower"
	got=$(grep -E '^(read|hashed|mount -t squashfs|reboot)' "$T/events")
	[ "$got" = "$want" ] && [ "$(tail -n 1 "$T/events")" = "switch_root /newroot /sbin/init" ] &&
		[ ! -s "$T/proc/sysrq-trigger" ] && [ "$(sed -n 4p "$T/events")" = watchdog ]
	verdict $? "$1"
}

refuses() {
	run
	[ "$(cat "$T/proc/sysrq-trigger")" = b ] && stopped "$2" && [ ! -e "$T/newroot/etc/opendot/running-system" ]
	verdict $? "refuses $1"
}

stopped() {
	[ "$code" = 1 ] && ! grep -qE 'squashfs|overlay|ubifs|switch_root|reboot' "$T/events" &&
		grep -q watchdog "$T/events" && grep -qF "$1" "$T/log" && grep -q "ending init to panic the kernel" "$T/log"
}

stuck() {
	case_tree b "$2"
	mkdir "$T/nand/stuck"
	: > "$T/nand/stuck/$1"
	: > "$T/nand/feeder"
}

refuses_move() {
	run
	[ "$code" = 1 ] && [ "$(cat "$T/proc/sysrq-trigger" 2> /dev/null)" = b ] &&
		! grep -qE 'switch_root|reboot' "$T/events" && [ "$(grep -c '^mount --move ' "$T/events")" = "$2" ] &&
		grep -qF "/$1 did not move to the new root; resetting" "$T/log" &&
		grep -q "ending init to panic the kernel" "$T/log"
	verdict $? "refuses to start the system when /$1 does not move, $3"
	fed=$(wc -l < "$T/feeds")
	sleep 1
	[ "$fed" = "$(wc -l < "$T/feeds")" ]
	verdict $? "nothing feeds the watchdog after the end of /init, $3"
}

real_move() {
	mkdir -p "$WORK/move"
	cat > "$WORK/move/init" <<'S'
#!/bin/sh
/bin/busybox mount --move /proc /missing 2> /dev/null && exit 2
[ -e /proc/self/stat ] || exit 3
/bin/busybox mount --move /proc /newroot || exit 4
[ -e /newroot/self/stat ] && [ ! -e /proc/self/stat ] || exit 5
/bin/busybox mount -t proc proc /proc && [ -e /proc/self/stat ] || exit 6
S
	timeout 20 bwrap --unshare-all --as-pid-1 --die-with-parent --uid 0 --gid 0 --cap-add ALL --bind "$BASE" / \
		--proc /proc --ro-bind "$WORK/move/init" /init --clearenv /bin/sh /init > "$WORK/move/out" 2>&1
	code=$?
	[ "$code" = 0 ]
	result $? "BusyBox reports a move that fails, and /proc mounts again after a move"
	[ "$code" = 0 ] || { echo "exit $code"; cat "$WORK/move/out"; }
}

refuses_late() {
	refuses "$1" "$2"
	grep -q '^hashed$' "$T/events" && grep -q "matches the system manifest" "$T/log" &&
		grep -q "before the first read" "$T/log" && grep -q "after the hash" "$T/log"
	verdict $? "$1: found only by the check after the hash"
}

published() {
	{
		sed -n 1,2p "$FIXTURE"
		echo "slot $1"
		sed -n 2,4p "$MANIFEST"
	} > "$WORK/identity"
	cmp -s "$WORK/identity" "$T/newroot/etc/opendot/running-system" &&
		[ "$(stat -c %a "$T/newroot/etc/opendot/running-system")" = 444 ]
	verdict $? "publishes the identity of slot $1, $2"
}

unpublished() {
	[ ! -e "$T/newroot/etc/opendot/running-system" ] && grep -q "cannot be confirmed" "$T/log"
	verdict $? "publishes no identity: $1"
}

poke() {
	printf X | dd of="$T/nand/data0_$1" bs=1 seek="$2" conv=notrunc 2> /dev/null
}

identity_tests() {
	[ -d "$WORK/base" ] || base_tree
	if [ ! -d "${IDENTITY_RUNS:-}" ]; then
		echo "IDENTITY_RUNS is not a directory" >&2
		exit 2
	fi
	for run in "$IDENTITY_RUNS"/*; do
		name=${run##*/}
		slot=$(tr -d '\000' < "$run/chosen/opendot,slot")
		case "$slot" in
		a) vol=4 ;;
		b) vol=5 ;;
		*)
			result 1 "run $name has a slot"
			continue
			;;
		esac
		run_tree
		boots "the /chosen of run $name" $vol
		cat "$T/newroot/etc/opendot/running-system" > "$run/running-system"
		run_tree
		cat "$WORK/other.sqfs" > "$T/nand/data0_$vol"
		refuses "another system under the /chosen of run $name" "does not match"
	done
}

run_tree() {
	case_tree "$slot" 0
	rm "${CHOSEN:?}"/*
	cp "$run/chosen/"* "$CHOSEN/"
	cat "$run/boot-id" > "$T/proc/sys/kernel/random/boot_id"
}

API_MARK=opendot-synthetic-fixture-not-a-secret

api_key_case() {
	case_tree "$1" 1
	printf '%s\n\000\377 tail, no newline' "$API_MARK" > "$T/nand/api.fixture"
	printf '%s\n' "$3" > "$T/nand/at_userdata"
	[ "$1" = a ] && vol=4 || vol=5
	boots "$2" "$vol"
}

api_key_imported() {
	got=$T/newroot/etc/opendot/api.key
	[ -f "$got" ] && [ ! -L "$got" ] && cmp -s "$got" "$T/nand/api.fixture" && [ "$(stat -c %a "$got")" = 600 ]
	verdict $? "stage 1 imports the API key byte for byte with mode 600, $1"
	orig=$T/mnt/data/opendot/api.key
	[ -f "$orig" ] && [ ! -L "$orig" ] && cmp -s "$orig" "$T/nand/api.fixture"
	verdict $? "the original API key in userdata is unchanged, $1"
	! grep -qF "$API_MARK" "$T/log" "$T/events" "$T/out"
	verdict $? "no API key contents reach the log, the events or the output, $1"
}

api_key_skipped() {
	[ ! -e "$T/newroot/etc/opendot/api.key" ] && [ ! -L "$T/newroot/etc/opendot/api.key" ]
	verdict $? "no API key is imported: $1"
	! grep -qF "$API_MARK" "$T/log" "$T/events" "$T/out"
	verdict $? "no API key contents reach the log, the events or the output: $1"
}

api_key_tests() {
	put='mkdir -p /mnt/data/opendot; cat /nand/api.fixture > /mnt/data/opendot/api.key'
	for slot in a b; do
		api_key_case "$slot" "slot $slot with an API key in userdata" "$put; chmod 644 /mnt/data/opendot/api.key"
		api_key_imported "slot $slot, source mode 644"
		api_key_case "$slot" "slot $slot with a private API key in userdata" "$put; chmod 600 /mnt/data/opendot/api.key"
		api_key_imported "slot $slot, source mode 600"
	done
	api_key_case b "no API key folder" ":"
	api_key_skipped "no folder"
	api_key_case b "no API key file" "mkdir -p /mnt/data/opendot"
	api_key_skipped "no file"
	api_key_case b "an empty API key" "mkdir -p /mnt/data/opendot; : > /mnt/data/opendot/api.key"
	api_key_skipped "empty file"
	api_key_case b "an API key that is a link" "mkdir -p /mnt/data/opendot; cat /nand/api.fixture > /mnt/data/opendot/real.key; ln -s real.key /mnt/data/opendot/api.key"
	api_key_skipped "file is a link"
	api_key_case b "an API key that is a dangling link" "mkdir -p /mnt/data/opendot; ln -s nowhere /mnt/data/opendot/api.key"
	api_key_skipped "file is a dangling link"
	api_key_case b "an API key folder that is a link" "mkdir -p /mnt/data/elsewhere; cat /nand/api.fixture > /mnt/data/elsewhere/api.key; ln -s elsewhere /mnt/data/opendot"
	api_key_skipped "folder is a link"
	api_key_case b "an API key folder that is a dangling link" "ln -s nowhere /mnt/data/opendot"
	api_key_skipped "folder is a dangling link"
}

CA_MARK=opendot-synthetic-ca-fixture-not-a-secret
CA_LIMIT=65536

ca_fixture() {
	{
		printf '%s\n\000\377' "$CA_MARK"
		head -c 140000 /dev/zero | tr '\0' z
	} | head -c "$1" > "$T/nand/ca.fixture"
}

ca_case() {
	case_tree "$1" 1
	printf '%s\n\000\377 tail, no newline' "$API_MARK" > "$T/nand/api.fixture"
	D=$T/mnt/data/opendot
	mkdir -p "$D"
	cat "$T/nand/api.fixture" > "$D/api.key"
	ca_fixture "$3"
	cat "$T/nand/ca.fixture" > "$D/ha-ca.pem"
	chmod 0755 "$D"
	chmod 0644 "$D/ha-ca.pem"
	eval "$4"
	[ "$1" = a ] && vol=4 || vol=5
	boots "$2" "$vol"
}

ca_quiet() {
	left=$(find "$T/newroot/etc/opendot" -maxdepth 1 -name 'ha-ca.pem.*' | grep -c .)
	[ "$left" = 0 ] && ! grep -qF "$CA_MARK" "$T/log" "$T/events" "$T/out"
	verdict $? "no CA temporary file is left and no CA contents reach the log, the events or the output, $1"
}

ca_api_intact() {
	got=$T/newroot/etc/opendot/api.key
	[ -f "$got" ] && [ ! -L "$got" ] && cmp -s "$got" "$T/nand/api.fixture" && [ "$(stat -c %a "$got")" = 600 ]
	verdict $? "the API key is still imported byte for byte with mode 600, $1"
}

ca_imported() {
	got=$T/newroot/etc/opendot/ha-ca.pem
	[ -f "$got" ] && [ ! -L "$got" ] && cmp -s "$got" "$T/nand/ca.fixture" && [ "$(stat -c %a "$got")" = 600 ]
	verdict $? "stage 1 imports the CA bundle byte for byte with mode 600, $1"
	[ -f "$D/ha-ca.pem" ] && [ ! -L "$D/ha-ca.pem" ] && cmp -s "$D/ha-ca.pem" "$T/nand/ca.fixture"
	verdict $? "the original CA bundle in userdata is unchanged, $1"
	grep -q '^copy ' "$T/events" && grep -q "copied /mnt/data/opendot/ha-ca.pem" "$T/log"
	verdict $? "the CA copy is logged by path only, $1"
	ca_quiet "$1"
}

ca_skipped() {
	[ ! -e "$T/newroot/etc/opendot/ha-ca.pem" ] && [ ! -L "$T/newroot/etc/opendot/ha-ca.pem" ]
	verdict $? "no CA bundle is imported: $1"
	ca_quiet "$1"
	! grep -q '^copy ' "$T/events"
	verdict $? "nothing of the CA input is copied: $1"
}

ca_ignored() {
	ca_skipped "$1"
	ca_api_intact "$1"
}

ca_rejected() {
	[ ! -e "$T/newroot/etc/opendot/ha-ca.pem" ] || [ -L "$T/newroot/etc/opendot/ha-ca.pem" ] || [ -d "$T/newroot/etc/opendot/ha-ca.pem" ] || [ "$(cat "$T/newroot/etc/opendot/ha-ca.pem")" = old ]
	verdict $? "no CA bundle is imported: $1"
	! grep -qF "$CA_MARK" "$T/newroot/etc/opendot/ha-ca.pem" 2> /dev/null
	verdict $? "no CA contents are written to the destination: $1"
	! grep -qF "$CA_MARK" "$T/log" "$T/events" "$T/out"
	verdict $? "no CA contents reach the log, the events or the output: $1"
	grep -q "not copying /mnt/data/opendot/ha-ca.pem" "$T/log"
	verdict $? "the refusal is logged by path only: $1"
	ca_api_intact "$1"
}

ca_unwritable_log() {
	! grep -q '^copy ' "$T/events"
	verdict $? "nothing of the CA input is copied: $1"
	[ ! -e "$T/newroot/etc/opendot/ha-ca.pem.new" ] && [ ! -L "$T/newroot/etc/opendot/ha-ca.pem.new" ] &&
		[ ! -e "$T/newroot/etc/opendot/ha-ca.pem.probe" ] && [ ! -L "$T/newroot/etc/opendot/ha-ca.pem.probe" ]
	verdict $? "no CA temporary file is created: $1"
}

ca_dir_kept() {
	[ -d "$1" ] && [ "$(cat "$1/inner")" = keep ] && [ "$(ls -A "$1")" = inner ]
	verdict $? "$2 and its contents are kept"
}

ca_tests() {
	for slot in a b; do
		ca_case "$slot" "slot $slot with a CA bundle, source mode 644" 1500 'chmod 644 $D/ha-ca.pem'
		ca_imported "slot $slot, source mode 644"
		ca_api_intact "slot $slot, source mode 644"
		ca_case "$slot" "slot $slot with a CA bundle, source mode 600" 1500 'chmod 600 $D/ha-ca.pem'
		ca_imported "slot $slot, source mode 600"
		ca_api_intact "slot $slot, source mode 600"
		ca_case "$slot" "slot $slot with a CA bundle of exactly $CA_LIMIT bytes" "$CA_LIMIT" ':'
		ca_imported "slot $slot, $CA_LIMIT bytes"
		ca_api_intact "slot $slot, $CA_LIMIT bytes"
		ca_case "$slot" "slot $slot with a CA bundle one byte over the limit" $((CA_LIMIT + 1)) ':'
		ca_ignored "slot $slot, $((CA_LIMIT + 1)) bytes"
		grep -q "not copying /mnt/data/opendot/ha-ca.pem" "$T/log"
		verdict $? "the oversized CA bundle is logged as not copied, slot $slot"
	done
	ca_case b "a CA bundle of one byte" 1 ':'
	ca_imported "one byte"
	ca_case b "a CA bundle of $((CA_LIMIT - 1)) bytes" $((CA_LIMIT - 1)) ':'
	ca_imported "$((CA_LIMIT - 1)) bytes"
	ca_case b "a CA bundle far over the limit" 131072 ':'
	ca_ignored "131072 bytes"
	ca_case b "a CA bundle without an API key" 1500 'rm $D/api.key'
	ca_imported "no API key"
	expect_test "no API key appears from a CA bundle alone" ! -e "$T/newroot/etc/opendot/api.key"
	ca_case b "no CA bundle" 1500 'rm $D/ha-ca.pem'
	ca_ignored "no file"
	ca_case b "an empty CA bundle" 1500 ': > $D/ha-ca.pem'
	ca_ignored "empty file"
	ca_case b "a CA bundle that is a link" 1500 'mv $D/ha-ca.pem $D/real.pem; ln -s real.pem $D/ha-ca.pem'
	ca_ignored "file is a link"
	ca_case b "a CA bundle that is a link to a device" 1500 'rm $D/ha-ca.pem; ln -s /dev/zero $D/ha-ca.pem'
	ca_ignored "file is a link to /dev/zero"
	ca_case b "a CA bundle that is a dangling link" 1500 'rm $D/ha-ca.pem; ln -s nowhere $D/ha-ca.pem'
	ca_ignored "file is a dangling link"
	ca_case b "a CA bundle that is a folder" 1500 'rm $D/ha-ca.pem; mkdir $D/ha-ca.pem; cp $T/nand/ca.fixture $D/ha-ca.pem/inner'
	ca_ignored "file is a folder"
	ca_case b "a CA bundle that is a named pipe" 1500 'rm $D/ha-ca.pem; mkfifo $D/ha-ca.pem'
	ca_ignored "file is a named pipe"
	ca_case b "a CA folder that is a link" 1500 'mv $D $T/mnt/data/elsewhere; ln -s elsewhere $D'
	ca_skipped "folder is a link"
	ca_case b "a CA folder that is a dangling link" 1500 'rm -r $D; ln -s nowhere $D'
	ca_skipped "folder is a dangling link"
	ca_case b "a CA folder that is a file" 1500 'rm -r $D; echo x > $D'
	ca_skipped "folder is a file"
	ca_case b "no CA folder" 1500 'rm -r $D'
	ca_skipped "no folder"

	ca_case b "a CA copy that fails after a few bytes" 1500 ': > $T/nand/ca_copy_fails'
	grep -q '^copy ' "$T/events" && grep -q "not copying /mnt/data/opendot/ha-ca.pem" "$T/log"
	verdict $? "the failed CA copy was attempted and is logged as not copied"
	expect_test "no CA bundle is left after the failed copy" ! -e "$T/newroot/etc/opendot/ha-ca.pem"
	ca_quiet "the copy fails halfway"
	ca_api_intact "the copy fails halfway"

	ca_case b "a CA bundle that replaces one the image ships" 1500 'echo "mkdir -p /newroot/etc/opendot; echo old > /newroot/etc/opendot/ha-ca.pem" > $T/nand/at_overlay'
	ca_imported "over a file in the image"
	ca_case b "an image CA bundle and no CA bundle in userdata" 1500 'rm $D/ha-ca.pem; echo "mkdir -p /newroot/etc/opendot; echo old > /newroot/etc/opendot/ha-ca.pem" > $T/nand/at_overlay'
	expect_test "the CA bundle of the image is kept when userdata has none" "$(cat "$T/newroot/etc/opendot/ha-ca.pem")" = old
	ca_case b "an image that ships a CA bundle as a link" 1500 'echo "mkdir -p /newroot/etc/opendot; ln -s /newroot/target /newroot/etc/opendot/ha-ca.pem" > $T/nand/at_overlay'
	ca_imported "over a link in the image"
	expect_test "the target of the link in the image is not written" ! -e "$T/newroot/target"
	ca_case b "an image that ships the CA temporary name as a link" 1500 'echo "mkdir -p /newroot/etc/opendot; ln -s /newroot/target /newroot/etc/opendot/ha-ca.pem.new" > $T/nand/at_overlay'
	ca_imported "over a temporary link in the image"
	expect_test "the target of the temporary link in the image is not written" ! -e "$T/newroot/target"
	ca_case b "an image that ships a folder where the CA bundle goes" 1500 'echo "mkdir -p /newroot/etc/opendot/ha-ca.pem; echo keep > /newroot/etc/opendot/ha-ca.pem/inner" > $T/nand/at_overlay'
	ca_rejected "over a folder in the image"
	ca_dir_kept "$T/newroot/etc/opendot/ha-ca.pem" "the folder where the CA bundle goes"
	ca_case b "an image that ships a link to a folder where the CA bundle goes" 1500 'echo "mkdir -p /newroot/etc/opendot /newroot/realdir; echo keep > /newroot/realdir/inner; ln -s /newroot/realdir /newroot/etc/opendot/ha-ca.pem" > $T/nand/at_overlay'
	ca_rejected "over a link to a folder in the image"
	ca_dir_kept "$T/newroot/realdir" "the folder the CA link points to"
	expect_test "the link to a folder is not replaced" -L "$T/newroot/etc/opendot/ha-ca.pem"
	ca_case b "an image that ships a link to a file where the CA bundle goes" 1500 'echo "mkdir -p /newroot/etc/opendot; echo keep > /newroot/target; ln -s /newroot/target /newroot/etc/opendot/ha-ca.pem" > $T/nand/at_overlay'
	ca_imported "over a link to a file in the image"
	expect_test "the file the CA link points to is not written" "$(cat "$T/newroot/target")" = keep
	ca_case b "an image that ships a dangling link where the CA bundle goes" 1500 'echo "mkdir -p /newroot/etc/opendot; ln -s /newroot/nowhere /newroot/etc/opendot/ha-ca.pem" > $T/nand/at_overlay'
	ca_imported "over a dangling link in the image"
	expect_test "the target of the dangling link is not created" -z "$(find "$T/newroot/nowhere" -maxdepth 0 2>/dev/null)"
	ca_case b "an image that ships the CA temporary name as a link to a file" 1500 'echo "mkdir -p /newroot/etc/opendot; echo keep > /newroot/target; ln -s /newroot/target /newroot/etc/opendot/ha-ca.pem.new" > $T/nand/at_overlay'
	ca_imported "over a temporary link to a file in the image"
	expect_test "the file the temporary link points to is not written" "$(cat "$T/newroot/target")" = keep
	ca_case b "an image that ships the CA temporary name as a dangling link" 1500 'echo "mkdir -p /newroot/etc/opendot; ln -s /newroot/nowhere /newroot/etc/opendot/ha-ca.pem.new" > $T/nand/at_overlay'
	ca_imported "over a temporary dangling link in the image"
	expect_test "the target of the temporary dangling link is not created" -z "$(find "$T/newroot/nowhere" -maxdepth 0 2>/dev/null)"
	ca_case b "an image that ships the CA probe name as a link" 1500 'echo "mkdir -p /newroot/etc/opendot; echo keep > /newroot/target; ln -s /newroot/target /newroot/etc/opendot/ha-ca.pem.probe" > $T/nand/at_overlay'
	ca_imported "over a probe link in the image"
	expect_test "the file the probe link points to is not written" "$(cat "$T/newroot/target")" = keep
	for name in new probe; do
		ca_case b "an image that ships a folder named like the CA $name file" 1500 'echo "mkdir -p /newroot/etc/opendot/ha-ca.pem.'$name'; echo keep > /newroot/etc/opendot/ha-ca.pem.'$name'/inner" > $T/nand/at_overlay'
		ca_rejected "a folder where the $name file goes"
		ca_dir_kept "$T/newroot/etc/opendot/ha-ca.pem.$name" "the folder named like the CA $name file"
	done

	for mode in 660 664 620 602 606 666 622 662 060 002 020; do
		ca_case b "a CA bundle with source mode $mode" 1500 'chmod '$mode' $D/ha-ca.pem'
		ca_rejected "source mode $mode"
		ca_unwritable_log "source mode $mode"
	done
	for mode in 640 604 400 440 404 444; do
		ca_case b "a CA bundle with source mode $mode" 1500 'chmod '$mode' $D/ha-ca.pem'
		ca_imported "source mode $mode"
	done
	for mode in 775 757 770 707 777 1777 2775 722 702 720; do
		ca_case b "a CA folder with mode $mode" 1500 'chmod '$mode' $D'
		ca_rejected "folder mode $mode"
		ca_unwritable_log "folder mode $mode"
	done
	for mode in 755 750 700 2755 1755; do
		ca_case b "a CA folder with mode $mode" 1500 'chmod '$mode' $D'
		ca_imported "folder mode $mode"
	done
	ca_case b "a writable CA bundle and one the image ships" 1500 'chmod 664 $D/ha-ca.pem; echo "mkdir -p /newroot/etc/opendot; echo old > /newroot/etc/opendot/ha-ca.pem" > $T/nand/at_overlay'
	expect_test "the CA bundle of the image is kept when the one in userdata is writable" "$(cat "$T/newroot/etc/opendot/ha-ca.pem")" = old
	ca_case b "a writable CA folder and a CA bundle the image ships" 1500 'chmod 777 $D; echo "mkdir -p /newroot/etc/opendot; echo old > /newroot/etc/opendot/ha-ca.pem" > $T/nand/at_overlay'
	expect_test "the CA bundle of the image is kept when the folder in userdata is writable" "$(cat "$T/newroot/etc/opendot/ha-ca.pem")" = old

	ca_case b "a permission check that fails" 1500 ': > $T/nand/find_fails'
	ca_rejected "find fails"
	ca_unwritable_log "find fails"
	ca_case b "a permission check that is missing" 1500 ': > $T/nand/find_missing'
	ca_rejected "find is missing"
	ca_unwritable_log "find is missing"

	ca_case b "a rename that fails" 1500 ': > $T/nand/ca_rename_fails'
	grep -q '^rename ' "$T/events" && grep -q "not copying /mnt/data/opendot/ha-ca.pem" "$T/log"
	verdict $? "the failed CA rename was attempted and is logged as not copied"
	expect_test "no CA bundle is left after the failed rename" ! -e "$T/newroot/etc/opendot/ha-ca.pem"
	ca_quiet "the rename fails"
	ca_api_intact "the rename fails"
	ca_case b "a failed rename over a bundle the image ships" 1500 ': > $T/nand/ca_rename_fails; echo "mkdir -p /newroot/etc/opendot; echo old > /newroot/etc/opendot/ha-ca.pem" > $T/nand/at_overlay'
	[ "$(cat "$T/newroot/etc/opendot/ha-ca.pem")" = old ]
	verdict $? "the CA bundle of the image survives a failed rename"
	ca_quiet "the rename fails over a bundle of the image"
}

hexof() {
	printf '%s' "$1" | od -An -v -tx1 | tr -d ' \n'
}

wifi_key() {
	printf 'opendot-synthetic-wifi-%s-not-a-secret' "$1" | sha256sum | cut -c1-64
}

wifi_conf() {
	printf 'ctrl_interface=DIR=/run/wpa_supplicant\nupdate_config=0\nnetwork={\nssid=%s\nkey_mgmt=WPA-PSK\nproto=RSN\npsk=%s\n}\n' \
		"$(hexof "$2")" "$3" > "$1"
	printf '# opendot-sha256=%s\n' "${4:-$(sha256sum < "$1" | cut -c1-64)}" >> "$1"
}

wifi_put() {
	cat "$W/$2" > "$D/$1"
	chmod 0600 "$D/$1"
}

wifi_snapshot() {
	find "$T/mnt/data" -path "$T/mnt/data/techo5-linux" -prune -o -print | sort | while read -r f; do
		stat -c '%n %a %u %h %F' "$f"
		[ ! -f "$f" ] || [ -L "$f" ] || sha256sum < "$f"
	done
}

wifi_case() {
	case_tree "$1" 1
	cp -a "$W/root/." "$T/"
	D=$T/mnt/data/opendot
	mkdir -p "$D" "$T/mnt/data/techo5-linux"
	eval "$3"
	chmod 0700 "$D"
	WIFI_BEFORE=$(wifi_snapshot)
	[ "$1" = a ] && vol=4 || vol=5
	boots "$2" "$vol"
}

wifi_took() {
	got=$T/newroot/etc/wpa_supplicant/wpa_supplicant.conf
	[ -f "$got" ] && [ ! -L "$got" ] && cmp -s "$got" "$W/$1" && [ "$(stat -c %a "$got")" = 600 ]
	verdict $? "stage 1 installs the $1 Wi-Fi profile with mode 600, $2"
	expect_test "no temporary Wi-Fi file is left in the new root, $2" "$(ls -A "$T/newroot/etc/wpa_supplicant")" = wpa_supplicant.conf
	expect_test "the stored Wi-Fi profiles keep their contents, owner and modes, $2" "$(wifi_snapshot)" = "$WIFI_BEFORE"
	! grep -qF -e "$WIFI_KEY_ACTIVE" -e "$WIFI_KEY_PREV" -e "$WIFI_KEY_CORRUPT" "$T/log" "$T/events" "$T/out"
	verdict $? "no Wi-Fi key reaches the log, the events or the output, $2"
}

wifi_tests() {
	if [ ! -f "$WIFI_AGENT" ] || [ ! -x "$WIFI_AGENT" ]; then
		echo "WIFI_AGENT is not an executable file" >&2
		exit 2
	fi
	W=$WORK/wifi
	mkdir -p "$W/root/newroot/usr/bin" "$W/root/newroot/etc/wpa_supplicant" "$W/root/proc"
	chmod 0755 "$W/root/newroot/etc/wpa_supplicant"
	cp "$WIFI_AGENT" "$W/root/newroot/usr/bin/opendot-agent"
	chmod 0755 "$W/root/newroot/usr/bin/opendot-agent"
	libs "$WIFI_AGENT" "$W/root"
	ln -s /realproc/self "$W/root/proc/self"
	WIFI_KEY_ACTIVE=$(wifi_key active)
	WIFI_KEY_PREV=$(wifi_key prev)
	WIFI_KEY_CORRUPT=$(wifi_key corrupt)
	wifi_conf "$W/active" "OpenDot Active" "$WIFI_KEY_ACTIVE"
	wifi_conf "$W/prev" "OpenDot Previous" "$WIFI_KEY_PREV"
	wifi_conf "$W/corrupt" "OpenDot Corrupt" "$WIFI_KEY_CORRUPT" "$(printf %064d 0)"
	printf 'network\n' > "$W/techo5"

	for slot in a b; do
		wifi_case "$slot" "slot $slot with stored Wi-Fi profiles" 'wifi_put wpa_supplicant.conf active; wifi_put wpa_supplicant.conf.prev prev'
		wifi_took active "slot $slot"
	done
	wifi_case b "a previous Wi-Fi profile without an active one" 'wifi_put wpa_supplicant.conf.prev prev'
	wifi_took prev "no active profile"
	wifi_case b "a corrupt active Wi-Fi profile and a valid previous one" 'wifi_put wpa_supplicant.conf corrupt; wifi_put wpa_supplicant.conf.prev prev'
	wifi_took prev "corrupt active profile"
	wifi_case b "corrupt active and previous Wi-Fi profiles" 'wifi_put wpa_supplicant.conf corrupt; wifi_put wpa_supplicant.conf.prev corrupt'
	wifi_took techo5 "both profiles corrupt"
	wifi_case b "an active Wi-Fi profile that is a link" 'wifi_put ../elsewhere.conf active; ln -s ../elsewhere.conf $D/wpa_supplicant.conf; wifi_put wpa_supplicant.conf.prev prev'
	wifi_took techo5 "active profile is a link"
	wifi_case b "stored Wi-Fi profiles without the helper" 'wifi_put wpa_supplicant.conf active; wifi_put wpa_supplicant.conf.prev prev; rm $T/newroot/usr/bin/opendot-agent'
	wifi_took techo5 "no helper"
	wifi_case b "a stored Wi-Fi profile and no TECHO5 profile" 'wifi_put wpa_supplicant.conf active; echo "rm /mnt/data/techo5-linux/wpa_supplicant.conf" > $T/nand/at_userdata'
	wifi_took active "no TECHO5 profile"
	printf 'country=CZ\n' > "$W/region"
	cat "$W/active" >> "$W/region"
	wifi_case a "a saved profile with an existing country" 'wifi_put wpa_supplicant.conf active; echo "echo country=CZ > /mnt/data/techo5-linux/wpa_supplicant.conf" > $T/nand/at_userdata'
	wifi_took region "country retained"
	printf 'country=invalid\n' > "$W/invalid"
	wifi_case a "an ambiguous regulatory setting" 'wifi_put wpa_supplicant.conf active; echo "echo country=invalid > /mnt/data/techo5-linux/wpa_supplicant.conf" > $T/nand/at_userdata'
	wifi_took invalid "unrecognized country leaves the initial file alone"
}

init_tests() {
	[ -d "$WORK/base" ] || base_tree
	case_tree a 0; boots "committed slot a" 4
	case_tree a 1; boots "trial slot a" 4
	case_tree b 0; boots "committed slot b" 5
	case_tree b 1; boots "trial slot b" 5
	case_tree a 1; boots "slot a, for its identity" 4; published a "trial"
	case_tree b 1; boots "slot b, for its identity" 5; published b "trial"
	case_tree b 0; boots "committed slot b, for its identity" 5; published b "committed"
	case_tree b 1; echo 'mkdir -p /newroot/etc/opendot; echo forged > /newroot/etc/opendot/running-system' > "$T/nand/at_overlay"
	boots "an image that ships an identity" 5; published b "over the one in the image"
	case_tree b 1; echo 'mkdir -p /newroot/etc/opendot; ln -s /newroot/target /newroot/etc/opendot/running-system' > "$T/nand/at_overlay"
	boots "an image that ships the identity as a link" 5; published b "over a link in the image"
	written=0
	[ ! -e "$T/newroot/target" ] || written=1
	verdict "$written" "the target of that link is not written"
	case_tree b 1; rm "$T/proc/sys/kernel/random/boot_id"; echo 'mkdir -p /newroot/etc/opendot; echo forged > /newroot/etc/opendot/running-system' > "$T/nand/at_overlay"
	boots "no boot_id" 5; unpublished "no boot_id"
	case_tree b 1; echo short > "$T/proc/sys/kernel/random/boot_id"; boots "a malformed boot_id" 5; unpublished "a malformed boot_id"
	case_tree b 1; rm "${CHOSEN:?}/bootargs"; boots "slot b without bootargs" 5
	case_tree b 1; cat "$WORK/other.sqfs" > "$T/nand/data0_4"; boots "slot b while system_a holds another system" 5

	api_key_tests
	ca_tests
	[ -z "${WIFI_AGENT:-}" ] || wifi_tests

	for trial in 0 1; do
		case_tree b $trial; rm "${CHOSEN:?}/opendot,slot"; refuses "missing slot, trial=$trial" "no /chosen/opendot,slot"
	done
	for bad in '' 'a' 'b' '\000' 'c\000' 'B\000' 'ab\000' 'a\000b\000' 'b\n\000' 'b\000\n' 'b\000\000' '_b\000' 'b!'; do
		case_tree b 1; chosen opendot,slot "$bad"; refuses "slot '$bad'" "neither a nor b"
	done
	case_tree b 1; rm "${CHOSEN:?}/opendot,slot"; mkdir "$CHOSEN/opendot,slot"; refuses "unreadable slot" "neither a nor b"
	case_tree b 1; rm "${CHOSEN:?}/opendot,trial"; refuses "RAM-diagnostic handoff without a trial flag" "no opendot,trial"
	for bad in '' '\000' '\001' '\000\000\000\002' '\001\000\000\000' '\000\000\000\001\000' '\000\000\000+' '!!!!'; do
		case_tree b 1; chosen opendot,trial "$bad"; refuses "trial '$bad'" "neither 0 nor 1"
	done
	case_tree b 1; chosen bootargs 'androidboot.slot_suffix=_a\000'; refuses "suffix of the other slot" "disagree"
	case_tree b 1; chosen bootargs 'androidboot.slot_suffix=\000'; refuses "empty suffix" "disagree"
	case_tree b 1; chosen bootargs 'androidboot.slot_suffix=_b androidboot.slot_suffix=_a\000'; refuses "two suffixes" "more than one slot"

	stock_tree; boots "stock loader, development build" 4; published a "stock-loader policy"
	stock_tree; chosen bootargs 'x=* androidboot.slot_suffix=_a\000'; boots "stock loader slot a, development build" 4
	stock_tree; chosen bootargs 'androidboot.slot_suffix=_b\000'; refuses "stock loader slot b" "other than a"
	stock_tree; cat "$WORK/other.sqfs" > "$T/nand/data0_4"; refuses "another system in a development build" "does not match"
	stock_tree; chosen opendot,uboot 'x\000'; refuses "OpenDot U-Boot without a slot in a development build" "no /chosen/opendot,slot"
	stock_tree; chosen opendot,slot 'b\000'; refuses "slot without trial in a development build" "no opendot,trial"
	case_tree a 0; no_handoff; refuses "stock loader in a production build" "no /chosen/opendot,slot"

	for s in a:4 b:5; do
		slot=${s%:*} n=${s#*:}
		case_tree "$slot" 1; cat "$WORK/other.sqfs" > "$T/nand/data0_$n"; refuses "another system in slot $slot" "does not match"
		case_tree "$slot" 1; poke "$n" 40000; refuses "a changed byte in slot $slot" "does not match"
	done
	size=$(($(wc -c < "$WORK/a.sqfs")))
	case_tree b 1; poke 5 $((size - 1)); refuses "a change in the final padding" "does not match"
	case_tree b 1; poke 5 "$size"; boots "bytes after the manifest length are ignored" 5
	case_tree b 1; head -c $((size - 4096)) "$WORK/a.sqfs" > "$T/nand/data0_5"; refuses "a device that ends early" "does not match"
	case_tree b 1; : > "$T/nand/data0_5"; refuses "an empty device" "does not match"
	case_tree b 1; head -c $((size + 4096)) /dev/zero | tr '\0' '\377' > "$T/nand/data0_5"; refuses "an erased volume" "does not match"

	case_tree b 1; ln -sf /realproc/self/mem "$T/nand/data0_5"; refuses "EIO on the first block" "does not match"
	grep -qi 'input/output\|I/O error' "$T/log"
	verdict $? "the EIO reaches the kernel log"
	case_tree b 1; : > "$T/nand/late_error"; refuses "a read error after two blocks" "does not match"
	case_tree b 1; : > "$T/nand/no_sha256sum"; refuses "no digest" "does not match"

	case_tree b 1; echo static > "$VOL/type"; echo "$size" > "$VOL/data_bytes"; boots "static volume with the exact length" 5
	case_tree b 1; echo static > "$VOL/type"; echo $((size + 4096)) > "$VOL/data_bytes"; refuses "longer static volume" "expected $size"
	case_tree b 1; echo static > "$VOL/type"; echo $((size - 1)) > "$VOL/data_bytes"; refuses "shorter static volume" "expected $size"
	case_tree b 1; echo $((size - 1)) > "$VOL/data_bytes"; refuses "dynamic volume that is too small" "has room for"
	case_tree b 1; echo 1 > "$VOL/corrupted"; refuses "corrupted volume" "marked corrupted"
	case_tree b 1; echo 1 > "$VOL/upd_marker"; refuses "unfinished update" "unfinished update"
	case_tree b 1; : > "$VOL/upd_marker"; refuses "unknown update state" "unfinished update"
	case_tree b 1; echo odd > "$VOL/type"; refuses "unknown volume type" "neither static nor dynamic"
	case_tree b 1; : > "$VOL/data_bytes"; refuses "unknown volume size" "no valid size"
	case_tree b 1; echo other > "$VOL/name"; refuses "missing system_b" "not found"
	case_tree b 1; volume 9 system_b "$WORK/a.sqfs"; refuses "two volumes named system_b" "more than one UBI volume"

	late=/sys/class/ubi/ubi0/ubi0_5
	case_tree b 1; echo static > "$VOL/type"; echo "$size" > "$VOL/data_bytes"; echo "echo 1 > $late/corrupted" > "$T/nand/at_open"
	refuses_late "a static volume that its first open marks corrupted" "marked corrupted"
	case_tree b 1; echo "echo 1 > $late/corrupted" > "$T/nand/after_hash"
	refuses_late "a volume marked corrupted at the end of the hash" "marked corrupted"
	case_tree b 1; echo "echo 1 > $late/upd_marker" > "$T/nand/at_open"
	refuses_late "an update marker that appears during the hash" "unfinished update"
	case_tree b 1; echo ": > $late/corrupted" > "$T/nand/after_hash"
	refuses_late "a corrupted flag that cannot be read after the hash" "marked corrupted"
	case_tree b 1; echo "rm -r $late" > "$T/nand/after_hash"
	refuses_late "a volume that is gone after the hash" "unfinished update"

	for trial in 0 1; do
		stuck proc $trial; refuses_move proc 1 "trial=$trial"
		stuck sys $trial; refuses_move sys 2 "trial=$trial"
		stuck dev $trial; refuses_move dev 3 "trial=$trial"
	done
	stuck sys 1; : > "$T/nand/no_proc"; refuses_move sys 2 "and /proc does not mount again"
	case_tree b 1; boots "slot b, moving /proc, /sys and /dev" 5
	expect_test "moves /proc, /sys and /dev in this order" "$(grep '^mount --move ' "$T/events")" = "mount --move /proc /newroot/proc
mount --move /sys /newroot/sys
mount --move /dev /newroot/dev"
	real_move
	case_tree b 1; : > "$T/nand/no_watchdog"; refuses "a supervisor that does not start" "supervisor did not start"
	case_tree b 1; rm "$T/proc/sysrq-trigger"; mkdir "$T/proc/sysrq-trigger"; echo 1 > "$VOL/corrupted"; : > "$T/nand/feeder"; run
	stopped "marked corrupted"
	verdict $? "a sysrq b that cannot be written ends init, with no orderly reboot and no system"
	cp "$T/feeds" "$T/feeds.end"
	sleep 1
	test -s "$T/feeds.end" && cmp -s "$T/feeds" "$T/feeds.end"
	verdict $? "nothing feeds the watchdog after init has ended"

	case_tree b 1; : > "$T/nand/attach_fails"; refuses "failed attach" "ubiattach"
	case_tree b 1; echo 0 > "$T/nand/ubi0/ro_mode"; refuses "read-write UBI" "read-write"
	case_tree b 1; echo 0xc00 > "$T/sys/class/mtd/mtd7/flags"; refuses "writable MTD" "is writable"
	case_tree b 1; : > "$T/nand/ubiblock_fails"; refuses "failed ubiblock" "ubiblock --create"
	case_tree b 1; : > "$T/nand/no_device"; refuses "missing block device" "did not appear"

	digest=$(sed -n 's/^sha256 //p' "$WORK/a.manifest")
	case_tree b 1; rm "${MANIFEST:?}"; refuses "missing manifest" "no system manifest"
	case_tree b 1; : > "$MANIFEST"; refuses "empty manifest" "not format 1"
	case_tree b 1; echo unbound > "$MANIFEST"; refuses "unbound kernel" "not format 1"
	case_tree b 1; echo extra >> "$MANIFEST"; refuses "manifest with extra data" "not format 1"
	case_tree b 1; sed -i 's/^format 1/format 2/' "$MANIFEST"; refuses "manifest format 2" "not format 1"
	case_tree b 1; sed -i 's/^slot-policy.*/slot-policy any/' "$MANIFEST"; refuses "unknown policy" "no valid slot policy"
	for bad in '' 0 -4096 0x1000 4096x 1000000000 '4096 4096'; do
		case_tree b 1; sed -i "s/^bytes.*/bytes $bad/" "$MANIFEST"; refuses "length '$bad'" "no valid length"
	done
	case_tree b 1; sed -i 's/^bytes.*/bytes 4097/' "$MANIFEST"; refuses "length 4097" "not a multiple"
	for bad in '' "${digest}0" "${digest%?}" "${digest%?}G"; do
		case_tree b 1; sed -i "s/^sha256.*/sha256 $bad/" "$MANIFEST"; refuses "digest '$bad'" "no valid SHA-256"
	done
	case_tree b 1; sed -i '/^sha256/d' "$MANIFEST"; refuses "manifest without a digest" "no valid SHA-256"
}

accepts_cmd() {
	name=$1
	shift
	"$@" > "$WORK/cmd.log" 2>&1
	status=$?
	result "$status" "$name"
	[ "$status" = 0 ] || cat "$WORK/cmd.log"
}

rejects_cmd() {
	name=$1
	text=$2
	shift 2
	! "$@" > "$WORK/cmd.log" 2>&1 && grep -qF "$text" "$WORK/cmd.log"
	status=$?
	result "$status" "$name"
	[ "$status" = 0 ] || cat "$WORK/cmd.log"
}

manifest() {
	sh "$STAGE1/system-manifest.sh" "$@"
}

bind() {
	sh "$STAGE1/bind-system.sh" "$B/$1" uboot "$B/root" "$B/list" "$B/out.manifest"
}

check() {
	sh "$STAGE1/check-binding.sh" "$B/$1" "$B/$2" "$B/initramfs" "$B/$3" "$4"
}

make_image() {
	(cd "$B/root" && find . -mindepth 1 | sed 's#^\./##' | sort | cpio -o -H newc --quiet) | zstd -q -c > "$B/initramfs"
	{
		head -c 65536 /dev/zero
		cat "$B/initramfs"
		head -c 4096 /dev/zero
	} > "$B/Image"
}

build_tests() {
	B=$WORK/build
	staged=$B/root/etc/opendot/system.manifest
	mkdir -p "$B/root/etc/opendot"
	SOURCE_DATE_EPOCH=1700000000
	export SOURCE_DATE_EPOCH
	make_sqfs "$B/s.sqfs" system-one 70001
	make_sqfs "$B/other.sqfs" system-two 70001
	make_sqfs "$B/exact.sqfs" system-one 69632
	accepts_cmd "manifest of a padded image" manifest "$B/s.sqfs" uboot
	accepts_cmd "manifest content" test "$(cat "$WORK/cmd.log")" = "format 1
slot-policy uboot
bytes 73728
sha256 $(sha256sum < "$B/s.sqfs" | cut -c1-64)"
	accepts_cmd "manifest of an image without padding" manifest "$B/exact.sqfs" uboot
	rejects_cmd "manifest refuses an unknown policy" "unknown slot policy" manifest "$B/s.sqfs" any
	rejects_cmd "manifest refuses a missing image" "does not exist" manifest "$B/none" uboot
	head -c 8192 /dev/zero > "$B/zero"
	rejects_cmd "manifest refuses something else" "is not SquashFS" manifest "$B/zero" uboot
	head -c 70001 "$B/s.sqfs" > "$B/short"
	rejects_cmd "manifest refuses an unpadded image" "not a multiple" manifest "$B/short" uboot
	head -c 65536 "$B/s.sqfs" > "$B/short"
	rejects_cmd "manifest refuses a truncated image" "superblock says 70001" manifest "$B/short" uboot
	{ cat "$B/s.sqfs"; head -c 4096 /dev/zero; } > "$B/long"
	rejects_cmd "manifest refuses an overlong image" "superblock says 70001" manifest "$B/long" uboot

	: > "$B/list"
	rejects_cmd "bind needs a staged manifest" "no system manifest" bind s.sqfs
	echo unbound > "$staged"
	rejects_cmd "bind needs the manifest in the list" "does not carry" bind s.sqfs
	echo "file /etc/opendot/system.manifest $staged 0644 0 0" > "$B/list"
	touch -d @1 "$B/list"
	rejects_cmd "bind refuses something else" "is not SquashFS" bind zero
	accepts_cmd "a failed bind leaves the kernel unbound" test "$(cat "$staged" "$B/out.manifest" 2> /dev/null)" = unbound
	accepts_cmd "bind" bind s.sqfs
	cmp -s "$staged" "$B/out.manifest" && [ "$(stat -c %Y "$staged")" = 1700000000 ] && [ "$(stat -c %Y "$B/list")" != 1 ]
	result $? "bind updates the staged manifest and the list"
	touch -d @1 "$B/list"
	accepts_cmd "bind again" bind s.sqfs
	[ "$(stat -c %Y "$B/list")" = 1 ]
	result $? "an unchanged bind does not rebuild the kernel"

	printf '%s\n' 'ffffffc080000000 T _text' 'ffffffc080010000 D __initramfs_start' > "$B/System.map"
	make_image
	accepts_cmd "check accepts the bound pair" check Image System.map s.sqfs uboot
	rejects_cmd "check refuses another system" "does not describe" check Image System.map other.sqfs uboot
	rejects_cmd "check refuses another policy" "does not describe" check Image System.map s.sqfs stock-loader
	cp "$B/Image" "$B/Image.s"
	bind other.sqfs
	make_image
	rejects_cmd "check refuses an Image from before the bind" "does not contain" check Image.s System.map other.sqfs uboot
	echo unbound > "$staged"
	make_image
	rejects_cmd "check refuses an unbound kernel" "does not describe" check Image System.map s.sqfs uboot
	mv "$staged" "$B/root/init"
	make_image
	rejects_cmd "check refuses a kernel without a manifest" "exactly one" check Image System.map s.sqfs uboot
	: > "$B/empty.map"
	rejects_cmd "check needs the symbols" "has no _text" check Image empty.map s.sqfs uboot
}

for part in $PARTS; do
	case "$part" in
	init) init_tests ;;
	build) build_tests ;;
	identity) identity_tests ;;
	*)
		echo "usage: $0 [init] [build] [identity]" >&2
		exit 2
		;;
	esac
done
echo "$((TESTS - FAILS)) of $TESTS passed"
[ "$FAILS" = 0 ] && [ "$TESTS" -gt 0 ]
