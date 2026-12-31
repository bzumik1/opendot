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
	for pair in uboot_a:uboot-old uboot_b:uboot-old misc:misc-settled boot_a:fit-old boot_b:fit-old \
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
	no_container uboot-hash uboot_a "is damaged, /images/kernel-1/hash-1 is wrong"
	no_container uboot-noise uboot_a "REFUSED"
	no_container pair-a uboot_a "is half of a stamped pair, use: opendot-flash write-pair"
	no_container pair-b uboot_b "is half of a stamped pair, use: opendot-flash write-pair"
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
	refuse "uboot_a while uboot_b is torn" "uboot_a is the only sound loader, first write uboot_b" write uboot_a "$KIT/uboot-old" "$(sum "$KIT/uboot-old")"
	refuse "uboot_b with another file" "uboot_a does not hold this file yet" write uboot_b "$KIT/uboot-old" "$(sum "$KIT/uboot-old")"
	echo "DAMAGE block 2 of uboot_a while uboot_b is torn"
	echo "mark $(cat "$KIT/saved/uboot-a-peb") 9 127" > "$CTL" || bad mark
	refuse "uboot_b while both are damaged" "uboot_a does not hold this file yet" write uboot_b "$KIT/uboot-new" "$(sum "$KIT/uboot-new")"
	fill uboot_a uboot-new 0
	fill uboot_b uboot-new 1
	outside
	leave
}

pair() {
	PAIR="$KIT/$1 $(sum "$KIT/$1") $KIT/$2 $(sum "$KIT/$2")"
}

no_pair() {
	refuse "the pair $1 $2" "$3" write-pair "$KIT/$1" "$(sum "$KIT/$1")" "$KIT/$2" "$(sum "$KIT/$2")"
}

holding() {
	for entry; do
		run "${entry%:*} holds ${entry#*:}" "" verify "${entry%:*}" 1032192 "$(sum "$KIT/${entry#*:}")"
	done
}

pair_cut() {
	attach
	no_pair pair-b pair-a "is stamped for slot b, not for slot a"
	no_pair pair-a pair-a "is stamped for slot a, not for slot b"
	no_pair pair-a other-b "differ in more than the slot"
	no_pair pair-a later-b "are different builds"
	no_pair pair-a label-b "are different builds"
	no_pair pair-a uboot-new "uboot-new has no slot stamp"
	no_pair uboot-new uboot-new "uboot-new has no slot stamp"
	no_pair stamp-v3 pair-b "declares anti-rollback-version 3"
	no_pair stamp-letter pair-b "without a slot"
	no_pair stamp-zero pair-b "without a sequence"
	no_pair stamp-label pair-b "damaged label"
	no_pair stamp-id pair-b "whose id does not belong to this loader"
	no_pair stamp-twice pair-b "more than one slot stamp"
	no_pair stamp-hash pair-b "is damaged, /images/kernel-1/hash-1 is wrong"
	no_pair stamp-broken pair-b "is damaged, /images/kernel-1/hash-1 is wrong"
	no_pair stamp-no-hash pair-b "has no hash of its loader"
	no_pair stamp-outside pair-b "has a slot stamp outside its loader"
	no_pair stamp-second pair-b "foreign node /configurations/conf-2"
	no_pair stamp-fdt pair-b "foreign property /configurations/conf-1:fdt"
	no_pair stamp-image pair-b "not an ARM64 image"
	no_pair stamp-offset pair-b "foreign property /images/kernel-1:data-offset"
	no_pair stamp-md5 pair-b "a hash that is not sha256, sha1 or crc32"
	no_pair stamp-far-branch pair-b "does not begin with a branch into itself"
	refuse "a pair with a wrong hash" "does not have the expected SHA-256" write-pair \
		"$KIT/pair-a" "$(sum "$KIT/pair-a")" "$KIT/pair-b" "$(sum "$KIT/pair-a")"
	between
}

between() {
	pair pair-a pair-b
	cut_power "vid 5 none" 2147479551 write-pair $PAIR
	busybox grep -q "VERIFIED uboot_a" /tmp/out && ! busybox grep -q "VERIFIED uboot_b" /tmp/out || bad "the cut is not between the loaders"
	finish "PHASE PASSED"
}

pair_undo() {
	attach
	busybox grep -q "volume 1 uboot_b upd_marker 0" /tmp/out || bad "the cut came after the start of uboot_b"
	holding uboot_a:pair-a uboot_b:uboot-new
	pair pair-a pair-b
	fails "half a pair" "uboot_b does not hold this file" verify-pair $PAIR
	run "rollback begin" "" rollback begin
	busybox grep -q "order: uboot_a, uboot_b, slot a" /tmp/out || bad "the rollback has another order"
	undo uboot_a uboot-new 0
	undo uboot_b uboot-new ""
	busybox grep -q "next rollback step: system_a" /tmp/out || bad "the loaders are not rolled back"
	outside
	leave
}

pair_again() {
	attach
	between
}

pair_torn() {
	attach
	holding uboot_a:pair-a uboot_b:uboot-new
	pair pair-a pair-b
	cut_power "data 100 part" 1 write-pair $PAIR
	busybox grep -q "uboot_a already holds this file" /tmp/out || bad "uboot_a was written again"
	finish "PHASE PASSED"
}

pair_back() {
	attach
	busybox grep -q "volume 1 uboot_b upd_marker 1" /tmp/out || bad "uboot_b has no update marker after the cut"
	pair pair-a pair-b
	fails "a torn half" "uboot_b does not hold this file" verify-pair $PAIR
	pair older-a pair-b
	refuse "a pair whose uboot_b is another build" "are different builds" write-pair $PAIR
	run "rollback begin" "" rollback begin
	busybox grep -q "order: uboot_b, uboot_a, slot a" /tmp/out || bad "the rollback has another order"
	refuse "the only sound loader first" "the next rollback step is uboot_b" rollback uboot_a "$KIT/uboot-new" "$(sum "$KIT/uboot-new")"
	undo uboot_b uboot-new 1
	undo uboot_a uboot-new 0
	outside
	leave
}

pair_write() {
	attach
	pair pair-a pair-b
	run "write the pair" "0 1" write-pair $PAIR
	busybox grep -q "VERIFIED PAIR" /tmp/out || bad "the pair was not verified"
	pair pair-a pair-b
	run "verify the pair" "" verify-pair $PAIR
	pair pair-a pair-b
	run "write the pair again" "" write-pair $PAIR
	pair older-a older-b
	run "write another pair" "0 1" write-pair $PAIR
	refuse "one half alone" "use: opendot-flash write-pair" write uboot_b "$KIT/pair-b" "$(sum "$KIT/pair-b")"
	run "rollback begin" "" rollback begin
	pair pair-a pair-b
	refuse "a pair in a rollback" "a rollback is in progress" write-pair $PAIR
	refuse "the wrong half" "is stamped for slot b, not for slot a" rollback uboot_a "$KIT/pair-b" "$(sum "$KIT/pair-b")"
	undo uboot_a pair-a 0
	refuse "the half of another pair" "uboot_a does not hold the other half of this pair, the two loaders are different builds" \
		rollback uboot_b "$KIT/older-b" "$(sum "$KIT/older-b")"
	refuse "a loader without a stamp" "uboot_a does not hold this file yet" rollback uboot_b "$KIT/uboot-old" "$(sum "$KIT/uboot-old")"
	undo uboot_b pair-b 1
	pair pair-a pair-b
	run "verify the pair after the rollback" "" verify-pair $PAIR
	outside
	leave
}

put() {
	printf "$(echo "$3" | busybox sed 's/../\\x&/g')" | busybox dd of="$1" bs=1 seek="$2" conv=notrunc 2> /dev/null
}

get() {
	busybox tail -c "+$(($2 + 1))" "$1" | busybox head -c "$3" | busybox hexdump -v -e '1/1 "%02x"'
}

crc() {
	printf '%08x' $((0x$(busybox crc32) ^ 0xffffffff))
}

craft() {
	busybox cp "$1" "$2"
	ahead=$4
	if [ "$3" = none ]; then
		put "$2" 4960 00000000
	elif [ "$3" != keep ]; then
		put "$2" 4965 "$3"
	fi
	if [ "${5:-}" = copy ] || [ "$(get "$1" 2054 1)" = 01 ]; then
		busybox tail -c +4097 "$2" > /tmp/data
		busybox head -c 258048 /dev/zero | busybox tr '\0' '\377' > /tmp/erased
		used=$(busybox cmp -l /tmp/data /tmp/erased | busybox tail -n 1 | busybox awk '{ print $1 }')
		used=$(((used + 2047) / 2048 * 2048))
		put "$2" 2054 01
		put "$2" 2068 "$(printf '%08x' "$used")0000000000000000$(busybox head -c "$used" /tmp/data | crc)"
	fi
	if [ "${6:-}" = blank ]; then
		busybox head -c 4096 "$2" > /tmp/head
		busybox head -c 258048 /dev/zero | busybox tr '\0' '\377' | busybox cat /tmp/head - > "$2"
	fi
	put "$2" 2088 "$(printf '%016x' $((0x$(get "$2" 2088 8) + ahead)))"
	seal "$2"
}

seal() {
	put "$1" 2108 "$(busybox tail -c +2049 "$1" | busybox head -c 60 | crc)"
}

state() {
	mkdir -p /tmp/state
	busybox cp "$KIT/pair-a" /tmp/state/uboot_a
	busybox cp "$KIT/pair-b" /tmp/state/uboot_b
	busybox cp "$KIT/misc-settled" /tmp/state/misc
	busybox cp "$KIT/saved/state" /tmp/state/SHA256SUMS
	STATE="/tmp/state $(sum "$KIT/saved/state")"
}

restore() {
	run "bench restore" "$1" bench restore $STATE
	pair pair-a pair-b
	run "the pair is back" "" verify-pair $PAIR
	outside
}

raw_state() {
	run detach "" detach
	raw_look
}

raw_look() {
	run "block status" "" block status "$(unit)"
	[ "$(busybox grep -c ' misc 0 in block ' /tmp/out)" -eq 1 ] || bad "misc is not in one block"
	misc=$(busybox sed -n 's/.* misc 0 in block \([0-9]*\),.*/\1/p' /tmp/out)
	loader_b=$(busybox sed -n 's/.* uboot_b 0 in block \([0-9]*\),.*/\1/p' /tmp/out)
	front=$(busybox sed -n 's/.*next to misc: \([0-9]*\) in front.*/\1/p' /tmp/out)
	behind=$(busybox sed -n 's/.*in front of it, \([0-9]*\) behind.*/\1/p' /tmp/out)
	[ -n "$loader_b" ] && [ "$front" -lt "$misc" ] && [ "$misc" -lt "$behind" ] || bad "block status is not complete"
	rm -f /tmp/misc.raw
	run "save block $misc" "" block save "$(unit)" "$misc" /tmp/misc.raw
}

raw_write() {
	run "$1" "$2" block write "$(unit)" "$3" "$4" "$(sum "$4")" $STATE
	busybox awk -v peb="$3" '$1 == "erase" { n++ } $1 != "read" && $2 != peb { other = 1 } END { exit other || n != 1 }' "$LOG" ||
		bad "$1 touched another block"
}

no_block() {
	refuse "$1" "$2" block write "$(unit)" "$3" "$4" "$(sum "$4")" $STATE
}

record_is() {
	[ "$(get "$(node misc)" 864 8)" = "$1" ] || bad "misc has the record $(get "$(node misc)" 864 8), not $1"
	echo "OK UBI took the record $1"
}

bench_save() {
	attach
	refuse "a saved state that is not there" "is not a directory" bench break uboot_b "$KIT/pair-b-broken" "$(sum "$KIT/pair-b-broken")" /tmp/none "$(sum "$KIT/tiny")"
	run "bench save" "" bench save /tmp/state
	export_file state /tmp/state/SHA256SUMS
	for entry in uboot_a:pair-a uboot_b:pair-b misc:misc-settled; do
		busybox cmp "/tmp/state/${entry%:*}" "$KIT/${entry#*:}" || bad "the saved ${entry%:*} differs"
	done
	STATE="/tmp/state $(sum /tmp/state/SHA256SUMS)"
	refuse "bench save again" "already exists" bench save /tmp/state
	broken="$KIT/pair-b-broken $(sum "$KIT/pair-b-broken")"
	refuse "break the started loader" "misc starts slot a, only the other loader can be broken" \
		bench break uboot_a "$KIT/pair-a-broken" "$(sum "$KIT/pair-a-broken")" $STATE
	refuse "break with another build" "in exactly one byte" bench break uboot_b "$KIT/other-b" "$(sum "$KIT/other-b")" $STATE
	refuse "break misc" "only uboot_a or uboot_b" bench break misc $broken $STATE
	refuse "break with a wrong saved state" "is not the state that was saved" bench break uboot_b $broken /tmp/state "$(sum "$KIT/tiny")"
	busybox cp /tmp/state/misc /tmp/misc
	put /tmp/state/misc 9000 00
	refuse "a damaged saved state" "misc is damaged" bench restore $STATE
	busybox cp /tmp/misc /tmp/state/misc
	busybox sed 's/^.* idme_nand$/'"$(sum "$KIT/tiny")"'  idme_nand/' /tmp/state/SHA256SUMS > /tmp/sums
	busybox cp /tmp/state/SHA256SUMS /tmp/right
	busybox cp /tmp/sums /tmp/state/SHA256SUMS
	refuse "the saved state of another unit" "was saved on another unit" bench restore /tmp/state "$(sum /tmp/sums)"
	busybox cp /tmp/right /tmp/state/SHA256SUMS
	refuse "raw blocks while UBI is attached" "ubi0 is attached" block status "$(unit)"
	busybox head -c 262144 /dev/zero > /tmp/dump
	refuse "a raw write while UBI is attached" "ubi0 is attached" block write "$(unit)" 5 /tmp/dump "$(sum /tmp/dump)" $STATE
	run "rollback begin" "" rollback begin
	refuse "a bench check in a rollback" "a rollback is in progress" bench restore $STATE
	leave
}

raw_add() {
	attach
	state
	raw_state
	refuse "raw blocks of another unit" "this is another unit" block status "$(sum "$KIT/tiny")"
	craft /tmp/misc.raw /tmp/new.raw 8e1f 1
	craft /tmp/misc.raw /tmp/same.raw 8e1f 0
	craft /tmp/misc.raw /tmp/record.raw 9f9e 1
	craft /tmp/misc.raw /tmp/far.raw 8e1f 1001
	busybox cp /tmp/new.raw /tmp/outside.raw
	put /tmp/outside.raw 9000 00
	busybox cp /tmp/new.raw /tmp/header.raw
	put /tmp/header.raw 2108 00000000
	busybox cp /tmp/new.raw /tmp/volume.raw
	put /tmp/volume.raw 2056 00000004
	seal /tmp/volume.raw
	no_block "a record that is no bench check" "the record 9f9e is not one of the bench checks" "$behind" /tmp/record.raw
	no_block "a change outside the record" "changes misc outside the record" "$behind" /tmp/outside.raw
	no_block "a damaged header" "has no valid UBI volume header" "$behind" /tmp/header.raw
	no_block "a block of idme_nand" "does not belong to misc, uboot_a or uboot_b" "$behind" /tmp/volume.raw
	no_block "a far sequence number" "the sequence number must be 0 to 1000" "$behind" /tmp/far.raw
	no_block "the same sequence number twice" "an added block needs a higher sequence number" "$behind" /tmp/same.raw
	no_block "a block in use" "is not free" "$loader_b" /tmp/new.raw
	refuse "save another volume" "does not belong to misc" block save "$(unit)" "$front" /tmp/none.raw
	raw_write "a newer misc behind the old one" 6 "$behind" /tmp/new.raw
	refuse "a third misc" "is 2 times in the NAND, not once" block write "$(unit)" "$front" /tmp/new.raw "$(sum /tmp/new.raw)" $STATE
	attach
	record_is 00414242018e1f00
	restore 6
	raw_state
	craft /tmp/misc.raw /tmp/new.raw 8e1f 1
	raw_write "a newer misc in front of the old one" 6 "$front" /tmp/new.raw
	attach
	record_is 00414242018e1f00
	restore 6
	leave
}

raw_copy() {
	attach
	state
	raw_state
	craft /tmp/misc.raw /tmp/blank.raw keep 1 copy blank
	raw_write "a newer blank misc with the copy flag in front" "" "$front" /tmp/blank.raw
	attach
	outside
	raw_state
	craft /tmp/misc.raw /tmp/copied.raw keep 0 copy
	busybox cp /tmp/copied.raw /tmp/checksum.raw
	put /tmp/checksum.raw 2080 00000000
	seal /tmp/checksum.raw
	no_block "a wrong data checksum" "has a wrong checksum of its data" "$misc" /tmp/checksum.raw
	raw_write "misc with the copy flag" 6 "$misc" /tmp/copied.raw
	run "save a block of uboot_b" "" block save "$(unit)" "$loader_b" /tmp/loader.raw
	craft /tmp/loader.raw /tmp/copied-b.raw keep 0 copy
	busybox cp /tmp/loader.raw /tmp/data-b.raw
	put /tmp/data-b.raw 90000 00
	no_block "other data in a loader" "the data of a loader block must stay as it is" "$loader_b" /tmp/data-b.raw
	craft /tmp/loader.raw /tmp/later-b.raw keep 1
	no_block "a second block of a loader" "can only be replaced in place" "$behind" /tmp/later-b.raw
	raw_write "uboot_b with the copy flag" 1 "$loader_b" /tmp/copied-b.raw
	run "block status" "" block status "$(unit)"
	[ "$(busybox grep -c 'copy flag 01' /tmp/out)" -eq 2 ] && busybox grep -q "uboot_b is sound" /tmp/out || bad "the copy flags are not there"
	attach
	outside
	restore ""
	leave
}

raw_break() {
	attach
	state
	run "break uboot_b" 1 bench break uboot_b "$KIT/pair-b-broken" "$(sum "$KIT/pair-b-broken")" $STATE
	run "break uboot_b again" "" bench break uboot_b "$KIT/pair-b-broken" "$(sum "$KIT/pair-b-broken")" $STATE
	raw_state
	busybox grep -q "SAVED block" /tmp/out || bad "misc was not saved"
	craft /tmp/misc.raw /tmp/new.raw 1f8e 1
	no_block "arm slot a without a way back" "needs a sound uboot_b as the way back" "$misc" /tmp/new.raw
	craft /tmp/misc.raw /tmp/new.raw 0000 1
	no_block "no priorities with a broken loader" "needs two sound loaders" "$misc" /tmp/new.raw
	craft /tmp/misc.raw /tmp/new.raw 8e1f 1
	raw_write "arm the broken slot b" 6 "$misc" /tmp/new.raw
	attach
	record_is 00414242018e1f00
	refuse "save an armed state" "uboot_b is not a sound loader" bench save /tmp/armed
	restore "1 6"
	run "break uboot_b for the cut" 1 bench break uboot_b "$KIT/pair-b-broken" "$(sum "$KIT/pair-b-broken")" $STATE
	raw_state
	craft /tmp/misc.raw /tmp/new.raw 8e1f 1
	cut_power "data 1 none" 6 block write "$(unit)" "$misc" /tmp/new.raw "$(sum /tmp/new.raw)" $STATE
	finish "PHASE PASSED"
}

raw_restore() {
	attach
	state
	refuse "save a torn state" "uboot_b is not a sound loader" bench save /tmp/torn
	restore "1 6"
	raw_state
	craft /tmp/misc.raw /tmp/new.raw 8e1f 1
	quiet
	echo "arm fail erase 1 none 1 -1" > "$CTL" || bad arm
	fails "an erase error in misc" "block $misc cannot be erased" block write "$(unit)" "$misc" /tmp/new.raw "$(sum /tmp/new.raw)" $STATE
	busybox awk '$1 != "read" && $1 != "erase" { exit 1 }' "$LOG" || bad "something was written after the failed erase"
	quiet
	echo "arm fail ec 1 none 1 -1" > "$CTL" || bad arm
	fails "a write error in misc" "writing page 0 of block $misc" block write "$(unit)" "$misc" /tmp/new.raw "$(sum /tmp/new.raw)" $STATE
	busybox awk -v peb="$misc" '$1 != "read" && $2 != peb { exit 1 }' "$LOG" || bad "the failed write touched another block"
	run "status without misc" "" attach "$(unit)"
	restore 6
	raw_state
	craft /tmp/misc.raw /tmp/new.raw none 1
	raw_write "misc without a record" 6 "$misc" /tmp/new.raw
	attach
	record_is 00000000018f8e00
	restore 6
	leave
}

raw_first() {
	attach
	state
	busybox cp "$KIT/misc-settled" /tmp/committed
	put /tmp/committed 869 8e8f
	ubiupdatevol "$(node misc)" /tmp/committed || bad "committing slot b"
	run "bench save with slot b committed" "" bench save /tmp/second
	STATE="/tmp/second $(sum /tmp/second/SHA256SUMS)"
	refuse "break the committed loader" "misc starts slot b" bench break uboot_b "$KIT/pair-b-broken" "$(sum "$KIT/pair-b-broken")" $STATE
	run "break uboot_a" 0 bench break uboot_a "$KIT/pair-a-broken" "$(sum "$KIT/pair-a-broken")" $STATE
	raw_state
	craft /tmp/misc.raw /tmp/new.raw 8e1f 1
	no_block "arm slot b without a way back" "needs a sound uboot_a as the way back" "$misc" /tmp/new.raw
	craft /tmp/misc.raw /tmp/new.raw 1f8e 1
	raw_write "arm the broken slot a" 6 "$misc" /tmp/new.raw
	attach
	record_is 00414242011f8e00
	run "bench restore" "0 6" bench restore $STATE
	record_is 00414242018e8f00
	raw_state
	craft /tmp/misc.raw /tmp/new.raw 0000 1
	raw_write "two empty slots in the record" 6 "$misc" /tmp/new.raw
	attach
	state
	restore 6
	leave
}

table_look() {
	run detach "" detach
	run "table status" "" table status "$(unit)"
	for each in 0 1; do
		[ "$(busybox grep -c "volume table $each in block " /tmp/out)" -eq 1 ] || bad "volume table $each is not in one block"
	done
}

table_block() {
	busybox sed -n "s/.*volume table $1 in block \([0-9]*\),.*/\1/p" /tmp/out
}

table_free() {
	busybox sed -n "s/.*next to volume table $1: \([0-9a-z]*\) in front of it, \([0-9a-z]*\) behind.*/\\$2/p" /tmp/out
}

table_newer() {
	lnum=$1
	kind=$2
	live=$(table_block "$lnum")
	case $3 in front) target=$(table_free "$lnum" 1) ;; behind) target=$(table_free "$lnum" 2) ;; esac
	[ "$target" != none ] || bad "there is no free block $3 of block $live"
	run "a newer $kind copy of volume table $lnum $3" "" table add "$(unit)" "$lnum" "$kind" "$3"
	busybox grep -q "block in use $live, written to block $target\$" /tmp/out || bad "another block was taken"
	table_only
	refuse "a third copy" "is 2 times in the NAND, not once" table add "$(unit)" "$lnum" "$kind" "$3"
}

table_only() {
	busybox awk -v peb="$target" '$1 == "erase" { n++ } $1 != "read" && $2 != peb { other = 1 } END { exit other || n != 1 }' "$LOG" ||
		bad "another block was touched"
}

table_round() {
	table_newer "$@"
	attach
	outside
	run "the pair is still there" "" verify-pair $PAIR
	table_look
	now=$(table_block "$lnum")
	case $kind in
	whole) [ "$now" = "$target" ] || bad "UBI has block $now instead of the newer whole copy" ;;
	torn) [ "$now" = "$live" ] || bad "UBI has block $now instead of the old copy" ;;
	esac
	echo "OK UBI took the right copy of volume table $lnum"
}

table_back() {
	table_newer "$@"
	refuse "drop a copy of the other table block" "is 2 times in the NAND, not once" table drop "$(unit)" $((1 - lnum))
	run "drop the newer $kind copy" "" table drop "$(unit)" "$lnum"
	table_only
	refuse "drop the only copy" "has no second copy" table drop "$(unit)" "$lnum"
	run "table status" "" table status "$(unit)"
	[ "$(table_block "$lnum")" = "$live" ] || bad "the old copy is not there"
	attach
	outside
	run "the pair is still there" "" verify-pair $PAIR
	busybox sleep 10
	table_look
	[ "$(table_block "$lnum")" = "$live" ] || bad "UBI has another block than the old copy"
	case $3 in front) again=$(table_free "$lnum" 1) ;; behind) again=$(table_free "$lnum" 2) ;; esac
	[ "$again" = "$target" ] || bad "block $target did not get its header back"
	echo "OK the old copy of volume table $lnum is back"
}

raw_table() {
	attach
	state
	pair pair-a pair-b
	refuse "the volume table while UBI is attached" "ubi0 is attached" table status "$(unit)"
	run detach "" detach
	refuse "the volume table of another unit" "this is another unit" table add "$(sum "$KIT/tiny")" 0 whole behind
	attach
	table_look
	table_round 0 whole behind
	table_round 0 torn front
	table_round 1 whole front
	table_round 1 torn behind
	table_back 0 whole front
	table_back 1 torn behind
	refuse "drop in another unit" "this is another unit" table drop "$(sum "$KIT/tiny")" 0
	quiet
	echo "arm fail ec 1 none 1 -1" > "$CTL" || bad arm
	fails "a write error in the volume table" "do not attach UBI, run first: opendot-flash table drop" table add "$(unit)" 0 whole front
	refuse "drop after the write error" "has no second copy" table drop "$(unit)" 0
	attach
	table_look
	live=$(table_block 0)
	target=$(table_free 0 2)
	quiet
	echo "arm fail data 3 none 1 -1" > "$CTL" || bad arm
	fails "a write error in the data of the volume table" "do not attach UBI, run first: opendot-flash table drop" table add "$(unit)" 0 whole behind
	run "drop the half written copy" "" table drop "$(unit)" 0
	table_only
	attach
	table_look
	[ "$(table_block 0)" = "$live" ] || bad "the old copy is not there after the write error"
	table_newer 0 torn behind
	busybox dd if=/dev/zero of=/dev/mtd7 bs=4096 seek=$((target * 64 + 1)) count=1 conv=notrunc 2> /dev/null || bad "changing the table of the newer copy"
	refuse "drop a copy with another table" "was not made by table add" table drop "$(unit)" 0
	attach
	table_look
	[ "$(table_block 0)" = "$live" ] || bad "UBI took a copy with a wrong checksum"
	table_newer 0 whole behind
	busybox dd if=/dev/zero of=/dev/mtd7 bs=4096 seek=$((target * 64 + 10)) count=1 conv=notrunc 2> /dev/null || bad "changing the newer copy"
	refuse "drop a copy with other data" "was not made by table add" table drop "$(unit)" 0
	attach
	busybox cat "$(node misc)" > /tmp/misc.kept
	busybox cp /tmp/misc.kept /tmp/unsettled
	put /tmp/unsettled 869 8e1f
	ubiupdatevol "$(node misc)" /tmp/unsettled || bad "leaving a slot that is not successful"
	run detach "" detach
	refuse "a volume table with a record that is not settled" "misc starts slot b, which is not marked successful" table add "$(unit)" 0 whole behind
	attach
	ubiupdatevol "$(node misc)" /tmp/misc.kept || bad "restoring misc"
	table_look
	attach
	run "rollback begin" "" rollback begin
	run detach "" detach
	refuse "a volume table in a rollback" "a rollback is in progress" table add "$(unit)" 0 whole behind
	refuse "drop in a rollback" "a rollback is in progress" table drop "$(unit)" 0
	finish "PHASE PASSED"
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

capacity() {
	case $1 in
	boot_?) echo 13676544 ;;
	system_?) echo 131088384 ;;
	cache) echo 5160960 ;;
	uboot_?) echo 1032192 ;;
	esac
}

factory_content() {
	case $1 in
	system_?)
		i=0
		while [ "$i" -lt 126 ]; do
			echo "$1 $i"
			cat "$KIT/factory-noise"
			i=$((i + 1))
		done 2> /dev/null | busybox head -c "$(capacity "$1")"
		;;
	*)
		fixture=factory-$(echo "$1" | busybox tr _ -)
		{
			cat "$KIT/$fixture"
			busybox tr '\000' '\377' < /dev/zero
		} 2> /dev/null | busybox head -c "$(capacity "$1")"
		;;
	esac
}

listed() {
	busybox awk -v name="$1.bin" '$2 == name { print $1 }' /tmp/saved/SHA256SUMS
}

factory_saved() {
	mkdir -p /tmp/saved
	busybox mount -t tmpfs -o size=200m tmpfs /tmp/saved || bad "no room for the saved files"
	busybox cp "$KIT/saved/factory-sums" /tmp/saved/SHA256SUMS
	for name in uboot_a uboot_b; do
		factory_content "$name" > "/tmp/saved/$name.bin"
	done
	LIST="/tmp/saved/SHA256SUMS $(sum /tmp/saved/SHA256SUMS)"
}

give() {
	factory_content "$1" > "/tmp/saved/$1.bin"
	[ "$(sum "/tmp/saved/$1.bin")" = "$(listed "$1")" ] || bad "the file made for $1 is not the saved one"
}

back() {
	give "$1"
	run "rollback $1" "$2" rollback "$1" "/tmp/saved/$1.bin" "$(listed "$1")"
	busybox grep -q "VERIFIED $1" /tmp/out || bad "$1 was not verified"
	case $1 in uboot_?) ;; *) rm "/tmp/saved/$1.bin" ;; esac
}

bulk() {
	echo "RUN rollback $1 with the whole volume: opendot-flash rollback $1"
	give "$1"
	opendot-flash rollback "$1" "/tmp/saved/$1.bin" "$(listed "$1")" > /tmp/out 2>&1
	code=$?
	cat /tmp/out
	[ "$code" -eq 0 ] || bad "rollback $1 returned $code"
	busybox grep -q "VERIFIED $1 $(capacity "$1") bytes" /tmp/out || bad "$1 was not verified"
	rm "/tmp/saved/$1.bin"
	settle
}

vol_writes() {
	busybox awk '$1 == "data" && $5 == 12' "$LOG" | busybox wc -l
}

access_whole_or_absent() {
	held=/mnt/data/techo5-linux
	if [ ! -e "$held" ]; then
		echo "OK no techo5-linux after the cut"
		return 0
	fi
	for name in wpa_supplicant.conf authorized_keys wlan-mac; do
		busybox cmp "$held/$name" "$KIT/access/$name" || return 1
	done
	busybox cmp "$held/dropbear/dropbear_ed25519_host_key" "$KIT/access/dropbear_ed25519_host_key" || return 1
	echo "OK the whole techo5-linux after the cut"
}

factory_volumes() {
	contents "uboot_a uboot_b boot_a boot_b system_a system_b cache"
}

factory_prepare() {
	attach
	for name in uboot_a uboot_b boot_a boot_b cache; do
		factory_content "$name" > /tmp/file
		ubiupdatevol "$(node "$name")" /tmp/file || bad "preparing $name"
	done
	rm /tmp/file
	for name in system_a system_b; do
		factory_content "$name" | ubiupdatevol -s "$(capacity "$name")" "$(node "$name")" - || bad "preparing $name"
	done
	ubiupdatevol -t "$(node userdata)" || bad "emptying userdata"
	settle
	refuse "userdata that is an empty volume" "userdata does not mount read-only, it may never have been formatted" access "$KIT/access"
	refuse "access undo of an empty volume" "userdata does not mount read-only" access undo "$KIT/access"
	refuse "access check of an empty volume" "userdata does not mount read-only" access check
	mkdir -p /mnt/data
	busybox mount -t ubifs ubi0:userdata /mnt/data || bad "formatting userdata"
	mkdir -p /mnt/data/stock/settings /mnt/data/misc
	busybox cp "$KIT/factory-noise" /mnt/data/stock/database
	echo "factory setting" > /mnt/data/stock/settings/region
	busybox ln -s ../database /mnt/data/stock/settings/link
	chmod 0750 /mnt/data/stock/settings
	busybox umount /mnt/data || bad "unmounting userdata"
	factory_volumes > /tmp/before
	listing > /tmp/files
	busybox awk '{ print $2 "  " $1 ".bin" }' /tmp/before > /tmp/volumes
	for name in boot_a boot_b system_a system_b cache uboot_a uboot_b; do
		busybox grep "  ${name}[.]bin\$" /tmp/volumes || bad "no hash of $name"
	done > /tmp/sums
	printf 'opendot-save %s' "$(unit)" | busybox sha256sum | busybox cut -c1-64 > /tmp/unit
	echo "$(sum /tmp/unit)  unit" >> /tmp/sums
	for name in uboot_a uboot_b boot_a boot_b system_a system_b cache; do
		[ "$(factory_content "$name" | busybox sha256sum | busybox cut -c1-64)" = "$(busybox awk -v name="$name" '$1 == name { print $2 }' /tmp/before)" ] ||
			bad "$name does not read back as made"
	done
	export_file factory-before /tmp/before
	export_file factory-files /tmp/files
	export_file factory-sums /tmp/sums
	outside
	leave
}

factory_access_cut() {
	attach
	run "attach again" "" attach
	refuse "access without the unit" "the unit is not confirmed" access "$KIT/access"
	refuse "access check without the unit" "the unit is not confirmed" access check
	attach
	run "access check" "" access check
	refuse "access with a foreign file" "does not belong into userdata/techo5-linux" access "$KIT/access-foreign"
	refuse "access without a folder" "is not a directory" access "$KIT/nothing"
	cut_power "data 1 none" 12 access "$KIT/access"
	finish "PHASE PASSED"
}

factory_access_late() {
	attach
	inside ro access_whole_or_absent
	cut_power "data 6 part" 12 access "$KIT/access"
	finish "PHASE PASSED"
}

factory_forward() {
	attach
	inside ro access_whole_or_absent
	run access 12 access "$KIT/access"
	echo "NOTE access wrote $(vol_writes) pages of userdata"
	for file in wpa_supplicant.conf authorized_keys dropbear/dropbear_ed25519_host_key wlan-mac; do
		busybox grep -qx "opendot-flash: VERIFIED userdata/techo5-linux/$file" /tmp/out || bad "$file was not verified"
	done
	busybox grep -q "VERIFIED the rest of userdata unchanged" /tmp/out || bad "the rest of userdata was not compared"
	settle
	run "access again" "" access "$KIT/access"
	busybox grep -q "already holds these files, not written again" /tmp/out || bad "access did not find its own files"
	refuse "access with other files" "does not hold exactly these files" access "$KIT/access-other"
	refuse "access undo with other files" "does not hold exactly the files of" access undo "$KIT/access-other"
	refuse "access check with the access files" "userdata already holds techo5-linux" access check
	run provision 12 provision "$KIT/stage" /tmp/opendot.tar
	busybox cmp /tmp/opendot.tar "$KIT/empty.tar" || bad "the first backup of a new unit is not empty"
	busybox grep -q "VERIFIED techo5-linux unchanged" /tmp/out || bad "techo5-linux was not compared"
	settle
	refuse "access undo too early" "userdata still holds opendot or its first backup" access undo "$KIT/access"
	refuse "access check after provision" "userdata already holds opendot" access check
	run "status of a new unit" "" status
	fill system_b system-b 10
	fill boot_b fit-b 8
	fill cache factory-record-b 11
	decision 1 1
	settle
	fill system_a system-a 9
	fill boot_a fit-a 7
	fill cache factory-record-ab 11
	decision 1 1
	decision 0 1 1 a100
	pair pair-a pair-b
	run "write-pair on a new unit" "0 1" write-pair $PAIR
	run "verify-pair" "" verify-pair $PAIR
	outside
	leave
}

factory_back_cut() {
	attach
	factory_saved
	mkdir -p /tmp/other /tmp/v3
	busybox sed "s/^.*  unit\$/$(sum "$KIT/fit-a")  unit/" /tmp/saved/SHA256SUMS > /tmp/other/SHA256SUMS
	refuse "the list of another unit" "was saved on another unit" rollback factory /tmp/other/SHA256SUMS "$(sum /tmp/other/SHA256SUMS)"
	refuse "another hash of the list" "does not have the expected SHA-256" rollback factory /tmp/saved/SHA256SUMS "$(sum "$KIT/fit-a")"
	busybox cp /tmp/saved/uboot_a.bin /tmp/v3/uboot_a.bin
	{
		cat "$KIT/uboot-v3"
		busybox tr '\000' '\377' < /dev/zero
	} 2> /dev/null | busybox head -c "$(capacity uboot_b)" > /tmp/v3/uboot_b.bin
	busybox sed "s/^.*  uboot_b[.]bin\$/$(sum /tmp/v3/uboot_b.bin)  uboot_b.bin/" /tmp/saved/SHA256SUMS > /tmp/v3/SHA256SUMS
	refuse "a loader with version 3 in the list" "declares anti-rollback-version 3" rollback factory /tmp/v3/SHA256SUMS "$(sum /tmp/v3/SHA256SUMS)"
	run "rollback factory" "" rollback factory $LIST
	busybox grep -q "factory rollback order: system_b, boot_b, system_a, boot_a, the saved cache, uboot_b, uboot_a, userdata" /tmp/out ||
		bad "the factory rollback has another order"
	refuse "rollback factory twice" "a rollback is already in progress" rollback factory $LIST
	refuse "access in a rollback" "a rollback is in progress" access "$KIT/access"
	refuse "access undo in a rollback" "a rollback is in progress" access undo "$KIT/access"
	refuse "provision in a rollback" "a rollback is in progress" provision "$KIT/stage" /tmp/none.tar
	give boot_a
	refuse "a loader before the systems" "the next rollback step is system_b" rollback uboot_a /tmp/saved/uboot_a.bin "$(listed uboot_a)"
	refuse "the hash of another volume" "the list has another SHA-256 for system_b" rollback system_b /tmp/saved/boot_a.bin "$(listed boot_a)"
	refuse "a short file" "bytes, not the 131088384 of system_b" rollback system_b /tmp/saved/boot_a.bin "$(listed system_b)"
	bulk system_b
	refuse "the wrong file of the right size" "does not have the SHA-256 that the list has for boot_b" rollback boot_b /tmp/saved/boot_a.bin "$(listed boot_b)"
	rm /tmp/saved/boot_a.bin
	back boot_b 8
	give system_a
	cut_power "data 2000 part" 9 rollback system_a /tmp/saved/system_a.bin "$(listed system_a)"
	finish "PHASE PASSED"
}

again() {
	bulk system_b
	busybox grep -q "system_b already holds this file, not written again" /tmp/out || bad "system_b was written twice"
	back boot_b ""
	busybox grep -q "boot_b already holds this file, not written again" /tmp/out || bad "boot_b was written twice"
}

factory_order() {
	busybox grep -q "factory rollback order: system_b, boot_b, system_a, boot_a, the saved cache, $1, $2, userdata" /tmp/out ||
		bad "the factory rollback has another order"
}

cut_loader() {
	give "$1"
	cut_power "data 100 part" "$2" rollback "$1" "/tmp/saved/$1.bin" "$(listed "$1")"
	finish "PHASE PASSED"
}

factory_loader_b() {
	attach
	busybox grep -q "system_a upd_marker 1" /tmp/out || bad "system_a has no update marker after the cut"
	factory_saved
	refuse "a step after a restart" "run first" rollback system_a /tmp/saved/uboot_a.bin "$(listed uboot_a)"
	run "rollback factory again" "" rollback factory $LIST
	factory_order uboot_b uboot_a
	again
	bulk system_a
	back boot_a 7
	back cache 11
	cut_loader uboot_b 1
}

factory_loader_a() {
	attach
	busybox grep -q "uboot_b upd_marker 1" /tmp/out || bad "uboot_b has no update marker after the cut"
	factory_saved
	run "rollback factory with a torn uboot_b" "" rollback factory $LIST
	factory_order uboot_b uboot_a
	again
	bulk system_a
	back boot_a ""
	back cache 11
	back uboot_b 1
	cut_loader uboot_a 0
}

factory_back() {
	attach
	busybox grep -q "uboot_a upd_marker 1" /tmp/out || bad "uboot_a has no update marker after the cut"
	factory_saved
	run "rollback factory with a torn uboot_a" "" rollback factory $LIST
	factory_order uboot_a uboot_b
	again
	bulk system_a
	back boot_a ""
	back cache 11
	refuse "the only sound loader first" "the next rollback step is uboot_a" rollback uboot_b /tmp/saved/uboot_b.bin "$(listed uboot_b)"
	back uboot_a 0
	back uboot_b ""
	undo userdata empty.tar 12
	busybox grep -q "rollback finished" /tmp/out || bad "the rollback did not finish"
	busybox grep -q "now remove the access files: opendot-flash access undo" /tmp/out || bad "access undo is not named"
	settle
	cut_power "data 7 part" 12 access undo "$KIT/access"
	finish "PHASE PASSED"
}

half_removed() {
	left=/mnt/data/techo5-linux.new
	[ ! -e /mnt/data/techo5-linux ] && [ -f "$left/authorized_keys" ] && rm "$left/wpa_supplicant.conf" || return 1
	echo "OK a renamed techo5-linux after the cut, now without one of its files"
}

factory_undo() {
	attach
	inside rw half_removed
	run "access undo" 12 access undo "$KIT/access"
	busybox grep -q "VERIFIED userdata has no techo5-linux" /tmp/out || bad "techo5-linux is not gone"
	settle
	run "access undo again" "" access undo "$KIT/access"
	factory_volumes > /tmp/after
	busybox cmp /tmp/after "$KIT/saved/factory-before" || bad "the volumes are not as on the new unit"
	listing > /tmp/files
	busybox cmp /tmp/files "$KIT/saved/factory-files" || bad "userdata is not as on the new unit"
	echo "OK all seven volumes and all files are as on the new unit"
	outside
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
	pair_cut | pair_undo | pair_again | pair_torn | pair_back | pair_write | \
	bench_save | raw_add | raw_copy | raw_break | raw_restore | raw_first | raw_table | \
	rollback_cut | rollback_cache | rollback_swap | rollback_end | no_files | no_files_end | rollback_again | \
	factory_prepare | factory_access_cut | factory_access_late | factory_forward | factory_back_cut | \
		factory_loader_b | factory_loader_a | factory_back | factory_undo) "$phase" ;;
*) bad "unknown phase $phase" ;;
esac
