#!/bin/sh
set -eu

usage() {
	echo "usage: $0 OUT_DIR KEY_DIR KEY_NAME" >&2
	echo "OUT_DIR is the output of OPENDOT_FIT_PUBKEY=KEY_DIR/KEY_NAME.crt OPENDOT_FIT_PUBKEY_SHA256=... tools/build-bootloader.sh OUT_DIR;" >&2
	echo "KEY_DIR holds the matching throwaway KEY_NAME.key." >&2
	exit 2
}

[ $# -eq 3 ] || usage
repo=$(cd "$(dirname "$0")/.." && pwd)
out=$(cd "$1" && pwd)
keydir=$(cd "$2" && pwd)
name=$3
jobs=${OPENDOT_JOBS:-$(nproc)}
tools=$out/work/main-a/tools
prod_dtb=$out/production/u-boot-signed.dtb
dev_dtb=$out/u-boot.dtb
board=$repo/bootloader/u-boot/src/board/opendot/cannoli
sandbox_test=$repo/bootloader/u-boot/tests/sandbox/opendot_fit_test.c
ALGO=sha256,rsa4096
EPOCH=1767225600

passed=0
failed=0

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
	echo "test-fit-signatures: $*" >&2
	exit 1
}

. "$repo/tools/sandbox-run.sh"

for f in "$prod_dtb" "$dev_dtb" "$keydir/$name.key" "$keydir/$name.crt" "$board/cannoli.c" "$board/fit_boot.c" "$board/opendot_fit.c" "$sandbox_test"; do
	[ -f "$f" ] || fail "$f is missing"
done
for tool in mkimage fit_check_sign fdt_add_pubkey; do
	[ -x "$tools/$tool" ] || fail "$tools/$tool is missing"
done

t=$out/fit-test
rm -rf "$t"
mkdir -p "$t"
export SOURCE_DATE_EPOCH=$EPOCH

keys=$(mktemp -d "${TMPDIR:-/tmp}/fit-test-keys.XXXXXX")
trap 'rm -rf "$keys"' EXIT INT TERM
for k in "foreign:$name" "other:opendot-other"; do
	"$repo/tools/fit-key.sh" new "$keys/${k%%:*}" "${k#*:}" --temporary >>"$t/keys.log" 2>&1 || {
		cat "$t/keys.log" >&2
		fail "cannot make the throwaway key ${k#*:} in $keys/${k%%:*}"
	}
done

make_image() {
	python3 -I -c '
import struct, sys
out, marker = sys.argv[1], sys.argv[2].encode()
text_offset, image_size, flags = (int(v, 0) for v in sys.argv[3:6])
head = struct.pack("<IIQQQQQQ4sI", 0, 0, text_offset, image_size, flags, 0, 0, 0, sys.argv[6].encode(), 0)
open(out, "wb").write(head + marker + b"k" * int(sys.argv[7], 0))
' "$1" "$2" "${3:-0}" "${4:-0x200000}" "${5:-0xa}" "${6:-ARMd}" "${7:-0x100000}"
}
make_image "$t/Image" OPENDOT-KERNEL-MARKER
printf '/dts-v1/;\n/ {\n\tcompatible = "amazon,cannoli";\n\tmodel = "OpenDot FIT test";\n};\n' |
	dtc -q -I dts -O dtb -o "$t/test.dtb" -

cat >"$t/test.its" <<EOF
/dts-v1/;

/ {
	description = "OpenDot FIT signature test";
	#address-cells = <1>;

	images {
		kernel-1 {
			description = "test kernel";
			data = /incbin/("Image");
			type = "kernel";
			arch = "arm64";
			os = "linux";
			compression = "none";
			load = <0x40200000>;
			entry = <0x40200000>;
			hash-1 { algo = "sha256"; };
		};

		fdt-1 {
			description = "test fdt";
			data = /incbin/("test.dtb");
			type = "flat_dt";
			arch = "arm64";
			compression = "none";
			load = <0x46000000>;
			hash-1 { algo = "sha256"; };
		};
	};

	configurations {
		default = "cannoli-pvt-aluminum";

		conf-1 {
			description = "conf-1";
			kernel = "kernel-1"; fdt = "fdt-1";
		};
		cannoli-hvt {
			description = "hvt";
			kernel = "kernel-1"; fdt = "fdt-1";
		};
		cannoli-pvt-aluminum {
			description = "pvt-aluminum";
			kernel = "kernel-1"; fdt = "fdt-1";
		};
	};
};
EOF
(cd "$t" && "$tools/mkimage" -f test.its unsigned.itb >mkimage.log 2>&1) || fail "mkimage failed: $(cat "$t/mkimage.log")"

sign() {
	"$repo/tools/sign-fit.sh" "$tools" "$1" "$2" "$t/unsigned.itb" "$3" >"$3.log" 2>&1
}

sign "$keydir" "$name" "$t/signed.itb" || fail "sign-fit.sh failed: $(cat "$t/signed.itb.log")"
sign "$keys/foreign" "$name" "$t/foreign.itb" || fail "sign-fit.sh foreign failed"
sign "$keys/other" opendot-other "$t/other.itb" || fail "sign-fit.sh other failed"

patch_marker() {
	python3 -I -c '
import sys
data = open(sys.argv[1], "rb").read()
marker = b"OPENDOT-KERNEL-MARKER"
assert data.count(marker) == 1
open(sys.argv[2], "wb").write(data.replace(marker, b"OPENDOT-KERNEL-MARKES"))
' "$1" "$2"
}

patch_marker "$t/signed.itb" "$t/data-flip.itb"

head -c 4096 /dev/zero | tr '\0' 'x' >"$t/not-a-dtb"
sed 's/"test\.dtb"/"not-a-dtb"/' "$t/test.its" >"$t/not-a-dtb.its"
(cd "$t" && "$tools/mkimage" -f not-a-dtb.its not-a-dtb.unsigned.itb >not-a-dtb.log 2>&1) || fail "mkimage not-a-dtb failed: $(cat "$t/not-a-dtb.log")"
"$repo/tools/sign-fit.sh" "$tools" "$keydir" "$name" "$t/not-a-dtb.unsigned.itb" "$t/not-a-dtb.itb" >>"$t/not-a-dtb.log" 2>&1 || fail "signing not-a-dtb failed: $(cat "$t/not-a-dtb.log")"

patch_marker "$t/Image" "$t/Image-flipped"
patch_marker "$t/signed.itb" "$t/data-rehash.itb"
words=$(sha256sum "$t/Image-flipped" | cut -c1-64 | sed 's/\(........\)/0x\1 /g')
fdtput -t x "$t/data-rehash.itb" /images/kernel-1/hash-1 value $words

cp "$t/signed.itb" "$t/load-addr.itb"
fdtput -t x "$t/load-addr.itb" /images/kernel-1 load 0x40280000

cp "$t/signed.itb" "$t/default-unsigned.itb"
fdtput -r "$t/default-unsigned.itb" /configurations/cannoli-pvt-aluminum/signature-1

cp "$t/signed.itb" "$t/default-moved.itb"
fdtput -t s "$t/default-moved.itb" /configurations default conf-1
fdtput -r "$t/default-moved.itb" /configurations/conf-1/signature-1

echo "# build outputs and the build's key checks"

fp=$("$repo/tools/fit-key.sh" fingerprint "$keydir/$name.crt")
if (cd "$out/production" && sha256sum -c SHA256SUMS >/dev/null 2>&1); then
	ok "production/SHA256SUMS verifies"
else
	not_ok "production/SHA256SUMS verifies"
fi
[ "$(sed -n 's/^modulus-sha256 //p' "$out/production/KEY")" = "$fp" ] && [ "$(sed -n 's/^key-name //p' "$out/production/KEY")" = "$name" ] &&
	ok "production/KEY names $name with modulus SHA-256 $fp" ||
	not_ok "production/KEY names $name with modulus SHA-256 $fp" "$(cat "$out/production/KEY")"
if [ -n "$(find "$out" -maxdepth 1 -name '*signed*')" ] || grep -q signed "$out/SHA256SUMS"; then
	not_ok "the development outputs and SHA256SUMS hold nothing signed" "$(ls "$out")"
else
	ok "the development outputs and SHA256SUMS hold nothing signed"
fi

reused=$t/reused
build_refused() {
	what=$1
	expect=$2
	shift 2
	mkdir -p "$reused/production"
	: >"$reused/production/u-boot-signed.bin"
	: >"$reused/u-boot-signed.bin"
	: >"$reused/SHA256SUMS-signed"
	if env "$@" "$repo/tools/build-bootloader.sh" "$reused" >"$t/refused.log" 2>&1; then
		not_ok "build-bootloader.sh refuses $what" "$(tail -5 "$t/refused.log")"
	elif ! grep -q "$expect" "$t/refused.log" || grep -q '^>>> host tests' "$t/refused.log"; then
		not_ok "build-bootloader.sh refuses $what before building" "$(tail -5 "$t/refused.log")"
	elif [ -e "$reused/production" ] || [ -e "$reused/u-boot-signed.bin" ] || [ -e "$reused/SHA256SUMS-signed" ]; then
		not_ok "build-bootloader.sh refuses $what and removes stale signed outputs" "$(ls -R "$reused")"
	else
		ok "build-bootloader.sh refuses $what before building, and removes stale signed outputs from a reused OUT_DIR"
	fi
}
crt=$keydir/$name.crt
build_refused "a key without an expected fingerprint" "needs OPENDOT_FIT_PUBKEY_SHA256" OPENDOT_FIT_PUBKEY="$crt"
build_refused "a key whose fingerprint differs" "not the expected" OPENDOT_FIT_PUBKEY="$crt" \
	OPENDOT_FIT_PUBKEY_SHA256="$("$repo/tools/fit-key.sh" fingerprint "$keys/other/opendot-other.crt")"
build_refused "an upper-case fingerprint" "not lowercase hex" OPENDOT_FIT_PUBKEY="$crt" \
	OPENDOT_FIT_PUBKEY_SHA256="$(echo "$fp" | tr 'a-f' 'A-F')"
build_refused "a short fingerprint" "not 64 hex digits" OPENDOT_FIT_PUBKEY="$crt" OPENDOT_FIT_PUBKEY_SHA256=abc

echo "# the build gate on FIT_SIGNATURE, RSA and RSA_VERIFY"

check=$repo/tools/check-uboot-fit-signature.sh
main_config=$out/work/main-a/.config
main_bin=$out/work/main-a/u-boot-nodtb.bin
nodtb=$(wc -c <"$main_bin")
if "$check" "$main_config" "$main_bin" >"$t/gate.log" 2>&1 &&
	head -c "$nodtb" "$out/production/u-boot-signed.bin" | cmp -s - "$main_bin"; then
	ok "the gate accepts this build's .config and u-boot-nodtb.bin, which is the code of u-boot-signed.bin"
else
	not_ok "the gate accepts this build's .config and u-boot-nodtb.bin, which is the code of u-boot-signed.bin" "$(cat "$t/gate.log")"
fi
gate_refuses() {
	what=$1
	expect=$2
	config=$3
	bin=$4
	if "$check" "$config" "$bin" >"$t/gate.log" 2>&1; then
		not_ok "the gate refuses $what"
	elif grep -qF "$expect" "$t/gate.log"; then
		ok "the gate refuses $what"
	else
		not_ok "the gate refuses $what with '$expect'" "$(cat "$t/gate.log")"
	fi
}
for opt in FIT_SIGNATURE RSA RSA_VERIFY; do
	sed "s/^CONFIG_$opt=y\$/# CONFIG_$opt is not set/" "$main_config" >"$t/no-$opt.config"
	! grep -qx "CONFIG_$opt=y" "$t/no-$opt.config" || fail "could not drop CONFIG_$opt"
	gate_refuses "a .config without $opt" "CONFIG_$opt is not y" "$t/no-$opt.config" "$main_bin"
	grep -vx "CONFIG_$opt=y" "$main_config" >"$t/missing-$opt.config"
	gate_refuses "a .config with no $opt line" "CONFIG_$opt is not y" "$t/missing-$opt.config" "$main_bin"
done
for s in 'Failed to verify required signature' rsa4096; do
	python3 -I -c '
import sys
data = open(sys.argv[1], "rb").read()
needle = sys.argv[3].encode()
assert needle in data
open(sys.argv[2], "wb").write(data.replace(needle, b"X" * len(needle)))
' "$main_bin" "$t/stripped.bin" "$s"
	gate_refuses "a u-boot-nodtb.bin without '$s'" "'$s' is not linked" "$main_config" "$t/stripped.bin"
done

echo "# host: fit_check_sign of U-Boot 2026.10 against the control DTBs of this build"

host_check() {
	what=$1
	dtb=$2
	fit=$3
	expect=$4
	conf=$(fdtget -t s "$t/$fit" /configurations default)
	if "$tools/fit_check_sign" -f "$t/$fit" -k "$dtb" -c "$conf" >"$t/check.log" 2>&1; then
		got=accept
	else
		got=reject
	fi
	if [ "$got" = "$expect" ]; then
		ok "host $what: $fit ($conf) $expect"
	else
		not_ok "host $what: $fit ($conf) expected $expect, got $got" "$(tail -5 "$t/check.log")"
	fi
}

host_check production "$prod_dtb" signed.itb accept
grep -q "$ALGO:$name+" "$t/check.log" && ok "host production: the signature of key $name was checked" ||
	not_ok "host production: no $ALGO:$name+ in the output" "$(cat "$t/check.log")"
host_check production "$prod_dtb" unsigned.itb reject
host_check production "$prod_dtb" foreign.itb reject
host_check production "$prod_dtb" other.itb reject
host_check production "$prod_dtb" data-flip.itb reject
host_check production "$prod_dtb" data-rehash.itb reject
host_check production "$prod_dtb" load-addr.itb reject
host_check production "$prod_dtb" default-unsigned.itb reject
host_check production "$prod_dtb" default-moved.itb reject
host_check production "$prod_dtb" not-a-dtb.itb accept
host_check development "$dev_dtb" unsigned.itb accept
host_check development "$dev_dtb" signed.itb accept

echo "# signing tool"

sign "$keydir" "$name" "$t/signed-again.itb" || fail "second signing failed"
if cmp -s "$t/signed.itb" "$t/signed-again.itb"; then
	ok "signing is reproducible: two runs give identical bytes"
else
	not_ok "signing is reproducible"
fi
if "$repo/tools/sign-fit.sh" "$tools" "$keydir" "$name" "$t/signed.itb" "$t/resigned.itb" >"$t/resign.log" 2>&1; then
	not_ok "sign-fit.sh refuses an already signed FIT"
else
	grep -q "already signed" "$t/resign.log" && ok "sign-fit.sh refuses an already signed FIT" ||
		not_ok "sign-fit.sh refuses an already signed FIT" "$(cat "$t/resign.log")"
fi
if "$repo/tools/sign-fit.sh" "$tools" "$keydir" "$name" "$t/unsigned.itb" "$t/signed.itb" >"$t/exists.log" 2>&1; then
	not_ok "sign-fit.sh does not overwrite its output"
else
	ok "sign-fit.sh does not overwrite its output"
fi
n=$(for c in $(fdtget -l "$t/signed.itb" /configurations); do fdtget -l "$t/signed.itb" "/configurations/$c"; done | grep -c '^signature-1$')
[ "$n" = 3 ] && ok "every configuration carries signature-1" || not_ok "every configuration carries signature-1 ($n of 3)"
for f in unsigned signed; do
	cp "$t/$f.itb" "$t/$f-strip.itb"
	for c in $(fdtget -l "$t/$f-strip.itb" /configurations); do
		fdtput -r "$t/$f-strip.itb" "/configurations/$c/signature-1" 2>/dev/null || true
	done
	dtc -q -I dtb -O dts -o "$t/$f-strip.dts" "$t/$f-strip.itb"
done
cmp -s "$t/unsigned-strip.dts" "$t/signed-strip.dts" &&
	ok "signing adds only the signature nodes" ||
	not_ok "signing adds only the signature nodes" "$(diff "$t/unsigned-strip.dts" "$t/signed-strip.dts" | head -20)"

echo "# sandbox: U-Boot 2026.10 sandbox with fit_boot.c and opendot_fit.c of the board, and bootm"

sb=$t/sandbox
cp -R "$out/work/src/u-boot" "$sb"
cp "$board/fit_boot.c" "$board/fit_boot.h" "$board/opendot_fit.c" "$board/opendot_fit.h" "$board/opendot_start.h" "$board/telemetry.h" "$sandbox_test" "$sb/cmd/"
echo 'obj-y += opendot_fit_test.o fit_boot.o opendot_fit.o' >>"$sb/cmd/Makefile"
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
CONFIG_SYS_BOOTM_LEN=0x8000000
CONFIG_OF_BOARD_SETUP=y
CONFIG_CMD_BOOTI=y
CONFIG_GZIP=y
# CONFIG_WDT_ALARM_SANDBOX is not set
EOF
make -C "$sb" olddefconfig >>"$t/sandbox.log" 2>&1 || fail "sandbox olddefconfig failed: $(tail -20 "$t/sandbox.log")"
for s in SANDBOX_RAM_SIZE_MB=1536 SYS_BOOTM_LEN=0x8000000; do
	grep -qx "CONFIG_$s" "$sb/.config" || fail "sandbox: CONFIG_$s is not set"
done
for s in FIT FIT_SIGNATURE RSA RSA_VERIFY CMD_FDT CMD_BOOTM CMD_BOOTI OF_BOARD_SETUP SYS_BOOT_RAMDISK_HIGH LMB GZIP SANDBOX; do
	grep -qx "CONFIG_$s=y" "$sb/.config" || fail "sandbox: CONFIG_$s is not y"
done
! grep -q "^CONFIG_WDT_ALARM_SANDBOX=" "$sb/.config" || fail "sandbox: CONFIG_WDT_ALARM_SANDBOX is set"
make -C "$sb" -j"$jobs" NO_SDL=1 u-boot u-boot.dtb >>"$t/sandbox.log" 2>&1 || {
	tail -40 "$t/sandbox.log" >&2
	fail "sandbox build failed"
}

! fdtget -l "$sb/u-boot.dtb" / | grep -qx signature || fail "sandbox control DTB already has /signature"
cp "$sb/u-boot.dtb" "$t/sandbox-dev.dtb"
cp "$sb/u-boot.dtb" "$t/sandbox-prod.dtb"
mkdir "$t/pub"
cp "$keydir/$name.crt" "$t/pub/"
"$tools/fdt_add_pubkey" -a "$ALGO" -k "$t/pub" -n "$name" -r conf "$t/sandbox-prod.dtb"
fdtget -l "$t/sandbox-prod.dtb" /signature >"$t/sb-sig.txt"
fdtget -l "$prod_dtb" /signature | cmp -s - "$t/sb-sig.txt" || fail "sandbox and production /signature differ"
for p in required algo rsa,num-bits rsa,n0-inverse rsa,exponent rsa,modulus rsa,r-squared key-name-hint; do
	a=$(fdtget -t x "$t/sandbox-prod.dtb" "/signature/key-$name" "$p")
	b=$(fdtget -t x "$prod_dtb" "/signature/key-$name" "$p")
	[ "$a" = "$b" ] || fail "sandbox and production key-$name differ in $p"
done
ok "the sandbox control DTB carries the production build's key node, property for property"

LOAD=48200000
BOOT_MAX=$(sed -n 's/^#define OD_BOOT_MAX \(0x[0-9a-f]*\)$/\1/p' "$board/opendot_fit.h")
bootcmd=$(sed -n 's/^#define OD_BOOTCMD "\(.*\)"$/\1/p' "$board/cannoli.c")
[ -n "$BOOT_MAX" ] || fail "no OD_BOOT_MAX in opendot_fit.h"
if [ "$bootcmd" = "opendot_boot; reset" ]; then
	ok "cannoli.c boots with '$bootcmd'; the sandbox runs its first command"
else
	not_ok "cannoli.c boots with 'opendot_boot; reset'" "$bootcmd"
fi
boot=${bootcmd%%;*}

sandbox() {
	sandbox_run "$t/sb.log" 120 "$sb/u-boot" "$1" "if load hostfs - $LOAD $2; then $3; fi"
}

sandbox_check() {
	what=$1
	dtb=$2
	fit=$3
	expect_od=$4
	expect_bootm=$5
	sandbox "$dtb" "$t/$fit" "if bootm start $LOAD; then echo BOOTM=accept; else echo BOOTM=reject; fi"
	cp "$t/sb.log" "$t/sb-bootm.log"
	bm=$(sandbox_bootm)
	sandbox "$dtb" "$t/$fit" "od_fit_select $LOAD \${filesize}"
	od=$(sandbox_errno SELECT)
	if [ "$od" = "$expect_od" ] && [ "$bm" = "$expect_bootm" ]; then
		ok "sandbox $what: $fit od_fit_select=$od bootm $bm"
	else
		not_ok "sandbox $what: $fit expected od_fit_select=$expect_od bootm $expect_bootm, got od_fit_select=$od bootm $bm" "$(cat "$t/sb.log" "$t/sb-bootm.log" | grep -v '^$' | tail -14)"
	fi
}

EPERM=-1
ENOENT=-2
E2BIG=-7
ENOEXEC=-8
EINVAL=-22
EFBIG=-27
ERANGE=-34
ENODATA=-61
EBADMSG=-74
EPROTONOSUPPORT=-93
ESTALE=-116
ENOKEY=-126
prod=$t/sandbox-prod.dtb
dev=$t/sandbox-dev.dtb
sandbox_broken_runs "$t/broken.log" "$sb/u-boot" "$prod"
sandbox_check production "$prod" signed.itb 0 accept
for l in sb-bootm sb; do
	grep -q "$ALGO:$name+" "$t/$l.log" &&
		ok "sandbox production: the signature of key $name was checked ($l)" ||
		not_ok "sandbox production: the signature of key $name was checked ($l)" "$(grep -v '^$' "$t/$l.log" | tail -12)"
done
sandbox_check production "$prod" unsigned.itb "$EPERM" reject
sandbox_check production "$prod" foreign.itb "$EPERM" reject
sandbox_check production "$prod" other.itb "$EPERM" reject
sandbox_check production "$prod" data-flip.itb "$EBADMSG" reject
sandbox_check production "$prod" data-rehash.itb "$EPERM" reject
sandbox_check production "$prod" load-addr.itb "$EPERM" reject
sandbox_check production "$prod" default-unsigned.itb "$EPERM" reject
sandbox_check production "$prod" default-moved.itb "$EPERM" reject
sandbox_check production "$prod" not-a-dtb.itb "$ENOEXEC" reject
for l in sb-bootm sb; do
	grep -q "$ALGO:$name+" "$t/$l.log" &&
		ok "sandbox production: not-a-dtb.itb is refused for its DTB, not its signature ($l)" ||
		not_ok "sandbox production: not-a-dtb.itb is refused for its DTB, not its signature ($l)" "$(grep -v '^$' "$t/$l.log" | tail -12)"
done
sandbox_check development "$dev" unsigned.itb 0 accept
sandbox_check development "$dev" signed.itb 0 accept
sandbox_check development "$dev" data-flip.itb "$EBADMSG" reject

echo "# sandbox: from the selection to the handoff of bootm; no kernel runs here"

s=$t/select
mkdir "$s"
cp "$t/Image" "$s/Image-a"
make_image "$s/Image-b" OPENDOT-KERNEL-OTHER!
for m in a b; do
	printf '/dts-v1/;\n/ {\n\tcompatible = "amazon,cannoli";\n\tmodel = "board-%s";\n};\n' "$m" |
		dtc -q -I dts -O dtb -o "$s/board-$m.dtb" -
done
head -c 70000 /dev/zero | tr '\0' 'r' >"$s/ramdisk"
gzip -n -9 <"$s/Image-a" >"$s/Image-a.gz"

make_fit() {
	fit_out=$1
	kernel=$2
	comp=$3
	conf_extra=$4
	shift 4
	cat >"$s/fit.its" <<EOF
/dts-v1/;
/ {
	description = "OpenDot boot selection test";
	#address-cells = <1>;
	images {
		kernel-a {
			data = /incbin/("$kernel"); type = "kernel"; arch = "arm64"; os = "linux";
			compression = "$comp"; load = <0x40200000>; entry = <0x40200000>;
			hash-1 { algo = "sha256"; };
		};
		kernel-b {
			data = /incbin/("Image-b"); type = "kernel"; arch = "arm64"; os = "linux";
			compression = "none"; load = <0x40200000>; entry = <0x40200000>;
			hash-1 { algo = "sha256"; };
		};
		fdt-a {
			data = /incbin/("board-a.dtb"); type = "flat_dt"; arch = "arm64";
			compression = "none"; load = <0x46000000>;
			hash-1 { algo = "sha256"; };
		};
		fdt-b {
			data = /incbin/("board-b.dtb"); type = "flat_dt"; arch = "arm64";
			compression = "none"; load = <0x46000000>;
			hash-1 { algo = "sha256"; };
		};
		ramdisk-1 {
			data = /incbin/("ramdisk"); type = "ramdisk"; arch = "arm64"; os = "linux";
			compression = "none"; load = <0x52000000>;
			hash-1 { algo = "sha256"; };
		};
	};
	configurations {
		default = "conf-a";
		conf-a { kernel = "kernel-a"; fdt = "fdt-a"; $conf_extra };
		conf-b { kernel = "kernel-b"; fdt = "fdt-b"; };
	};
};
EOF
	(cd "$s" && "$tools/mkimage" "$@" -f fit.its "$fit_out" >"$fit_out.log" 2>&1) || fail "mkimage $fit_out failed: $(cat "$s/$fit_out.log")"
}
sign_select() {
	"$repo/tools/sign-fit.sh" "$tools" "$keydir" "$name" "$s/$1" "$s/$2" >"$s/$2.log" 2>&1 || fail "sign-fit.sh $2 failed: $(cat "$s/$2.log")"
}
edited() {
	cp "$s/$1" "$s/$2"
	shift 2
	fdtput "$@"
}

path_boots() {
	what=$1
	between=$2
	dtb=$3
	fit=$4
	conf=$5
	marker=$6
	model=$7
	initrd=$8
	sandbox "$dtb" "$s/$fit" "od_fit_select $LOAD \${filesize} && echo VERIFIED=yes; $between $boot; echo RETURNED=\$?"
	if [ "$(sandbox_value VERIFIED)" = yes ] && [ "$(sandbox_value SELECT)" = 0 ] &&
		grep -qF "OpenDot: handing $LOAD#$conf to bootm" "$t/sb.log" &&
		grep -qF "Using '$conf' configuration" "$t/sb.log" &&
		grep -qF "OpenDot: bootm loaded verified $conf" "$t/sb.log" &&
		grep -qF "LOADED conf=$conf kernel=$marker model=$model initrd=$initrd" "$t/sb.log" &&
		grep -qF "Transferring control to Linux (at address 40200000)" "$t/sb.log" &&
		[ "$(grep '^STAGE=' "$t/sb.log" | tr '\n' ' ')" = "STAGE=bootm h STAGE=bootm-returned H " ] &&
		grep -qF "OpenDot: kernel not started: 0" "$t/sb.log" && [ "$(sandbox_value RETURNED)" = 1 ]; then
		ok "$what: verified $conf, bootm handed over $conf with its own kernel and DTB, and the return is a failed boot"
	else
		not_ok "$what: $conf from the selection to the handoff" "$(grep -v '^$' "$t/sb.log" | tail -40)"
	fi
}
path_refuses() {
	what=$1
	dtb=$2
	fit=$3
	expect=$4
	sandbox "$dtb" "$s/$fit" "od_fit_select $LOAD \${filesize}; $boot; echo RETURNED=\$?"
	if [ "$(sandbox_value SELECT)" = "$expect" ] && grep -qF "OpenDot: kernel not started: $ENOENT" "$t/sb.log" &&
		[ "$(sandbox_value RETURNED)" = 1 ] && ! grep -q 'STAGE=\|Transferring control' "$t/sb.log"; then
		ok "$what is refused with $expect, and opendot_boot has nothing to boot"
	else
		not_ok "$what is refused with $expect" "$(grep -v '^$' "$t/sb.log" | tail -20)"
	fi
}
path_stops() {
	what=$1
	between=$2
	dtb=$3
	fit=$4
	expect=$5
	stages=$6
	sandbox "$dtb" "$s/$fit" "od_fit_select $LOAD \${filesize} && echo VERIFIED=yes; $between; $boot; echo RETURNED=\$?"
	if [ "$(sandbox_value VERIFIED)" = yes ] && grep -qF "$expect" "$t/sb.log" && [ "$(sandbox_value RETURNED)" = 1 ] &&
		grep -qF "OpenDot: kernel not started: " "$t/sb.log" &&
		[ "$(grep -c '^STAGE=' "$t/sb.log")" = "$stages" ] && ! grep -q 'Transferring control' "$t/sb.log"; then
		ok "$what: verified, then stopped before the handoff"
	else
		not_ok "$what: verified, then stopped before the handoff with '$expect'" "$(grep -v '^$' "$t/sb.log" | tail -30)"
	fi
}

A=OPENDOT-KERNEL-MARKER
B=OPENDOT-KERNEL-OTHER!
make_fit two.itb Image-a none ""
sign_select two.itb two-signed.itb
edited two-signed.itb two-b.itb -t s "$s/two-b.itb" /configurations default conf-b
path_boots "production" "" "$prod" two-signed.itb conf-a "$A" board-a 0-0
path_boots "production, signed conf-b as the default" "" "$prod" two-b.itb conf-b "$B" board-b 0-0
path_boots "development, unsigned" "" "$dev" two.itb conf-a "$A" board-a 0-0
path_boots "production with verify=n and stray relocation limits in the environment" \
	"setenv verify n; setenv fdt_high 50000000; setenv initrd_high 50000000; setenv skip_board_fixup 1;" "$prod" two-signed.itb conf-a "$A" board-a 0-0

cp "$s/two-signed.itb" "$s/volume.itb"
python3 -I -c '
import sys
data = open(sys.argv[1], "rb").read()
size = int(sys.argv[3], 0)
assert len(data) < size
open(sys.argv[2], "wb").write(data + b"\xff" * (size - len(data)))
open(sys.argv[2] + ".over", "wb").write(data + b"\xff" * (size + 1 - len(data)))
' "$s/two-signed.itb" "$s/volume.itb" "$BOOT_MAX"
path_boots "production, a full boot volume of $BOOT_MAX B" "" "$prod" volume.itb conf-a "$A" board-a 0-0
path_refuses "a volume one byte over $BOOT_MAX" "$prod" volume.itb.over "$EFBIG"
head -c "$(($(wc -c <"$s/two-signed.itb") - 4096))" "$s/two-signed.itb" >"$s/truncated.itb"
path_refuses "a truncated FIT" "$prod" truncated.itb "$ENOEXEC"

make_fit external.itb Image-a none "" -E
path_refuses "external data after the FIT, which its hash would not cover" "$dev" external.itb "$ENODATA"
make_fit position.itb Image-a none "" -E -p 0x2000
path_refuses "external data at a fixed position" "$dev" position.itb "$ENODATA"
edited two.itb external-other.itb -t x "$s/external-other.itb" /images/kernel-b data-offset 0
path_refuses "external data of an image the default configuration does not use" "$dev" external-other.itb "$ENODATA"

make_fit ramdisk.itb Image-a none 'ramdisk = "ramdisk-1";'
sign_select ramdisk.itb ramdisk-signed.itb
path_boots "development, with a ramdisk" "" "$dev" ramdisk.itb conf-a "$A" board-a 52000000-52011170
path_refuses "production, with a signed ramdisk" "$prod" ramdisk-signed.itb "$EPROTONOSUPPORT"
make_fit gzip.itb Image-a.gz gzip 'ramdisk = "ramdisk-1";'
path_boots "development, gzip kernel and ramdisk as make-ram-linux-fit.sh packs them" "" "$dev" gzip.itb conf-a "$A" board-a 52000000-52011170
make_fit gzip-only.itb Image-a.gz gzip ""
sign_select gzip-only.itb gzip-signed.itb
path_refuses "production, with a signed gzip kernel" "$prod" gzip-signed.itb "$EPROTONOSUPPORT"
head -c 48000000 /dev/zero | gzip -n -9 >"$s/huge.gz"
make_fit gzip-huge.itb huge.gz gzip ""
path_refuses "a gzip kernel larger than the kernel window" "$dev" gzip-huge.itb "$EFBIG"
make_fit lzma.itb Image-a lzma ""
path_refuses "an lzma kernel" "$dev" lzma.itb "$EPROTONOSUPPORT"

header() {
	what=$1
	expect=$2
	shift 2
	make_image "$s/Image-bad" "$A" "$@"
	make_fit header.itb Image-bad none ""
	rm -f "$s/header-signed.itb"
	sign_select header.itb header-signed.itb
	path_refuses "production, a signed kernel $what" "$prod" header-signed.itb "$expect"
}
header "without the arm64 magic" "$ENOEXEC" 0 0x200000 0xa XXXX
header "with text_offset 0x80000" "$ENOEXEC" 0x80000
header "with image_size 0" "$ENOEXEC" 0 0
header "that must sit at the base of DRAM" "$ENOEXEC" 0 0x200000 0x2
header "whose image_size leaves the window by one byte" "$ERANGE" 0 0x2dc0001
make_image "$s/Image-full" "$A" 0 0x2dc0000
make_fit full.itb Image-full none ""
path_boots "development, image_size of exactly the window" "" "$dev" full.itb conf-a "$A" board-a 0-0

changed() {
	what=$1
	expect=$2
	shift 2
	cp "$s/ramdisk.itb" "$s/changed.itb"
	opts="-t x"
	[ "$1" != -s ] || { opts="-t s"; shift; }
	fdtput $opts "$s/changed.itb" "$@"
	path_refuses "$what" "$dev" changed.itb "$expect"
}
changed "a kernel load address over U-Boot" "$ERANGE" /images/kernel-a load 0x44e00000
changed "a kernel load address 2 MiB off" "$ERANGE" /images/kernel-a load 0x40400000
changed "an entry that is not the load address" "$ERANGE" /images/kernel-a entry 0x40200004
changed "a fdt load address outside its window" "$ERANGE" /images/fdt-a load 0x46800000
changed "a ramdisk load address over U-Boot's relocation" "$ERANGE" /images/ramdisk-1 load 0x5c000000
changed "a kernel of another OS" "$ENOEXEC" -s /images/kernel-a os u-boot
changed "a kernel of another architecture" "$ENOEXEC" -s /images/kernel-a arch arm
changed "a kernel image of type standalone" "$ENOEXEC" -s /images/kernel-a type standalone
changed "a configuration with two DTBs" "$E2BIG" -s /configurations/conf-a fdt fdt-a fdt-b
changed "a configuration with loadables" "$EPROTONOSUPPORT" -s /configurations/conf-a loadables kernel-b
changed "a default that names no configuration" "$ENOENT" -s /configurations default conf-none
changed "a default with a shell command" "$ENOENT" -s /configurations default 'conf-a; reset'
edited two.itb nohash.itb -r "$s/nohash.itb" /images/kernel-a/hash-1
path_refuses "a kernel without a hash" "$dev" nohash.itb "$ENOKEY"
printf 'not a DTB' >"$s/board-a.dtb.bad"
cp "$s/board-a.dtb" "$s/board-a.dtb.good"
cp "$s/board-a.dtb.bad" "$s/board-a.dtb"
make_fit badfdt.itb Image-a none ""
cp "$s/board-a.dtb.good" "$s/board-a.dtb"
make_fit names.itb Image-a none ""
sed 's/conf-a/conf-nam/g' "$s/fit.its" >"$s/names.its"
(cd "$s" && "$tools/mkimage" -f names.its names.itb >names.log 2>&1) || fail "mkimage names.itb failed: $(cat "$s/names.log")"
path_refuses "a DTB that is no DTB" "$dev" badfdt.itb "$ENOEXEC"
for bad in 'conf;res' 'conf$abc' 'conf#abc' 'conf,abc' '-onf-abc'; do
	expect=$EINVAL
	[ "$bad" != 'conf#abc' ] || expect=$ENOENT
	python3 -I -c '
import sys
data = open(sys.argv[1], "rb").read()
new = sys.argv[3].encode()
assert len(new) == 8 and data.count(b"conf-nam") == 2
open(sys.argv[2], "wb").write(data.replace(b"conf-nam", new))
' "$s/names.itb" "$s/name.itb" "$bad"
	path_refuses "the configuration name '$bad'" "$dev" name.itb "$expect"
done
edited two-signed.itb overlay.itb -t s "$s/overlay.itb" /configurations default 'conf-a#conf-b'
path_boots "production, a default that also asks for conf-b as an overlay" "" "$prod" overlay.itb conf-a "$A" board-a 0-0

path_stops "the default moved to the other signed configuration after the check" \
	"fdt addr $LOAD; fdt set /configurations default conf-b" "$prod" two-signed.itb "kernel not started: $ESTALE" 0
path_stops "the load address changed after the check" \
	"fdt addr $LOAD; fdt set /images/kernel-a load <0x40400000>" "$prod" two-signed.itb "kernel not started: $ERANGE" 0
kernel_at=$(python3 -I -c '
import sys
data = open(sys.argv[1], "rb").read()
assert data.count(b"OPENDOT-KERNEL-MARKER") == 1
print("%x" % (int(sys.argv[2], 16) + data.index(b"OPENDOT-KERNEL-MARKER")))
' "$s/two-signed.itb" "$LOAD")
path_stops "kernel data changed after the check" "mw.b $kernel_at 58 1" "$prod" two-signed.itb "Bad Data Hash" 2
for x in conf kernel fdt entry end ramdisk verify; do
	path_stops "bootm state with another $x" "setenv od_test_tamper $x" "$prod" two-signed.itb \
		"OpenDot: bootm loaded something other than verified conf-a" 2
done
sandbox "$prod" "$s/two-signed.itb" "od_fit_select $LOAD \${filesize}; od_fit_select $LOAD 0; $boot; echo RETURNED=\$?"
if [ "$(sandbox_value RETURNED)" = 1 ] && [ "$(sandbox_values SELECT)" = "0 $ENODATA" ] && grep -qF "kernel not started: $ENOENT" "$t/sb.log" && ! grep -q '^STAGE=' "$t/sb.log"; then
	ok "a failed load after a good one leaves nothing to boot"
else
	not_ok "a failed load after a good one leaves nothing to boot" "$(grep -v '^$' "$t/sb.log" | tail -20)"
fi
sandbox "$dev" "$s/two.itb" "setenv od_test_tamper conf; bootm $LOAD; echo RETURNED=\$?"
if [ "$(sandbox_value RETURNED)" = 0 ] && [ "$(grep -c 'Transferring control' "$t/sb.log")" = 1 ]; then
	ok "a manual bootm outside opendot_boot is not checked against a selection"
else
	not_ok "a manual bootm outside opendot_boot is not checked against a selection" "$(grep -v '^$' "$t/sb.log" | tail -20)"
fi

echo "# $passed passed, $failed failed"
[ "$failed" -eq 0 ]
