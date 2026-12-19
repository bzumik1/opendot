#!/bin/sh
set -eu

usage() {
	echo "usage: $0 OUT_DIR KEY_DIR KEY_NAME" >&2
	echo "OUT_DIR is the output of tools/build-bootloader.sh; KEY_DIR holds the throwaway KEY_NAME.key and KEY_NAME.crt." >&2
	echo "OPENDOT_LINUX_FIT names a real Linux FIT signed with that key, OPENDOT_DEPLOYED_FIT the deployed development FIT of #22." >&2
	echo "OPENDOT_RUNNING_SYSTEM names bootloader/u-boot/tests/running_system.rs built against the bootctl crate that reads /chosen." >&2
	exit 2
}

[ $# -eq 3 ] || usage
repo=$(cd "$(dirname "$0")/.." && pwd)
out=$(cd "$1" && pwd)
keydir=$(cd "$2" && pwd)
name=$3
jobs=${OPENDOT_JOBS:-$(nproc)}
linux_fit=${OPENDOT_LINUX_FIT:-}
deployed_fit=${OPENDOT_DEPLOYED_FIT:-}
running_system=${OPENDOT_RUNNING_SYSTEM:-}
tools=$out/work/main-a/tools
board=$repo/bootloader/u-boot/src/board/opendot/cannoli
tests=$repo/bootloader/u-boot/tests/sandbox
dts=$repo/bootloader/u-boot/dts/mt8519-cannoli.dts

DEPLOYED_SIZE=5697536
DEPLOYED_SHA256=0279cfc3b1eeff623a1448629381beaddf92ee042163285d3184cc3ec9799e0f
LEB=258048
BOOT_LEBS=53
MAX=13676544
DATA=4096
A=0x10000000
B=0x12000000
R=0x14000000
EPOCH=1767225600

passed=0
failed=0
skipped=0

ok() {
	passed=$((passed + 1))
	echo "ok $passed - $1"
}

not_ok() {
	failed=$((failed + 1))
	echo "not ok - $1"
	[ -z "${2:-}" ] || echo "$2" | sed 's/^/#   /'
}

fail() {
	echo "test-load-slot: $*" >&2
	exit 1
}

for f in "$keydir/$name.key" "$keydir/$name.crt" "$board/cannoli.c" "$tests/opendot_load_slot_test.c" "$tests/opendot_load_slot_test.h" "$dts" "$out/work/src/u-boot/Makefile"; do
	[ -f "$f" ] || fail "$f is missing"
done
for tool in mkimage fit_check_sign fdt_add_pubkey; do
	[ -x "$tools/$tool" ] || fail "$tools/$tool is missing"
done
for f in "$linux_fit" "$deployed_fit"; do
	[ -z "$f" ] || [ -f "$f" ] || fail "$f is missing"
done
[ -z "$running_system" ] || [ -x "$running_system" ] || fail "$running_system is not executable"

t=$out/load-slot-test
[ ! -e "$t" ] || fail "$t exists, remove it first"
mkdir -p "$t/runs"
export SOURCE_DATE_EPOCH=$EPOCH
keys=$(mktemp -d "${TMPDIR:-/tmp}/load-slot-keys.XXXXXX")
trap 'rm -rf "${keys:?}"' EXIT INT TERM
"$repo/tools/fit-key.sh" new "$keys/foreign" "$name" --temporary >"$t/keys.log" 2>&1 || fail "cannot make the foreign key"

sb=$t/sandbox
cp -R "$out/work/src/u-boot" "$sb"
for f in cannoli.c cannoli.h opendot_ab.c opendot_ab.h opendot_diag.c opendot_diag.h opendot_fit.c opendot_fit.h fit_boot.c fit_boot.h telemetry.h; do
	cp "$board/$f" "$sb/cmd/"
done
cp "$tests/opendot_load_slot_test.c" "$tests/opendot_load_slot_test.h" "$sb/cmd/"
cat >>"$sb/cmd/Makefile" <<'EOF'
obj-y += opendot_load_slot_test.o cannoli.o opendot_ab.o opendot_diag.o opendot_fit.o fit_boot.o
CFLAGS_cannoli.o += -include $(srctree)/cmd/opendot_load_slot_test.h
EOF
python3 -I - "$sb" <<'EOF'
import sys

def edit(path, old, new):
    path = sys.argv[1] + "/" + path
    text = open(path).read()
    assert text.count(old) == 1, (path, old)
    open(path, "w").write(text.replace(old, new))

edit("board/sandbox/sandbox.c", "int ft_board_setup(", "int sandbox_ft_board_setup(")
edit("arch/sandbox/lib/bootm.c", "int booti_setup(", "int sandbox_booti_setup(")
edit("arch/sandbox/lib/Makefile", "obj-$(CONFIG_PCI)\t\t+= pci_io.o", "obj-y\t\t\t\t+= image.o\nobj-$(CONFIG_PCI)\t\t+= pci_io.o")
edit("boot/Kconfig", "depends on !(NIOS2 || SANDBOX || SH || XTENSA)\n\tdef_bool y\n\thelp\n\t  Enable initrd_high", "depends on !(NIOS2 || SH || XTENSA)\n\tdef_bool y\n\thelp\n\t  Enable initrd_high")
EOF
cp "$sb/arch/arm/lib/image.c" "$sb/arch/sandbox/lib/image.c"
make -C "$sb" sandbox_defconfig >"$t/sandbox.log" 2>&1 || fail "sandbox_defconfig failed: $(tail -20 "$t/sandbox.log")"
cat >>"$sb/.config" <<'EOF'
CONFIG_SANDBOX_RAM_SIZE_MB=1536
CONFIG_SYS_LOAD_ADDR=0x48200000
CONFIG_SYS_BOOTM_LEN=0x8000000
CONFIG_OF_BOARD_SETUP=y
CONFIG_CMD_BOOTI=y
CONFIG_GZIP=y
CONFIG_MTD_UBI=y
CONFIG_MTD_UBI_WL_THRESHOLD=4096
CONFIG_MTD_UBI_BEB_LIMIT=20
# CONFIG_MTD_UBI_FASTMAP is not set
# CONFIG_MTD_RAW_NAND is not set
# CONFIG_CMD_NAND is not set
# CONFIG_CMD_IOTRACE is not set
# CONFIG_IO_TRACE is not set
# CONFIG_CMD_MTDPARTS is not set
# CONFIG_CMD_RKMTD is not set
# CONFIG_RKMTD is not set
EOF
make -C "$sb" olddefconfig >>"$t/sandbox.log" 2>&1 || fail "sandbox olddefconfig failed: $(tail -20 "$t/sandbox.log")"
for s in SANDBOX_RAM_SIZE_MB=1536 SYS_LOAD_ADDR=0x48200000 SYS_BOOTM_LEN=0x8000000 MTD_UBI=y MTD_UBI_WL_THRESHOLD=4096 MTD_UBI_BEB_LIMIT=20 FIT_SIGNATURE=y RSA_VERIFY=y OF_BOARD_SETUP=y CMD_BOOTI=y GZIP=y; do
	grep -qx "CONFIG_$s" "$sb/.config" || fail "sandbox: CONFIG_$s is not set"
done
for s in MTD_UBI_FASTMAP MTD_RAW_NAND RKMTD CMD_IOTRACE IO_TRACE; do
	! grep -q "^CONFIG_$s=" "$sb/.config" || fail "sandbox: CONFIG_$s is set"
done
make -C "$sb" -j"$jobs" NO_SDL=1 u-boot u-boot.dtb >>"$t/sandbox.log" 2>&1 || {
	tail -40 "$t/sandbox.log" >&2
	fail "sandbox build failed"
}
python3 -I - "$dts" "$t/nand.dts" <<'EOF'
import re, sys
text = open(sys.argv[1]).read()
found = re.findall(r"^\t\t\tpartitions \{\n.*?^\t\t\t\};\n", text, re.M | re.S)
assert len(found) == 1
open(sys.argv[2], "w").write('/dts-v1/;\n/plugin/;\n&{/} {\n\tod-test-nand {\n' + found[0] + "\t};\n};\n")
EOF
dtc -q -I dts -O dtb -o "$t/nand.dtbo" "$t/nand.dts"
fdtoverlay -i "$sb/u-boot.dtb" -o "$t/dev.dtb" "$t/nand.dtbo" || fail "cannot add the board's partitions to the control DTB"
cp "$t/dev.dtb" "$t/prod.dtb"
mkdir "$t/pub"
cp "$keydir/$name.crt" "$t/pub/"
"$tools/fdt_add_pubkey" -a sha256,rsa4096 -k "$t/pub" -n "$name" -r conf "$t/prod.dtb"

echo "# the code under test"
same=1
for f in cannoli.c opendot_ab.c opendot_fit.c fit_boot.c; do
	cmp -s "$board/$f" "$sb/cmd/$f" || same=0
	echo "# $(sha256sum "$board/$f" | cut -c1-64) $f"
done
for f in "$out"/work/main-a/drivers/mtd/ubi/*.[ch]; do
	cmp "$f" "$sb/drivers/mtd/ubi/${f##*/}" >>"$t/ubi.diff" 2>&1 || same=0
done
if [ "$same" = 1 ]; then
	ok "the sandbox links the board's own loader files and the UBI sources of the bootloader build, unchanged"
else
	not_ok "the sandbox links the board's own loader files and the UBI sources of the bootloader build, unchanged" "$(cat "$t/ubi.diff")"
fi
if [ "$(sed -n 's/^#define OD_BOOT_MAX //p' "$board/opendot_fit.h")" = "$(printf '0x%x' $MAX)" ] && [ $((BOOT_LEBS * LEB)) -eq $MAX ]; then
	ok "OD_BOOT_MAX is $BOOT_LEBS LEBs of $LEB B, $MAX B"
else
	not_ok "OD_BOOT_MAX is $BOOT_LEBS LEBs of $LEB B, $MAX B"
fi
if [ "$(sed -n 's/^CONFIG_SYS_LOAD_ADDR=//p' "$out/work/main-a/.config")" = 0x48200000 ]; then
	ok "the board loads the FIT to 0x48200000 too"
else
	not_ok "the board loads the FIT to 0x48200000 too"
fi

part=$(python3 -I -c '
import re, sys
text = open(sys.argv[1]).read()
found = re.findall(r"label = \"ubi0\";\s*reg = <(0x[0-9a-f]+) (0x[0-9a-f]+)>;\s*read-only;", text)
assert len(found) == 1
print(*found[0])
' "$dts")

make_fit() {
	python3 -I -c '
import struct, sys
out, marker, length = sys.argv[1], sys.argv[2].encode(), int(sys.argv[3])
head = struct.pack("<IIQQQQQQ4sI", 0, 0, 0, 0x2000000, 0xa, 0, 0, 0, b"ARMd", 0)
body = head + marker
pattern = bytes((i * 7 + i // 251) & 0xff for i in range(65521))
body += pattern * ((length - len(body)) // len(pattern) + 1)
open(out, "wb").write(body[:length])
' "$t/$1.Image" "OPENDOT-KERNEL-$2" "$3"
	printf '/dts-v1/;\n/ {\n\tcompatible = "amazon,cannoli";\n\tmodel = "OpenDot %s";\n};\n' "$2" |
		dtc -q -I dts -O dtb -o "$t/$1.dtb" -
	cat >"$t/$1.its" <<EOF
/dts-v1/;

/ {
	description = "OpenDot load slot test";
	#address-cells = <1>;
	odpad = "x";

	images {
		kernel-1 {
			data = /incbin/("$1.Image");
			type = "kernel";
			arch = "arm64";
			os = "linux";
			compression = "none";
			load = <0x40200000>;
			entry = <0x40200000>;
			hash-1 { algo = "sha256"; };
		};

		fdt-1 {
			data = /incbin/("$1.dtb");
			type = "flat_dt";
			arch = "arm64";
			compression = "none";
			load = <0x46000000>;
			hash-1 { algo = "sha256"; };
		};
	};

	configurations {
		default = "conf-$1";

		conf-$1 {
			description = "$2";
			kernel = "kernel-1";
			fdt = "fdt-1";
		};
	};
};
EOF
	(cd "$t" && "$tools/mkimage" -f "$1.its" "$1.unsigned.itb" >"$1.log" 2>&1) || fail "mkimage $1 failed: $(cat "$t/$1.log")"
	"$repo/tools/sign-fit.sh" "$tools" "${4:-$keydir}" "$name" "$t/$1.unsigned.itb" "$t/$1.itb" >>"$t/$1.log" 2>&1 || fail "signing $1 failed: $(tail -5 "$t/$1.log")"
}

size_of() {
	wc -c <"$1" | tr -d ' '
}

variant() {
	sed "s/\"a\.Image\"/\"$2.Image\"/; s/\"a\.dtb\"/\"$3.dtb\"/" "$t/a.its" >"$t/$1.its"
	v_name=$1
	shift 3
	(cd "$t" && "$tools/mkimage" "$@" -f "$v_name.its" "$v_name.unsigned.itb" >"$v_name.log" 2>&1) || fail "mkimage $v_name failed: $(cat "$t/$v_name.log")"
	"$repo/tools/sign-fit.sh" "$tools" "$keydir" "$name" "$t/$v_name.unsigned.itb" "$t/$v_name.itb" >>"$t/$v_name.log" 2>&1 || fail "signing $v_name failed: $(tail -5 "$t/$v_name.log")"
}

make_fit a SLOT-A 2000000
make_fit b SLOT-B 2300000
make_fit foreign FOREIGN 2000000 "$keys/foreign"
make_fit try MAXIMUM 13000000
make_fit max MAXIMUM $((13000000 + MAX - $(size_of "$t/try.itb")))
variant other-kernel b a
variant other-dtb a b
for len in 32 40; do
	python3 -I -c '
import sys
print("/dts-v1/;\n/ {\n\tcompatible = \"amazon,cannoli\";\n\tmodel = \"OpenDot STALE\";\n\tchosen {\n\t\topendot,fit-sha256 = [" + "5a" * int(sys.argv[1]) + "];\n\t};\n};")
' $len | dtc -q -I dts -O dtb -o "$t/stale$len.dtb" -
	variant stale$len a stale$len
done
(cd "$t" && "$tools/mkimage" -E -f a.its external.itb >external.log 2>&1) || fail "mkimage external failed: $(cat "$t/external.log")"
python3 -I -c '
import sys
open(sys.argv[1], "wb").write(bytes((i * 13 + i // 4096) & 0xff for i in range(2097152)))
' "$t/system.sqfs"
size_a=$(size_of "$t/a.itb")
if [ "$(size_of "$t/max.itb")" -eq $MAX ]; then
	ok "a signed FIT of exactly $MAX B, the limit, is made"
else
	not_ok "a signed FIT of exactly $MAX B, the limit, is made" "$(size_of "$t/max.itb") B"
fi
{
	cat "$t/max.itb"
	printf x
} >"$t/over.itb"
python3 -I - "$t" <<'EOF'
import struct, sys, zlib

def record(seq, active, flags):
    body = struct.pack("<IHHIBBB", 0x5242444F, 1, 64, seq, active, flags, 3).ljust(60, b"\0")
    return (body + struct.pack("<I", zlib.crc32(body))).ljust(4096, b"\0")

records = {"rec-a": (5, 0, 7), "rec-b": (6, 1, 7), "rec-b-only": (7, 1, 2), "rec-a-nofallback": (8, 0, 3)}
for name, args in records.items():
    open(f"{sys.argv[1]}/{name}", "wb").write(record(*args))
EOF

geometry() {
	printf 'od_nand new %s && ' "$part"
	for v in "uboot_a 0 4" "uboot_b 1 4" "tee1 2 3" "tee2 3 3" "idme_nand 4 1" "persist 5 20" "misc 6 1" "system_a 9 508" "system_b 10 508" "cache 11 20" "userdata 12 $((791 + 106 - $1 - $2))" "mcupm_a 13 2" "mcupm_b 14 2" "scp_a 15 5" "scp_b 16 5"; do
		printf 'od_nand volume %s dynamic && ' "$v"
	done
	[ "$1" -eq 0 ] || printf 'od_nand volume boot_a 7 %s %s && ' "$1" "$3"
	[ "$2" -eq 0 ] || printf 'od_nand volume boot_b 8 %s %s && ' "$2" "$3"
}

put() {
	s=$(size_of "$2")
	printf 'load hostfs - %s %s && od_nand update %s %s %s %s && ' "$3" "$2" "$1" "$3" "${4:-$s}" "${5:-$s}"
}

record() {
	printf 'load hostfs - %s %s && od_nand leb cache 0 %s 4096 && od_nand leb cache 1 %s 4096 && ' $R "$t/$1" $R $R
}

run_no=0
run() {
	run_no=$((run_no + 1))
	log=$t/runs/$run_no.log
	echo "$2" >"$t/runs/$run_no.cmd"
	rc=0
	timeout 300 "$sb/u-boot" -d "$t/$1.dtb" -c "$2" >"$log" 2>&1 </dev/null || rc=$?
	[ "$rc" -lt 124 ] || echo "TEST-RUN-DIED $rc" >>"$log"
}

check() {
	what=$1
	shift
	missing=
	for want in "$@" "writes=0" "GUARD outside=kept"; do
		case $want in
		!*) ! grep -qF -- "${want#!}" "$log" || missing="$missing
unwanted: ${want#!}" ;;
		*) grep -qF -- "$want" "$log" || missing="$missing
absent: $want" ;;
		esac
	done
	for bad in NAND-SETUP-FAILED UNEXPECTED TEST-RUN-DIED; do
		! grep -q "$bad" "$log" || missing="$missing
$(grep -m1 "$bad" "$log")"
	done
	if [ -z "$missing" ]; then
		ok "$what"
	else
		not_ok "$what" "runs/${log##*/}$missing
$(grep -E '^(OpenDot|SLOT|NAND|GUARD|VOLUME|REG|ATTACH)' "$log" | tail -12)"
	fi
}

slot() {
	run prod "$1 od_nand seal && od_slot $2"
}

echo "# od_load_slot(), substitute FITs signed with the throwaway key"
for s in a b; do
	fit=$t/$s.itb
	size=$(size_of "$fit")
	last=$(((size - 1) / LEB))
	other=b
	[ $s = a ] || other=a
	[ "$(tail -c 4 "$fit" | od -An -tx1 | tr -d ' ')" = 00000000 ] || fail "$fit does not end in padding"
	head -c $((size - 4)) "$fit" >"$t/$s.cut4.itb"
	head -c $(($(python3 -I -c 'import struct, sys; h = struct.unpack(">10I", open(sys.argv[1], "rb").read(40)); print(h[3] + h[8])' "$fit") - 4)) "$fit" >"$t/$s.cutend.itb"
	head -c $((LEB * 4)) "$fit" >"$t/$s.cutleb.itb"
	for type in dynamic static; do
		used=$MAX
		corrupted=0
		if [ $type = static ]; then
			used=$size
			corrupted=1
		fi
		empty=$(geometry 53 53 $type)
		g="$empty$(put boot_$s "$fit" $A)"
		v="boot_$s, $type"
		slot "$g" $s
		check "$v: a valid FIT loads, used_bytes $used" "SLOT=0" "VOLUME boot_$s $type lebs=53 leb=$LEB used=$used marker=0 corrupted=0" "(key required)" "PEBs: 2027" "read-only mode"
		[ $type = static ] || check "$v: the $((last + 1)) written LEBs are read and no more" "bytes=$(((last + 1) * LEB)) "
		slot "$empty$(put boot_$other "$t/$other.itb" $B)" $s
		if [ $type = dynamic ]; then
			check "$v: a never written volume is refused as no FIT" "SLOT=-8"
		else
			check "$v: a never written volume is refused before reading" "SLOT=-61" "reads=0 " "window=untouched"
		fi
		slot "$empty$(put boot_$s "$fit" $A "$size" $((LEB * 3)))" $s
		if [ $type = dynamic ]; then
			check "$v: an interrupted update leaves upd_marker, and nothing is loaded" "SLOT=-9" "marker=1" "window=untouched"
		else
			check "$v: an interrupted update leaves upd_marker and no used bytes, and nothing is loaded" "SLOT=-61" "used=0 marker=1" "reads=0 " "window=untouched"
		fi
		slot "$g od_nand flip boot_$s 4 $((DATA + 1234)) &&" $s
		check "$v: a flipped kernel byte is refused by the FIT hash" "SLOT=-74" "corrupted=$corrupted"
		slot "$g od_nand flip boot_$s 4 2060 &&" $s
		check "$v: a LEB lost with its VID header is refused" "SLOT=-"
		for l in 0 4 "$last"; do
			slot "$g od_nand fault boot_$s $l $DATA eio 0 &&" $s
			check "$v: a lasting EIO in LEB $l is refused" "SLOT=-5" "!faults=0"
		done
		slot "$g od_nand fault boot_$s 4 $DATA ecc 0 &&" $s
		check "$v: an uncorrectable ECC error is refused" "SLOT=-74" "!faults=0"
		for m in short-eio short-ecc; do
			slot "$g od_nand fault boot_$s 4 $((DATA + 81920)) $m 0 &&" $s
			check "$v: $m, a short read with an error, is refused as EIO" "SLOT=-5" "!faults=0"
		done
		slot "$g od_nand fault boot_$s 4 $((DATA + 81920)) short 0 &&" $s
		check "$v: a short read the driver calls a success is refused by the FIT hash" "SLOT=-74" "!faults=0"
		slot "$g od_nand fault boot_$s 4 $DATA bitflip 0 && od_nand fault boot_$s 5 $DATA bitflip 0 &&" $s
		check "$v: corrected bitflips load, and nothing is scrubbed" "SLOT=0" "!faults=0"
		slot "$empty$(put boot_$s "$t/$s.cut4.itb" $A)" $s
		if [ $type = dynamic ]; then
			check "$v: a FIT without the last 4 B of mkimage's unsigned zero padding loads" "SLOT=0"
		else
			check "$v: a FIT 4 B shorter than its header says is refused" "SLOT=-"
		fi
		slot "$empty$(put boot_$s "$t/$s.cutend.itb" $A)" $s
		check "$v: a FIT without the last 4 B of its content is refused" "SLOT=-"
		slot "$empty$(put boot_$s "$t/$s.cutleb.itb" $A)" $s
		check "$v: a FIT cut at a LEB boundary is refused" "SLOT=-"
	done
done

empty=$(geometry 53 53 dynamic)
g="$empty$(put boot_a "$t/a.itb" $A)"
slot "$g od_nand fault boot_a 4 $DATA eio 3 &&" a
check "an EIO gone at UBI's third retry loads" "SLOT=0" "faults=3"
slot "$g od_nand fault boot_a 4 $DATA eio 4 &&" a
check "an EIO that lasts for UBI's four attempts is refused" "SLOT=-5" "faults=4"
slot "$(geometry 0 53 dynamic)" a
check "a missing boot_a is refused" "SLOT=-19" "reads=0 " "window=untouched"
slot "$empty$(put boot_a "$t/a.unsigned.itb" $A)" a
check "an unsigned FIT is refused" "SLOT=-1"
slot "$empty$(put boot_a "$t/foreign.itb" $A)" a
check "a FIT signed with a foreign key of the same name is refused" "SLOT=-1"

echo "# od_load_slot() around the limit"
for type in dynamic static; do
	slot "$(geometry 53 53 $type)$(put boot_a "$t/max.itb" $A)" a
	check "$type, 53 LEBs: a FIT of exactly $MAX B loads" "SLOT=0" "used=$MAX"
done
slot "$(geometry 52 53 dynamic)$(put boot_a "$t/a.itb" $A)" a
check "dynamic, 52 LEBs: a FIT loads" "SLOT=0" "used=$((52 * LEB))"
slot "$(geometry 54 53 dynamic)$(put boot_a "$t/a.itb" $A)" a
check "dynamic, 54 LEBs: the unsupported geometry is refused before reading" "SLOT=-27" "used=$((54 * LEB))" "reads=0 " "window=untouched"
slot "$(geometry 54 53 static)$(put boot_a "$t/max.itb" $A)" a
check "static, 54 LEBs: $MAX B used load" "SLOT=0" "lebs=54" "used=$MAX"
slot "$(geometry 54 53 static)$(put boot_a "$t/over.itb" $A)" a
check "static, 54 LEBs: $((MAX + 1)) B used are refused" "SLOT=-27" "used=$((MAX + 1))" "window=untouched"
head -c $((MAX - 1)) "$t/max.itb" >"$t/max.cut1.itb"
slot "$(geometry 53 53 static)$(put boot_a "$t/max.cut1.itb" $A)" a
check "static, 53 LEBs: a limit-sized FIT 1 B short is refused" "SLOT=-" "used=$((MAX - 1))"

kept() {
	echo "save hostfs - \${fdtaddr} $t/runs/$((run_no + 1)).$1.dtb 10000"
}

handed() {
	echo "$t/runs/$run_no.$1.dtb"
}

sha_of() {
	sha256sum "$1" | cut -c1-64
}

padded_sha() {
	python3 -I -c '
import hashlib, sys
data = open(sys.argv[1], "rb").read()
print(hashlib.sha256(data.ljust(int(sys.argv[2]), b"\xff")).hexdigest())
' "$1" $MAX
}

identity() {
	what=$1
	dtb=$2
	fit=$3
	want=$(sha_of "$fit")
	size=$(size_of "$fit")
	total=$(python3 -I -c 'import struct, sys; print(struct.unpack(">I", open(sys.argv[1], "rb").read(8)[4:])[0])' "$fit")
	got=$(fdtget -t bx "$dtb" /chosen opendot,fit-sha256 2>&1 | tr ' ' '\n' | sed 's/^.$/0&/' | tr -d '\n')
	count=$(fdtget -p "$dtb" /chosen 2>/dev/null | grep -cx opendot,fit-sha256) || true
	if [ "$got" = "$want" ] && [ "$count" = 1 ] && [ "$total" = "$size" ] &&
		{ [ "$size" = $MAX ] || [ "$got" != "$(padded_sha "$fit")" ]; }; then
		ok "$what: /chosen/opendot,fit-sha256 is the host's SHA-256 of the $size B of ${fit##*/}"
	else
		not_ok "$what: /chosen/opendot,fit-sha256 is the host's SHA-256 of ${fit##*/}" "got $got
want $want
properties $count, file $size B, fdt_totalsize $total B"
	fi
}

no_identity() {
	if fdtget -p "$2" /chosen >"$t/props" 2>&1 && grep -qx u-boot,version "$t/props" && ! grep -q fit-sha256 "$t/props"; then
		ok "$1: /chosen has no opendot,fit-sha256"
	else
		not_ok "$1: /chosen has no opendot,fit-sha256" "$(cat "$t/props")"
	fi
}

linux_reads() {
	[ -n "$running_system" ] || return 0
	d=$t/runs/$run_no.linux
	rm -rf "${d:?}"
	mkdir -p "$d/chosen"
	for p in $(fdtget -p "$2" /chosen); do
		fdtget -t r "$2" /chosen "$p" | head -c -1 >"$d/chosen/$p"
	done
	cat /proc/sys/kernel/random/uuid >"$d/boot_id"
	printf 'format 1\nboot-id %s\nslot %s\nslot-policy uboot\nbytes %s\nsha256 %s\n' "$(cat "$d/boot_id")" "$3" \
		"$(size_of "$t/system.sqfs")" "$(sha_of "$t/system.sqfs")" >"$d/stage1"
	got=$("$running_system" "$d/chosen" "$d/boot_id" "$d/stage1" 2>&1) || true
	case $4 in
	refused*) want=$4 ;;
	*)
		trial=false
		[ "$4" != trial ] || trial=true
		want="slot $3 reason $4 trial $trial fit $(sha_of "$5") bytes $(size_of "$t/system.sqfs") system $(sha_of "$t/system.sqfs")"
		;;
	esac
	if [ "$got" = "$want" ]; then
		ok "$1: bootctl reads: $got"
	else
		not_ok "$1: bootctl reads: $want" "$got"
	fi
}

late() {
	run prod "$2 od_nand seal && od_late $1; printenv bootcmd bootargs; opendot_boot; $(kept boot); fdt addr 46000000; fdt print / model; fdt print /chosen opendot,slot; fdt print /chosen opendot,boot-reason"
}

booted() {
	up=$(echo "$1" | tr ab AB)
	check "$4" "LATE=0" "REG=$3" "bootcmd=opendot_boot; reset" "bootargs=androidboot.slot_suffix=_$1" "OpenDot: bootm loaded verified conf-$1" "model = \"OpenDot SLOT-$up\"" "opendot,slot = \"$1\"" "opendot,boot-reason = \"$2\""
	identity "$4" "$(handed boot)" "$t/$1.itb"
	linux_reads "$4" "$(handed boot)" "$1" "$2" "$t/$1.itb"
}

stopped() {
	check "$1" "LATE=0" "OpenDot: action 4 " "OpenDot: kernel not started: -2" "!androidboot.slot_suffix" "!bootm loaded verified" "!opendot,fit-sha256"
}

echo "# board_late_init(): the slot, the fallback and the boot of what was loaded"
g="$empty$(put boot_a "$t/a.itb" $A)$(put boot_b "$t/b.itb" $B)"
bad_a="od_nand flip boot_a 4 $((DATA + 1234)) &&"
bad_b="od_nand flip boot_b 4 $((DATA + 1234)) &&"
late 0 "$g$(record rec-a)"
booted a normal 0000a200 "record A: A boots"
late 0 "$g$(record rec-b)"
booted b normal 0000b200 "record B: B boots"
late 0 "$g$(record rec-a) $bad_a"
booted b fallback 0000b400 "record A, A corrupt: B boots"
late 0 "$g$(record rec-b) $bad_b"
booted a fallback 0000a400 "record B, B corrupt: A boots"
late 0 "$g$(record rec-a) od_nand fault boot_a 4 $DATA eio 0 &&"
booted b fallback 0000b400 "record A, EIO in A: B boots"
late 0 "$empty$(put boot_b "$t/b.itb" $B)$(put boot_a "$t/a.itb" $A "$size_a" $((LEB * 3)))$(record rec-a)"
booted b fallback 0000b400 "record A, update of A interrupted: B boots"
late 0 "$(geometry 54 53 dynamic)$(put boot_a "$t/a.itb" $A)$(put boot_b "$t/b.itb" $B)$(record rec-a)"
booted b fallback 0000b400 "record A, A with 54 LEBs: B boots"
late b100 "$g$(record rec-a)"
booted b trial 0000b300 "record A, trial of B: B boots"
late b100 "$g$(record rec-a) $bad_b"
booted a trial-load-failed 0000a200 "record A, trial of a corrupt B: A boots"
late a100 "$g$(record rec-b) $bad_a"
booted b trial-load-failed 0000b200 "record B, trial of a corrupt A: B boots"
late 0 "$g$(record rec-a) $bad_a $bad_b"
stopped "record A, both corrupt: nothing boots"
late 0 "$g$(record rec-a-nofallback) $bad_a"
booted b fallback 0000b400 "record A without FALLBACK_ALLOWED, A corrupt: B boots, as E9 asks only for BOOTABLE"
late 2a200 "$g$(record rec-a)"
booted b fallback 0003b400 "record A, A failed three times: B boots"
late 2a200 "$g$(record rec-a) $bad_b"
booted a fallback-load-failed 0003a200 "record A, A failed three times, B corrupt: A boots"
late 0 "$g$(record rec-b-only) $bad_b"
stopped "record B, A not bootable, B corrupt: nothing boots"
late 0 "$g"
booted a no-record 0000a200 "no record: A boots"
late 0 "$g $bad_a"
stopped "no record, A corrupt: nothing boots, though B is good"

echo "# /chosen/opendot,fit-sha256: the FIT that boots, or nothing"
distinct=$(for f in a b other-kernel other-dtb; do sha_of "$t/$f.itb"; done | sort -u | wc -l | tr -d ' ')
if [ "$distinct" = 4 ]; then
	ok "four signed FITs, two of which differ from a.itb only in the kernel or the DTB, have four SHA-256"
else
	not_ok "four signed FITs have four SHA-256" "$distinct"
fi
systems="$(put system_a "$t/system.sqfs" $A)$(put system_b "$t/system.sqfs" $A)"
for pair in "a b" "a other-kernel" "a other-dtb"; do
	fa=${pair% *}
	fb=${pair#* }
	g="$empty$systems$(put boot_a "$t/$fa.itb" $A)$(put boot_b "$t/$fb.itb" $B)"
	for s in a b; do
		image=$t/$fa.itb
		[ $s = a ] || image=$t/$fb.itb
		late 0 "$g$(record rec-$s)"
		w="one system image in both slots, $fa.itb in boot_a, $fb.itb in boot_b, record $s"
		check "$w: boot_$s boots" "LATE=0" "OpenDot: load boot_$s: 0" "bootm loaded verified" "opendot,slot = \"$s\""
		identity "$w" "$(handed boot)" "$image"
		linux_reads "$w" "$(handed boot)" $s normal "$image"
	done
done
late 0 "$empty$(put boot_a "$t/max.itb" $A)$(put boot_b "$t/b.itb" $B)$(record rec-a)"
check "a FIT of $MAX B, without any padding: boots" "OpenDot: bootm loaded verified conf-max"
identity "a FIT of $MAX B, without any padding" "$(handed boot)" "$t/max.itb"
for len in 32 40; do
	[ "$(fdtget -t bx "$t/stale$len.dtb" /chosen opendot,fit-sha256 | wc -w | tr -d ' ')" = $len ] || fail "stale$len.dtb has no stale value"
	late 0 "$empty$(put boot_a "$t/stale$len.itb" $A)$(record rec-a)"
	check "a DTB that brings a $len B opendot,fit-sha256: boots" "OpenDot: bootm loaded verified conf-a"
	identity "a DTB that brings a $len B opendot,fit-sha256" "$(handed boot)" "$t/stale$len.itb"
done
slot "$empty$(put boot_a "$t/external.itb" $A)" a
check "a FIT with external data is refused" "SLOT=-61"
late 0 "$empty$(put boot_a "$t/external.itb" $A)$(put boot_b "$t/b.itb" $B)$(record rec-a)"
booted b fallback 0000b400 "record A, A with external data: B boots"

g="$empty$(put boot_a "$t/a.itb" $A)$(put boot_b "$t/b.itb" $B)$(record rec-a)"
run prod "$g od_nand seal && od_late 0; opendot_boot; $(kept first); od_slot b; opendot_boot; $(kept second); bootm 48200000; $(kept manual); opendot_boot; $(kept again)"
check "four boots in one U-Boot session, with a manual bootm third" "SLOT=0" "OpenDot: bootm loaded verified conf-a" "OpenDot: bootm loaded verified conf-b"
identity "opendot_boot of boot_a" "$(handed first)" "$t/a.itb"
identity "then od_load_slot() and opendot_boot of boot_b" "$(handed second)" "$t/b.itb"
no_identity "then a manual bootm of the same FIT" "$(handed manual)"
linux_reads "then a manual bootm of the same FIT" "$(handed manual)" a "refused NoFitIdentity"
identity "then opendot_boot again" "$(handed again)" "$t/b.itb"

run prod "$empty$(put boot_a "$t/stale32.itb" $A)$(record rec-a) od_nand seal && od_late 0; bootm 48200000; $(kept manual)"
check "a manual bootm of a FIT whose DTB brings a value" "LATE=0" "Transferring control to Linux"
no_identity "a manual bootm of a FIT whose DTB brings a value" "$(handed manual)"

run prod "load hostfs - 50000000 $t/stale32.itb && bootm 50000000; $(kept ram)"
if grep -q "Transferring control to Linux" "$log"; then
	ok "a RAM boot without a slot reaches the handoff"
else
	not_ok "a RAM boot without a slot reaches the handoff" "$(tail -12 "$log")"
fi
no_identity "a RAM boot of a FIT whose DTB brings a value" "$(handed ram)"

run prod "$g od_nand seal && od_late 0; opendot_boot; load hostfs - 50000000 $t/b.itb && bootm 50000000; $(kept ram)"
check "a RAM boot after a slot boot that returned" "OpenDot: bootm loaded verified conf-a" "Transferring control to Linux"
no_identity "a RAM boot after a slot boot that returned" "$(handed ram)"

run prod "$g od_nand seal && od_late 0; setenv od_test_setprop_fail opendot,fit-sha256; opendot_boot; echo RETURNED=\$?"
check "the property cannot be written: the boot stops before the handoff" "OpenDot: bootm loaded verified conf-a" "board-specific fdt fixup failed: FDT_ERR_NOSPACE" "OpenDot: kernel not started: " "RETURNED=1" "!Transferring control"

real() {
	conf=$(fdtget -t s "$2" /configurations default)
	sum=$(padded_sha "$2")
	echo "# $(sha256sum "$2" | cut -c1-64) $(size_of "$2") B, padded to $MAX B $sum"
	for s in a b; do
		run "$3" "$empty$(put boot_$s "$2" $A)$(record rec-$s) od_nand seal && od_late 0; hash sha256 48200000 $(printf '%x' $MAX); opendot_boot; $(kept boot)"
		check "$1: boot_$s loads it from 53 dynamic LEBs, padded as on the host, and bootm loads $conf" "LATE=0" "OpenDot: load boot_$s: 0" "$sum" "OpenDot: bootm loaded verified $conf"
		identity "$1, boot_$s" "$(handed boot)" "$2"
		linux_reads "$1, boot_$s" "$(handed boot)" $s normal "$2"
	done
}

echo "# real data"
if [ -n "$linux_fit" ]; then
	real "the real signed Linux FIT" "$linux_fit" prod
else
	skipped=$((skipped + 1))
	echo "skip - the real signed Linux FIT: OPENDOT_LINUX_FIT is not set, UNVERIFIED here"
fi
if [ -z "$deployed_fit" ]; then
	skipped=$((skipped + 1))
	echo "skip - the deployed development FIT of #22, $DEPLOYED_SIZE B, $DEPLOYED_SHA256: OPENDOT_DEPLOYED_FIT is not set, UNVERIFIED"
elif [ "$(size_of "$deployed_fit")" = $DEPLOYED_SIZE ] && [ "$(sha256sum "$deployed_fit" | cut -c1-64)" = $DEPLOYED_SHA256 ]; then
	real "the deployed development FIT of #22" "$deployed_fit" dev
else
	not_ok "OPENDOT_DEPLOYED_FIT is the deployed development FIT of #22" "$(sha256sum "$deployed_fit") $(size_of "$deployed_fit") B"
fi

if [ -z "$running_system" ]; then
	skipped=$((skipped + 1))
	echo "skip - the bootctl crate reads the handed DTBs: OPENDOT_RUNNING_SYSTEM is not set, UNVERIFIED here"
fi

echo "# $passed passed, $failed failed, $skipped skipped"
[ "$failed" -eq 0 ]
