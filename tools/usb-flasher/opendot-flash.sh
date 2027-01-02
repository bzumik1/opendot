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
HEADS=$RUN/heads
BLOCKS=$RUN/blocks
BASELINE=$MNT/opendot.before.tar
LEB=258048
PAGE=4096
PEB=262144
HALF=2048
STAMP="OpenDot U-Boot 1"
STEP_LIMIT=1000
LOADER_LIMIT=921600
TABLE=0x7fffefff
TABLE_BYTES=24576
RAW=/dev/mtd7
RECORD_BYTES=$((2 * LEB))
CACHE_BYTES=$((20 * LEB))
VOLUMES="uboot_a:0:4 uboot_b:1:4 tee1:2:3 tee2:3:3 idme_nand:4:1 persist:5:20 misc:6:1
boot_a:7:53 boot_b:8:53 system_a:9:508 system_b:10:508 cache:11:20 userdata:12:791
mcupm_a:13:2 mcupm_b:14:2 scp_a:15:5 scp_b:16:5"
OTA_FILES="approver.pub control.pub controller.pub device.seed install.pub"
ACCESS_FILES="wpa_supplicant.conf authorized_keys dropbear_ed25519_host_key"
FACTORY_SYSTEMS="system_b boot_b system_a boot_a cache"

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
       opendot-flash write-pair UBOOT_A_FIT SHA256 UBOOT_B_FIT SHA256
       opendot-flash verify-pair UBOOT_A_FIT SHA256 UBOOT_B_FIT SHA256
       opendot-flash rollback begin
       opendot-flash rollback VOLUME FILE SHA256
       opendot-flash rollback userdata BACKUP_TAR SHA256
       opendot-flash rollback factory SUMS SHA256
       opendot-flash access ACCESS_DIR
       opendot-flash access check
       opendot-flash access undo ACCESS_DIR
       opendot-flash provision STAGE_DIR BACKUP_TAR
       opendot-flash baseline NEW_BACKUP_TAR
       opendot-flash detach
bench checks only:
       opendot-flash bench save NEW_DIR
       opendot-flash bench break uboot_a|uboot_b BROKEN_FIT SHA256 SAVED_DIR SUMS_SHA256
       opendot-flash bench restore SAVED_DIR SUMS_SHA256
       opendot-flash block status UNIT_SHA256
       opendot-flash block save UNIT_SHA256 BLOCK NEW_FILE
       opendot-flash block write UNIT_SHA256 BLOCK FILE SHA256 SAVED_DIR SUMS_SHA256
       opendot-flash table status UNIT_SHA256
       opendot-flash table add UNIT_SHA256 0|1 whole|torn front|behind
       opendot-flash table drop UNIT_SHA256 0|1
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

part() {
	busybox tail -c "+$(($2 + 1))" "$1" | busybox head -c "$3"
}

hex() {
	busybox hexdump -v -e '1/1 "%02x"'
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
	fdt_nodes='' fdt_facts='' fdt_ranges='' fdt_unknown='' fdt_data='' fdt_algo='' fdt_digest='' loader_at=0 loader_length=0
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
			fdt_nodes="$fdt_nodes ${fdt_path:-/}"
			case $fdt_depth in
			3) fdt_declared=0 fdt_data='' ;;
			4) fdt_algo='' fdt_digest='' ;;
			esac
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
			case $fdt_depth:$fdt_path in 4:/images/*/hash*) check_hash ;; esac
			fdt_path=${fdt_path%/*}
			fdt_depth=$((fdt_depth - 1))
			fdt_closed=1
			fdt_at=$((fdt_at + 4))
			[ "$fdt_depth" -gt 0 ] || break
			;;
		0x00000003)
			[ $# -eq 3 ] && [ "$fdt_depth" -gt 0 ] && [ "$fdt_closed" -eq 0 ] && [ $((fdt_at + 12 + $2)) -le "$fdt_end" ] &&
				[ $((fdt_names + $3)) -lt "$fdt_names_end" ] || die "$fdt has a damaged FIT property"
			fdt_key=$(text_at "$fdt" $((fdt_names + $3)) 22)
			if [ $(($2)) -le 16 ]; then
				fdt_facts="$fdt_facts $fdt_path:$fdt_key=$(part "$fdt" $((fdt_at + 12)) $(($2)) | hex)"
			else
				fdt_facts="$fdt_facts $fdt_path:$fdt_key=long"
			fi
			case $fdt_depth:$fdt_path:$fdt_key in
			3:/images/*:data)
				[ -z "$fdt_data" ] || die "$fdt has two data properties in $fdt_path"
				fdt_data=$((fdt_at + 12))
				fdt_length=$(($2))
				[ "$fdt_path" != /images/kernel-1 ] || loader_at=$fdt_data loader_length=$fdt_length
				;;
			4:/images/*:algo) fdt_algo=$(text_at "$fdt" $((fdt_at + 12)) 16) ;;
			4:/images/*:value) fdt_digest=$((fdt_at + 12)):$(($2)) ;;
			esac
			if [ "$fdt_key" = anti-rollback-version ]; then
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
	[ -n "$fdt_ranges" ] || fdt_unknown="it has no hash of its loader"
	say "container: anti-rollback-version 2 in every configuration, ${fdt_unknown:-every hash is right}"
}

check_hash() {
	[ -n "$fdt_data" ] && [ -n "$fdt_digest" ] || die "$fdt has an incomplete hash in $fdt_path"
	case $fdt_algo in
	sha256 | sha1 | md5) fdt_have=$(part "$fdt" "$fdt_data" "$fdt_length" | busybox "${fdt_algo}sum" | busybox cut -d' ' -f1) ;;
	crc32) fdt_have=$(part "$fdt" "$fdt_data" "$fdt_length" | busybox crc32) ;;
	*)
		fdt_unknown="a hash of the kind '$fdt_algo' is not checked"
		fdt_ranges="$fdt_ranges $fdt_digest"
		return 0
		;;
	esac
	[ "$(part "$fdt" "${fdt_digest%:*}" "${fdt_digest#*:}" | hex)" = "$fdt_have" ] || die "$fdt is damaged, $fdt_path is wrong"
	fdt_ranges="$fdt_ranges $fdt_digest"
}

fact() {
	fact_count=0
	for item in $fdt_facts; do
		case $item in "$1="*) ;; *) continue ;; esac
		fact_count=$((fact_count + 1))
		[ "$item" = "$1=$2" ] || return 1
	done
	[ "$fact_count" -eq 1 ]
}

check_shape() {
	[ -z "$fdt_unknown" ] || die "$fdt has a slot stamp, but $fdt_unknown"
	shape_seen=' '
	for item in $fdt_nodes; do
		case $shape_seen in *" $item "*) die "$fdt has a slot stamp and $item twice" ;; esac
		shape_seen="$shape_seen$item "
		case $item in
		/images/kernel-1/*/*) die "$fdt has a slot stamp and the foreign node $item" ;;
		/ | /images | /images/kernel-1 | /images/kernel-1/hash* | /configurations | /configurations/conf-1) ;;
		*) die "$fdt has a slot stamp and the foreign node $item" ;;
		esac
	done
	for item in $fdt_facts; do
		case $shape_seen in *" ${item%%=*} "*) die "$fdt has a slot stamp and ${item%%=*} twice" ;; esac
		shape_seen="$shape_seen${item%%=*} "
		case ${item%%=*} in
		/configurations/conf-1:fdt | /configurations/conf-1:ramdisk | /configurations/conf-1:firmware | \
			/configurations/conf-1:loadables | /configurations/conf-1:script | /configurations/conf-1:fpga | \
			/images/kernel-1:data-offset | /images/kernel-1:data-position | /images/kernel-1:data-size)
			die "$fdt has a slot stamp and the foreign property ${item%%=*}"
			;;
		/configurations/conf-1:anti-rollback-version) ;;
		*:anti-rollback-version) die "$fdt has a slot stamp and the foreign property ${item%%=*}" ;;
		esac
		case $item in
		/images/kernel-1/hash*:algo=73686132353600 | /images/kernel-1/hash*:algo=7368613100 | \
			/images/kernel-1/hash*:algo=637263333200) ;;
		/images/kernel-1/hash*:algo=*) die "$fdt has a slot stamp and a hash that is not sha256, sha1 or crc32" ;;
		esac
	done
	fact /configurations:default 636f6e662d3100 && fact /configurations/conf-1:kernel 6b65726e656c2d3100 &&
		fact /images/kernel-1:arch 61726d363400 && fact /images/kernel-1:compression 6e6f6e6500 &&
		fact /images/kernel-1:load 44e00000 && fact /images/kernel-1:entry 44e00000 ||
		die "$fdt has a slot stamp, but not the properties of an OpenDot loader"
	[ "$loader_length" -le "$LOADER_LIMIT" ] || die "$fdt has a loader of $loader_length bytes, the limit is $LOADER_LIMIT"
	[ "$(part "$fdt" $((loader_at + 56)) 4 | hex) $(part "$fdt" $((loader_at + 64)) 8 | hex)" = "41524d64 0000e04400000000" ] ||
		die "$fdt has a slot stamp, but its loader is not an ARM64 image for 0x44e00000"
	# shellcheck disable=SC2046
	set -- $(part "$fdt" "$loader_at" 4 | busybox hexdump -v -e '1/1 "%u "')
	shape_jump=$((($1 | $2 << 8 | $3 << 16) * 4))
	[ "$4" -eq 20 ] && [ "$shape_jump" -ge 72 ] && [ "$shape_jump" -lt "$loader_length" ] ||
		die "$fdt has a slot stamp, but its loader does not begin with a branch into itself"
}

stamp_places() {
	busybox strings -n 16 -t d "$1" | busybox awk -v magic="$STAMP" '
		match($0, /^ *[0-9]+ /) {
			text = substr($0, RLENGTH + 1)
			base = $1 - 1
			while ((at = index(text, magic)) > 0) {
				print base + at
				base += at
				text = substr(text, at + 1)
			}
		}'
}

check_stamp() {
	stamp_slot='' stamp_build='' stamp_ranges=''
	stamp_at=$(stamp_places "$fdt")
	[ -n "$stamp_at" ] || return 0
	set -f
	check_shape
	set +f
	case $stamp_at in *[!0-9]*) die "$fdt has more than one slot stamp" ;; esac
	[ "$stamp_at" -ge "$loader_at" ] && [ $((stamp_at + 64)) -le $((loader_at + loader_length)) ] ||
		die "$fdt has a slot stamp outside its loader"
	stamp_hex=$(part "$fdt" "$stamp_at" 64 | hex)
	# shellcheck disable=SC2046
	set -- $(part "$fdt" $((stamp_at + 16)) 5 | busybox hexdump -v -e '1/1 "%u "')
	stamp_sequence=$(($1 | $2 << 8 | $3 << 16 | $4 << 24))
	case $5 in
	97) stamp_slot=a ;;
	98) stamp_slot=b ;;
	*) die "$fdt has a slot stamp without a slot" ;;
	esac
	stamp_label=$(text_at "$fdt" $((stamp_at + 21)) 11)
	echo "$stamp_label" | busybox grep -qxE '[A-Za-z0-9._-]{1,11}' || die "$fdt has a slot stamp with a damaged label"
	stamp_rest=$(part "$fdt" $((stamp_at + 21 + ${#stamp_label})) $((11 - ${#stamp_label})) | hex)
	case $stamp_rest in *[!0]*) die "$fdt has a slot stamp with a damaged label" ;; esac
	[ "$stamp_sequence" -ne 0 ] || die "$fdt has a slot stamp without a sequence"
	stamp_id=$(echo "$stamp_hex" | busybox cut -c65-128)
	stamp_have=$({
		part "$fdt" "$loader_at" $((stamp_at + 32 - loader_at))
		busybox head -c 32 /dev/zero
		part "$fdt" $((stamp_at + 64)) $((loader_at + loader_length - stamp_at - 64))
	} | digest)
	[ "$stamp_id" = "$stamp_have" ] || die "$fdt has a slot stamp whose id does not belong to this loader"
	stamp_build="sequence $stamp_sequence label $stamp_label"
	stamp_ranges="$((stamp_at + 20)):1 $((stamp_at + 32)):32$fdt_ranges"
}

check_loader() {
	check_container "$1" "$2"
	check_stamp
	if [ -z "$stamp_slot" ]; then
		say "loader: no slot stamp"
	else
		[ "$stamp_slot" = "$3" ] || die "$1 is stamped for slot $stamp_slot, not for slot $3"
		say "loader: slot $stamp_slot, $stamp_build, id $stamp_id"
	fi
}

masked() {
	mask_path=$1
	mask_at=0
	shift
	for range; do
		part "$mask_path" "$mask_at" $((${range%:*} - mask_at))
		busybox head -c "${range#*:}" /dev/zero
		mask_at=$((${range%:*} + ${range#*:}))
	done
	busybox tail -c "+$((mask_at + 1))" "$mask_path"
}

same_build() {
	check_loader "$1" $((4 * LEB)) "$2"
	[ -n "$stamp_slot" ] || die "$1 has no slot stamp"
	pair_build=$stamp_build
	pair_ranges=$stamp_ranges
	pair_mask=$(masked "$1" $stamp_ranges | digest)
	check_loader "$3" $((4 * LEB)) "$4"
	[ -n "$stamp_slot" ] || die "$3 has no slot stamp"
	[ "$pair_build" = "$stamp_build" ] || die "the two loaders are different builds, $pair_build and $stamp_build"
	[ "$pair_ranges" = "$stamp_ranges" ] && [ "$pair_mask" = "$(masked "$3" $stamp_ranges | digest)" ] ||
		die "the two loaders differ in more than the slot, the id and the hashes"
	say "pair: one build for both slots, $stamp_build"
}

sound() {
	locate "$1"
	clean && [ "$(busybox wc -c < "$node" 2> /dev/null)" = "$capacity" ] &&
		(check_loader "$node" "$capacity" "${1#uboot_}") > /dev/null 2>&1
}

loader_order() {
	if ! sound uboot_b && sound uboot_a; then
		order="uboot_b uboot_a"
	else
		order="uboot_a uboot_b"
	fi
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
		check_loader "$2" "$bytes" "${1#uboot_}"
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

last_loader_gate() {
	other_loader=uboot_$(other "${1#uboot_}")
	holds "$1" "$2" "$3" || sound "$other_loader" || ! sound "$1" ||
		die "$1 is the only sound loader, first write $other_loader"
}

partner_gate() {
	if [ -z "$stamp_slot" ]; then
		holds "$2" "$bytes" "$4" || die "$2 does not hold this file yet, write and check it first"
		return
	fi
	sound "$2" || die "$2 does not hold a sound loader yet, write and check it first"
	locate "$2"
	reason=$( (same_build "$node" "${2#uboot_}" "$3" "${1#uboot_}") 2>&1) ||
		die "$2 does not hold the other half of this pair, ${reason##*REFUSED: }"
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

record_gate() {
	read_cache
	[ "$valid" -eq 1 ] && [ "$active $bootable" = "b ab" ] ||
		die "the record must name slot b and make both slots bootable before uboot_a is written"
	check_bootable
}

pair_files() {
	[ $# -eq 4 ] || usage
	check_file uboot_a "$1" "$2"
	check_file uboot_b "$3" "$4"
	same_build "$1" a "$3" b
}

do_write_pair() {
	[ $# -eq 4 ] || usage
	[ ! -e "$STATE" ] || die "a rollback is in progress, use: opendot-flash rollback"
	ubi_gate
	unit_gate
	pair_files "$@"
	record_gate
	loader_order
	say "order: $order"
	for loader in $order; do
		case $loader in
		uboot_a) store_loader uboot_a "$1" "$2" ;;
		uboot_b) store_loader uboot_b "$3" "$4" ;;
		esac
	done
	pair_volumes "$2" "$4"
}

store_loader() {
	bytes=$((4 * LEB))
	last_loader_gate "$1" "$bytes" "$3"
	store "$@"
	sound "$1" || broken "$1 reads back, but is not a sound loader"
}

pair_volumes() {
	holds uboot_a $((4 * LEB)) "$1" || broken "uboot_a does not hold this file, or its upd_marker is not 0"
	holds uboot_b $((4 * LEB)) "$2" || broken "uboot_b does not hold this file, or its upd_marker is not 0"
	reason=$( (same_build /dev/ubi0_0 a /dev/ubi0_1 b) 2>&1) || broken "the volumes do not hold one pair, ${reason##*REFUSED: }"
	say "VERIFIED PAIR uboot_a $1 uboot_b $2, one build for both slots"
}

do_verify_pair() {
	ubi_gate
	pair_files "$@"
	pair_volumes "$2" "$4"
}

do_write() {
	[ $# -eq 3 ] || usage
	[ ! -e "$STATE" ] || die "a rollback is in progress, use: opendot-flash rollback"
	ubi_gate
	unit_gate
	check_file "$@"
	slot_gate "$1" strict
	case $1 in
	uboot_?)
		[ -z "$stamp_slot" ] || die "$2 is half of a stamped pair, use: opendot-flash write-pair"
		[ "$1" = uboot_a ] || partner_gate uboot_b uboot_a "$2" "$3"
		;;
	esac
	case $1 in
	uboot_a)
		last_loader_gate uboot_a "$bytes" "$3"
		record_gate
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
	loader_order
	read_cache
	describe "cache"
	named=$(named_slot)
	spare=$(other "$named")
	mkdir -p "$RUN"
	printf '%s\n' $order "system_$spare" "boot_$spare" "cache only $spare" \
		"system_$named" "boot_$named" "cache saved" userdata > "$STATE.new"
	mv "$STATE.new" "$STATE"
	say "rollback order: ${order% *}, ${order#* }, slot $spare, a record for slot $spare only, slot $named, the saved cache, userdata"
}

listed() {
	busybox grep -xE "[0-9a-f]{64}  $1" "$RUN/factory" | busybox cut -c1-64
}

factory_file() {
	[ -f "$2" ] && [ ! -L "$2" ] || die "$2 is not a regular file"
	sha_ok "$3"
	[ "$3" = "$(listed "$1[.]bin")" ] || die "the list has another SHA-256 for $1"
	locate "$1"
	bytes=$(size_of "$2")
	[ "$bytes" -eq "$capacity" ] || die "$2 has $bytes bytes, not the $capacity of $1"
	[ "$(digest < "$2")" = "$3" ] || die "$2 does not have the SHA-256 that the list has for $1"
	case $1 in uboot_?) check_loader "$2" "$bytes" "${1#uboot_}" ;; esac
}

factory_list() {
	[ -f "$1" ] && [ ! -L "$1" ] || die "$1 is not a regular file"
	sha_ok "$2"
	mkdir -p "$RUN"
	busybox head -c 4096 "$1" > "$RUN/factory" || broken "copying $1"
	[ "$(digest < "$RUN/factory")" = "$2" ] || die "$1 does not have the expected SHA-256"
	[ "$(busybox wc -l < "$RUN/factory")" -eq 8 ] || die "$1 is not the list of a whole save, save again without naming volumes"
	for name in $FACTORY_SYSTEMS uboot_a uboot_b; do
		[ "$(busybox grep -cxE "[0-9a-f]{64}  ${name}[.]bin" "$RUN/factory")" -eq 1 ] ||
			die "$1 has no single line for $name.bin, save again without naming volumes"
	done
	[ "$(busybox grep -cxE '[0-9a-f]{64}  unit' "$RUN/factory")" -eq 1 ] || die "$1 does not say on which unit it was saved"
}

unit_line() {
	printf '%s\n' "$(printf 'opendot-save %s' "$(unit_now)" | digest)" | digest
}

factory_loaders() {
	order="uboot_b uboot_a"
	sound uboot_a && return
	if sound uboot_b; then
		order="uboot_a uboot_b"
	else
		say "neither uboot_a nor uboot_b is known to be sound, do not start from the NAND before the loader steps"
	fi
}

factory_begin() {
	[ ! -e "$STATE" ] || die "a rollback is already in progress, the next step is $(next_step)"
	ubi_gate
	unit_gate
	factory_list "$1" "$2"
	[ "$(listed unit)" = "$(unit_line)" ] || die "$1 was saved on another unit"
	case $1 in */*) beside=${1%/*} ;; *) beside=. ;; esac
	for name in uboot_a uboot_b; do
		factory_file "$name" "$beside/$name.bin" "$(listed "${name}[.]bin")"
	done
	factory_loaders
	{
		for name in $FACTORY_SYSTEMS $order userdata; do
			echo "$name factory"
		done
	} > "$STATE.new"
	mv "$STATE.new" "$STATE"
	say "factory rollback order: system_b, boot_b, system_a, boot_a, the saved cache, ${order% *}, ${order#* }, userdata"
	say "every volume gets its saved content back as it is, no slot has to stay bootable"
}

do_rollback() {
	[ $# -ge 1 ] || usage
	if [ "$1" = begin ]; then
		[ $# -eq 1 ] || usage
		rollback_begin
		return
	fi
	if [ "$1" = factory ]; then
		[ $# -eq 3 ] || usage
		factory_begin "$2" "$3"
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
		[ "$step" != "userdata factory" ] || say "now remove the access files: opendot-flash access undo ACCESS_DIR"
		return
	fi
	case $step in
	*" factory")
		factory_file "$@"
		case $1 in uboot_?) last_loader_gate "$1" "$bytes" "$3" ;; esac
		store "$@"
		finish_step
		return
		;;
	esac
	check_file "$@"
	slot_gate "$1" newest
	case $1 in
	uboot_?)
		if [ "$(busybox sed -n 2p "$STATE")" = "uboot_$(other "${1#uboot_}")" ]; then
			last_loader_gate "$1" "$bytes" "$3"
		else
			partner_gate "$1" "uboot_$(other "${1#uboot_}")" "$2" "$3"
		fi
		;;
	esac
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
	[ $# -gt 0 ] || set -- . -path ./opendot -prune -o -path './techo5-linux*' -print
	(cd "$MNT" && busybox find "$@") > "$RUN/found" || return 1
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

no_nul_or_cr() {
	[ "$(busybox tr -d '\000\r' < "$1" | busybox wc -c)" -eq "$(size_of "$1")" ] || die "$1 holds a NUL or CR byte"
}

wpa_file() {
	plain "$1" 1 65536
	no_nul_or_cr "$1"
	[ "$(busybox tail -c 1 "$1" | busybox wc -l)" -eq 1 ] || die "$1 does not end with a newline"
	fault=$(busybox awk '
		function valid(name) {
			if (name == "ssid") return /^ssid=".+"$/ && length($0) <= 39 || /^ssid=[0-9a-fA-F]+$/ && length($0) % 2 && length($0) <= 69
			if (name == "psk") return /^psk=".+"$/ && length($0) >= 14 && length($0) <= 69 || /^psk=[0-9a-fA-F]+$/ && length($0) == 68
			return /^key_mgmt=(WPA-PSK|SAE|WPA-PSK SAE|SAE WPA-PSK|NONE)$/ || /^proto=(RSN|WPA|RSN WPA|WPA RSN)$/ ||
				/^(pairwise|group)=(CCMP|TKIP|CCMP TKIP|TKIP CCMP)$/ || /^(scan_ssid|disabled)=[01]$/ || /^mode=[0-5]$/ ||
				/^ieee80211w=[0-2]$/ || /^priority=[0-9]+$/
		}
		{ gsub(/^[ \t]+|[ \t]+$/, "") }
		/^network[ \t]*=/ { if (inside) exit; if ($0 != "network={") { wrong = NR; exit } inside = NR; split("", seen); next }
		!inside && /^country=/ && !/^country=[A-Z][A-Z]$/ { wrong = NR; exit }
		!inside || $0 == "" || /^#/ { next }
		$0 == "}" {
			open = seen["key_mgmt"] == "key_mgmt=NONE"
			if (!seen["ssid"] || !seen["psk"] == !open || seen["key_mgmt"] == "key_mgmt=SAE" && seen["psk"] !~ /"/) { wrong = inside; exit }
			if (seen["disabled"] != "disabled=1" && (!seen["mode"] || seen["mode"] == "mode=0")) found = 1
			inside = 0
			next
		}
		{ name = $0; sub(/=.*/, "", name); if (seen[name] || !valid(name)) { wrong = NR; exit } seen[name] = $0 }
		END {
			if (wrong) print "line " wrong " is not of a kind that this tool knows: ssid and psk of WPA2 or WPA3, or an open network, each field once, no comment behind a value"
			else if (inside) print "the network block of line " inside " does not end"
			else if (!found) print "no network block that is not disabled"
		}' "$1") || die "$1 cannot be read"
	[ -z "$fault" ] || die "$1: $fault"
}

key_list() {
	plain "$1" 81 324
	no_nul_or_cr "$1"
	lines=$(busybox wc -l < "$1")
	[ "$n" -eq $((lines * 81)) ] &&
		[ "$(busybox grep -cxE 'ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI[A-P][A-Za-z0-9+/]{42}' "$1")" -eq "$lines" ] ||
		die "$1 is not 1 to 4 ssh-ed25519 keys without options or comments, one on a line"
	[ "$(busybox sort -u "$1" | busybox wc -l)" -eq "$lines" ] || die "$1 has a key twice"
}

host_key() {
	plain "$1" 83 83
	[ "$(busybox head -c 19 "$1" | hex)" = 0000000b7373682d6564323535313900000040 ] ||
		die "$1 is not an ed25519 host key of Dropbear"
}

mac_file() {
	plain "$1" 13 18
	no_nul_or_cr "$1"
	[ "$(busybox wc -l < "$1")" -eq 1 ] && [ "$(busybox tail -c 1 "$1" | busybox wc -l)" -eq 1 ] &&
		busybox grep -qxE '[0-9a-f]{12}|([0-9a-f]{2}:){5}[0-9a-f]{2}' "$1" ||
		die "$1 is not one line with a MAC address in lowercase hex digits"
	case $(busybox tr -d ':\n' < "$1") in
	000000000000 | ffffffffffff | ?[13579bdf]*) die "$1 is not the address of one station" ;;
	esac
}

check_access() {
	[ -d "$1" ] && [ ! -L "$1" ] || die "$1 is not a directory"
	for path in "$1"/* "$1"/.[!.]* "$1"/..?*; do
		[ -e "$path" ] || [ -L "$path" ] || continue
		case ${path##*/} in
		wpa_supplicant.conf | authorized_keys | dropbear_ed25519_host_key | wlan-mac) ;;
		*) die "$path does not belong into userdata/techo5-linux" ;;
		esac
		[ -f "$path" ] && [ ! -L "$path" ] || die "$path is not a regular file"
	done
	for name in $ACCESS_FILES; do
		[ -f "$1/$name" ] || die "$1 has no $name"
	done
	wpa_file "$1/wpa_supplicant.conf"
	key_list "$1/authorized_keys"
	host_key "$1/dropbear_ed25519_host_key"
	access_names=$ACCESS_FILES
	[ -f "$1/wlan-mac" ] || return 0
	mac_file "$1/wlan-mac"
	access_names="$ACCESS_FILES wlan-mac"
}

access_path() {
	case $1 in
	dropbear_ed25519_host_key) echo "dropbear/$1" ;;
	*) echo "$1" ;;
	esac
}

access_matches() {
	held=$MNT/techo5-linux
	[ -d "$held" ] && [ ! -L "$held" ] && [ -d "$held/dropbear" ] && [ ! -L "$held/dropbear" ] || return 1
	wanted=$({
		echo dropbear
		for name in $access_names; do
			access_path "$name"
		done
	} | busybox sort)
	found=$(cd "$held" && busybox find . -name . -o -print | busybox sed 's|^[.]/||' | busybox sort)
	[ "$found" = "$wanted" ] || return 1
	for name in $access_names; do
		file=$held/$(access_path "$name")
		[ -f "$file" ] && [ ! -L "$file" ] && busybox cmp -s "$1/$name" "$file" || return 1
	done
}

access_modes() {
	for file in "$MNT/techo5-linux" "$MNT/techo5-linux/dropbear"; do
		[ -n "$(busybox find "$file" -maxdepth 0 -perm 0700 -user 0 -group 0)" ] || return 1
	done
	for name in $access_names; do
		[ -n "$(busybox find "$MNT/techo5-linux/$(access_path "$name")" -perm 0600 -user 0 -group 0)" ] || return 1
	done
}

there() {
	[ -e "$1" ] || [ -L "$1" ]
}

rest_print() {
	fingerprint . -name . -o -path ./techo5-linux -prune -o -path ./techo5-linux.new -prune -o -print
}

rest_unchanged() {
	after=$(rest_print) || broken "userdata cannot be read in full"
	[ "$after" = "$1" ] || broken "userdata changed outside techo5-linux"
}

access_gate() {
	[ ! -e "$STATE" ] || die "a rollback is in progress"
	ubi_gate
	unit_gate
	locate userdata
	clean || die "userdata has an upd_marker or is corrupted"
	[ $# -eq 0 ] || check_access "$1"
	mkdir -p "$MNT"
	busybox mount -t ubifs -o ro,noatime ubi0:userdata "$MNT" ||
		die "userdata does not mount read-only, it may never have been formatted; this tool never formats it"
	trap leave_userdata EXIT
}

write_access() {
	made=$MNT/techo5-linux.new
	mkdir "$made" "$made/dropbear" && busybox chown 0:0 "$made" "$made/dropbear" && chmod 0700 "$made" "$made/dropbear" ||
		broken "writing userdata/techo5-linux"
	for name in $access_names; do
		file=$made/$(access_path "$name")
		busybox cat "$1/$name" > "$file" && busybox chown 0:0 "$file" && chmod 0600 "$file" || broken "writing userdata/techo5-linux"
	done
	busybox sync
	mv "$made" "$MNT/techo5-linux" || broken "writing userdata/techo5-linux"
	busybox sync
}

access_undo() {
	[ $# -eq 1 ] || usage
	given=${1%/}
	access_gate "$given"
	for file in "$MNT/opendot" "$BASELINE" "$BASELINE.new"; do
		! there "$file" || die "userdata still holds opendot or its first backup, take them back first with: opendot-flash rollback"
	done
	before=$(rest_print) || die "userdata cannot be read in full"
	present=0
	if there "$MNT/techo5-linux"; then
		access_matches "$given" || die "userdata/techo5-linux does not hold exactly the files of $given, nothing is removed"
		present=1
	fi
	if [ "$present" -eq 1 ] || there "$MNT/techo5-linux.new"; then
		unmount_userdata
		mount_userdata rw
		if [ "$present" -eq 1 ]; then
			rm -rf "$MNT/techo5-linux.new" && mv "$MNT/techo5-linux" "$MNT/techo5-linux.new" || broken "removing userdata/techo5-linux"
			busybox sync
		fi
		rm -rf "$MNT/techo5-linux.new" || broken "removing userdata/techo5-linux"
		unmount_userdata
		mount_userdata ro
	fi
	! there "$MNT/techo5-linux" && ! there "$MNT/techo5-linux.new" || broken "userdata/techo5-linux is still there"
	rest_unchanged "$before"
	unmount_userdata
	trap - EXIT
	say "VERIFIED userdata has no techo5-linux, the rest of userdata unchanged"
}

access_check() {
	[ $# -eq 0 ] || usage
	access_gate
	for file in "$MNT/opendot" "$BASELINE" "$BASELINE.new" "$MNT/techo5-linux" "$MNT/techo5-linux.new"; do
		! there "$file" || die "userdata already holds ${file##*/}"
	done
	rest_print > /dev/null || die "userdata cannot be read in full"
	unmount_userdata
	trap - EXIT
	say "VERIFIED userdata has no opendot and no techo5-linux"
}

do_access() {
	if [ "${1:-}" = check ]; then
		shift
		access_check "$@"
		return
	fi
	if [ "${1:-}" = undo ]; then
		shift
		access_undo "$@"
		return
	fi
	[ $# -eq 1 ] || usage
	given=${1%/}
	access_gate "$given"
	before=$(rest_print) || die "userdata cannot be read in full"
	present=0
	if there "$MNT/techo5-linux"; then
		access_matches "$given" && access_modes ||
			die "userdata already has a techo5-linux, and it does not hold exactly these files with their modes and owner"
		say "userdata/techo5-linux already holds these files, not written again"
		present=1
	fi
	if [ "$present" -eq 0 ] || there "$MNT/techo5-linux.new"; then
		unmount_userdata
		mount_userdata rw
		rm -rf "$MNT/techo5-linux.new" || broken "removing an unfinished techo5-linux"
		[ "$present" -eq 1 ] || write_access "$given"
		unmount_userdata
		mount_userdata ro
	fi
	access_matches "$given" && access_modes || broken "userdata/techo5-linux differs from $given"
	for name in $access_names; do
		say "VERIFIED userdata/techo5-linux/$(access_path "$name")"
	done
	rest_unchanged "$before"
	say "VERIFIED the rest of userdata unchanged"
	unmount_userdata
	trap - EXIT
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
	say "ubi0 is detached; go on with block status for a bench check, or end the session with: reboot -f, then cut the power for 10 s"
}

misc_record() {
	record=$(part "$1" $((0x360)) 8 | hex)
	case $record in
	00414242????????) ;;
	*) return 1 ;;
	esac
	record_a=$((0x$(echo "$record" | busybox cut -c11-12)))
	record_b=$((0x$(echo "$record" | busybox cut -c13-14)))
	if [ $((record_a & 15)) -ge $((record_b & 15)) ]; then
		record_top=a record_byte=$record_a
	else
		record_top=b record_byte=$record_b
	fi
}

settled_record() {
	misc_record "$1" || die "$2 has no BL2 record"
	[ $((record_byte & 0x80)) -ne 0 ] || die "$2 starts slot $record_top, which is not marked successful"
}

bench_gate() {
	[ ! -e "$STATE" ] || die "a rollback is in progress"
	ubi_gate
	unit_gate
}

saved_state() {
	saved=${1%/}
	[ -d "$saved" ] && [ ! -L "$saved" ] || die "$saved is not a directory"
	sha_ok "$2"
	for name in uboot_a uboot_b misc SHA256SUMS; do
		[ -f "$saved/$name" ] && [ ! -L "$saved/$name" ] || die "$saved has no $name"
	done
	[ "$(digest < "$saved/SHA256SUMS")" = "$2" ] || die "$saved is not the state that was saved, its SHA256SUMS differs"
	for name in uboot_a uboot_b misc; do
		[ "$(digest < "$saved/$name")  $name" = "$(busybox grep "  $name\$" "$saved/SHA256SUMS")" ] || die "$saved/$name is damaged"
	done
	busybox grep -qxF "$3  idme_nand" "$saved/SHA256SUMS" || die "$saved was saved on another unit"
	for name in uboot_a uboot_b; do
		[ "$(size_of "$saved/$name")" -eq $((4 * LEB)) ] || die "$saved/$name has another size"
		check_loader "$saved/$name" $((4 * LEB)) "${name#uboot_}"
	done
	[ "$(size_of "$saved/misc")" -eq "$LEB" ] || die "$saved/misc has another size"
	settled_record "$saved/misc" "$saved/misc"
}

bench_save() {
	[ $# -eq 1 ] || usage
	[ ! -e "$1" ] && [ ! -L "$1" ] || die "$1 already exists"
	bench_gate
	for name in uboot_a uboot_b; do
		sound "$name" || die "$name is not a sound loader, this state is not worth saving"
	done
	locate misc
	clean && [ "$(busybox wc -c < "$node" 2> /dev/null)" = "$capacity" ] || die "misc cannot be read in full"
	settled_record "$node" misc
	mkdir "$1" || broken "making $1"
	for name in uboot_a uboot_b misc; do
		locate "$name"
		busybox cat "$node" > "$1/$name" && busybox cmp -s "$node" "$1/$name" || broken "copying $name to $1"
		echo "$(digest < "$1/$name")  $name" >> "$1/SHA256SUMS"
	done
	echo "$(cat "$UNIT")  idme_nand" >> "$1/SHA256SUMS"
	sums=$(digest < "$1/SHA256SUMS")
	(saved_state "$1" "$sums" "$(cat "$UNIT")") || broken "the copy in $1 is not complete"
	say "SAVED uboot_a, uboot_b and misc in $1, SHA-256 of its SHA256SUMS $sums"
}

bench_break() {
	[ $# -eq 5 ] || usage
	case $1 in uboot_a | uboot_b) ;; *) die "only uboot_a or uboot_b can be broken for a check" ;; esac
	bench_gate
	saved_state "$4" "$5" "$(cat "$UNIT")"
	[ -f "$2" ] && [ ! -L "$2" ] || die "$2 is not a regular file"
	sha_ok "$3"
	bytes=$(size_of "$2")
	[ "$bytes" -eq $((4 * LEB)) ] && [ "$(digest < "$2")" = "$3" ] || die "$2 does not have the expected size and SHA-256"
	slot=${1#uboot_}
	sound "uboot_$(other "$slot")" || die "uboot_$(other "$slot") is not a sound loader, $1 stays as it is"
	locate misc
	settled_record "$node" misc
	[ "$record_top" != "$slot" ] || die "misc starts slot $slot, only the other loader can be broken"
	if ! holds "$1" "$bytes" "$3"; then
		sound "$1" || die "$1 is not a sound loader, first run: opendot-flash bench restore"
		locate "$1"
		check_loader "$node" "$capacity" "$slot"
		# shellcheck disable=SC2046
		set -- "$@" $(busybox cmp -l "$node" "$2" | busybox head -n 2)
		[ $# -eq 8 ] || die "$2 must differ from $1 in exactly one byte"
		[ "$6" -gt "$loader_at" ] && [ "$6" -le $((loader_at + loader_length)) ] || die "$2 is broken outside its loader"
		flip=$((0$7 ^ 0$8))
		[ $((flip & (flip - 1))) -eq 0 ] || die "$2 must differ from $1 in exactly one bit"
		update "$1" "$2"
	fi
	holds "$1" "$bytes" "$3" || broken "the readback of $1 differs, or its upd_marker is not 0"
	! sound "$1" || broken "$1 is still a sound loader"
	say "BROKEN $1 $bytes bytes $3, on purpose; uboot_$(other "$slot") is sound"
}

bench_restore() {
	[ $# -eq 2 ] || usage
	bench_gate
	saved_state "$1" "$2" "$(cat "$UNIT")"
	loader_order
	say "order: $order misc"
	for loader in $order; do
		store_loader "$loader" "$saved/$loader" "$(digest < "$saved/$loader")"
	done
	bytes=$LEB
	store misc "$saved/misc" "$(digest < "$saved/misc")"
	say "RESTORED uboot_a, uboot_b and misc"
}

do_bench() {
	action=${1:-}
	[ $# -eq 0 ] || shift
	case $action in
	save) bench_save "$@" ;;
	break) bench_break "$@" ;;
	restore) bench_restore "$@" ;;
	*) usage ;;
	esac
}

ubi_crc() {
	printf '%08x\n' $((0x$(busybox crc32) ^ 0xffffffff))
}

header_ok() {
	[ "$(part "$1" "$2" 60 | ubi_crc)" = "$(part "$1" $(($2 + 60)) 4 | hex)" ]
}

raw_data() {
	busybox dd if="$RAW" bs="$PAGE" skip=$(($1 * 64 + 1)) count=63 2> /dev/null
}

raw_block() {
	busybox dd if="$RAW" bs="$PAGE" skip=$(($1 * 64)) count=64 2> /dev/null > "$2" && [ "$(size_of "$2")" -eq "$PEB" ] ||
		broken "reading block $1"
}

blank() {
	[ "$(busybox tr -d '\377' | busybox head -c 1 | busybox wc -c)" -eq 0 ]
}

raw_scan() {
	mtd_gate
	[ ! -e "$UBI/ubi0" ] || die "ubi0 is attached, run first: opendot-flash detach"
	[ "$(value "$MTD/mtd7/erasesize") $(value "$MTD/mtd7/writesize")" = "$PEB $PAGE" ] || die "mtd7 has another geometry"
	pebs=$(($(value "$MTD/mtd7/size") / PEB))
	[ "$pebs" -eq 2027 ] || die "mtd7 has $pebs blocks instead of 2027"
	mkdir -p "$RUN"
	n=0
	while [ "$n" -lt "$pebs" ]; do
		busybox dd if="$RAW" bs=64 skip=$((n * 4096 + 32)) count=1 2> /dev/null || broken "block $n of mtd7 cannot be read"
		n=$((n + 1))
	done > "$HEADS"
	[ "$(size_of "$HEADS")" -eq $((pebs * 64)) ] || broken "mtd7 cannot be read in full"
	busybox hexdump -v -e '64/1 "%02x" "\n"' "$HEADS" | busybox awk '
		/^f+$/ { print NR - 1, "free"; next }
		/^55424921/ { print NR - 1, substr($0, 17, 8) ":" substr($0, 25, 8), substr($0, 81, 16), substr($0, 13, 2); next }
		{ print NR - 1, "other" }' > "$BLOCKS"
	! busybox grep -q ' 7ffff00[01]:' "$BLOCKS" || die "mtd7 has a UBI fastmap, raw blocks are not touched"
}

leb_name() {
	printf '%08x:%08x\n' "$1" "$2"
}

only_block() {
	# shellcheck disable=SC2046
	set -- "$1" "$2" $(busybox awk -v leb="$(leb_name "$1" "$2")" '$2 == leb { print $1 }' "$BLOCKS")
	advice="attach lets UBI clean up"
	[ "$1" != "$TABLE" ] || advice="attach lets UBI clean up, but after a failed start in check 7 run table drop first"
	[ $# -eq 3 ] || die "block $2 of volume $1 is $(($# - 2)) times in the NAND, not once; $advice"
	header_ok "$HEADS" $(($3 * 64)) || die "the UBI header of block $3 is damaged"
	peb=$3
}

raw_unit() {
	sha_ok "$1"
	raw_scan
	only_block 4 0
	raw_data "$peb" > "$RUN/idme"
	[ "$(size_of "$RUN/idme")" -eq "$LEB" ] || broken "idme_nand cannot be read in full"
	unit=$(digest < "$RUN/idme")
	rm -f "$RUN/idme"
	[ "$unit" = "$1" ] || die "this is another unit, its fingerprint is $unit"
}

raw_sound() {
	: > "$RUN/loader"
	for lnum in 0 1 2 3; do
		(only_block "$1" "$lnum") > /dev/null 2>&1 || return 1
		only_block "$1" "$lnum"
		raw_data "$peb" >> "$RUN/loader"
	done
	[ "$1" -eq 0 ] && letter=a || letter=b
	(check_loader "$RUN/loader" "$(size_of "$RUN/loader")" "$letter") > /dev/null 2>&1
}

unused() {
	raw_block "$1" "$RUN/target"
	[ "$(part "$RUN/target" 0 5 | hex)" = 5542492301 ] && header_ok "$RUN/target" 0 && part "$RUN/target" "$HALF" "$PEB" | blank
}

nearest() {
	for n in $(busybox awk -v from="$1" -v up="$2" '$2 == "free" && (up ? $1 > from : $1 < from) { print $1 }' "$BLOCKS" |
		if [ "$2" -eq 1 ]; then busybox sort -n; else busybox sort -rn; fi | busybox head -n 20); do
		if unused "$n"; then
			echo "$n"
			return
		fi
	done
	echo none
}

block_status() {
	[ $# -eq 1 ] || usage
	raw_unit "$1"
	for entry in misc:6:1 uboot_a:0:4 uboot_b:1:4; do
		rest=${entry#*:}
		lnum=0
		while [ "$lnum" -lt "${rest#*:}" ]; do
			busybox awk -v leb="$(leb_name "${rest%:*}" "$lnum")" -v name="${entry%%:*} $lnum" \
				'$2 == leb { print "opendot-flash: " name " in block " $1 ", sequence 0x" $3 ", copy flag " $4 }' "$BLOCKS"
			lnum=$((lnum + 1))
		done
	done
	for entry in uboot_a:0 uboot_b:1; do
		if raw_sound "${entry#*:}"; then state=sound; else state="not sound"; fi
		say "${entry%:*} is $state"
	done
	only_block 6 0
	raw_data "$peb" > "$RUN/misc"
	if misc_record "$RUN/misc"; then
		say "misc has the record $record, BL2 looks at slot $record_top first"
	else
		say "misc has no BL2 record"
	fi
	say "free blocks next to misc: $(nearest "$peb" 0) in front of it, $(nearest "$peb" 1) behind it"
}

number_ok() {
	case $1 in '' | 0?* | *[!0-9]* | ?????*) die "$1 is not a block number" ;; esac
}

block_save() {
	[ $# -eq 3 ] || usage
	number_ok "$2"
	[ ! -e "$3" ] && [ ! -L "$3" ] || die "$3 already exists"
	raw_unit "$1"
	busybox grep -qE "^$2 0000000[016]:" "$BLOCKS" || die "block $2 does not belong to misc, uboot_a or uboot_b"
	nanddump -s $(($2 * PEB)) -l "$PEB" -f "$3" "$RAW" 2> "$RUN/notes" || broken "nanddump of block $2"
	! busybox grep -q uncorrectable "$RUN/notes" || broken "block $2 has uncorrectable bit errors"
	raw_block "$2" "$RUN/target"
	busybox cmp -s "$3" "$RUN/target" || broken "two reads of block $2 differ"
	say "SAVED block $2, SHA-256 $(digest < "$3") $3"
}

header_word() {
	echo "$1" | busybox cut -c"$(($2 * 2 + 1))-$((($2 + $3) * 2))"
}

data_change() {
	if busybox cmp -s "$RUN/old" "$RUN/new"; then
		change=same
		return
	fi
	[ "$volume" -eq 6 ] || die "the data of a loader block must stay as it is"
	if blank < "$RUN/new"; then
		[ "$copy" = 01 ] || die "blank data needs the copy flag"
		change=blank
		return
	fi
	misc_record "$RUN/old" || die "misc has no BL2 record that could be changed"
	places=$(busybox cmp -l "$RUN/old" "$RUN/new" | busybox awk '
		$1 >= 865 && $1 <= 868 { magic = 1; next }
		$1 == 870 || $1 == 871 { slots = 1; next }
		{ print "other"; exit }
		END { print magic + 0, slots + 0 }' | busybox head -n 1)
	case $places in
	"1 0")
		[ "$(part "$RUN/new" 864 4 | hex)" = 00000000 ] || die "a removed record starts with four zero bytes"
		change=none
		;;
	"0 1") change=$(part "$RUN/new" 869 2 | hex) ;;
	*) die "the file changes misc outside the record" ;;
	esac
}

loader_need() {
	good=''
	! raw_sound 0 || good=a
	! raw_sound 1 || good=${good}b
	case $change in
	8e1f) case $good in a*) ;; *) die "this record needs a sound uboot_a as the way back" ;; esac ;;
	1f8e) case $good in *b) ;; *) die "this record needs a sound uboot_b as the way back" ;; esac ;;
	none) [ -n "$good" ] || die "without a record at least one loader must be sound" ;;
	same | blank | 0000) [ "$good" = ab ] || die "this change needs two sound loaders" ;;
	*) die "the record $change is not one of the bench checks" ;;
	esac
}

block_write() {
	[ $# -eq 6 ] || usage
	number_ok "$2"
	target=$2
	file=$3
	[ ! -e "$STATE" ] || die "a rollback is in progress"
	[ -f "$file" ] && [ ! -L "$file" ] || die "$file is not a regular file"
	sha_ok "$4"
	[ "$(size_of "$file")" -eq "$PEB" ] && [ "$(digest < "$file")" = "$4" ] || die "$file does not have the expected size and SHA-256"
	raw_unit "$1"
	saved_state "$5" "$6" "$1"
	new=$(part "$file" "$HALF" 64 | hex)
	[ "$(header_word "$new" 0 6)" = 554249210101 ] && header_ok "$file" "$HALF" || die "$file has no valid UBI volume header"
	copy=$(header_word "$new" 6 1)
	case $(header_word "$new" 8 4) in
	00000000) volume=0 ;;
	00000001) volume=1 ;;
	00000006) volume=6 ;;
	*) die "$file does not belong to misc, uboot_a or uboot_b" ;;
	esac
	only_block "$volume" "0x$(header_word "$new" 12 4)"
	live=$peb
	raw_block "$live" "$RUN/live"
	old=$(part "$RUN/live" "$HALF" 64 | hex)
	part "$RUN/live" 0 "$HALF" > "$RUN/old"
	part "$file" 0 "$HALF" | busybox cmp -s - "$RUN/old" || die "$file has another erase counter header than block $live"
	part "$RUN/live" $((HALF + 64)) $((PAGE - HALF - 64)) > "$RUN/old"
	part "$file" $((HALF + 64)) $((PAGE - HALF - 64)) | busybox cmp -s - "$RUN/old" || die "$file changes more than the header"
	[ "$(header_word "$new" 7 1)$(header_word "$new" 16 4)$(header_word "$new" 36 4)$(header_word "$new" 48 12)" = \
		"$(header_word "$old" 7 1)$(header_word "$old" 16 4)$(header_word "$old" 36 4)$(header_word "$old" 48 12)" ] ||
		die "$file changes a field of the header that must stay"
	part "$RUN/live" "$PAGE" "$LEB" > "$RUN/old"
	part "$file" "$PAGE" "$LEB" > "$RUN/new"
	data_change
	length=$((0x$(header_word "$new" 20 4)))
	case $copy in
	00) [ "$(header_word "$new" 20 16)" = 00000000000000000000000000000000 ] || die "$file has a data length without the copy flag" ;;
	01)
		[ "$length" -gt 0 ] && [ "$length" -le "$LEB" ] && [ "$(header_word "$new" 24 8)" = 0000000000000000 ] ||
			die "$file has a wrong data length"
		source=$RUN/new
		[ "$change" != blank ] || source=$RUN/old
		[ "$(part "$source" 0 "$length" | ubi_crc)" = "$(header_word "$new" 32 4)" ] && part "$source" "$length" "$LEB" | blank ||
			die "$file has a wrong checksum of its data, make it with --copy"
		;;
	*) die "$file has a wrong copy flag" ;;
	esac
	ahead=$((0x$(header_word "$new" 40 8) - 0x$(header_word "$old" 40 8)))
	[ "$ahead" -ge 0 ] && [ "$ahead" -le "$STEP_LIMIT" ] || die "the sequence number must be 0 to $STEP_LIMIT above that of block $live"
	loader_need
	if [ "$target" -ne "$live" ]; then
		[ "$volume" -eq 6 ] || die "a block of a loader can only be replaced in place, that is block $live"
		[ "$ahead" -gt 0 ] || die "an added block needs a higher sequence number, UBI could not attach otherwise"
		busybox grep -qx "$target free" "$BLOCKS" && unused "$target" || die "block $target is not free"
		[ "$(part "$RUN/target" 24 4 | hex)" = "$(part "$file" 24 4 | hex)" ] || die "block $target belongs to another UBI image"
	fi
	say "volume $volume, change $change, copy flag $copy, sequence number +$ahead, block in use $live, written to block $target"
	hint="attach UBI and run: opendot-flash bench restore"
	program "$target" "$file"
	say "VERIFIED block $target $4"
	say "do not attach UBI now, it would clean up; next: reboot -f, then cut the power for 10 s"
}

program() {
	flash_erase "$RAW" $(($1 * PEB)) 1 > "$RUN/notes" 2>&1 || broken "flash_erase of block $1"
	! busybox grep -qiE 'bad|fail' "$RUN/notes" || broken "block $1 cannot be erased"
	raw_block "$1" "$RUN/target"
	blank < "$RUN/target" || broken "block $1 is not blank after it was erased"
	n=0
	while [ "$n" -lt 64 ]; do
		part "$2" $((n * PAGE)) "$PAGE" > "$RUN/page"
		if ! blank < "$RUN/page"; then
			busybox dd if="$RUN/page" of="$RAW" bs="$PAGE" seek=$(($1 * 64 + n)) count=1 conv=notrunc 2> /dev/null ||
				broken "writing page $n of block $1; $hint"
		fi
		n=$((n + 1))
	done
	busybox sync
	raw_block "$1" "$RUN/target"
	busybox cmp -s "$2" "$RUN/target" || broken "the readback of block $1 differs; $hint"
}

table_find() {
	raw_unit "$1"
	for lnum in 0 1; do
		busybox awk -v leb="$(leb_name "$TABLE" "$lnum")" -v name="volume table $lnum" \
			'$2 == leb { print "opendot-flash: " name " in block " $1 ", sequence 0x" $3 ", copy flag " $4 }' "$BLOCKS"
	done
	for lnum in 0 1; do
		only_block "$TABLE" "$lnum"
		raw_block "$peb" "$RUN/table$lnum"
		part "$RUN/table$lnum" "$PAGE" "$TABLE_BYTES" > "$RUN/data$lnum"
		! blank < "$RUN/data$lnum" && part "$RUN/table$lnum" $((PAGE + TABLE_BYTES)) "$PEB" | blank ||
			die "block $peb does not hold a volume table of $TABLE_BYTES bytes"
	done
	busybox cmp -s "$RUN/data0" "$RUN/data1" || die "the two copies of the volume table differ; attach lets UBI repair them"
	for entry in uboot_a:0 uboot_b:1; do
		raw_sound "${entry#*:}" || die "${entry%:*} is not a sound loader"
	done
	only_block 6 0
	raw_data "$peb" > "$RUN/misc"
	settled_record "$RUN/misc" misc
}

newest() {
	for n in $(busybox awk '$3 != "" { print $3, $1 }' "$BLOCKS" | busybox sort -r | busybox awk '{ print $2 }'); do
		if header_ok "$HEADS" $((n * 64)); then
			busybox awk -v peb="$n" '$1 == peb { print $3 }' "$BLOCKS"
			return
		fi
	done
}

table_status() {
	[ $# -eq 1 ] || usage
	table_find "$1"
	for lnum in 0 1; do
		only_block "$TABLE" "$lnum"
		say "free blocks next to volume table $lnum: $(nearest "$peb" 0) in front of it, $(nearest "$peb" 1) behind it"
	done
	say "the volume table is whole, both loaders are sound, misc starts slot $record_top"
}

table_add() {
	[ $# -eq 4 ] || usage
	case $2 in 0 | 1) ;; *) usage ;; esac
	case $3 in whole | torn) ;; *) usage ;; esac
	case $4 in front) up=0 ;; behind) up=1 ;; *) usage ;; esac
	[ ! -e "$STATE" ] || die "a rollback is in progress"
	table_find "$1"
	only_block "$TABLE" "$2"
	live=$peb
	target=$(nearest "$live" "$up")
	[ "$target" != none ] || die "there is no free block $4 of block $live"
	unused "$target" || die "block $target is not free"
	[ "$(part "$RUN/target" 24 4 | hex)" = "$(part "$RUN/table$2" 24 4 | hex)" ] || die "block $target belongs to another UBI image"
	old=$(part "$RUN/table$2" "$HALF" 64 | hex)
	[ "$(header_word "$old" 0 6)$(header_word "$old" 7 1)" = 55424921010105 ] || die "block $live has another UBI volume header than a volume table"
	last=$(newest)
	[ -n "$last" ] || die "no block has a sound UBI volume header"
	sum=$(ubi_crc < "$RUN/data$2")
	new="$(header_word "$old" 0 6)01$(header_word "$old" 7 13)$(printf '%08x' "$TABLE_BYTES")0000000000000000$sum"
	new="$new$(header_word "$old" 36 4)$(printf '%016x' $((0x$last + 1)))$(header_word "$old" 48 12)"
	binary "$new" > "$RUN/header"
	[ "$(size_of "$RUN/header")" -eq 60 ] || broken "making the new header"
	new=$new$(ubi_crc < "$RUN/header")
	{
		part "$RUN/target" 0 "$HALF"
		binary "$new"
		part "$RUN/table$2" $((HALF + 64)) $((PAGE - HALF - 64))
		written=0
		if [ "$3" = whole ]; then
			part "$RUN/data$2" 0 "$TABLE_BYTES"
			written=$TABLE_BYTES
		fi
		busybox head -c $((LEB - written)) /dev/zero | busybox tr '\0' '\377'
	} > "$RUN/added"
	[ "$(size_of "$RUN/added")" -eq "$PEB" ] && header_ok "$RUN/added" "$HALF" || broken "making the new block"
	same=no
	[ "$(part "$RUN/added" "$PAGE" "$TABLE_BYTES" | ubi_crc)" != "$sum" ] || same=yes
	case $3$same in wholeyes | tornno) ;; *) broken "making a $3 volume table" ;; esac
	say "volume table $2, $3 copy, sequence number 0x$(printf '%016x' $((0x$last + 1))), block in use $live, written to block $target"
	hint="do not attach UBI, run first: opendot-flash table drop $1 $2"
	program "$target" "$RUN/added"
	say "VERIFIED block $target, block $live was not touched"
	say "do not attach UBI and do not reboot, the next start would clean up; next: cut the power for 10 s, then watch the console from the first start"
	say "if BL2 does not load U-Boot, the way back is: opendot-flash table drop $1 $2"
}

table_drop() {
	[ $# -eq 2 ] || usage
	case $2 in 0) twin=1 ;; 1) twin=0 ;; *) usage ;; esac
	[ ! -e "$STATE" ] || die "a rollback is in progress"
	raw_unit "$1"
	only_block "$TABLE" "$twin"
	raw_block "$peb" "$RUN/twin"
	leb=$(leb_name "$TABLE" "$2")
	# shellcheck disable=SC2046
	set -- "$1" "$2" $(busybox awk -v leb="$leb" '$2 == leb { print $3, $1 }' "$BLOCKS" | busybox sort | busybox awk '{ print $2 }')
	[ $# -ne 3 ] || die "volume table $2 has no second copy, there is nothing to drop"
	[ $# -eq 4 ] || die "volume table $2 is $(($# - 2)) times in the NAND, not twice"
	for n in "$3" "$4"; do
		header_ok "$HEADS" $((n * 64)) || die "the UBI header of block $n is damaged"
	done
	[ "$(busybox awk -v leb="$leb" '$2 == leb { print $3 }' "$BLOCKS" | busybox sort -u | busybox wc -l)" -eq 2 ] ||
		die "both copies have the same sequence number"
	raw_block "$3" "$RUN/kept"
	part "$RUN/kept" "$PAGE" "$LEB" > "$RUN/old"
	! blank < "$RUN/old" && part "$RUN/twin" "$PAGE" "$LEB" | busybox cmp -s - "$RUN/old" ||
		die "the older copy in block $3 is not the same as volume table $twin, nothing is dropped"
	raw_block "$4" "$RUN/target"
	at=0
	while [ "$at" -lt "$TABLE_BYTES" ] && ! part "$RUN/target" $((PAGE + at)) "$PAGE" | blank; do
		part "$RUN/target" $((PAGE + at)) "$PAGE" > "$RUN/page"
		part "$RUN/old" "$at" "$PAGE" | busybox cmp -s - "$RUN/page" || die "the newer copy in block $4 was not made by table add, nothing is dropped"
		at=$((at + PAGE))
	done
	part "$RUN/target" $((PAGE + at)) "$PEB" | blank || die "the newer copy in block $4 was not made by table add, nothing is dropped"
	say "volume table $2, block $3 stays, the newer copy in block $4 is erased"
	flash_erase "$RAW" $(($4 * PEB)) 1 > "$RUN/notes" 2>&1 || broken "flash_erase of block $4"
	! busybox grep -qiE 'bad|fail' "$RUN/notes" || broken "block $4 cannot be erased"
	raw_block "$4" "$RUN/target"
	blank < "$RUN/target" || broken "block $4 is not blank after it was erased"
	raw_block "$3" "$RUN/target"
	busybox cmp -s "$RUN/kept" "$RUN/target" || broken "block $3 changed"
	say "DROPPED block $4, block $3 was not touched"
	say "next: attach, wait 10 s, detach, so that UBI prepares the blank block again; table status must then list block $4 as free"
}

binary() {
	# shellcheck disable=SC2059
	printf "$(echo "$1" | busybox sed 's/../\\x&/g')"
}

do_table() {
	action=${1:-}
	[ $# -eq 0 ] || shift
	case $action in
	status) table_status "$@" ;;
	add) table_add "$@" ;;
	drop) table_drop "$@" ;;
	*) usage ;;
	esac
}

do_block() {
	action=${1:-}
	[ $# -eq 0 ] || shift
	case $action in
	status) block_status "$@" ;;
	save) block_save "$@" ;;
	write) block_write "$@" ;;
	*) usage ;;
	esac
}

command=${1:-}
[ $# -eq 0 ] || shift
case $command in
attach) do_attach "$@" ;;
status) [ $# -eq 0 ] || usage; do_status ;;
write) do_write "$@" ;;
verify) do_verify "$@" ;;
write-pair) do_write_pair "$@" ;;
verify-pair) do_verify_pair "$@" ;;
rollback) do_rollback "$@" ;;
provision) do_provision "$@" ;;
access) do_access "$@" ;;
baseline) do_baseline "$@" ;;
detach) [ $# -eq 0 ] || usage; do_detach ;;
bench) do_bench "$@" ;;
block) do_block "$@" ;;
table) do_table "$@" ;;
*) usage ;;
esac
