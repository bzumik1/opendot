#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu

KERNEL_ADDR=0x40200000
KERNEL_LIMIT=0x42fc0000
FDT_ADDR=0x46000000
RAMDISK_ADDR=0x52000000
FASTBOOT_BUF_SIZE=0x1000000
BOOT_IMG_SLACK=0x2000

usage() {
	echo "usage: $0 --image Image --dtb mt8519-amazon-cannoli-ram.dtb --out ram-linux.itb [--audio-read-only OD_ALSACTL_RO | --deadman SECONDS] [--extra-bin HOST_PATH:/GUEST/PATH ...]" >&2
	exit 2
}

fail() {
	echo "make-ram-linux-fit: $*" >&2
	exit 1
}

guest_path_ok() {
	case $1 in
	/init | /init/* | */ | *//* | */./* | */../* | */. | */..) return 1 ;;
	/*) ;;
	*) return 1 ;;
	esac
	case $1 in
	*[!A-Za-z0-9._/+-]*) return 1 ;;
	esac
}

guest_path_free() {
	for g in $guests; do
		case $1 in
		"$g" | "$g"/*) return 1 ;;
		esac
		case $g in
		"$1"/*) return 1 ;;
		esac
	done
}

readelf_tool() {
	for t in readelf aarch64-linux-gnu-readelf llvm-readelf; do
		if command -v "$t" >/dev/null; then
			echo "$t"
			return 0
		fi
	done
	return 1
}

is_elf() {
	[ "$(od -An -tx1 -N4 "$1" | tr -d ' ')" = 7f454c46 ]
}

stage1_elf_ok() {
	tool=$(readelf_tool) || fail "--extra-bin $1 is an ELF file, and no readelf, aarch64-linux-gnu-readelf or llvm-readelf is installed to check it"
	phdrs=$("$tool" -lW "$1") || fail "$tool cannot read the program headers of $1"
	dynamic=$("$tool" -dW "$1") || fail "$tool cannot read the dynamic section of $1"
	if [ "${2:-}" = audio ]; then
		[ "$(od -An -tx1 -j4 -N3 "$1" | tr -d ' ')" = 020101 ] &&
			[ "$(od -An -tx1 -j18 -N2 "$1" | tr -d ' ')" = b700 ] ||
			fail "audio helper must be a little-endian AArch64 ELF64"
		case "$phdrs$dynamic" in
		*INTERP* | *NEEDED*) fail "audio helper must be static" ;;
		*LOAD*) return 0 ;;
		*) fail "audio helper has no loadable segment" ;;
		esac
	fi
	interp=$(echo "$phdrs" | sed -n 's/.*Requesting program interpreter: \(.*\)]$/\1/p')
	needed=$(echo "$dynamic" | sed -n 's/.*NEEDED.*Shared library: \[\(.*\)\]$/\1/p')
	if [ -z "$interp" ]; then
		[ -z "$needed" ] || fail "--extra-bin $1 has no interpreter but needs $(echo $needed)"
		return 0
	fi
	[ "$interp" = /lib/ld-musl-aarch64.so.1 ] || fail "--extra-bin $1 needs the interpreter $interp; stage 1 has only /lib/ld-musl-aarch64.so.1"
	[ "$needed" = libc.so ] || fail "--extra-bin $1 needs $(echo $needed); stage 1 has only libc.so"
}

image=
dtb=
out=
deadman=0
audio=
extras=
guests=
while [ $# -gt 0 ]; do
	[ $# -ge 2 ] || usage
	case $1 in
	--image) image=$2 ;;
	--dtb) dtb=$2 ;;
	--out) out=$2 ;;
	--audio-read-only)
		[ -z "$audio" ] && [ -f "$2" ] && is_elf "$2" || fail "expected one read-only audio ELF"
		audio=$2
		stage1_elf_ok "$audio" audio
		LC_ALL=C grep -aFq 'usage: od-alsactl-ro get NAME' "$audio" &&
			! LC_ALL=C grep -aFq 'OD_ALSA_CTL' "$audio" || fail "expected od-alsactl-ro built with OD_READ_ONLY"
		;;
	--deadman)
		case $2 in
		'' | *[!0-9]* | 0?*) fail "--deadman needs a whole number of seconds: $2" ;;
		esac
		[ ${#2} -le 5 ] && { [ "$2" -eq 0 ] || { [ "$2" -ge 30 ] && [ "$2" -le 86400 ]; }; } ||
			fail "--deadman must be 0 or 30 to 86400 seconds: $2"
		deadman=$2
		;;
	--extra-bin)
		case $2 in
		*:*) ;;
		*) fail "--extra-bin needs HOST_PATH:/GUEST/PATH: $2" ;;
		esac
		host=${2%:*}
		guest=${2##*:}
		[ -f "$host" ] || fail "no such file for --extra-bin: $host"
		guest_path_ok "$guest" || fail "bad guest path for --extra-bin: $guest"
		guest_path_free "$guest" || fail "--extra-bin $guest repeats or collides with another --extra-bin path"
		! is_elf "$host" || stage1_elf_ok "$host"
		guests="$guests $guest"
		extras="$extras$guest:$host
"
		;;
	*) usage ;;
	esac
	shift 2
done
[ -n "$image" ] && [ -n "$dtb" ] && [ -n "$out" ] || usage
[ -s "$image" ] || fail "no such Image: $image"
[ -s "$dtb" ] || fail "no such DTB: $dtb"
command -v mkimage >/dev/null || fail "mkimage is not installed"
command -v dtc >/dev/null || fail "dtc is not installed; mkimage -f needs it"

sha256() {
	if command -v sha256sum >/dev/null; then
		sha256sum "$1" | awk '{ print $1 }'
	else
		shasum -a 256 "$1" | awk '{ print $1 }'
	fi
}

le64() {
	bytes=$(od -An -v -tu1 -j "$2" -N8 "$1")
	set -- $bytes
	[ $# -eq 8 ] || fail "short read of a 64-bit field"
	v=0
	shift_bits=0
	for b; do
		v=$((v | b << shift_bits))
		shift_bits=$((shift_bits + 8))
	done
	echo "$v"
}

[ "$(od -An -c -j56 -N4 "$image" | tr -d ' ')" = ARMd ] || fail "$image is not an arm64 Image"
text_offset=$(le64 "$image" 8)
image_size=$(le64 "$image" 16)
flags=$(le64 "$image" 24)
[ "$image_size" -gt 0 ] || fail "$image has no image_size"
[ "$text_offset" -eq 0 ] || fail "$image has text_offset $text_offset; booti_setup() would not keep it at $KERNEL_ADDR"
[ $((flags & 8)) -ne 0 ] || fail "$image has flags $flags without bit 3; booti_setup() would move it to the start of DRAM"
[ $((KERNEL_ADDR + image_size)) -le $((KERNEL_LIMIT)) ] ||
	fail "$image needs $image_size B at $KERNEL_ADDR, past $KERNEL_LIMIT"
[ "$(od -An -tx1 -N4 "$dtb" | tr -d ' ')" = d00dfeed ] || fail "$dtb is not a DTB"

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
trap 'exit 1' INT TERM

if [ -n "$audio" ]; then
	[ -z "$extras" ] && [ "$deadman" = 0 ] || fail "audio diagnostics have a fixed 900 s deadline and helper"
	LC_ALL=C grep -aFq 'OpenDot Safe Mode and ramp switches are read-only' "$image" ||
		fail "missing read-only speaker switches"
	LC_ALL=C grep -aFq 'OpenDot limits verified on %s, speaker playback %s' "$image" ||
		fail "missing amplifier limits"
	extras="/usr/sbin/od-alsactl-ro:$audio
"
	cp "$(dirname "$0")/ram-audio-init.sh" "$tmp/init"
else
cat >"$tmp/init" <<'EOF'
#!/bin/sh
export PATH=/usr/sbin:/sbin:/bin

mount -t proc proc /proc
mount -t sysfs sysfs /sys
mount -t devtmpfs devtmpfs /dev 2> /dev/null
mount -t pstore pstore /sys/fs/pstore 2> /dev/null

log() {
	echo "opendot-ramtest: $*" > /dev/kmsg
}

log up
[ -c /dev/pmsg0 ] && echo "opendot-ramtest: up" > /dev/pmsg0

feed() {
	log "watchdog open, fed every 5 s"
	while printf . >&3; do
		sleep 5
	done
}

(
	[ -c /dev/watchdog ] && feed 3> /dev/watchdog
	log "watchdog not fed from here, the board resets soon"
) &
feeder=$!
EOF

if [ "$deadman" -gt 0 ]; then
	cat >>"$tmp/init" <<EOF
(
	sleep $deadman
	[ -e /keepalive ] && exit 0
	log "deadman reset"
	kill \$feeder
	echo b > /proc/sysrq-trigger
) &
log "deadman $deadman s, run ': > /keepalive' to stay"
EOF
else
	cat >>"$tmp/init" <<'EOF'
log "no deadman, the watchdog is fed until a reset"
EOF
fi

cat >>"$tmp/init" <<'EOF'
log "version $(cat /proc/version)"
log "cpus online $(cat /sys/devices/system/cpu/online) processors $(grep -c ^processor /proc/cpuinfo)"
log "cmdline $(cat /proc/cmdline)"
log "uptime $(cat /proc/uptime)"
for f in /sys/fs/pstore/*; do
	[ -e "$f" ] && log "pstore $f"
done
if busybox dmesg > /dev/null 2>&1; then
	busybox dmesg | grep -E 'mtk_wdt|mtk-snfi|spi-nand|ubi|ttyGS|mtu3' | while IFS= read -r line; do
		log "dmesg $line"
	done
fi

ctty=
busybox setsid -c true < /dev/null > /dev/null 2>&1 && ctty="busybox setsid -c"
while :; do
	while [ ! -c /dev/ttyGS0 ]; do
		sleep 1
	done
	log "shell on ttyGS0"
	$ctty sh < /dev/ttyGS0 > /dev/ttyGS0 2>&1
	sleep 1
done
EOF

fi

pad() {
	n=$(((4 - $1 % 4) % 4))
	while [ "$n" -gt 0 ]; do
		printf '\0'
		n=$((n - 1))
	done
}

cpio_entry() {
	ino=$1
	mode=$2
	name=$3
	file=$4
	size=0
	[ -z "$file" ] || size=$(wc -c <"$file" | tr -d ' ')
	namesize=$((${#name} + 1))
	printf '070701%08X%08X%08X%08X%08X%08X%08X%08X%08X%08X%08X%08X%08X' \
		"$ino" "$mode" 0 0 1 0 "$size" 0 0 0 0 "$namesize" 0
	printf '%s\0' "$name"
	pad $((110 + namesize))
	[ -z "$file" ] || cat "$file"
	pad "$size"
}

extra_entries() {
	ino=2
	dirs=
	printf '%s' "$extras" | while IFS= read -r e; do
		guest=${e%%:*}
		host=${e#*:}
		parent=
		rest=${guest#/}
		while :; do
			case $rest in
			*/*) ;;
			*) break ;;
			esac
			parent=$parent${parent:+/}${rest%%/*}
			rest=${rest#*/}
			case " $dirs " in
			*" $parent "*) ;;
			*)
				cpio_entry "$ino" $((040755)) "$parent" ''
				ino=$((ino + 1))
				dirs="$dirs $parent"
				;;
			esac
		done
		cpio_entry "$ino" $((0100755)) "${guest#/}" "$host"
		ino=$((ino + 1))
	done
}

{
	cpio_entry 1 $((0100755)) init "$tmp/init"
	extra_entries
	cpio_entry 0 0 'TRAILER!!!' ''
} >"$tmp/overlay.cpio"
gzip -n -9 <"$tmp/overlay.cpio" >"$tmp/overlay.cpio.gz"
gzip -n -9 <"$image" >"$tmp/Image.gz"
cp "$dtb" "$tmp/board.dtb"

cat >"$tmp/ram-linux.its" <<EOF
/dts-v1/;

/ {
	description = "cannoli RAM-only Linux with the OpenDot ramtest overlay";
	#address-cells = <1>;

	images {
		kernel-1 {
			description = "Linux arm64 Image";
			data = /incbin/("Image.gz");
			type = "kernel";
			arch = "arm64";
			os = "linux";
			compression = "gzip";
			load = <$KERNEL_ADDR>;
			entry = <$KERNEL_ADDR>;
			hash-1 { algo = "sha256"; };
		};

		fdt-1 {
			description = "mt8519-amazon-cannoli-ro";
			data = /incbin/("board.dtb");
			type = "flat_dt";
			arch = "arm64";
			compression = "none";
			load = <$FDT_ADDR>;
			hash-1 { algo = "sha256"; };
		};

		ramdisk-1 {
			description = "opendot-ramtest overlay initramfs";
			data = /incbin/("overlay.cpio.gz");
			type = "ramdisk";
			arch = "arm64";
			os = "linux";
			compression = "none";
			load = <$RAMDISK_ADDR>;
			hash-1 { algo = "sha256"; };
		};
	};

	configurations {
		default = "conf-1";

		conf-1 {
			description = "cannoli RAM-only Linux";
			kernel = "kernel-1";
			fdt = "fdt-1";
			ramdisk = "ramdisk-1";
		};
	};
};
EOF

SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH:-0} mkimage -f "$tmp/ram-linux.its" "$tmp/ram-linux.itb" >/dev/null
bytes=$(wc -c <"$tmp/ram-linux.itb" | tr -d ' ')
[ "$bytes" -le $((FASTBOOT_BUF_SIZE - BOOT_IMG_SLACK)) ] ||
	fail "the FIT is $bytes B; with the boot image header it would not fit the $FASTBOOT_BUF_SIZE B fastboot buffer"
mv "$tmp/ram-linux.itb" "$out"

echo "Image $(sha256 "$image") $image"
echo "dtb $(sha256 "$dtb") $dtb"
[ "$deadman" -eq 0 ] || echo "deadman $deadman s"
printf '%s' "$extras" | while IFS= read -r e; do
	echo "extra $(sha256 "${e#*:}") ${e#*:} as ${e%%:*}"
done
echo "overlay $(sha256 "$tmp/overlay.cpio.gz") overlay.cpio.gz"
echo "fit $(sha256 "$out") $out $bytes B"
