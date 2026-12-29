#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
set -u
umask 077
export LC_ALL=C

ROOT=${OD1_ROOT:-}
D=$ROOT/run/od1
FILES=$D/files
JOB=$D/job
MNT=$D/mnt
UBI=$ROOT/sys/class/ubi/ubi0
MTD=$ROOT/sys/class/mtd

reply() {
	printf 'OD1 %s %s\n' "$nonce" "$*"
}

fail() {
	reply "ERR $*"
	exit 1
}

number() {
	case $1 in
	'' | *[!0-9]* | 0?* | ???????????*) fail E_ARGS number ;;
	esac
}

place() {
	case $1 in
	'' | /* | */ | *//* | *..* | *[!a-z0-9_./-]*) fail E_ARGS name ;;
	esac
	path=$FILES/$1
}

size_of() {
	busybox wc -c < "$1" | busybox tr -d ' '
}

stored_size() {
	length=$(busybox ls -lnLd "$1" | busybox awk '{ print $5 }')
	if [ -f "$1" ] && [ "$length" -gt 0 ] &&
		[ "$(busybox dd if="$1" bs=1 skip=$((length - 1)) count=2 2> /dev/null | busybox wc -c)" -eq 1 ]; then
		echo "$length"
	else
		size_of "$1"
	fi
}

digest() {
	busybox sha256sum | busybox cut -c1-64
}

job_state() {
	code=-
	if [ ! -d "$JOB" ]; then
		state=none
	elif [ -f "$JOB/exit" ]; then
		state='done'
		code=$(busybox cat "$JOB/exit")
	elif [ -f "$JOB/pid" ] && busybox kill -0 "$(busybox cat "$JOB/pid")" 2> /dev/null; then
		state=running
	else
		state=lost
		[ ! -f "$JOB/exit" ] || {
			state='done'
			code=$(busybox cat "$JOB/exit")
		}
	fi
}

no_job() {
	job_state
	[ "$state" = none ] || fail E_BUSY "$state"
}

attached() {
	[ -d "$UBI" ]
}

memory() {
	busybox awk '$1 == "MemAvailable:" { print $2 }' "$ROOT/proc/meminfo"
}

do_hello() {
	job_state
	tool=$(command -v opendot-flash) || fail E_TOOL opendot-flash
	command -v nanddump > /dev/null || fail E_TOOL nanddump
	at=0
	! attached || at=1
	rolling=none
	[ ! -s "$ROOT/run/opendot-flash/rollback" ] || rolling=$(busybox head -n 1 "$ROOT/run/opendot-flash/rollback" | busybox tr ' ' '+')
	reply "OK boot=$(busybox cat "$ROOT/proc/sys/kernel/random/boot_id") mem=$(memory) flash=$(digest < "$tool") attached=$at rolling=$rolling job=$state"
}

do_mtd() {
	for dir in "$MTD"/mtd*; do
		index=${dir##*/mtd}
		case $index in *[!0-9]*) continue ;; esac
		reply "MTD $index $(busybox cat "$dir/size") $(busybox cat "$dir/erasesize") $(busybox cat "$dir/writesize") $(busybox cat "$dir/oobsize") $(busybox cat "$dir/flags") $(busybox cat "$dir/name")"
	done
	reply OK
}

do_stat() {
	place "$1"
	[ -f "$path" ] || fail E_NOFILE "$1"
	size=$(size_of "$path")
	limit=${2:-$size}
	number "$limit"
	[ "$limit" -le "$size" ] || fail E_SIZE "$size"
	reply "OK $size $(busybox head -c "$limit" "$path" | digest)"
}

do_put() {
	place "$1"
	number "$2"
	number "$3"
	[ "$3" -gt 0 ] && [ "$3" -le 1048576 ] || fail E_SIZE "$3"
	have=0
	[ ! -f "$path" ] || have=$(stored_size "$path")
	[ "$have" -eq "$2" ] || fail E_OFFSET "$have"
	[ "$(memory)" -gt $(($3 / 1024 + 49152)) ] || fail E_SPACE "$(memory)"
	mkdir -p "${path%/*}"
	saved=$(busybox stty -g 2> /dev/null) || saved=''
	restore() {
		[ -z "$saved" ] || busybox stty "$saved" 2> /dev/null
	}
	trap 'trap "" HUP INT TERM; restore; rm -f "$D/part"' EXIT
	trap 'exit 1' HUP INT TERM
	[ -z "$saved" ] || busybox stty -echo -icanon min 0 time 255
	reply READY
	busybox awk '$0 == "." { exit } { print substr($0, 2) }' | busybox base64 -d > "$D/part" 2> /dev/null
	size=$(size_of "$D/part")
	[ "$size" -eq "$3" ] || fail E_HASH "size $size"
	[ "$(digest < "$D/part")" = "$4" ] || fail E_HASH sum
	busybox cat "$D/part" >> "$path" || {
		rm -f "$path"
		fail E_SPACE append
	}
	reply "OK $(stored_size "$path")"
}

do_get() {
	place "$1"
	number "$2"
	number "$3"
	[ -f "$path" ] || fail E_NOFILE "$1"
	[ $(($2 + $3)) -le "$(size_of "$path")" ] || fail E_SIZE "$(size_of "$path")"
	reply "DATA $3 $(busybox tail -c "+$(($2 + 1))" "$path" | busybox head -c "$3" | digest)"
	busybox tail -c "+$(($2 + 1))" "$path" | busybox head -c "$3" | busybox base64
	reply OK
}

do_nand() {
	number "$1"
	number "$2"
	number "$3"
	no_job
	dir=$MTD/mtd$1
	[ -d "$dir" ] || fail E_ARGS mtd
	erase=$(busybox cat "$dir/erasesize")
	write=$(busybox cat "$dir/writesize")
	oob=$(busybox cat "$dir/oobsize")
	[ $(($2 % erase)) -eq 0 ] && [ $(($3 % erase)) -eq 0 ] && [ "$3" -gt 0 ] || fail E_ARGS alignment
	[ "$(memory)" -gt $(($3 / 512 + 49152)) ] || fail E_SPACE "$(memory)"
	mkdir -p "$FILES"
	rm -f "$FILES/chunk"
	nanddump --bb=padbad --oob -s "$2" -l "$3" -f "$FILES/chunk" "$ROOT/dev/mtd$1" > "$D/nand.log" 2>&1 < /dev/null || {
		rm -f "$FILES/chunk"
		fail E_READ "$(busybox tail -n 1 "$D/nand.log")"
	}
	busybox sed -n 's/.*uncorrectable bitflip(s) at offset \(0x[0-9a-fA-F]*\).*/\1/p' "$D/nand.log" | while IFS= read -r at; do
		reply "ECC $at"
	done
	size=$(size_of "$FILES/chunk")
	[ "$size" -eq $(($3 + $3 * oob / write)) ] || {
		rm -f "$FILES/chunk"
		fail E_READ "size $size"
	}
	reply "OK $size $(digest < "$FILES/chunk")"
}

do_flash() {
	[ $# -ge 1 ] || fail E_ARGS flash
	no_job
	mkdir "$JOB" 2> /dev/null || fail E_BUSY started
	busybox setsid busybox sh "$D/od1.sh" job "$@" < /dev/null > "$JOB/log" 2>&1 &
	tries=0
	while [ ! -f "$JOB/pid" ] && [ "$tries" -lt 50 ]; do
		busybox usleep 100000
		tries=$((tries + 1))
	done
	[ -f "$JOB/pid" ] || fail E_NOJOB start
	reply OK
}

do_poll() {
	job_state
	if [ "$state" = none ]; then
		reply 'OK none - 0'
		return
	fi
	reply "LOG $(busybox tail -n 1 "$JOB/log" | busybox tr -dc ' -~' | busybox head -c 200)"
	reply "OK $state $code $(size_of "$JOB/log")"
}

do_log() {
	job_state
	[ "$state" = 'done' ] || [ "$state" = lost ] || fail E_BUSY "$state"
	mkdir -p "$FILES"
	busybox cat "$JOB/log" > "$FILES/log"
	reply "OK $(size_of "$FILES/log") $(digest < "$FILES/log")"
}

do_reap() {
	job_state
	[ "$state" != running ] || fail E_BUSY running
	rm -rf "$JOB" "$FILES/log"
	reply OK
}

do_presave() {
	no_job
	attached || fail E_ARGS detached
	mkdir -p "$MNT" "$FILES"
	rm -f "$FILES/presave.tar"
	busybox mount -t ubifs -o ro,noatime ubi0:userdata "$MNT" || fail E_READ mount
	result=ok
	ota=0
	mac=-
	if [ -L "$MNT/opendot" ] || [ ! -d "$MNT/techo5-linux" ]; then
		result=layout
	elif [ -d "$MNT/opendot" ]; then
		[ ! -d "$MNT/opendot/ota" ] || ota=1
		busybox tar -cf "$FILES/presave.tar" -C "$MNT" opendot || result=tar
	else
		busybox head -c 1024 /dev/zero > "$FILES/presave.tar" || result=tar
	fi
	if [ -f "$MNT/techo5-linux/wlan-mac" ]; then
		mac=$(busybox head -n 1 "$MNT/techo5-linux/wlan-mac" | busybox tr -dc '0-9A-Fa-f:' | busybox head -c 17)
		[ -n "$mac" ] || mac=-
	fi
	busybox umount "$MNT" || fail E_READ umount
	[ "$result" = ok ] || fail E_READ "$result"
	reply "OK $(size_of "$FILES/presave.tar") $(digest < "$FILES/presave.tar") $ota $mac"
}

do_helper() {
	tool=$(command -v reboot_arg) || fail E_TOOL reboot_arg
	mkdir -p "$FILES"
	busybox cat "$tool" > "$FILES/reboot_arg"
	reply "OK $(size_of "$FILES/reboot_arg") $(digest < "$FILES/reboot_arg")"
}

do_reboot() {
	no_job
	! attached || fail E_BUSY attached
	reply OK
	busybox sync
	busybox sleep 1
	busybox reboot -f
}

if [ "${1:-}" = job ]; then
	shift
	trap '' HUP INT
	echo $$ > "$JOB/pid.new"
	busybox mv "$JOB/pid.new" "$JOB/pid"
	code=0
	opendot-flash "$@" || code=$?
	busybox sync
	echo "$code" > "$JOB/exit.new"
	busybox mv "$JOB/exit.new" "$JOB/exit"
	exit 0
fi

nonce=${1:-none}
sum=${2:-none}
[ $# -ge 3 ] || fail E_ARGS usage
shift 2
[ "$(printf %s "$*" | digest | busybox cut -c1-8)" = "$sum" ] || fail E_LINE sum
command=$1
shift
case $command/$# in
hello/0) do_hello ;;
mtd/0) do_mtd ;;
stat/1 | stat/2) do_stat "$@" ;;
put/4) do_put "$@" ;;
get/3) do_get "$@" ;;
rm/1)
	place "$1"
	rm -rf "$path"
	reply OK
	;;
nand/3) do_nand "$@" ;;
flash/*) do_flash "$@" ;;
poll/0) do_poll ;;
log/0) do_log ;;
reap/0) do_reap ;;
presave/0) do_presave ;;
helper/0) do_helper ;;
reboot/0) do_reboot ;;
*) fail E_ARGS "$command" ;;
esac
