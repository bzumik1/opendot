#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
set -u
export PATH=/usr/sbin:/sbin:/bin LC_ALL=C
mount -t proc proc /proc
mount -t sysfs sysfs /sys
mount -t devtmpfs devtmpfs /dev 2> /dev/null
exec < /dev/console > /dev/console 2>&1

KIT=/kit
CTL=/proc/synthnand
LOG=/proc/synthnand_log
OUTSIDE="tee1 tee2 idme_nand persist misc mcupm_a mcupm_b scp_a scp_b"

finish() {
	echo "KIT $1"
	busybox sync
	busybox poweroff -f
	sleep 60
}

bad() {
	echo "KIT FAILED: $*"
	finish "PHASE FAILED"
}

sum() {
	busybox sha256sum "$1" | busybox cut -c1-64
}

node() {
	for volume in /sys/class/ubi/ubi0_*; do
		[ "$(cat "$volume/name")" != "$1" ] || echo "/dev/${volume##*/}"
	done
}

number() {
	found=$(node "$1")
	echo "${found##*_}"
}

writes() {
	busybox awk '($1 == "vid" || $1 == "data") && $5 >= 0 && $5 < 128 { if (!n || $5 != last) printf "%s%s", n++ ? " " : "", $5; last = $5 }' "$LOG"
}

erased() {
	busybox awk '$1 == "erase" && $5 >= 0 && $5 < 128 { seen[$5] = 1 } END { for (volume in seen) print volume }' "$LOG"
}

touched() {
	busybox awk '$1 != "read"' "$LOG" | busybox wc -l
}

entries() {
	busybox awk '$1 == "log" { print $2 }' "$CTL"
}

block_two() {
	busybox awk '$1 == "vid" && $5 == 0 && $6 == 2 { peb = $2 } END { if (peb != "") print peb + 13 }' "$LOG"
}

whole_log() {
	[ "$(entries)" -le 32768 ] || bad "the log of the synthetic NAND is full"
}

quiet() {
	echo logreset > "$CTL"
}

settle() {
	for _ in 1 2 3 4 5 6 7 8 9 10; do
		quiet
		sleep 1
		[ "$(entries)" -ne 0 ] || return 0
	done
	bad "the NAND does not come to rest"
}

run() {
	label=$1
	want=$2
	shift 2
	echo "RUN $label: opendot-flash $*"
	quiet
	opendot-flash "$@" > /tmp/out 2>&1
	code=$?
	cat /tmp/out
	[ "$code" -eq 0 ] || bad "$label returned $code"
	whole_log
	wrote=$(writes)
	[ "$wrote" = "$want" ] || bad "$label wrote the volumes '$wrote', expected '$want'"
	case $want in
	9) allowed=" 7 9 " ;;
	10) allowed=" 8 10 " ;;
	*) allowed=" $want " ;;
	esac
	if [ "$label" = attach ]; then
		settle
	else
		for volume in $(erased); do
			case $allowed in *" $volume "*) ;; *) bad "$label erased blocks of volume $volume" ;; esac
		done
	fi
	echo "OK $label, volumes written: ${wrote:-none}"
}

refuse() {
	label=$1
	text=$2
	shift 2
	echo "REFUSE $label: opendot-flash $*"
	quiet
	opendot-flash "$@" > /tmp/out 2>&1
	code=$?
	cat /tmp/out
	[ "$code" -eq 1 ] || bad "$label returned $code instead of 1"
	busybox grep -qF "REFUSED: " /tmp/out || bad "$label was not refused by a gate"
	busybox grep -qF "$text" /tmp/out || bad "$label was refused for another reason"
	[ "$(touched)" -eq 0 ] || bad "$label changed the flash"
	echo "OK $label refused, nothing written"
}

fails() {
	label=$1
	text=$2
	shift 2
	echo "FAIL $label: opendot-flash $*"
	opendot-flash "$@" > /tmp/out 2>&1
	code=$?
	cat /tmp/out
	[ "$code" -eq 1 ] || bad "$label returned $code instead of 1"
	busybox grep -qF "FAILED: " /tmp/out || bad "$label did not fail"
	busybox grep -qF "$text" /tmp/out || bad "$label failed for another reason"
	echo "OK $label failed as expected"
}

cut_power() {
	echo "arm cut $1 1 $2" > "$CTL" || bad arm
	shift 2
	echo "CUT the power in: opendot-flash $*"
	opendot-flash "$@" > /tmp/out 2>&1
	code=$?
	cat /tmp/out
	[ "$code" -eq 1 ] && busybox grep -qF "FAILED: " /tmp/out || bad "the cut command returned $code"
}

unit() {
	busybox awk '$1 == "idme_nand" { print $2 }' "$KIT/saved/outside"
}

attach() {
	run attach "" attach "$(unit)"
}

released() {
	[ ! -d /sys/class/ubi/ubi0 ] || bad "UBI is still attached"
}

fill() {
	bytes=$(busybox wc -c < "$KIT/$2")
	run "$1" "$3" write "$1" "$KIT/$2" "$(sum "$KIT/$2")"
	busybox grep -q "VERIFIED $1 $bytes bytes" /tmp/out || bad "$1 was not verified"
}

no_container() {
	refuse "$1 as $2" "$3" write "$2" "$KIT/$1" "$(sum "$KIT/$1")"
}

undo() {
	run "rollback $1 $2" "$3" rollback "$1" "$KIT/$2" "$(sum "$KIT/$2")"
	busybox grep -q "VERIFIED $1" /tmp/out || bad "$1 was not verified"
}

decision() {
	expected="$1 ${3:-0} $2"
	line="B 1 ${4:-0} 0 3"
	for leb in 0 1; do
		if [ "$(cat "/sys/class/ubi/ubi0_$(number cache)/upd_marker")" -ne 0 ]; then
			line="$line -"
			continue
		fi
		line="$line $(busybox dd if="$(node cache)" bs=4096 skip=$((63 * leb)) count=1 2> /dev/null | busybox hexdump -v -n 64 -e '1/1 "%02x"')"
	done
	answer=$(echo "$line" | "$KIT/oracle")
	set -- $answer
	[ "$#" -eq 13 ] || bad "U-Boot's code gave $answer"
	[ "$4 $6 $7" = "$expected" ] || bad "U-Boot's code gave slot, trial, valid record $4 $6 $7, expected $expected"
	echo "OK U-Boot's own code: slot $4, trial $6, valid record $7, flags $8, sequence ${12}"
}

contents() {
	for volume in $1; do
		echo "$volume $(busybox sha256sum < "$(node "$volume")" | busybox cut -c1-64)"
	done
}

outside() {
	contents "$OUTSIDE" > /tmp/outside
	busybox cmp /tmp/outside "$KIT/saved/outside" || bad "a volume outside the plan changed"
	echo "OK volumes outside the plan unchanged"
}

listing() {
	mkdir -p /mnt/data
	busybox mount -t ubifs -o ro ubi0:userdata /mnt/data || bad "mounting userdata"
	(
		cd /mnt/data || exit 1
		busybox find . -mindepth 1 | busybox sort | while IFS= read -r name; do
			busybox ls -ldn "$name" | busybox awk '{ print $1, $3, $4 }'
			[ ! -f "$name" ] || busybox sha256sum "$name"
		done
	)
	busybox umount /mnt/data
}

export_file() {
	echo "EXPORT $1"
	busybox base64 "$2"
	echo "EXPORT END"
}

inside() {
	mkdir -p /mnt/data
	busybox mount -t ubifs -o "$1" ubi0:userdata /mnt/data || bad "mounting userdata"
	shift
	"$@" || bad "$* on userdata"
	busybox umount /mnt/data || bad "unmounting userdata"
	settle
}

first_backup() {
	run "$1" "" baseline "/tmp/$2"
	busybox cmp "/tmp/$2" "$KIT/saved/opendot.tar" || bad "the first backup changed"
}

restored() {
	busybox grep -q "rollback finished" /tmp/out || bad "the rollback did not finish"
	outside
	contents "uboot_a uboot_b boot_a boot_b system_a system_b cache" > /tmp/after
	busybox cmp /tmp/after "$KIT/saved/before" || bad "the volumes are not as before"
	listing > /tmp/files
	busybox cmp /tmp/files "$KIT/saved/files" || bad "userdata is not as before"
	echo "OK all volumes and files are as before the session"
}

leave() {
	run detach "" detach
	finish "PHASE PASSED"
}

prepare() {
	echo "format cache 11 19 1 0 1 0 -1 2048" > "$CTL" || bad format
	fails "attach with a short cache" "cache does not have 20 blocks; UBI was attached for this check" attach
	released
	echo "format cache 11 20 1 0 1 0 6 2048" > "$CTL" || bad format
	fails "attach without misc" "ubi0 does not have 17 volumes; UBI was attached for this check" attach
	released
	echo "format cache 11 20 1 0 1 0 -1 2048" > "$CTL" || bad format
	ubiattach -m 7 -d 0 > /dev/null || bad ubiattach
	for pair in uboot_a:uboot-old uboot_b:uboot-old boot_a:fit-old boot_b:fit-old \
		system_a:system-old-a system_b:system-old-b cache:cache-old; do
		ubiupdatevol "$(node "${pair%:*}")" "$KIT/${pair#*:}" || bad "preparing ${pair%:*}"
	done
	ubiupdatevol -t "$(node userdata)" || bad "emptying userdata"
	mkdir -p /mnt/data
	busybox mount -t ubifs ubi0:userdata /mnt/data || bad "formatting userdata"
	busybox tar -xpf "$KIT/userdata-old.tar" -C /mnt/data || bad "filling userdata"
	busybox umount /mnt/data
	contents "$OUTSIDE" > /tmp/outside
	contents "uboot_a uboot_b boot_a boot_b system_a system_b cache" > /tmp/before
	listing > /tmp/files
	export_file outside /tmp/outside
	export_file before /tmp/before
	export_file files /tmp/files
	decision 0 1
	ubidetach -d 0 || bad ubidetach
	finish "PHASE PASSED"
}

first_file() {
	[ -s /mnt/data/opendot.before.tar ] && [ "$(sum /mnt/data/opendot/api.key)" = "$(sum "$KIT/stage/api.key")" ] && [ ! -e /mnt/data/opendot/ota ]
}

old_file() {
	[ -f /mnt/data/opendot.before.tar.new ] && [ "$(busybox ls -A /mnt/data/opendot)" = api.key ] &&
		busybox tar -xOf "$KIT/userdata-old.tar" opendot/api.key | busybox cmp - /mnt/data/opendot/api.key
}

provision_early() {
	attach
	refuse "no first backup yet" "userdata holds no first backup" baseline /tmp/none.tar
	cut_power "data 7 none" 12 provision "$KIT/stage" /tmp/opendot.tar
	finish "PHASE PASSED"
}

provision_late() {
	attach
	refuse "no first backup after the cut" "userdata holds no first backup" baseline /tmp/none.tar
	inside ro old_file
	cut_power "data 60 none" 12 provision "$KIT/stage" /tmp/opendot.tar
	busybox grep -q "saved the first backup of userdata/opendot" /tmp/out || bad "the cut came before the first backup"
	export_file opendot.tar /tmp/opendot.tar
	finish "PHASE PASSED"
}

checks() {
	nanddump --oob -s 0 -l 262144 -f /tmp/dump /dev/mtd7 > /dev/null 2>&1 || bad nanddump
	[ "$(busybox wc -c < /tmp/dump)" -eq $((64 * (4096 + 256))) ] || bad "nanddump has another length"
	ubinfo > /dev/null || bad ubinfo
	refuse "write before attach" "ubi0 is not attached" write boot_b "$KIT/fit-b" "$(sum "$KIT/fit-b")"
	fails "another unit" "this is another unit" attach "$(sum "$KIT/fit-b")"
	released
	run attach "" attach
	busybox grep -q "the unit is not confirmed, nothing can be written" /tmp/out || bad "attach does not name the missing unit"
	refuse "write without the unit" "the unit is not confirmed" write boot_b "$KIT/fit-b" "$(sum "$KIT/fit-b")"
	refuse "provision without the unit" "the unit is not confirmed" provision "$KIT/stage" /tmp/none.tar
	refuse "rollback without the unit" "the unit is not confirmed" rollback begin
	run detach "" detach
	released
	attach
	inside ro first_file
	busybox grep -q "sequence 7, active a, bootable ab" /tmp/out || bad "the old record was not read"
	outside
	wrong=$(sum "$KIT/fit-a")
	refuse "wrong hash" "does not have the expected SHA-256" write boot_b "$KIT/fit-b" "$wrong"
	refuse "the started slot" "slot a is the one U-Boot starts" write boot_a "$KIT/fit-a" "$wrong"
	refuse "the started system" "slot a is the one U-Boot starts" write system_a "$KIT/system-a" "$(sum "$KIT/system-a")"
	refuse "a system as boot" "is not a FIT" write boot_b "$KIT/system-b" "$(sum "$KIT/system-b")"
	refuse "a cut FIT" "is cut, its FIT has 6200001 bytes" write boot_b "$KIT/fit-cut" "$(sum "$KIT/fit-cut")"
	refuse "U-Boot as boot" "has the size of a U-Boot container" write boot_b "$KIT/uboot-new" "$(sum "$KIT/uboot-new")"
	refuse "a FIT as system" "is not a SquashFS" write system_b "$KIT/fit-b" "$(sum "$KIT/fit-b")"
	refuse "noise as system" "is not a SquashFS" write system_b "$KIT/system-noise" "$(sum "$KIT/system-noise")"
	refuse "a cut system" "is cut" write system_b "$KIT/system-cut" "$(sum "$KIT/system-cut")"
	refuse "bare U-Boot" "is not a packed container" write uboot_a "$KIT/uboot-bare" "$(sum "$KIT/uboot-bare")"
	no_container uboot-v1 uboot_a "declares anti-rollback-version 1 in /configurations/conf-1"
	no_container uboot-v3 uboot_a "declares anti-rollback-version 3 in /configurations/conf-1"
	no_container uboot-v3 uboot_b "declares anti-rollback-version 3 in /configurations/conf-1"
	no_container uboot-v258 uboot_a "declares anti-rollback-version 258 in /configurations/conf-1"
	no_container uboot-no-version uboot_a "has no anti-rollback-version in /configurations/conf-1"
	no_container uboot-no-version uboot_b "has no anti-rollback-version in /configurations/conf-1"
	no_container uboot-version-in-image uboot_a "has no anti-rollback-version in /configurations/conf-1"
	no_container uboot-second-v3 uboot_a "declares anti-rollback-version 3 in /configurations/conf-2"
	no_container uboot-second-none uboot_a "has no anti-rollback-version in /configurations/conf-2"
	no_container uboot-image-v3 uboot_a "declares anti-rollback-version 3 in /images/kernel-1"
	no_container uboot-other-name uboot_a "has no /configurations/conf-1"
	no_container uboot-long-version uboot_a "has an anti-rollback-version of 8 bytes"
	no_container uboot-twice uboot_a "declares anti-rollback-version 3 in /configurations/conf-1"
	no_container uboot-late uboot_a "has a damaged FIT property"
	no_container uboot-behind uboot_a "has data behind its FIT"
	no_container uboot-cut uboot_a "is cut, its FIT has"
	no_container uboot-structure uboot_a "has a damaged FIT structure"
	no_container uboot-noise uboot_a "REFUSED"
	refuse "uboot_b first" "uboot_a does not hold this file yet" write uboot_b "$KIT/uboot-new" "$(sum "$KIT/uboot-new")"
	for volume in $OUTSIDE userdata; do
		refuse "volume $volume" "REFUSED" write "$volume" "$KIT/tiny" "$(sum "$KIT/tiny")"
	done
	refuse "unknown volume" "there is no volume" write boot_c "$KIT/fit-b" "$(sum "$KIT/fit-b")"
	refuse "record for an unwritten slot" "record names build" write cache "$KIT/record-b" "$(sum "$KIT/record-b")"
	refuse "record before slot b" "record names build" write cache "$KIT/record-first" "$(sum "$KIT/record-first")"
	refuse "rollback without begin" "run first" rollback uboot_a "$KIT/uboot-old" "$(sum "$KIT/uboot-old")"
}

forward_b() {
	refuse "stage with a foreign file" "does not belong into" provision "$KIT/stage-foreign" /tmp/none.tar
	refuse "equal OTA keys" "are the same key" provision "$KIT/stage-same-key" /tmp/none.tar
	refuse "bad name" "name is not" provision "$KIT/stage-bad-name" /tmp/none.tar
	refuse "key already authorized" "already in techo5-linux/authorized_keys" provision "$KIT/stage-authorized" /tmp/none.tar
	refuse "key in the second list" "already in misc/echolocal/ssh/authorized_keys" provision "$KIT/stage-authorized-misc" /tmp/none.tar
	for name in stage-output stage-output-equals stage-ceiling; do
		refuse "$name" "playback is on hold" provision "$KIT/$name" /tmp/none.tar
	done
	odd="/mnt/data/techo5-linux/two
lines"
	inside rw busybox touch "$odd"
	refuse "a file name that cannot be listed" "techo5-linux cannot be read in full" provision "$KIT/stage" /tmp/none.tar
	inside rw rm "$odd"
	echo "another backup" > /tmp/other.tar
	refuse "another backup" "is not the first backup" provision "$KIT/stage" /tmp/other.tar
	[ "$(cat /tmp/other.tar)" = "another backup" ] || bad "the other backup was changed"
	refuse "baseline over a file" "already exists" baseline /tmp/other.tar
	first_backup "first backup after the cut" first.tar
	run provision 12 provision "$KIT/stage" /tmp/opendot.tar
	busybox grep -q "VERIFIED techo5-linux unchanged" /tmp/out || bad "techo5-linux was not compared"
	busybox grep -q "the first backup is kept and no other is made" /tmp/out || bad "provision does not name the first backup"
	busybox cmp /tmp/opendot.tar "$KIT/saved/opendot.tar" || bad "a repeated provision made another backup"
	settle
	run "provision again" 12 provision "$KIT/stage" /tmp/opendot.tar
	busybox cmp /tmp/opendot.tar "$KIT/saved/opendot.tar" || bad "a repeated provision changed the backup"
	settle
	first_backup "first backup after two more provisions" again.tar
	fill system_b system-b 10
	fill boot_b fit-b 8
	bytes=$(($(busybox wc -c < "$KIT/fit-b") - 1))
	fails "verify one byte short" "holds more than these $bytes bytes" verify boot_b "$bytes" "$(busybox head -c "$bytes" "$KIT/fit-b" | busybox sha256sum | busybox cut -c1-64)"
	fill system_b system-b ""
	fill cache record-first 11
	busybox grep -q "cache is empty, upd_marker 0" /tmp/out || bad "cache was not emptied first"
	decision 0 1
	decision 1 1 1 b100
	refuse "uboot_a before slot b is active" "the record must name slot b" write uboot_a "$KIT/uboot-new" "$(sum "$KIT/uboot-new")"
	outside
}

cut_cache() {
	attach
	refuse "sequence not higher" "is not above" write cache "$KIT/record-low" "$(sum "$KIT/record-low")"
	refuse "slot a with another build" "names build" write cache "$KIT/record-ab" "$(sum "$KIT/record-ab")"
	refuse "one damaged copy" "two identical valid records" write cache "$KIT/record-torn" "$(sum "$KIT/record-torn")"
	refuse "damaged CRC" "two identical valid records" write cache "$KIT/record-crc" "$(sum "$KIT/record-crc")"
	cut_power "vid 1 none" 11 write cache "$KIT/record-b" "$(sum "$KIT/record-b")"
	busybox grep -q "cache is empty, upd_marker 0" /tmp/out || bad "cache was not emptied first"
	finish "PHASE PASSED"
}

record_b() {
	attach
	busybox grep -q "no valid record, U-Boot starts slot a" /tmp/out || bad "the cut left a record"
	[ "$(busybox head -c "$(busybox wc -c < "$KIT/fit-old")" "$(node boot_a)" | busybox sha256sum | busybox cut -c1-64)" = "$(sum "$KIT/fit-old")" ] ||
		bad "slot a is not complete after the cut"
	decision 0 0
	fill cache record-b 11
	busybox grep -q "cache is empty, upd_marker 0" /tmp/out || bad "cache was not emptied first"
	decision 1 1
	refuse "slot b now" "slot b is the one U-Boot starts" write boot_b "$KIT/fit-b" "$(sum "$KIT/fit-b")"
	refuse "uboot_a with one slot" "both slots bootable" write uboot_a "$KIT/uboot-new" "$(sum "$KIT/uboot-new")"
	outside
	leave
}

forward_a() {
	attach
	fill system_a system-a 9
	refuse "a record while slot a is incomplete" "slot a is not complete" write cache "$KIT/record-late" "$(sum "$KIT/record-late")"
	fill boot_a fit-a 7
	fill cache record-ab 11
	decision 1 1
	decision 0 1 1 a100
	outside
	leave
}

uboot_first() {
	attach
	refuse "uboot_b before uboot_a" "uboot_a does not hold this file yet" write uboot_b "$KIT/uboot-new" "$(sum "$KIT/uboot-new")"
	fill uboot_a uboot-new 0
	block_two > /tmp/peb
	export_file uboot-a-peb /tmp/peb
	run "verify uboot_b" "" verify uboot_b "$(busybox wc -c < "$KIT/uboot-old")" "$(sum "$KIT/uboot-old")"
	outside
	leave
}

uboot_cut() {
	attach
	cut_power "data 100 part" 1 write uboot_b "$KIT/uboot-new" "$(sum "$KIT/uboot-new")"
	finish "PHASE PASSED"
}

uboot_second() {
	attach
	busybox grep -q "volume 1 uboot_b upd_marker 1" /tmp/out || bad "uboot_b has no update marker after the cut"
	refuse "uboot_a while uboot_b is torn" "uboot_a is the only copy" write uboot_a "$KIT/uboot-old" "$(sum "$KIT/uboot-old")"
	refuse "rollback while uboot_b is torn" "uboot_a is the only copy" rollback begin
	refuse "uboot_b with another file" "uboot_a does not hold this file yet" write uboot_b "$KIT/uboot-old" "$(sum "$KIT/uboot-old")"
	echo "DAMAGE block 2 of uboot_a while uboot_b is torn"
	echo "mark $(cat "$KIT/saved/uboot-a-peb") 9 127" > "$CTL" || bad mark
	refuse "uboot_b while both are damaged" "uboot_a does not hold this file yet" write uboot_b "$KIT/uboot-new" "$(sum "$KIT/uboot-new")"
	fill uboot_a uboot-new 0
	fill uboot_b uboot-new 1
	outside
	leave
}

rollback_cut() {
	attach
	run "rollback begin" "" rollback begin
	busybox grep -q "order: uboot_a, uboot_b, slot a, a record for slot a only, slot b, the saved cache, userdata" /tmp/out ||
		bad "the rollback has another order"
	for step in uboot_b:uboot-old system_a:system-old-a boot_a:fit-old cache:record-old-a system_b:system-old-b boot_b:fit-old cache:cache-old; do
		refuse "${step%:*} before uboot_a" "the next rollback step is uboot_a" rollback "${step%:*}" "$KIT/${step#*:}" "$(sum "$KIT/${step#*:}")"
	done
	refuse "userdata before uboot_a" "the next rollback step is uboot_a" rollback userdata "$KIT/saved/opendot.tar" "$(sum "$KIT/saved/opendot.tar")"
	refuse "forward write in a rollback" "a rollback is in progress" write system_a "$KIT/system-a" "$(sum "$KIT/system-a")"
	refuse "provision in a rollback" "a rollback is in progress" provision "$KIT/stage" /tmp/none.tar
	for name in uboot-v1 uboot-v3 uboot-no-version; do
		refuse "rollback of $name" "anti-rollback-version" rollback uboot_a "$KIT/$name" "$(sum "$KIT/$name")"
	done
	run "attach again" "" attach
	refuse "rollback step without the unit" "the unit is not confirmed" rollback uboot_a "$KIT/uboot-old" "$(sum "$KIT/uboot-old")"
	attach
	undo uboot_a uboot-old 0
	peb=$(block_two)
	echo "DAMAGE block 2 of uboot_a after its readback"
	echo "mark $peb 9 127" > "$CTL" || bad mark
	refuse "uboot_b while uboot_a does not read back" "uboot_a does not hold this file yet" rollback uboot_b "$KIT/uboot-old" "$(sum "$KIT/uboot-old")"
	echo "mark $peb 9 0" > "$CTL" || bad mark
	undo uboot_b uboot-old 1
	refuse "active slot first" "the next rollback step is system_a" rollback system_b "$KIT/system-old-b" "$(sum "$KIT/system-old-b")"
	undo system_a system-old-a 9
	cut_power "data 200 part" 7 rollback boot_a "$KIT/fit-old" "$(sum "$KIT/fit-old")"
	finish "PHASE PASSED"
}

rollback_cache() {
	attach
	run "rollback begin" "" rollback begin
	undo uboot_a uboot-old ""
	undo uboot_b uboot-old ""
	undo system_a system-old-a ""
	undo boot_a fit-old 7
	cut_power "vid 1 none" 11 rollback cache "$KIT/record-old-a" "$(sum "$KIT/record-old-a")"
	busybox grep -q "cache is empty, upd_marker 0" /tmp/out || bad "cache was not emptied first"
	finish "PHASE PASSED"
}

slot_b_first() {
	run "rollback begin" "" rollback begin
	busybox grep -q "order: uboot_a, uboot_b, slot b, a record for slot b only, slot a, the saved cache, userdata" /tmp/out ||
		bad "the rollback has another order"
	undo uboot_a uboot-old ""
	undo uboot_b uboot-old ""
	refuse "slot a first" "the next rollback step is system_b" rollback system_a "$KIT/system-old-a" "$(sum "$KIT/system-old-a")"
	undo system_b system-old-b "$1"
	undo boot_b fit-old "$2"
	refuse "a record for slot a" "this record must name slot b" rollback cache "$KIT/record-old-a" "$(sum "$KIT/record-old-a")"
	undo cache record-old-b 11
	decision 1 1
	undo system_a system-old-a ""
	undo boot_a fit-old ""
	undo cache cache-old 11
	decision 0 1
}

rollback_swap() {
	attach
	busybox grep -q "no valid record, U-Boot starts slot a" /tmp/out || bad "the cut left a record"
	decision 0 0
	slot_b_first 10 8
	cut_power "data 3 none" 12 rollback userdata "$KIT/saved/opendot.tar" "$(sum "$KIT/saved/opendot.tar")"
	finish "PHASE PASSED"
}

rollback_end() {
	attach
	inside ro torn_files
	first_backup "first backup after the cut" first.tar
	slot_b_first "" ""
	undo userdata saved/opendot.tar 12
	restored
	settle
	inside rw busybox touch /mnt/data/opendot.before.tar.new
	slot_b_first "" ""
	refuse "an empty backup without a first one" "userdata holds no first backup, and userdata/opendot differs" rollback userdata "$KIT/empty.tar" "$(sum "$KIT/empty.tar")"
	undo userdata saved/opendot.tar 12
	restored
	leave
}

no_directory() {
	[ ! -e /mnt/data/opendot ] && [ ! -e /mnt/data/opendot.before.tar ] && [ ! -e /mnt/data/opendot.before.tar.new ]
}

no_files() {
	attach
	inside rw rm -r /mnt/data/opendot
	inside rw busybox touch /mnt/data/opendot
	refuse "a file in place of the directory" "userdata/opendot is not a directory" provision "$KIT/stage" /tmp/none.tar
	inside rw rm /mnt/data/opendot
	cut_power "data 40 none" 12 provision "$KIT/stage" /tmp/opendot.tar
	busybox cmp /tmp/opendot.tar "$KIT/empty.tar" || bad "the backup of a missing directory is not empty"
	finish "PHASE PASSED"
}

no_files_end() {
	attach
	inside ro first_file
	run provision 12 provision "$KIT/stage" /tmp/opendot.tar
	busybox cmp /tmp/opendot.tar "$KIT/empty.tar" || bad "a repeated provision made another backup"
	settle
	slot_b_first "" ""
	refuse "a backup with files" "is not the first backup" rollback userdata "$KIT/saved/opendot.tar" "$(sum "$KIT/saved/opendot.tar")"
	undo userdata empty.tar 12
	busybox grep -q "rollback finished" /tmp/out || bad "the rollback did not finish"
	settle
	inside ro no_directory
	outside
	leave
}

torn_files() {
	[ -s /mnt/data/opendot.before.tar ] &&
		! busybox tar -xOf "$KIT/saved/opendot.tar" opendot/api.key | busybox cmp -s - /mnt/data/opendot/api.key
}

rollback_again() {
	attach
	busybox grep -q "active b, bootable ab" /tmp/out || bad "the record changed"
	decision 1 1
	run "slot b system" "" verify system_b "$(busybox wc -c < "$KIT/system-b")" "$(sum "$KIT/system-b")"
	run "slot b boot" "" verify boot_b "$(busybox wc -c < "$KIT/fit-b")" "$(sum "$KIT/fit-b")"
	run "rollback begin" "" rollback begin
	undo uboot_a uboot-old ""
	undo uboot_b uboot-old ""
	undo system_a system-old-a ""
	undo boot_a fit-old 7
	refuse "slot b before the record" "the next rollback step is cache only a" rollback system_b "$KIT/system-old-b" "$(sum "$KIT/system-old-b")"
	refuse "a record for slot b" "this record must name slot a" rollback cache "$KIT/record-old-b" "$(sum "$KIT/record-old-b")"
	undo cache record-old-a 11
	decision 0 1
	undo system_b system-old-b 10
	undo boot_b fit-old 8
	undo cache cache-old 11
	decision 0 1
	refuse "a tar of all userdata" "does not hold exactly the directory opendot" rollback userdata "$KIT/userdata-old.tar" "$(sum "$KIT/userdata-old.tar")"
	mkdir -p /tmp/other/opendot
	echo other > /tmp/other/opendot/api.key
	busybox tar -cf /tmp/other.tar -C /tmp/other opendot || bad "making another backup"
	refuse "another tar for userdata" "is not the first backup" rollback userdata /tmp/other.tar "$(sum /tmp/other.tar)"
	refuse "an empty backup for userdata" "is not the first backup" rollback userdata "$KIT/empty.tar" "$(sum "$KIT/empty.tar")"
	undo userdata saved/opendot.tar 12
	restored
	leave
}

phase=$(busybox sed -n 's/.*kit\.phase=\([a-z_]*\).*/\1/p' /proc/cmdline)
echo "KIT PHASE $phase"
case $phase in
prepare) prepare ;;
slot_b)
	checks
	forward_b
	leave
	;;
provision_early | provision_late | cut_cache | record_b | forward_a | uboot_first | uboot_cut | uboot_second | \
	rollback_cut | rollback_cache | rollback_swap | rollback_end | no_files | no_files_end | rollback_again) "$phase" ;;
*) bad "unknown phase $phase" ;;
esac
