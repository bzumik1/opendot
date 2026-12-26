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
cannoli=$repo/bootloader/u-boot/src/board/opendot/cannoli/cannoli.c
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

for f in "$prod_dtb" "$dev_dtb" "$keydir/$name.key" "$keydir/$name.crt" "$cannoli"; do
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

{
	printf 'OPENDOT-KERNEL-MARKER'
	head -c 1048576 /dev/zero | tr '\0' 'k'
} >"$t/Image"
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
			load = <0x06000000>;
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

build_refused "a fingerprint without a key" "needs OPENDOT_FIT_PUBKEY" OPENDOT_FIT_PUBKEY= OPENDOT_FIT_PUBKEY_SHA256="$fp"
printf 'invalid certificate\n' >"$t/invalid.crt"
if "$repo/tools/fit-key.sh" fingerprint "$t/invalid.crt" >"$t/invalid.fp" 2>"$t/invalid.log" || [ -s "$t/invalid.fp" ]; then
	not_ok "an invalid certificate has no fingerprint"
else
	ok "an invalid certificate has no fingerprint"
fi
build_refused "a malformed certificate" "cannot read the modulus" OPENDOT_FIT_PUBKEY="$t/invalid.crt" OPENDOT_FIT_PUBKEY_SHA256="$fp"
ln -s "$repo" "$keys/in-repo"
if OPENSSL=false "$repo/tools/fit-key.sh" new "$keys/in-repo" refused --temporary >"$t/path.log" 2>&1; then
	not_ok "fit-key.sh refuses a linked directory inside the repository"
elif grep -q 'inside the repository' "$t/path.log"; then
	ok "fit-key.sh refuses a linked directory inside the repository"
else
	not_ok "unexpected key directory error" "$(tail -5 "$t/path.log")"
fi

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
host_check development "$dev_dtb" unsigned.itb accept
host_check development "$dev_dtb" signed.itb accept
cp "$out/work/fit/ram-linux.itb" "$t/ram-linux.itb"
host_check phase3 "$out/u-boot-phase3-ram-linux.dtb" ram-linux.itb accept
host_check development "$dev_dtb" ram-linux.itb accept
host_check production "$prod_dtb" ram-linux.itb reject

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

echo "# sandbox: U-Boot 2026.10 sandbox with od_fit_check() taken verbatim from cannoli.c, and bootm"

sb=$t/sandbox
cp -R "$out/work/src/u-boot" "$sb"
{
	printf '#include <command.h>\n#include <errno.h>\n#include <image.h>\n#include <mapmem.h>\n'
	printf '#include <stdio.h>\n#include <vsprintf.h>\n#include <linux/libfdt.h>\n#include <linux/string.h>\n\n'
	awk '/^static bool od_fit_image_hashed\(/ { p = 1 } p { print } p && /^}/ && f { exit } /^static int od_fit_check\(/ { f = 1 }' "$cannoli"
	cat <<'EOF'

static int do_od_fit_check(struct cmd_tbl *cmdtp, int flag, int argc,
			   char *const argv[])
{
	ulong addr;
	ulong size;
	void *fit;
	int err;

	if (argc != 3)
		return CMD_RET_USAGE;
	addr = hextoul(argv[1], NULL);
	size = hextoul(argv[2], NULL);
	fit = map_sysmem(addr, size);
	err = od_fit_check(fit, size);
	unmap_sysmem(fit);
	printf("od_fit_check=%d\n", err);

	return err ? CMD_RET_FAILURE : CMD_RET_SUCCESS;
}

U_BOOT_CMD(od_fit_check, 3, 0, do_od_fit_check, "", "");
EOF
} >"$sb/cmd/opendot_fit_test.c"
grep -q 'fit_config_verify(fit, conf)' "$sb/cmd/opendot_fit_test.c" || fail "od_fit_check() was not extracted"
echo 'obj-y += opendot_fit_test.o' >>"$sb/cmd/Makefile"
make -C "$sb" sandbox_defconfig >"$t/sandbox.log" 2>&1 || fail "sandbox_defconfig failed: $(tail -20 "$t/sandbox.log")"
for s in FIT FIT_SIGNATURE RSA RSA_VERIFY CMD_BOOTM SANDBOX; do
	grep -qx "CONFIG_$s=y" "$sb/.config" || fail "sandbox: CONFIG_$s is not y"
done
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

cp "$t/ram-linux.itb" "$t/ram-sandbox.itb"
fdtput -t x "$t/ram-sandbox.itb" /images/fdt-1 load 0x06000000
fdtput -t x "$t/ram-sandbox.itb" /images/ramdisk-1 load 0x08000000

sandbox_check() {
	what=$1
	dtb=$2
	fit=$3
	expect_od=$4
	expect_bootm=$5
	boot_fit=${6:-$fit}
	(cd "$t" && "$sb/u-boot" -d "$dtb" -c "load hostfs - 1000000 $t/$fit; od_fit_check 1000000 \${filesize}") \
		>"$t/sb-od.log" 2>&1 || true
	(cd "$t" && "$sb/u-boot" -d "$dtb" -c "load hostfs - 1000000 $t/$boot_fit; if bootm start 1000000; then echo BOOTM=accept; else echo BOOTM=reject; fi") \
		>"$t/sb.log" 2>&1 || true
	od=$(sed -n 's/^.*od_fit_check=\(-*[0-9]*\).*$/\1/p' "$t/sb-od.log")
	bm=$(sed -n 's/^BOOTM=\([a-z]*\).*/\1/p' "$t/sb.log")
	if [ "$od" = "$expect_od" ] && [ "$bm" = "$expect_bootm" ]; then
		ok "sandbox $what: $fit od_fit_check=$od bootm $bm"
	else
		not_ok "sandbox $what: $fit expected od_fit_check=$expect_od bootm $expect_bootm, got od_fit_check=$od bootm $bm" "$(cat "$t/sb-od.log" "$t/sb.log" | grep -v '^$' | tail -12)"
	fi
}

EPERM=-1
EBADMSG=-74
sandbox_check production "$t/sandbox-prod.dtb" signed.itb 0 accept
grep -q "Verifying Hash Integrity \.\.\. $ALGO:$name+ OK" "$t/sb.log" &&
	ok "sandbox production: bootm checked the signature of key $name" ||
	not_ok "sandbox production: bootm checked the signature of key $name" "$(grep -v '^$' "$t/sb.log" | tail -12)"
grep -q "$ALGO:$name+ .*od_fit_check=0" "$t/sb-od.log" &&
	ok "sandbox production: od_fit_check() checked the signature of key $name" ||
	not_ok "sandbox production: od_fit_check() checked the signature of key $name" "$(grep -v '^$' "$t/sb-od.log" | tail -4)"
sandbox_check production "$t/sandbox-prod.dtb" unsigned.itb "$EPERM" reject
sandbox_check production "$t/sandbox-prod.dtb" foreign.itb "$EPERM" reject
sandbox_check production "$t/sandbox-prod.dtb" other.itb "$EPERM" reject
sandbox_check production "$t/sandbox-prod.dtb" data-flip.itb "$EBADMSG" reject
sandbox_check production "$t/sandbox-prod.dtb" data-rehash.itb "$EPERM" reject
sandbox_check production "$t/sandbox-prod.dtb" load-addr.itb "$EPERM" reject
sandbox_check production "$t/sandbox-prod.dtb" default-unsigned.itb "$EPERM" reject
sandbox_check production "$t/sandbox-prod.dtb" default-moved.itb "$EPERM" reject
sandbox_check development "$t/sandbox-dev.dtb" unsigned.itb 0 accept
sandbox_check development "$t/sandbox-dev.dtb" ram-linux.itb 0 accept ram-sandbox.itb
sandbox_check development "$t/sandbox-dev.dtb" signed.itb 0 accept
sandbox_check development "$t/sandbox-dev.dtb" data-flip.itb "$EBADMSG" reject

echo "# $passed passed, $failed failed"
[ "$failed" -eq 0 ]
