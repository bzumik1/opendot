#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu
umask 077
export LC_ALL=C

MTD=/sys/class/mtd
UBI=/sys/class/ubi
RUN=/run/opendot-flash
STATE=$RUN/rollback
MNT=$RUN/userdata
UNIT=$RUN/unit
BASELINE=$MNT/opendot.before.tar
LEB=258048
RECORD_BYTES=$((2 * LEB))
CACHE_BYTES=$((20 * LEB))
VOLUMES="uboot_a:0:4 uboot_b:1:4 tee1:2:3 tee2:3:3 idme_nand:4:1 persist:5:20 misc:6:1
boot_a:7:53 boot_b:8:53 system_a:9:508 system_b:10:508 cache:11:20 userdata:12:791
mcupm_a:13:2 mcupm_b:14:2 scp_a:15:5 scp_b:16:5"
OTA_FILES="approver.pub control.pub controller.pub device.seed install.pub"

say() {
	echo "opendot-flash: $*"
}

die() {
	echo "opendot-flash: REFUSED: $*" >&2
	exit 1
}

broken() {
	echo "opendot-flash: FAILED: $*" >&2
	exit 1
}

usage() {
	cat >&2 << 'EOF'
usage: opendot-flash attach [UNIT_SHA256]
       opendot-flash status
       opendot-flash write VOLUME FILE SHA256
       opendot-flash verify VOLUME BYTES SHA256
       opendot-flash rollback begin
       opendot-flash rollback VOLUME FILE SHA256
       opendot-flash rollback userdata BACKUP_TAR SHA256
       opendot-flash provision STAGE_DIR BACKUP_TAR
       opendot-flash baseline NEW_BACKUP_TAR
       opendot-flash detach
EOF
	exit 2
}

value() {
	cat "$1" 2> /dev/null || echo missing
}

digest() {
	busybox sha256sum | busybox cut -c1-64
}

sha_ok() {
	[ "${#1}" -eq 64 ] || die "a SHA-256 has 64 digits"
	case $1 in *[!0-9a-f]*) die "a SHA-256 has only lowercase hex digits" ;; esac
}

size_of() {
	busybox wc -c < "$1" | busybox tr -d ' '
}

mtd_gate() {
	n=0
	for dir in "$MTD"/mtd*; do
		case ${dir##*/mtd} in *[!0-9]*) continue ;; esac
		n=$((n + 1))
	done
	[ "$n" -eq 8 ] || die "$n MTD devices instead of 8"
	for n in 0 1 2 3 4 5 6; do
		[ "$(value "$MTD/mtd$n/flags")" = 0x0 ] || die "mtd$n is writable"
	done
	[ "$(value "$MTD/mtd7/flags")" = 0x400 ] || die "mtd7 does not have the flags 0x400"
	[ "$(value "$MTD/mtd7/name")" = ubi0 ] || die "mtd7 is not the partition ubi0"
	[ ! -e "$UBI/opendot_guard" ] || die "this kernel has the slot write guard, it is not the flasher"
}

ubi_gate() {
	mtd_gate
	[ -d "$UBI/ubi0" ] || die "ubi0 is not attached, run: opendot-flash attach"
	[ "$(value "$UBI/ubi0/mtd_num")" = 7 ] || die "ubi0 is not on mtd7"
	[ "$(value "$UBI/ubi0/ro_mode")" = 0 ] || die "ubi0 is in read-only mode"
	[ "$(value "$UBI/ubi0/eraseblock_size")" = "$LEB" ] || die "ubi0 has another block size"
	[ "$(value "$UBI/ubi0/volumes_count")" = 17 ] || die "ubi0 does not have 17 volumes"
	for entry in $VOLUMES; do
		rest=${entry#*:}
		dir=$UBI/ubi0_${rest%:*}
		[ "$(value "$dir/name")" = "${entry%%:*}" ] || die "volume ${rest%:*} is not ${entry%%:*}"
		[ "$(value "$dir/reserved_ebs")" = "${rest#*:}" ] || die "${entry%%:*} does not have ${rest#*:} blocks"
		[ "$(value "$dir/type")" = dynamic ] || die "${entry%%:*} is not a dynamic volume"
		[ "$(value "$dir/usable_eb_size")" = "$LEB" ] || die "${entry%%:*} has another alignment"
	done
}

locate() {
	id=''
	for item in $VOLUMES; do
		[ "${item%%:*}" = "$1" ] || continue
		place=${item#*:}
		id=${place%:*}
		capacity=$((${place#*:} * LEB))
	done
	[ -n "$id" ] || die "there is no volume $1"
	node=/dev/ubi0_$id
	dir=$UBI/ubi0_$id
	[ -c "$node" ] || die "$node is missing"
}

unit_now() {
	locate idme_nand
	[ "$(busybox wc -c < "$node" 2> /dev/null)" = "$capacity" ] || die "idme_nand cannot be read in full"
	digest < "$node"
}

unit_gate() {
	[ -f "$UNIT" ] || die "the unit is not confirmed, detach and run: opendot-flash attach UNIT_SHA256"
	unit=$(unit_now)
	[ "$(value "$UNIT")" = "$unit" ] || die "this is not the unit that was confirmed at attach"
}

clean() {
	[ "$(value "$dir/upd_marker")" = 0 ] && [ "$(value "$dir/corrupted")" = 0 ]
}

holds() {
	locate "$1"
	clean && [ "$(busybox head -c "$2" "$node" | digest)" = "$3" ]
}

blank_after() {
	locate "$1"
	rest=$(busybox tail -c "+$(($2 + 1))" "$node" | busybox wc -c)
	[ "$rest" -eq $((capacity - $2)) ] || return 1
	left=$(busybox tail -c "+$(($2 + 1))" "$node" | busybox tr -d '\377' | busybox head -c 1 | busybox wc -c)
	[ "$left" -eq 0 ]
}

crc_ok() {
	crc=$((0xffffffff))
	i=0
	for byte; do
		[ "$i" -lt 60 ] || break
		crc=$((crc ^ byte))
		for _ in 1 2 3 4 5 6 7 8; do
			crc=$(((crc >> 1) ^ (0xedb88320 & -(crc & 1))))
		done
		i=$((i + 1))
	done
	shift 60
	[ $((crc ^ 0xffffffff)) -eq $(($1 | $2 << 8 | $3 << 16 | $4 << 24)) ]
}

parse_copy() {
	valid=0
	[ $# -eq 64 ] || return 0
	[ "$1 $2 $3 $4 $5 $6 $7 $8" = "79 68 66 82 1 0 64 0" ] || return 0
	crc_ok "$@" || return 0
	seq=$(($9 | ${10} << 8 | ${11} << 16 | ${12} << 24))
	index=${13}
	flags=${14}
	fails=${15}
	[ "$seq" -ne 0 ] && [ "$seq" -ne $((0xffffffff)) ] || return 0
	[ "$index" -le 1 ] && [ $((flags >> index & 1)) -eq 1 ] || return 0
	[ "$fails" -ge 1 ] && [ "$fails" -le 7 ] || return 0
	shift 24
	build_a=$(printf %02x%02x%02x%02x%02x%02x%02x%02x "$1" "$2" "$3" "$4" "$5" "$6" "$7" "$8")
	shift 8
	build_b=$(printf %02x%02x%02x%02x%02x%02x%02x%02x "$1" "$2" "$3" "$4" "$5" "$6" "$7" "$8")
	if [ "$index" -eq 0 ]; then active=a; else active=b; fi
	bootable=''
	[ $((flags & 1)) -eq 0 ] || bootable=a
	[ $((flags & 2)) -eq 0 ] || bootable=${bootable}b
	valid=1
}

bytes_of() {
	busybox dd if="$1" bs=4096 skip=$((63 * $2)) count=1 2> /dev/null | busybox hexdump -v -n 64 -e '1/1 "%u "'
}

newer() {
	[ "$1" -ne "$2" ] && [ $((($1 - $2) & 0xffffffff)) -lt $((0x80000000)) ]
}

read_records() {
	newest='' first='' second=''
	first_active='' second_active=''
	first=$(bytes_of "$1" 0)
	second=$(bytes_of "$1" 1)
	parse_copy $first
	if [ "$valid" -eq 1 ]; then
		first_active=$active
		newest=$first
		first_seq=$seq
	fi
	parse_copy $second
	if [ "$valid" -eq 1 ]; then
		second_active=$active
		if [ -z "$newest" ] || newer "$seq" "$first_seq"; then
			newest=$second
		fi
	fi
	parse_copy $newest
}

read_cache() {
	locate cache
	valid=0 newest='' first_active='' second_active=''
	if clean; then
		read_records "$node"
	fi
}

describe() {
	if [ "$valid" -eq 1 ]; then
		say "$1: sequence $seq, active $active, bootable $bootable, flags $flags, max_fail $fails, builds $build_a $build_b"
	else
		say "$1: no valid record, U-Boot starts slot a"
	fi
}

named_slot() {
	if [ "$valid" -eq 1 ]; then
		echo "$active"
	else
		echo a
	fi
}

other() {
	case $1 in a) echo b ;; *) echo a ;; esac
}

magic() {
	busybox head -c 4 "$1" | busybox hexdump -v -e '1/1 "%02x"'
}

system_build() {
	locate "system_$1"
	clean && [ "$(magic "$node")" = 68737173 ] || return 1
	length=$(busybox head -c 44 "$node" | busybox tail -c 4 | busybox hexdump -v -e '1/1 "%u "')
	set -- $length
	[ $# -eq 4 ] || return 1
	used=$(($1 | $2 << 8 | $3 << 16 | $4 << 24))
	used=$(((used + 4095) / 4096 * 4096))
	[ "$used" -le "$capacity" ] || return 1
	busybox head -c "$used" "$node" | digest | busybox cut -c1-16
}

words() {
	busybox dd if="$1" bs=4 skip="$2" count="$3" 2> /dev/null | busybox hexdump -v -e '"0x" 4/1 "%02x" " "'
}

text_at() {
	busybox dd if="$1" bs=1 skip="$2" count="$3" 2> /dev/null | busybox tr '\0\n' '\n?' | busybox head -n 1
}

fdt_header() {
	fdt=$1
	fdt_bytes=$2
	fdt_words=$(words "$fdt" 0 10)
	set -- $fdt_words
	[ $# -eq 10 ] && [ "$1" = 0xd00dfeed ] || die "$fdt is not a FIT"
	fdt_total=$(($2))
	fdt_at=$(($3))
	fdt_end=$(($3 + ${10}))
	fdt_names=$(($4))
	fdt_names_end=$(($4 + $9))
	[ $(($6)) -eq 17 ] || die "$fdt is a FIT of version $(($6)), not 17"
	[ "$fdt_total" -le "$fdt_bytes" ] || die "$fdt is cut, its FIT has $fdt_total bytes"
	[ "$fdt_at" -ge 40 ] && [ $((fdt_at % 4)) -eq 0 ] && [ "$fdt_end" -le "$fdt_total" ] &&
		[ "$fdt_names" -ge 40 ] && [ "$fdt_names_end" -le "$fdt_total" ] || die "$fdt has a damaged FIT header"
}

check_container() {
	fdt_header "$1" "$2"
	[ "$(busybox tail -c "+$((fdt_total + 1))" "$fdt" | busybox tr -d '\0' | busybox head -c 1 | busybox wc -c)" -eq 0 ] ||
		die "$fdt has data behind its FIT"
	fdt_path='' fdt_depth=0 fdt_steps=0 fdt_declared=0 fdt_found=0 fdt_closed=0
	while :; do
		fdt_steps=$((fdt_steps + 1))
		[ "$fdt_steps" -le 500 ] && [ $((fdt_at + 4)) -le "$fdt_end" ] || die "$fdt has a damaged FIT structure"
		fdt_words=$(words "$fdt" $((fdt_at / 4)) 3)
		set -- $fdt_words
		case ${1:-} in
		0x00000001)
			fdt_name=$(text_at "$fdt" $((fdt_at + 4)) 64)
			[ "${#fdt_name}" -lt 64 ] || die "$fdt has a node name of 64 characters or more"
			fdt_at=$((fdt_at + 4 + (${#fdt_name} + 4) / 4 * 4))
			[ "$fdt_depth" -eq 0 ] || fdt_path=$fdt_path/$fdt_name
			fdt_depth=$((fdt_depth + 1))
			fdt_closed=0
			[ "$fdt_depth" -ne 3 ] || fdt_declared=0
			;;
		0x00000002)
			if [ "$fdt_depth" -eq 3 ]; then
				case $fdt_path in
				/configurations/*)
					[ "$fdt_declared" -eq 1 ] || die "$fdt has no anti-rollback-version in $fdt_path"
					[ "$fdt_path" != /configurations/conf-1 ] || fdt_found=1
					;;
				esac
			fi
			fdt_path=${fdt_path%/*}
			fdt_depth=$((fdt_depth - 1))
			fdt_closed=1
			fdt_at=$((fdt_at + 4))
			[ "$fdt_depth" -gt 0 ] || break
			;;
		0x00000003)
			[ $# -eq 3 ] && [ "$fdt_depth" -gt 0 ] && [ "$fdt_closed" -eq 0 ] && [ $((fdt_at + 12 + $2)) -le "$fdt_end" ] &&
				[ $((fdt_names + $3)) -lt "$fdt_names_end" ] || die "$fdt has a damaged FIT property"
			if [ "$(text_at "$fdt" $((fdt_names + $3)) 22)" = anti-rollback-version ]; then
				[ $(($2)) -eq 4 ] || die "$fdt has an anti-rollback-version of $(($2)) bytes in $fdt_path"
				fdt_value=$(words "$fdt" $((fdt_at / 4 + 3)) 1)
				[ "$fdt_value" = "0x00000002 " ] ||
					die "$fdt declares anti-rollback-version $(($fdt_value)) in $fdt_path, only 2 may ever be written"
				[ "$fdt_depth" -ne 3 ] || fdt_declared=1
			fi
			fdt_at=$((fdt_at + 12 + ($2 + 3) / 4 * 4))
			;;
		0x00000004) fdt_at=$((fdt_at + 4)) ;;
		*) die "$fdt has a damaged FIT structure" ;;
		esac
	done
	[ $((fdt_at + 4)) -le "$fdt_end" ] && [ "$(words "$fdt" $((fdt_at / 4)) 1)" = "0x00000009 " ] || die "$fdt has a damaged FIT structure"
	[ "$fdt_found" -eq 1 ] || die "$fdt has no /configurations/conf-1 with an anti-rollback-version"
	say "container: anti-rollback-version 2 in every configuration"
}

check_system() {
	[ "$(magic "$1")" = 68737173 ] || die "$1 is not a SquashFS"
	[ "$2" -ge 96 ] || die "$1 is cut"
	used=$(busybox head -c 48 "$1" | busybox tail -c 8 | busybox hexdump -v -e '1/1 "%u "')
	set -- "$1" "$2" $used
	[ $(($7 | $8 | $9 | ${10})) -eq 0 ] && [ $(($3 | $4 << 8 | $5 << 16 | $6 << 24)) -le "$2" ] || die "$1 is cut"
}

check_file() {
	[ -f "$2" ] && [ ! -L "$2" ] && [ -s "$2" ] || die "$2 is not a regular file with content"
	sha_ok "$3"
	locate "$1"
	bytes=$(size_of "$2")
	[ "$bytes" -le "$capacity" ] || die "$2 has $bytes bytes, $1 only $capacity"
	[ "$(digest < "$2")" = "$3" ] || die "$2 does not have the expected SHA-256"
	case $1 in
	uboot_a | uboot_b)
		[ "$bytes" -eq "$capacity" ] || die "$2 is not a packed container of $capacity bytes"
		check_container "$2" "$bytes"
		;;
	boot_a | boot_b)
		[ "$bytes" -ne $((4 * LEB)) ] || die "$2 has the size of a U-Boot container, not of a kernel FIT"
		fdt_header "$2" "$bytes"
		;;
	system_a | system_b) check_system "$2" "$bytes" ;;
	cache)
		[ "$bytes" -eq "$RECORD_BYTES" ] || [ "$bytes" -eq "$CACHE_BYTES" ] ||
			die "a cache image has $RECORD_BYTES or $CACHE_BYTES bytes"
		;;
	*) die "$1 is never written by this tool" ;;
	esac
}

has_fit() {
	locate "$1"
	clean && [ "$(magic "$node")" = d00dfeed ]
}

has_whole_fit() {
	has_fit "$1" && [ "$(busybox wc -c < "$node" 2> /dev/null)" = "$capacity" ]
}

check_bootable() {
	for slot in a b; do
		case $bootable in *"$slot"*) ;; *) continue ;; esac
		if [ "$slot" = a ]; then want=$build_a; else want=$build_b; fi
		has_fit "boot_$slot" || die "the record makes slot $slot bootable, but boot_$slot holds no FIT"
		have=$(system_build "$slot") || die "the record makes slot $slot bootable, but system_$slot holds no system"
		[ "$have" = "$want" ] || die "the record names build $want for slot $slot, the volume holds $have"
	done
}

check_record_file() {
	read_records "$1"
	[ "$valid" -eq 1 ] && [ "$first" = "$second" ] || die "$1 does not hold two identical valid records"
	describe "new record"
	check_bootable
}

slot_gate() {
	case $1 in boot_? | system_?) ;; *) return 0 ;; esac
	slot=${1#*_}
	read_cache
	describe "cache"
	[ "$(named_slot)" != "$slot" ] || die "slot $slot is the one U-Boot starts, write the other slot first"
	if [ "$2" = strict ]; then
		[ "$first_active" != "$slot" ] && [ "$second_active" != "$slot" ] ||
			die "one copy of the record still names slot $slot"
	fi
}

uboot_gate() {
	case $1 in
	uboot_a) holds uboot_a "$2" "$3" || uboot_pair_gate ;;
	uboot_b) holds uboot_a "$2" "$3" || die "uboot_a does not hold this file yet, write and check it first" ;;
	esac
}

uboot_pair_gate() {
	has_whole_fit uboot_b || ! has_whole_fit uboot_a ||
		die "uboot_b is not complete and uboot_a is the only copy, first write uboot_b with the file that uboot_a holds"
}

update() {
	locate "$1"
	say "writing $1 ($bytes bytes)"
	ubiupdatevol "$node" "$2" || broken "ubiupdatevol of $1"
	busybox sync
}

empty() {
	locate "$1"
	say "emptying $1"
	ubiupdatevol -t "$node" || broken "ubiupdatevol -t of $1"
	busybox sync
	[ "$(value "$dir/upd_marker")" = 0 ] || broken "upd_marker of $1 is not 0 after it was emptied"
	say "$1 is empty, upd_marker 0"
}

store() {
	if [ "$1" != cache ] && holds "$1" "$bytes" "$3" && blank_after "$1" "$bytes"; then
		say "$1 already holds this file, not written again"
	else
		case $1 in
		system_?) empty "boot_${1#system_}" ;;
		cache) empty cache ;;
		esac
		update "$1" "$2"
	fi
	holds "$1" "$bytes" "$3" || broken "the readback of $1 differs, or its upd_marker is not 0"
	blank_after "$1" "$bytes" || broken "$1 is not blank behind the file"
	say "VERIFIED $1 $bytes bytes $3, upd_marker 0, corrupted 0"
}

let_go() {
	rm -f "$UNIT"
	[ "$1" -eq 0 ] || ubidetach -d 0 || broken "$2, and ubidetach failed: UBI is still attached"
	[ "$1" -eq 0 ] || broken "$2; UBI was attached for this check, which may move or erase blocks, and is detached again"
	broken "$2; UBI stays attached"
}

do_attach() {
	[ $# -le 1 ] || usage
	[ $# -eq 0 ] || sha_ok "$1"
	mtd_gate
	mkdir -p "$RUN"
	rm -f "$UNIT"
	attached=0
	if [ ! -d "$UBI/ubi0" ]; then
		ubiattach -m 7 -d 0 || broken "ubiattach"
		attached=1
	fi
	reason=$( (ubi_gate) 2>&1) || let_go "$attached" "${reason#*REFUSED: }"
	if [ $# -eq 1 ]; then
		reason=$(unit_now 2>&1) || let_go "$attached" "${reason#*REFUSED: }"
		[ "$reason" = "$1" ] || let_go "$attached" "this is another unit, its fingerprint is $reason"
		echo "$1" > "$UNIT"
	fi
	do_status
	[ -f "$UNIT" ] || say "the unit is not confirmed, nothing can be written"
}

do_status() {
	ubi_gate
	say "MTD flags 0x0 for mtd0 to mtd6 and 0x400 for mtd7, no write guard"
	say "ubi0: $(value "$UBI/ubi0/total_eraseblocks") blocks, $(value "$UBI/ubi0/bad_peb_count") bad, ro_mode 0"
	for entry in $VOLUMES; do
		locate "${entry%%:*}"
		say "volume $id ${entry%%:*} upd_marker $(value "$dir/upd_marker") corrupted $(value "$dir/corrupted")"
	done
	say "unit $(unit_now)"
	read_cache
	describe "cache"
}

do_write() {
	[ $# -eq 3 ] || usage
	[ ! -e "$STATE" ] || die "a rollback is in progress, use: opendot-flash rollback"
	ubi_gate
	unit_gate
	check_file "$@"
	slot_gate "$1" strict
	uboot_gate "$1" "$bytes" "$3"
	case $1 in
	uboot_a)
		read_cache
		[ "$valid" -eq 1 ] && [ "$active $bootable" = "b ab" ] ||
			die "the record must name slot b and make both slots bootable before uboot_a is written"
		check_bootable
		;;
	cache)
		read_cache
		current=''
		[ "$valid" -eq 0 ] || current=$seq
		check_record_file "$2"
		[ -z "$current" ] || newer "$seq" "$current" ||
			die "the new sequence $seq is not above $current"
		if [ -n "$current" ]; then
			has_fit boot_a && system_build a > /dev/null ||
				die "slot a is not complete, and U-Boot starts it while cache is empty"
		fi
		;;
	esac
	store "$@"
}

do_verify() {
	[ $# -eq 3 ] || usage
	case $2 in '' | 0* | *[!0-9]* | ???????????*) die "invalid length $2" ;; esac
	sha_ok "$3"
	ubi_gate
	locate "$1"
	[ "$2" -le "$capacity" ] || die "$1 has only $capacity bytes"
	holds "$1" "$2" "$3" || broken "$1 does not hold this content, or its upd_marker is not 0"
	blank_after "$1" "$2" || broken "$1 holds more than these $2 bytes"
	say "VERIFIED $1 $2 bytes $3, upd_marker 0, corrupted 0"
}

next_step() {
	busybox head -n 1 "$STATE"
}

finish_step() {
	busybox tail -n +2 "$STATE" > "$STATE.new"
	mv "$STATE.new" "$STATE"
	if [ -s "$STATE" ]; then
		say "next rollback step: $(next_step)"
	else
		rm -f "$STATE"
		say "rollback finished"
	fi
}

rollback_begin() {
	[ ! -e "$STATE" ] || die "a rollback is already in progress, the next step is $(next_step)"
	ubi_gate
	unit_gate
	uboot_pair_gate
	read_cache
	describe "cache"
	named=$(named_slot)
	spare=$(other "$named")
	mkdir -p "$RUN"
	printf '%s\n' uboot_a uboot_b "system_$spare" "boot_$spare" "cache only $spare" \
		"system_$named" "boot_$named" "cache saved" userdata > "$STATE.new"
	mv "$STATE.new" "$STATE"
	say "rollback order: uboot_a, uboot_b, slot $spare, a record for slot $spare only, slot $named, the saved cache, userdata"
}

do_rollback() {
	[ $# -ge 1 ] || usage
	if [ "$1" = begin ]; then
		[ $# -eq 1 ] || usage
		rollback_begin
		return
	fi
	[ $# -eq 3 ] || usage
	[ -s "$STATE" ] || die "run first: opendot-flash rollback begin"
	step=$(next_step)
	[ "${step%% *}" = "$1" ] || die "the next rollback step is $step"
	ubi_gate
	unit_gate
	if [ "$1" = userdata ]; then
		restore_userdata "$2" "$3"
		finish_step
		return
	fi
	check_file "$@"
	slot_gate "$1" newest
	uboot_gate "$1" "$bytes" "$3"
	case $step in
	"cache only "*)
		read_records "$2"
		[ "$valid" -eq 1 ] && [ "$first" = "$second" ] || die "$2 does not hold two identical valid records"
		[ "$active $bootable" = "${step##* } ${step##* }" ] ||
			die "this record must name slot ${step##* } and make only it bootable"
		describe "new record"
		;;
	"cache saved")
		read_records "$2"
		describe "saved cache"
		;;
	esac
	store "$@"
	finish_step
}

mount_userdata() {
	mkdir -p "$MNT"
	busybox mount -t ubifs -o "$1,noatime" ubi0:userdata "$MNT" || broken "mounting userdata"
}

unmount_userdata() {
	busybox sync
	busybox umount "$MNT" || broken "unmounting userdata"
}

leave_userdata() {
	busybox umount "$MNT" 2> /dev/null || :
}

fingerprint() {
	(cd "$MNT" && busybox find . -path ./opendot -prune -o -path './techo5-linux*' -print) > "$RUN/found" || return 1
	busybox sort "$RUN/found" > "$RUN/names" || return 1
	: > "$RUN/prints"
	while IFS= read -r entry; do
		busybox ls -ldn "$MNT/$entry" >> "$RUN/prints" || return 1
		if [ -f "$MNT/$entry" ] && [ ! -L "$MNT/$entry" ]; then
			busybox sha256sum < "$MNT/$entry" >> "$RUN/prints" || return 1
		fi
	done < "$RUN/names"
	digest < "$RUN/prints"
}

unchanged() {
	after=$(fingerprint) || broken "techo5-linux cannot be read in full"
	[ "$after" = "$1" ] || broken "techo5-linux changed"
}

has_baseline() {
	[ -e "$BASELINE" ] || [ -L "$BASELINE" ] || return 1
	[ -f "$BASELINE" ] && [ ! -L "$BASELINE" ] && [ -s "$BASELINE" ] || die "the first backup on userdata is not a regular file"
}

copy_out() {
	busybox cat "$BASELINE" > "$1" && busybox cmp -s "$BASELINE" "$1" || broken "copying the first backup to $1"
	say "first backup of userdata/opendot: SHA-256 $(digest < "$1") $1"
}

save_baseline() {
	if [ -d "$MNT/opendot" ]; then
		busybox tar -cf "$1" -C "$MNT" opendot || broken "saving userdata/opendot"
	else
		busybox head -c 1024 /dev/zero > "$1"
	fi
	unmount_userdata
	mount_userdata rw
	busybox cat "$1" > "$BASELINE.new" || broken "writing the first backup to userdata"
	busybox sync
	mv "$BASELINE.new" "$BASELINE" || broken "writing the first backup to userdata"
	unmount_userdata
	mount_userdata ro
	busybox cmp -s "$1" "$BASELINE" || broken "the first backup on userdata differs"
	say "saved the first backup of userdata/opendot, also on userdata: SHA-256 $(digest < "$1") $1"
}

plain() {
	[ -f "$1" ] && [ ! -L "$1" ] || die "$1 is not a regular file"
	n=$(size_of "$1")
	[ "$n" -ge "$2" ] && [ "$n" -le "$3" ] || die "$1 has $n bytes, expected $2 to $3"
}

hex_key() {
	plain "$1" 65 65
	busybox grep -qxE '[0-9a-f]{64}' "$1" || die "$1 is not 64 lowercase hex digits and a newline"
}

ssh_key() {
	plain "$1" 81 81
	busybox grep -qxE 'ssh-ed25519 [A-Za-z0-9+/]{68}' "$1" || die "$1 is not one ssh-ed25519 line without comment"
}

check_stage() {
	[ -d "$1" ] && [ ! -L "$1" ] || die "$1 is not a directory"
	found=0
	for path in "$1"/* "$1"/.[!.]*; do
		[ -e "$path" ] || [ -L "$path" ] || continue
		found=1
		case ${path##*/} in
		api.key) plain "$path" 1 256 ;;
		ha-ca.pem) plain "$path" 1 65536 ;;
		name)
			plain "$path" 2 32
			[ "$(busybox wc -l < "$path")" -eq 1 ] && busybox grep -qxE '[a-z0-9]([a-z0-9-]*[a-z0-9])?' "$path" ||
				die "name is not 1 to 31 lowercase letters, digits and hyphens on one line"
			;;
		satellite.args)
			plain "$path" 1 4096
			! busybox grep -qiE '^[[:space:]]*--output|speaker' "$path" ||
				die "satellite.args sets an output, and playback is on hold"
			;;
		ota) [ -d "$path" ] && [ ! -L "$path" ] || die "$path is not a directory" ;;
		*) die "$path does not belong into userdata/opendot" ;;
		esac
	done
	[ "$found" -eq 1 ] || die "$1 is empty"
	[ -d "$1/ota" ] || return 0
	[ "$(busybox ls -A "$1/ota" | busybox sort | busybox tr '\n' ' ')" = "$OTA_FILES " ] ||
		die "ota must hold exactly: $OTA_FILES"
	plain "$1/ota/device.seed" 32 32
	hex_key "$1/ota/approver.pub"
	hex_key "$1/ota/controller.pub"
	ssh_key "$1/ota/install.pub"
	ssh_key "$1/ota/control.pub"
	! busybox cmp -s "$1/ota/install.pub" "$1/ota/control.pub" || die "install.pub and control.pub are the same key"
}

not_authorized() {
	[ -d "$1/ota" ] || return 0
	for list in techo5-linux/authorized_keys techo5-linux/ssh/authorized_keys misc/echolocal/ssh/authorized_keys; do
		[ -f "$MNT/$list" ] || continue
		for key in install control; do
			word=$(busybox cut -d' ' -f2 "$1/ota/$key.pub")
			! busybox grep -qF "$word" "$MNT/$list" || die "$key.pub is already in $list"
		done
	done
}

copy_in() {
	busybox cat "$1" > "$2.new" && chmod 0600 "$2.new" || broken "writing $2"
	busybox sync
	mv "$2.new" "$2" || broken "writing $2"
	busybox sync
}

compare_in() {
	busybox cmp -s "$1" "$2" && [ -f "$2" ] && [ ! -L "$2" ] || broken "$2 differs"
	[ -n "$(busybox find "$2" -perm 0600 -user 0 -group 0)" ] || broken "$2 has the wrong owner or mode"
}

do_provision() {
	[ $# -eq 2 ] || usage
	stage=${1%/}
	backup=$2
	[ ! -e "$STATE" ] || die "a rollback is in progress"
	ubi_gate
	unit_gate
	locate userdata
	clean || die "userdata has an upd_marker or is corrupted"
	check_stage "$stage"
	mount_userdata ro
	trap leave_userdata EXIT
	not_authorized "$stage"
	[ ! -L "$MNT/opendot" ] || die "userdata/opendot is a symbolic link"
	[ ! -e "$MNT/opendot" ] || [ -d "$MNT/opendot" ] || die "userdata/opendot is not a directory"
	[ -d "$MNT/techo5-linux" ] || die "userdata has no techo5-linux"
	before=$(fingerprint) || die "techo5-linux cannot be read in full"
	if has_baseline; then
		if [ -e "$backup" ] || [ -L "$backup" ]; then
			busybox cmp -s "$BASELINE" "$backup" || die "$backup is not the first backup, fetch that one with: opendot-flash baseline NEW_BACKUP_TAR"
		else
			copy_out "$backup"
		fi
		say "an earlier provision may have changed userdata/opendot, the first backup is kept and no other is made"
	else
		[ ! -e "$backup" ] && [ ! -L "$backup" ] || die "$backup already exists"
		save_baseline "$backup"
	fi
	unmount_userdata
	mount_userdata rw
	mkdir -p "$MNT/opendot" && chmod 0700 "$MNT/opendot" || broken "writing userdata/opendot"
	for name in api.key ha-ca.pem name satellite.args; do
		[ -f "$stage/$name" ] || continue
		copy_in "$stage/$name" "$MNT/opendot/$name"
	done
	if [ -d "$stage/ota" ]; then
		rm -rf "$MNT/opendot/ota.new" && mkdir "$MNT/opendot/ota.new" || broken "writing userdata/opendot/ota"
		for name in $OTA_FILES; do
			copy_in "$stage/ota/$name" "$MNT/opendot/ota.new/$name"
		done
		rm -rf "$MNT/opendot/ota" && mv "$MNT/opendot/ota.new" "$MNT/opendot/ota" || broken "writing userdata/opendot/ota"
	fi
	unmount_userdata
	mount_userdata ro
	for name in api.key ha-ca.pem name satellite.args; do
		[ -f "$stage/$name" ] || continue
		compare_in "$stage/$name" "$MNT/opendot/$name"
		say "VERIFIED userdata/opendot/$name"
	done
	if [ -d "$stage/ota" ]; then
		[ "$(busybox ls -A "$MNT/opendot/ota" | busybox sort | busybox tr '\n' ' ')" = "$OTA_FILES " ] ||
			broken "userdata/opendot/ota holds other files"
		[ -n "$(busybox find "$MNT/opendot/ota" -maxdepth 0 -perm 0700 -user 0 -group 0)" ] || broken "ota has the wrong owner or mode"
		for name in $OTA_FILES; do
			compare_in "$stage/ota/$name" "$MNT/opendot/ota/$name"
			say "VERIFIED userdata/opendot/ota/$name"
		done
	fi
	unchanged "$before"
	say "VERIFIED techo5-linux unchanged"
	unmount_userdata
	trap - EXIT
}

do_baseline() {
	[ $# -eq 1 ] || usage
	[ ! -e "$1" ] && [ ! -L "$1" ] || die "$1 already exists"
	ubi_gate
	mount_userdata ro
	trap leave_userdata EXIT
	has_baseline || die "userdata holds no first backup, provision has changed nothing"
	copy_out "$1"
	unmount_userdata
	trap - EXIT
}

restored() {
	if [ -d "$check/opendot" ]; then
		[ -d "$MNT/opendot" ] && [ ! -L "$MNT/opendot" ] && busybox diff -r "$check/opendot" "$MNT/opendot" > /dev/null
	else
		[ ! -e "$MNT/opendot" ] && [ ! -L "$MNT/opendot" ]
	fi
}

restore_userdata() {
	backup=$1
	[ -f "$backup" ] && [ ! -L "$backup" ] && [ -s "$backup" ] || die "$backup is not a regular file"
	sha_ok "$2"
	[ "$(digest < "$backup")" = "$2" ] || die "$backup does not have the expected SHA-256"
	check=$RUN/saved
	rm -rf "$check"
	mkdir -p "$check"
	if [ "$(busybox tr -d '\0' < "$backup" | busybox head -c 1 | busybox wc -c)" -ne 0 ]; then
		busybox tar -xpf "$backup" -C "$check" || die "$backup is not a tar archive"
		[ "$(busybox ls -A "$check")" = opendot ] && [ -d "$check/opendot" ] && [ ! -L "$check/opendot" ] ||
			die "$backup does not hold exactly the directory opendot"
	fi
	mount_userdata ro
	trap leave_userdata EXIT
	before=$(fingerprint) || die "techo5-linux cannot be read in full"
	if has_baseline; then
		busybox cmp -s "$backup" "$BASELINE" || die "$backup is not the first backup, fetch that one with: opendot-flash baseline NEW_BACKUP_TAR"
		unmount_userdata
		mount_userdata rw
		rm -rf "$MNT/opendot" || broken "removing userdata/opendot"
		[ ! -d "$check/opendot" ] || busybox tar -xpf "$backup" -C "$MNT" || broken "restoring userdata/opendot"
		unmount_userdata
		mount_userdata ro
		restored || broken "userdata/opendot differs from the backup"
		unchanged "$before"
		unmount_userdata
		mount_userdata rw
		rm -f "$BASELINE" "$BASELINE.new" || broken "removing the first backup from userdata"
		unmount_userdata
		mount_userdata ro
		! has_baseline || broken "the first backup is still on userdata"
	fi
	restored || die "userdata holds no first backup, and userdata/opendot differs from $backup"
	if [ -e "$BASELINE.new" ]; then
		unmount_userdata
		mount_userdata rw
		rm -f "$BASELINE.new" || broken "removing an unfinished backup from userdata"
		unmount_userdata
		mount_userdata ro
	fi
	unchanged "$before"
	unmount_userdata
	trap - EXIT
	rm -rf "$check"
	say "VERIFIED userdata/opendot restored, techo5-linux unchanged"
}

do_detach() {
	mtd_gate
	if [ -d "$UBI/ubi0" ]; then
		[ "$(value "$UBI/ubi0/mtd_num")" = 7 ] || die "ubi0 is not on mtd7"
		busybox sync
		ubidetach -d 0 || broken "ubidetach"
	fi
	rm -f "$UNIT"
	[ ! -d "$UBI/ubi0" ] || broken "ubi0 is still attached"
	busybox sync
	say "ubi0 is detached, now: reboot -f, then cut the power for 10 s"
}

command=${1:-}
[ $# -eq 0 ] || shift
case $command in
attach) do_attach "$@" ;;
status) [ $# -eq 0 ] || usage; do_status ;;
write) do_write "$@" ;;
verify) do_verify "$@" ;;
rollback) do_rollback "$@" ;;
provision) do_provision "$@" ;;
baseline) do_baseline "$@" ;;
detach) [ $# -eq 0 ] || usage; do_detach ;;
*) usage ;;
esac
