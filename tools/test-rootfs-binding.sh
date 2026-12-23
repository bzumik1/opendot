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
	for a in sh awk cat chmod dirname grep mkdir rm sort tr touch cp ln kill head od readlink; do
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
	case "$1" in
	if=*/opendot/api.key)
		echo "key-read $*" >> /events
		case "$*" in
		*skip=*)
			[ ! -e /nand/key_probe_fails ] || {
				echo "key-fault probe" >> /events
				exit 1
			}
			;;
		*)
			for fault in read write; do
				[ ! -e /nand/key_${fault}_fails ] || {
					echo "key-fault $fault" >> /events
					head -c 10 "${1#if=}" > "${2#of=}"
					exit 1
				}
			done
			;;
		esac
		;;
	esac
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
	stub cat <<'S'
#!/bin/sh
case "$*" in
*/opendot/api.key*)
	echo "key-read cat $*" >> /events
	for fault in read write; do
		[ ! -e /nand/key_${fault}_fails ] || {
			echo "key-fault $fault" >> /events
			head -c 10 "$1"
			exit 1
		}
	done
	;;
esac
exec /bin/busybox cat "$@"
S
	stub chmod <<'S'
#!/bin/sh
case "$*" in
*/api.key.new)
	[ ! -e /nand/key_chmod_fails ] || {
		echo "key-fault chmod $*" >> /events
		exit 1
	}
	;;
esac
exec /bin/busybox chmod "$@"
S
	stub rm <<'S'
#!/bin/sh
[ -e /nand/key_cleanup_fails ] || exec /bin/busybox rm "$@"
status=0
for arg; do
	shift
	case "$arg" in
	*/api.key.new)
		[ ! -s "$arg" ] || {
			echo "key-fault rm $arg" >> /events
			status=1
			continue
		}
		;;
	esac
	set -- "$@" "$arg"
done
/bin/busybox rm "$@" || status=1
exit $status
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
*api.key.new*)
	echo "key-rename $*" >> /events
	[ ! -e /nand/key_rename_fails ] || {
		echo "key-fault rename" >> /events
		exit 1
	}
	;;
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
	[ ! -e /nand/no_userdata ] || exit 32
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
echo "umount $*" >> /events
[ "$*" != /mnt/data ] || [ ! -e /nand/busy_userdata ]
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
	if [ "$2" = 0 ]; then
		chosen opendot,boot-reason 'normal\000'
	else
		chosen opendot,boot-reason 'trial\000'
	fi
	chosen bootargs "androidboot.slot_suffix=_$1\\000"
}

no_handoff() {
	rm -f "${CHOSEN:?}/opendot,slot" "${CHOSEN:?}/opendot,trial" "${CHOSEN:?}/opendot,boot-reason" "${CHOSEN:?}/bootargs"
}

stock_tree() {
	case_tree a 0
	no_handoff
	sed -i 's/^slot-policy .*/slot-policy stock-loader/' "$MANIFEST"
}

writable_tree() {
	echo 0xc00 > "$T/sys/class/mtd/mtd7/flags"
	echo 0 > "$T/nand/ubi0/ro_mode"
	mkdir -p "$T/sys/class/ubi"
	printf '%s\n' "$1" > "$T/sys/class/ubi/opendot_guard"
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

unattached() {
	! grep -q '^ubiattach' "$T/events"
}

refuses_unattached() {
	run
	[ "$(cat "$T/proc/sysrq-trigger")" = b ] && stopped "$2" && unattached && [ ! -e "$T/newroot/etc/opendot/running-system" ]
	verdict $? "refuses $1 without attaching"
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

API_MARK=zq7k9x-vf3-synthetic-api-key-not-a-secret
API_PREFIX=$(printf %s "$API_MARK" | head -c 10)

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
	key_leak_free "$1"
}

api_key_skipped() {
	[ ! -e "$T/newroot/etc/opendot/api.key" ] && [ ! -L "$T/newroot/etc/opendot/api.key" ]
	verdict $? "no API key is imported: $1"
	key_quiet "$1"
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
	api_key_limit_tests
}

MAX_KEY_FILE=256
image_key='echo "mkdir -p /newroot/etc/opendot; echo old > /newroot/etc/opendot/api.key" > $T/nand/at_overlay'

key_fixture() {
	{
		printf '%s\n\000\377' "$API_MARK"
		head -c 1100000 /dev/zero | tr '\0' k
	} | head -c "$1" > "$T/nand/api.fixture"
}

key_case() {
	case_tree "$1" 1
	key_fixture "$3"
	D=$T/mnt/data/opendot
	mkdir -p "$D"
	cat "$T/nand/api.fixture" > "$D/api.key"
	chmod "${5:-600}" "$D/api.key"
	eval "$4"
	[ "$1" = a ] && vol=4 || vol=5
	boots "$2" "$vol"
}

key_with_ca() {
	ca_fixture "$1"
	cat "$T/nand/ca.fixture" > "$D/ha-ca.pem"
	chmod 0755 "$D"
	chmod 0644 "$D/ha-ca.pem"
}

key_no_temp() {
	left=$(find "$T/newroot/etc/opendot" -maxdepth 1 -name 'api.key.*' 2> /dev/null | grep -c .)
	[ "$left" = 0 ]
	verdict $? "no API key temporary file is left, $1"
}

key_leak_free() {
	[ "$(wc -c < "$T/nand/api.fixture")" -ge "${#API_PREFIX}" ] || return 0
	! grep -qF "$API_PREFIX" "$T/log" "$T/events" "$T/out"
	verdict $? "no API key contents reach the log, the events or the output, $1"
}

key_quiet() {
	key_no_temp "$1"
	key_leak_free "$1"
}

key_original() {
	[ -f "$D/api.key" ] && [ ! -L "$D/api.key" ] && cmp -s "$D/api.key" "$T/nand/api.fixture"
	verdict $? "the original API key in userdata is unchanged, $1"
}

key_bounded() {
	awk -v limit=$((MAX_KEY_FILE + 1)) '
		/^key-read / {
			reads++
			bs = 512
			count = -1
			for (i = 2; i <= NF; i++) {
				if ($i ~ /^bs=[0-9]+$/) bs = substr($i, 4)
				if ($i ~ /^count=[0-9]+$/) count = substr($i, 7)
			}
			if (count < 0) bad = 1
			total += bs * count
		}
		END { exit !(reads > 0 && !bad && total <= limit) }
	' "$T/events"
	verdict $? "at most $((MAX_KEY_FILE + 1)) bytes of the API key file are read, $1"
}

key_unread() {
	! grep -q '^key-read ' "$T/events"
	verdict $? "nothing of the API key input is read: $1"
}

key_absent() {
	[ ! -e "$T/newroot/etc/opendot/api.key" ] && [ ! -L "$T/newroot/etc/opendot/api.key" ]
	verdict $? "no API key is imported: $1"
}

key_logged_refusal() {
	grep -q "not copying /mnt/data/opendot/api.key" "$T/log"
	verdict $? "the API key refusal is logged by path only: $1"
}

key_imported() {
	got=$T/newroot/etc/opendot/api.key
	[ -f "$got" ] && [ ! -L "$got" ] && cmp -s "$got" "$T/nand/api.fixture" && [ "$(stat -c %a "$got")" = 600 ]
	verdict $? "the API key is imported byte for byte with mode 600, $1"
	grep -q "copied /mnt/data/opendot/api.key" "$T/log"
	verdict $? "the API key copy is logged by path only, $1"
	key_original "$1"
	key_bounded "$1"
	key_quiet "$1"
}

key_refused() {
	key_absent "$1"
	key_logged_refusal "$1"
	key_quiet "$1"
}

key_image_kept() {
	[ -f "$T/newroot/etc/opendot/api.key" ] && [ ! -L "$T/newroot/etc/opendot/api.key" ] &&
		[ "$(cat "$T/newroot/etc/opendot/api.key")" = old ]
	verdict $? "the API key of the image is kept: $1"
}

key_kept() {
	key_image_kept "$1"
	key_logged_refusal "$1"
	key_quiet "$1"
}

key_unchanged() {
	if [ "$1" = old ]; then
		key_image_kept "$2"
	else
		key_absent "$2"
	fi
}

key_prefix_unique() {
	[ "${#API_PREFIX}" = 10 ] && ! printf '%s\n' "$CA_MARK" | grep -qF "$API_PREFIX" && ! grep -qF "$API_PREFIX" "$INIT"
	result $? "the first 10 bytes of the API key fixture are found in no other fixture and not in stage 1"
}

key_fault_hit() {
	hit=0
	for name in $1; do
		grep -q "^key-fault $name" "$T/events" || hit=1
	done
	[ "$hit" = 0 ] && [ "$(tail -n 1 "$T/events")" = "switch_root /newroot /sbin/init" ]
	verdict $? "the injected fault was hit and stage 1 went on to switch_root, $2"
}

key_prefix_left() {
	left=$T/newroot/etc/opendot/api.key.new
	[ "$(find "$T/newroot/etc/opendot" -maxdepth 1 -name 'api.key.*' | sed 's|.*/||')" = api.key.new ] &&
		[ -f "$left" ] && [ ! -L "$left" ] && [ "$(stat -c %a "$left")" = 600 ] &&
		head -c "${#API_PREFIX}" "$T/nand/api.fixture" | cmp -s - "$left"
	verdict $? "only the private regular file api.key.new holding exactly the failed prefix is left, no probe, $1"
}

key_fault() {
	label=$1
	hits=$2
	leftover=$3
	shift 3
	for slot in a b; do
		[ "$slot" = a ] && mode=644 || mode=600
		for dest in none old; do
			setup=:
			[ "$dest" != old ] || setup=$image_key
			for flag; do
				setup="$setup; : > \$T/nand/$flag"
			done
			where="slot $slot, source mode $mode, $dest destination"
			key_case "$slot" "an API key and $label, $where" 200 "$setup" "$mode"
			key_fault_hit "$hits" "$label, $where"
			key_unchanged "$dest" "$label, $where"
			key_logged_refusal "$label, $where"
			key_original "$label, $where"
			key_bounded "$label, $where"
			key_leak_free "$label, $where"
			$leftover "$label, $where"
		done
	done
}

key_fault_tests() {
	key_fault "a read that fails after a few bytes" read key_no_temp key_read_fails
	key_fault "a probe read that fails" probe key_no_temp key_probe_fails
	key_fault "a rename that fails" rename key_no_temp key_rename_fails
	key_fault "a write that fails after a few bytes with no space left" write key_no_temp key_write_fails
	key_fault "a permission change that fails" chmod key_no_temp key_chmod_fails
	key_fault "a read that fails after a few bytes and a cleanup that fails" "read rm" key_prefix_left key_read_fails key_cleanup_fails
}

api_key_limit_tests() {
	key_prefix_unique
	for slot in a b; do
		for mode in 644 600; do
			where="slot $slot, source mode $mode"
			for size in 1 255 256; do
				key_case "$slot" "an API key of $size bytes, $where" "$size" ':' "$mode"
				key_imported "$size bytes, $where"
			done
			for size in 257 1048576; do
				key_case "$slot" "an API key of $size bytes, $where" "$size" ':' "$mode"
				key_refused "$size bytes, $where"
				key_original "$size bytes, $where"
				key_bounded "$size bytes, $where"
			done
			key_case "$slot" "an empty API key, $where" 0 ':' "$mode"
			key_refused "empty file, $where"
			key_original "empty file, $where"
		done
	done

	key_case b "no API key file" 100 'rm "$D/api.key"'
	key_absent "no file"
	key_no_temp "no file"
	key_unread "no file"
	key_case b "no API key folder" 100 'rm -r "$D"'
	key_absent "no folder"
	key_no_temp "no folder"
	key_unread "no folder"
	key_case b "an API key that is a link" 100 'mv "$D/api.key" "$D/real.key"; ln -s real.key "$D/api.key"'
	key_refused "file is a link"
	key_unread "file is a link"
	key_case b "an API key that is a dangling link" 100 'rm "$D/api.key"; ln -s nowhere "$D/api.key"'
	key_refused "file is a dangling link"
	key_unread "file is a dangling link"
	key_case b "an API key that is a link to a device" 100 'rm "$D/api.key"; ln -s /dev/zero "$D/api.key"'
	key_refused "file is a link to /dev/zero"
	key_unread "file is a link to /dev/zero"
	key_case b "an API key that is a folder" 100 'rm "$D/api.key"; mkdir "$D/api.key"; echo keep > "$D/api.key/inner"'
	key_refused "file is a folder"
	key_unread "file is a folder"
	ca_dir_kept "$D/api.key" "the folder in userdata"
	key_case b "an API key that is a named pipe" 100 'rm "$D/api.key"; mkfifo "$D/api.key"'
	key_refused "file is a named pipe"
	key_unread "file is a named pipe"
	key_case b "an API key folder that is a link" 100 'mv "$D" "$T/mnt/data/elsewhere"; ln -s elsewhere "$D"'
	key_absent "folder is a link"
	key_no_temp "folder is a link"
	key_unread "folder is a link"
	key_case b "an API key folder that is a dangling link" 100 'rm -r "$D"; ln -s nowhere "$D"'
	key_absent "folder is a dangling link"
	key_no_temp "folder is a dangling link"
	key_unread "folder is a dangling link"

	key_fault_tests

	key_case b "an API key that replaces one the image ships" 200 "$image_key"
	key_imported "over a file in the image"
	key_case b "an oversized API key and one the image ships" 257 "$image_key"
	key_kept "oversized"
	key_case b "an empty API key and one the image ships" 0 "$image_key"
	key_kept "empty"
	key_case b "an API key link and one the image ships" 100 "$image_key"'; rm "$D/api.key"; ln -s nowhere "$D/api.key"'
	key_kept "link"
	key_case b "no API key and one the image ships" 100 "$image_key"'; rm "$D/api.key"'
	expect_test "the API key of the image is kept when userdata has none" "$(cat "$T/newroot/etc/opendot/api.key")" = old

	key_case b "an image that ships the API key as a link to a file" 200 'echo "mkdir -p /newroot/etc/opendot; echo keep > /newroot/target; ln -s /newroot/target /newroot/etc/opendot/api.key" > $T/nand/at_overlay'
	key_imported "over a link to a file in the image"
	expect_test "the file the API key link points to is not written" "$(cat "$T/newroot/target")" = keep
	key_case b "an image that ships the API key as a dangling link" 200 'echo "mkdir -p /newroot/etc/opendot; ln -s /newroot/nowhere /newroot/etc/opendot/api.key" > $T/nand/at_overlay'
	key_imported "over a dangling link in the image"
	expect_test "the target of the dangling link is not created" -z "$(find "$T/newroot/nowhere" -maxdepth 0 2> /dev/null)"
	for name in new probe; do
		key_case b "an image that ships the API key $name name as a link to a file" 200 'echo "mkdir -p /newroot/etc/opendot; echo keep > /newroot/target; ln -s /newroot/target /newroot/etc/opendot/api.key.'$name'" > $T/nand/at_overlay'
		key_imported "over a $name link to a file in the image"
		expect_test "the file the $name link points to is not written" "$(cat "$T/newroot/target")" = keep
		key_case b "an image that ships the API key $name name as a dangling link" 200 'echo "mkdir -p /newroot/etc/opendot; ln -s /newroot/nowhere /newroot/etc/opendot/api.key.'$name'" > $T/nand/at_overlay'
		key_imported "over a $name dangling link in the image"
		expect_test "the target of the $name dangling link is not created" -z "$(find "$T/newroot/nowhere" -maxdepth 0 2> /dev/null)"
		key_case b "an image that ships a folder named like the API key $name file" 200 'echo "mkdir -p /newroot/etc/opendot/api.key.'$name'; echo keep > /newroot/etc/opendot/api.key.'$name'/inner" > $T/nand/at_overlay'
		key_absent "a folder where the $name file goes"
		key_logged_refusal "a folder where the $name file goes"
		ca_dir_kept "$T/newroot/etc/opendot/api.key.$name" "the folder named like the API key $name file"
	done
	key_case b "an image that ships a folder where the API key goes" 200 'echo "mkdir -p /newroot/etc/opendot/api.key; echo keep > /newroot/etc/opendot/api.key/inner" > $T/nand/at_overlay'
	key_logged_refusal "over a folder in the image"
	key_no_temp "over a folder in the image"
	ca_dir_kept "$T/newroot/etc/opendot/api.key" "the folder where the API key goes"
	key_case b "an image that ships a link to a folder where the API key goes" 200 'echo "mkdir -p /newroot/etc/opendot /newroot/realdir; echo keep > /newroot/realdir/inner; ln -s /newroot/realdir /newroot/etc/opendot/api.key" > $T/nand/at_overlay'
	key_logged_refusal "over a link to a folder in the image"
	key_no_temp "over a link to a folder in the image"
	ca_dir_kept "$T/newroot/realdir" "the folder the API key link points to"
	expect_test "the link to a folder is not replaced" -L "$T/newroot/etc/opendot/api.key"

	key_case b "an oversized API key and a CA bundle" 257 'key_with_ca 1500'
	key_refused "oversized key, CA bundle present"
	ca_imported "an oversized API key"
	key_case b "an API key and an oversized CA bundle" 256 'key_with_ca $((CA_LIMIT + 1))'
	key_imported "oversized CA bundle"
	ca_skipped "an API key is imported"
	key_case b "an API key whose read fails and a CA bundle" 200 ': > $T/nand/key_read_fails; key_with_ca 1500'
	key_refused "the key read fails, CA bundle present"
	ca_imported "the API key read fails"
	key_case b "an API key whose rename fails and a CA bundle" 200 ': > $T/nand/key_rename_fails; key_with_ca 1500'
	key_refused "the key rename fails, CA bundle present"
	ca_imported "the API key rename fails"
	key_case b "an API key and a CA bundle whose copy fails" 200 ': > $T/nand/ca_copy_fails; key_with_ca 1500'
	key_imported "the CA copy fails"
	ca_quiet "the CA copy fails"
	key_case b "an API key and a CA bundle whose rename fails" 200 ': > $T/nand/ca_rename_fails; key_with_ca 1500'
	key_imported "the CA rename fails"
	ca_quiet "the CA rename fails"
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

SETTING_MARK=opendot-synthetic-setting-not-a-secret

setting_case() {
	case_tree "$1" 1
	D=$T/mnt/data/opendot
	mkdir -p "$D"
	chmod 0755 "$D"
	{
		printf '%s\n\000\377' "$SETTING_MARK"
		head -c 20000 /dev/zero | tr '\0' s
	} | head -c "$4" > "$T/nand/setting.fixture"
	cat "$T/nand/setting.fixture" > "$D/$3"
	chmod 0644 "$D/$3"
	eval "$5"
	[ "$1" = a ] && vol=4 || vol=5
	boots "$2" "$vol"
}

setting_quiet() {
	left=$(find "$T/newroot/etc/opendot" -maxdepth 1 -name "$1.*" 2> /dev/null | grep -c .)
	[ "$left" = 0 ] && ! grep -qF "$SETTING_MARK" "$T/log" "$T/events" "$T/out"
	verdict $? "no temporary file of $1 is left and none of its contents reach the log, the events or the output, $2"
}

setting_imported() {
	got=$T/newroot/etc/opendot/$1
	[ -f "$got" ] && [ ! -L "$got" ] && cmp -s "$got" "$T/nand/setting.fixture" && [ "$(stat -c %a "$got")" = "$2" ]
	verdict $? "stage 1 imports $1 byte for byte with mode $2, $3"
	cmp -s "$D/$1" "$T/nand/setting.fixture"
	verdict $? "the original $1 in userdata is unchanged, $3"
	setting_quiet "$1" "$3"
}

setting_ignored() {
	[ ! -e "$T/newroot/etc/opendot/$1" ] && [ ! -L "$T/newroot/etc/opendot/$1" ]
	verdict $? "$1 is not imported: $2"
	setting_quiet "$1" "$2"
}

setting_tests() {
	setting_name=$1
	setting_mode=$2
	setting_limit=$3
	for slot in a b; do
		setting_case "$slot" "slot $slot with $setting_name of exactly $setting_limit bytes" "$setting_name" "$setting_limit" ':'
		setting_imported "$setting_name" "$setting_mode" "slot $slot, $setting_limit bytes"
		setting_case "$slot" "slot $slot with $setting_name one byte over the limit" "$setting_name" $((setting_limit + 1)) ':'
		setting_ignored "$setting_name" "slot $slot, $((setting_limit + 1)) bytes"
		grep -q "not copying /mnt/data/opendot/$setting_name" "$T/log"
		verdict $? "the oversized $setting_name is logged as not copied, slot $slot"
	done
	setting_case b "$setting_name of one byte" "$setting_name" 1 ':'
	setting_imported "$setting_name" "$setting_mode" "one byte"
	setting_case b "$setting_name with source mode 600" "$setting_name" 40 "chmod 600 \$D/$setting_name"
	setting_imported "$setting_name" "$setting_mode" "source mode 600"
	setting_case b "an empty $setting_name" "$setting_name" 40 ": > \$D/$setting_name"
	setting_ignored "$setting_name" "empty file"
	setting_case b "no $setting_name" "$setting_name" 40 "rm \$D/$setting_name"
	setting_ignored "$setting_name" "no file"
	setting_case b "$setting_name that is a link" "$setting_name" 40 "mv \$D/$setting_name \$D/real; ln -s real \$D/$setting_name"
	setting_ignored "$setting_name" "file is a link"
	setting_case b "$setting_name in a folder that is a link" "$setting_name" 40 'mv $D $T/mnt/data/elsewhere; ln -s elsewhere $D'
	setting_ignored "$setting_name" "folder is a link"
	for source_mode in 664 646 622; do
		setting_case b "$setting_name with source mode $source_mode" "$setting_name" 40 "chmod $source_mode \$D/$setting_name"
		setting_ignored "$setting_name" "source mode $source_mode"
	done
	setting_case b "$setting_name in a folder others can write" "$setting_name" 40 'chmod 777 $D'
	setting_ignored "$setting_name" "folder mode 777"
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
	kept=$T/newroot/etc/wpa_supplicant/fallback.conf
	if [ -n "${3:-}" ]; then
		[ -f "$kept" ] && [ ! -L "$kept" ] && cmp -s "$kept" "$W/$3" && [ "$(stat -c %a "$kept")" = 600 ]
		verdict $? "stage 1 keeps the replaced $3 configuration as fallback networks with mode 600, $2"
		rm -f "$kept"
	fi
	expect_test "no other Wi-Fi file is left in the new root, $2" "$(ls -A "$T/newroot/etc/wpa_supplicant")" = wpa_supplicant.conf
	expect_test "the stored Wi-Fi profiles keep their contents, owner and modes, $2" "$(wifi_snapshot)" = "$WIFI_BEFORE"
	! grep -qF -e "$WIFI_KEY_ACTIVE" -e "$WIFI_KEY_PREV" -e "$WIFI_KEY_CORRUPT" "$T/log" "$T/events" "$T/out"
	verdict $? "no Wi-Fi key reaches the log, the events or the output, $2"
}

data_case() {
	case_tree b 0
	D=$T/mnt/data/opendot
	N=$T/newroot/etc/opendot
	mkdir -p "$D"
	chmod 0700 "$D"
	echo Kitchen > "$D/name"
	echo "--volume 3" > "$D/satellite.args"
	echo "offset 1.5" > "$D/room-temp.conf"
	: > "$T/nand/at_overlay"
	eval "$2"
	boots "$1" 5
}

image_has() {
	for part in "$@"; do
		case "$part" in
		marker) echo 'mkdir -p /newroot/etc/opendot; echo 1 > /newroot/etc/opendot/writable-data' ;;
		wifi) echo 'echo own > /newroot/etc/wpa_supplicant/wpa_supplicant.conf' ;;
		keys) echo 'mkdir -p /newroot/root/.ssh; echo own > /newroot/root/.ssh/authorized_keys' ;;
		esac
	done >> "$T/nand/at_overlay"
}

data_taken() {
	cmp -s "$N/$1" "$D/$1" && [ ! -L "$N/$1" ] && [ "$(stat -c %a "$N/$1")" = "$2" ] && grep -q "copied /mnt/data/opendot/$1" "$T/log"
	verdict $? "stage 1 imports $1 with mode $2, $3"
}

data_refused() {
	[ ! -e "$N/$1" ] && [ ! -L "$N/$1" ] && [ -z "$(find "$N" -name "$1.*")" ]
	verdict $? "stage 1 does not import $1, $2"
}

data_used() {
	grep -q '^mount -t ubifs -o ro,nosuid,nodev,noexec ubi0:userdata /mnt/data$' "$T/events" && [ ! -e "$N/data-skipped" ]
	verdict $? "stage 1 reads userdata: $1"
}

data_left() {
	! grep -q ubifs "$T/events" && [ -f "$N/data-skipped" ] && [ "$(cat "$T/newroot/etc/wpa_supplicant/wpa_supplicant.conf")" = own ] &&
		[ "$(cat "$T/newroot/root/.ssh/authorized_keys")" = own ] && grep -q "leaving userdata alone" "$T/log"
	verdict $? "stage 1 leaves userdata alone and tells the system: $1"
}

cache_volume() {
	d=$T/nand/ubi0/ubi0_$1
	mkdir -p "$d"
	echo cache > "$d/name"
	[ -z "$2" ] || echo "$2" > "$d/usable_eb_size"
	case "$2" in '' | *[!0-9]*) lebs=516096 ;; *) lebs=$(($2 * ${4:-2})) ;; esac
	{
		head -c "$lebs" /dev/zero | tr '\000' '\377'
		printf "$3"
		head -c 4096 /dev/zero | tr '\000' '\377'
	} > "$T/dev/ubi0_$1"
}

skip_record() {
	printf '%s' "$1"
	i=${#1}
	while [ "$i" -lt 64 ]; do
		printf '%s' "${2:-\\n}"
		i=$((i + 1))
	done
}

data_reason() {
	expect_test "stage 1 tells the system why it left userdata alone: $2" "$(cat "$N/data-skipped" 2> /dev/null)" = "$1"
}

data_tests() {
	data_case "settings in userdata" ":"
	data_used "plain settings"
	data_taken name 644 "plain settings"
	data_taken satellite.args 600 "plain settings"
	data_taken room-temp.conf 644 "plain settings"
	for file in name:64 satellite.args:4096 room-temp.conf:4096; do
		limit=${file#*:}
		file=${file%:*}
		data_case "$file one byte over its limit" "head -c $((limit + 1)) /dev/zero | tr '\\000' x > \$D/$file"
		data_refused "$file" "one byte over the limit"
		data_case "$file of exactly $limit bytes" "head -c $limit /dev/zero | tr '\\000' x > \$D/$file"
		expect_test "stage 1 imports $file of exactly $limit bytes" "$(wc -c < "$N/$file")" = "$limit"
		data_case "$file that is a link" "mv \$D/$file \$D/real; ln -s real \$D/$file"
		data_refused "$file" "a link"
		data_case "$file that is a link to a device" "ln -sf /dev/zero \$D/$file"
		data_refused "$file" "a link to a device"
		data_case "$file that is a named pipe" "rm \$D/$file; mkfifo \$D/$file"
		data_refused "$file" "a named pipe"
		data_case "$file that others may write" "chmod 666 \$D/$file"
		data_refused "$file" "writable by others"
		data_case "$file in a folder that is a link" 'mv $D $T/mnt/data/elsewhere; ln -s elsewhere $D'
		data_refused "$file" "the folder is a link"
	done

	data_case "a TECHO5 folder that leads out of userdata" \
		'image_has wifi keys; mkdir -p $T/outside; echo stolen > $T/outside/wpa_supplicant.conf; echo stolen > $T/outside/authorized_keys; echo "rm -r /mnt/data/techo5-linux; ln -s /outside /mnt/data/techo5-linux" > $T/nand/at_userdata'
	[ "$(cat "$T/newroot/etc/wpa_supplicant/wpa_supplicant.conf")" = own ] && [ "$(cat "$T/newroot/root/.ssh/authorized_keys")" = own ] &&
		grep -q "not copying /mnt/data/techo5-linux/authorized_keys" "$T/log"
	verdict $? "nothing outside userdata is copied through a folder link"
	data_case "an SSH key file over the limit" \
		'image_has keys; echo "head -c 65537 /dev/zero | tr \"\\\\000\" x > /mnt/data/techo5-linux/authorized_keys" > $T/nand/at_userdata'
	expect_test "an oversized SSH key file is left out and the image's key stays" "$(cat "$T/newroot/root/.ssh/authorized_keys")" = own

	for want in both-failing:000 normal:006 normal:017; do
		reason="chosen opendot,boot-reason '${want%:*}\\000'; chosen opendot,fail-count '\\000\\000\\000\\${want#*:}'"
		data_case "reason and count $want" "image_has marker wifi keys; $reason"
		data_left "reason and count $want"
		data_case "reason and count $want, image without the switch" "image_has wifi keys; $reason"
		data_used "reason and count $want, image without the switch"
		for part in wifi keys; do
			data_case "reason and count $want, image with only its own $part" "image_has marker $part; $reason"
			data_used "reason and count $want, image with only its own $part"
		done
	done
	for want in "zero:\\000\\000\\000\\000" "five:\\000\\000\\000\\005" "of three bytes:\\000\\000\\006" "of no bytes:"; do
		data_case "a fail count ${want%%:*}" "image_has marker wifi keys; chosen opendot,fail-count '${want#*:}'"
		data_used "a fail count ${want%%:*}"
	done

	both="chosen opendot,boot-reason 'both-failing\\000'"
	set_record=$(skip_record 'opendot-data-skip 1 probing')
	data_case "both slots failing and no skip marker" "image_has marker wifi keys; cache_volume 7 258048 ''; $both"
	data_left "both slots failing and no skip marker"
	data_reason failing "both slots failing and no skip marker"
	for leb in 64 4096 258048; do
		data_case "a skip marker in a cache volume with LEBs of $leb bytes" "image_has marker wifi keys; cache_volume 7 $leb '$set_record'"
		data_left "a skip marker, LEBs of $leb bytes"
		data_reason marked "a skip marker, LEBs of $leb bytes"
		grep -q "userdata is marked as not mounting" "$T/log"
		verdict $? "stage 1 logs the skip marker, LEBs of $leb bytes"
	done
	data_case "a skip marker and both slots failing" "image_has marker wifi keys; cache_volume 7 258048 '$set_record'; $both"
	data_left "a skip marker and both slots failing"
	data_reason marked "a skip marker and both slots failing"
	data_case "a skip marker, image without the switch" "image_has wifi keys; cache_volume 7 258048 '$set_record'"
	data_used "a skip marker, image without the switch"
	for part in wifi keys; do
		data_case "a skip marker, image with only its own $part" "image_has marker $part; cache_volume 7 258048 '$set_record'"
		data_used "a skip marker, image with only its own $part"
	done
	for other in "a cleared marker:$(skip_record 'opendot-data-skip 1 clear')" "an erased LEB:" \
		"a marker padded with zero bytes:$(skip_record 'opendot-data-skip 1 probing' '\\000')" \
		"a marker padded with spaces:$(skip_record 'opendot-data-skip 1 probing' ' ')" \
		"a marker of another version:$(skip_record 'opendot-data-skip 2 probing')" \
		"a marker with a byte before it:x$(skip_record 'opendot-data-skip 1 probing')" \
		"a marker cut short:opendot-data-skip 1 probing\\n"; do
		data_case "${other%%:*} in the cache volume" "image_has marker wifi keys; cache_volume 7 258048 '${other#*:}'"
		data_used "${other%%:*}"
	done
	for lebs in 1 3; do
		data_case "a skip marker in LEB $lebs of the cache volume" "image_has marker wifi keys; cache_volume 7 258048 '$set_record' $lebs"
		data_used "a skip marker in LEB $lebs"
	done
	for size in "no LEB size:" "a LEB size that is not a number:4096x" "a LEB size of zero:0" "a LEB size that 64 does not divide:4000"; do
		data_case "a skip marker and ${size%%:*}" "image_has marker wifi keys; cache_volume 7 '${size#*:}' '$set_record'"
		data_used "a skip marker and ${size%%:*}"
	done
	data_case "two cache volumes with a skip marker" "image_has marker wifi keys; cache_volume 7 258048 '$set_record'; cache_volume 8 258048 '$set_record'"
	data_used "two cache volumes with a skip marker"
	data_case "a skip marker in a cache volume without a device" "image_has marker wifi keys; cache_volume 7 258048 '$set_record'; rm \$T/dev/ubi0_7"
	data_used "a cache volume without a device"
	data_case "a volume of another name with a skip marker" "image_has marker wifi keys; cache_volume 7 258048 '$set_record'; echo cache2 > \$T/nand/ubi0/ubi0_7/name"
	data_used "a volume of another name with a skip marker"

	data_case "userdata that does not mount" 'image_has marker wifi keys; : > $T/nand/no_userdata'
	[ ! -e "$N/data-skipped" ] && [ "$(cat "$T/newroot/root/.ssh/authorized_keys")" = own ] && grep -q "userdata did not mount read-only" "$T/log"
	verdict $? "the settings of the image stay when userdata does not mount"
	data_case "userdata that does not unmount" 'image_has marker wifi keys; : > $T/nand/busy_userdata'
	grep -qx 'umount -l /mnt/data' "$T/events" && [ -f "$N/data-skipped" ]
	verdict $? "userdata that does not unmount is detached and the system leaves it alone"
	data_reason busy "userdata that does not unmount"
	case_tree b 0
	: > "$T/nand/busy_userdata"
	run
	[ "$(cat "$T/proc/sysrq-trigger")" = b ] && grep -q "userdata did not unmount; resetting" "$T/log" && ! grep -q switch_root "$T/events"
	verdict $? "without the switch, userdata that does not unmount still resets"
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
		wifi_took active "slot $slot" techo5
	done
	wifi_case b "a previous Wi-Fi profile without an active one" 'wifi_put wpa_supplicant.conf.prev prev'
	wifi_took prev "no active profile" techo5
	wifi_case b "a corrupt active Wi-Fi profile and a valid previous one" 'wifi_put wpa_supplicant.conf corrupt; wifi_put wpa_supplicant.conf.prev prev'
	wifi_took prev "corrupt active profile" techo5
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
	printf 'country=CZ\n' > "$W/country"
	wifi_took region "country retained" country
	printf 'country=invalid\n' > "$W/invalid"
	wifi_case a "an ambiguous regulatory setting" 'wifi_put wpa_supplicant.conf active; echo "echo country=invalid > /mnt/data/techo5-linux/wpa_supplicant.conf" > $T/nand/at_userdata'
	wifi_took invalid "unrecognized country leaves the initial file alone"
	printf 'own\n' > "$W/own"
	printf 'own\n\nnetwork\n' > "$W/own-techo5"
	own='echo "echo own > /newroot/etc/wpa_supplicant/wpa_supplicant.conf; echo stale > /newroot/etc/wpa_supplicant/fallback.conf" > $T/nand/at_overlay'
	wifi_case b "an image with its own Wi-Fi, a TECHO5 profile and a stored profile" "wifi_put wpa_supplicant.conf active; $own"
	wifi_took active "own, TECHO5 and stored" own-techo5
	printf 'own\nnetwork\n' > "$W/cut-techo5"
	cut='echo "printf own > /newroot/etc/wpa_supplicant/wpa_supplicant.conf" > $T/nand/at_overlay'
	wifi_case b "an image whose own Wi-Fi file has no last newline, a TECHO5 profile and a stored profile" "wifi_put wpa_supplicant.conf active; $cut"
	wifi_took active "own without a last newline, TECHO5 and stored" cut-techo5
	wifi_case b "an image with its own Wi-Fi and a TECHO5 profile" "$own"
	wifi_took techo5 "own and TECHO5" own
	wifi_case b "an image with its own Wi-Fi and a stored profile" "wifi_put wpa_supplicant.conf active; $own; echo 'rm /mnt/data/techo5-linux/wpa_supplicant.conf' > \$T/nand/at_userdata"
	wifi_took active "own and stored" own
	wifi_case b "an image with its own Wi-Fi and nothing in userdata" "$own; echo 'rm /mnt/data/techo5-linux/wpa_supplicant.conf' > \$T/nand/at_userdata"
	expect_test "an image's own Wi-Fi configuration stays without fallback networks when userdata has none" \
		"$(cat "$T/newroot/etc/wpa_supplicant/wpa_supplicant.conf"; ls -A "$T/newroot/etc/wpa_supplicant")" = "own
wpa_supplicant.conf"
	wifi_case b "an image with its own Wi-Fi and corrupt stored profiles" "wifi_put wpa_supplicant.conf corrupt; $own"
	wifi_took techo5 "own, TECHO5 and corrupt stored" own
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
	setting_tests name 644 64
	setting_tests satellite.args 600 4096
	data_tests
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
	case_tree b 1; echo 0xc00 > "$T/sys/class/mtd/mtd7/flags"; refuses_unattached "writable MTD without a write guard" "no write guard"
	case_tree b 1; echo 0x400 > "$T/sys/class/mtd/mtd7/flags"; refuses_unattached "writable MTD without a write guard, other flags" "no write guard"
	case_tree b 1; echo 0 > "$T/nand/ubi0/ro_mode"; echo 0x800 > "$T/sys/class/mtd/mtd7/flags"; refuses "read-only MTD with read-write UBI, as before" "attached read-write"
	for s in a:b b:a; do
		slot=${s%:*} other=${s#*:}
		n=4
		[ "$slot" = a ] || n=5
		case_tree "$slot" 1; writable_tree "cache"; boots "writable MTD, trial slot $slot, guard 'cache'" "$n"
		case_tree "$slot" 0; writable_tree "cache"; boots "writable MTD, committed slot $slot, guard 'cache'" "$n"
		case_tree "$slot" 0; writable_tree "cache boot_$other system_$other"; boots "writable MTD, committed slot $slot, guard with the slot $other volumes" "$n"
		case_tree "$slot" 0; writable_tree "cache boot_$other system_$other userdata"; boots "writable MTD, committed slot $slot, guard with the slot $other volumes and userdata" "$n"
		case_tree "$slot" 1; writable_tree "cache boot_$other system_$other"; refuses_unattached "trial slot $slot with a slot list" "refusing to attach UBI"
		case_tree "$slot" 1; writable_tree "cache boot_$other system_$other userdata"; refuses_unattached "trial slot $slot with a slot list and userdata" "refusing to attach UBI"
		case_tree "$slot" 1; writable_tree "cache userdata"; refuses_unattached "trial slot $slot with userdata" "refusing to attach UBI"
		case_tree "$slot" 0; writable_tree "cache userdata"; refuses_unattached "committed slot $slot with userdata alone" "refusing to attach UBI"
		case_tree "$slot" 0; writable_tree "cache boot_$slot system_$slot"; refuses_unattached "guard naming the running slot $slot" "refusing to attach UBI"
		case_tree "$slot" 0; writable_tree "cache boot_$other"; refuses_unattached "guard naming only boot_$other" "refusing to attach UBI"
		case_tree "$slot" 0; writable_tree "cache system_$other boot_$other"; refuses_unattached "guard with the volumes in another order" "refusing to attach UBI"
		case_tree "$slot" 0; writable_tree "cache boot_$other system_$other extra"; refuses_unattached "guard with extra text" "refusing to attach UBI"
		case_tree "$slot" 0; writable_tree "none"; refuses_unattached "guard none with handoff properties, slot $slot" "refusing to attach UBI"
		case_tree "$slot" 1; writable_tree "none"; refuses_unattached "guard none in a trial, slot $slot" "refusing to attach UBI"
		case_tree "$slot" 0; writable_tree ""; refuses_unattached "an empty guard" "no write guard"
		case_tree "$slot" 0; writable_tree "cache"; rm "$T/sys/class/ubi/opendot_guard"; refuses_unattached "a missing guard attribute" "no write guard"
		case_tree "$slot" 0; writable_tree "cache"; rm "$T/sys/class/ubi/opendot_guard"; mkdir "$T/sys/class/ubi/opendot_guard"; refuses_unattached "an unreadable guard attribute" "no write guard"
	done
	case_tree b 1; writable_tree "cache"; echo 1 > "$T/nand/ubi0/ro_mode"; boots "writable MTD that UBI attached read-only" 5
	case_tree b 1; writable_tree "cache"; echo 2 > "$T/nand/ubi0/ro_mode"; refuses "writable MTD with an unknown ro_mode" "no valid ro_mode"
	for text in none cache "cache boot_b system_b"; do
		stock_tree; writable_tree "$text"; refuses_unattached "stock loader, writable MTD, guard '$text'" "the stock loader needs the read-only DTB"
	done
	stock_tree; echo 0xc00 > "$T/sys/class/mtd/mtd7/flags"; refuses_unattached "stock loader, writable MTD, no guard" "the stock loader needs the read-only DTB"
	for reason in trial-failed trial-load-failed; do
		case_tree b 0; writable_tree "cache boot_a system_a"; chosen opendot,boot-reason "$reason\\000"; boots "writable MTD, committed slot b after $reason, guard with the slot a volumes" 5
	done
	for reason in fallback fallback-load-failed no-record manual key trial normal\\000x Normal ''; do
		case_tree b 0; writable_tree "cache boot_a system_a"; chosen opendot,boot-reason "$reason\\000"; refuses_unattached "slot list in an untried boot with the reason '$reason'" "refusing to attach UBI"
		case_tree b 0; writable_tree "cache"; chosen opendot,boot-reason "$reason\\000"; boots "guard 'cache' in an untried boot with the reason '$reason'" 5
	done
	case_tree b 0; writable_tree "cache boot_a system_a"; chosen opendot,boot-reason "normal"; refuses_unattached "slot list with an unterminated reason" "refusing to attach UBI"
	case_tree b 0; writable_tree "cache boot_a system_a"; rm "$CHOSEN/opendot,boot-reason"; refuses_unattached "slot list without a boot reason" "refusing to attach UBI"
	case_tree b 0; writable_tree "cache"; rm "$CHOSEN/opendot,boot-reason"; boots "guard 'cache' without a boot reason" 5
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
