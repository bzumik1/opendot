#!/bin/sh
set -eu

usage() {
	echo "usage: $0 OUT_DIR KEY_DIR KEY_NAME INPUTS_DIR" >&2
	echo "OUT_DIR and KEY_DIR/KEY_NAME are those of a finished tools/test-fit-signatures.sh run with a throwaway key;" >&2
	echo "INPUTS_DIR is made by tools/linux-fit-inputs.sh fetch; nothing here needs the network." >&2
	echo "These kernels are from before the system manifest: they are signed here as tests only, without the production" >&2
	echo "profile of tools/sign-fit.sh, which must refuse them." >&2
	echo "PYTHON names a python3 with pylibfdt, for the FIT checker of PR #9; without pylibfdt those checks fail." >&2
	echo "docs/fit-signatures.md, section 6.1, says where the inputs come from." >&2
	exit 2
}

[ $# -eq 4 ] || usage
repo=$(cd "$(dirname "$0")/.." && pwd)
out=$(cd "$1" && pwd)
keydir=$(cd "$2" && pwd)
name=$3
inputs=$(cd "$4" && pwd)
PYTHON=${PYTHON:-python3}
tools=$out/work/main-a/tools
prod_dtb=$out/production/u-boot-signed.dtb
dev_dtb=$out/u-boot.dtb
sb=$out/fit-test/sandbox
sb_prod=$out/fit-test/sandbox-prod.dtb
board=$repo/bootloader/u-boot/src/board/opendot/cannoli
LOAD=48200000
ALGO=sha256,rsa4096
EPOCH=1781643700
DEFAULT="cannoli-pvt-aluminum"
CONFIGS="conf-1
cannoli-hvt
cannoli-hvt-recovery
cannoli-evt-aluminum
cannoli-evt-aluminum-recovery
cannoli-evt-plastic
cannoli-evt-plastic-recovery
cannoli-dvt-aluminum
cannoli-dvt-aluminum-recovery
cannoli-dvt-plastic
cannoli-dvt-plastic-recovery
cannoli-pvt-aluminum
cannoli-pvt-aluminum-recovery
cannoli-pvt-plastic
cannoli-pvt-plastic-recovery"
IMAGE="cannoli-612-Image"
DTB=mt8519-amazon-cannoli-ro.dtb
FIT="cannoli-612-unsigned.itb"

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
	echo "test-linux-fit-signatures: $*" >&2
	exit 1
}

is() {
	if [ "$2" = "$3" ]; then
		ok "$1"
	else
		not_ok "$1" "expected: $2
got: $3"
	fi
}

sha() {
	sha256sum "$1" | cut -d' ' -f1
}

size() {
	wc -c <"$1" | tr -d ' '
}

. "$repo/tools/sandbox-run.sh"

for f in "$prod_dtb" "$dev_dtb" "$sb_prod" "$keydir/$name.key" "$keydir/$name.crt" "$board/opendot_fit.h" "$sb/cmd/opendot_fit_test.c"; do
	[ -f "$f" ] || fail "$f is missing"
done
for x in "$tools/mkimage" "$tools/fit_check_sign" "$sb/u-boot"; do
	[ -x "$x" ] || fail "$x is missing"
done

t=$out/linux-fit-test
rm -rf "$t"
mkdir -p "$t"
keys=$(mktemp -d "${TMPDIR:-/tmp}/linux-fit-test-keys.XXXXXX")
trap 'rm -rf "$keys"' EXIT INT TERM
"$repo/tools/fit-key.sh" new "$keys/foreign" "$name" --temporary >"$t/keys.log" 2>&1 || fail "cannot make the foreign key"

echo "# origin of the inputs"

"$repo/tools/linux-fit-inputs.sh" verify "$inputs" >"$t/inputs.log" 2>&1 || fail "$(cat "$t/inputs.log")"
ok "the CI artifacts of #9, #14 and #22 and the packaging of #9 have the pinned SHA-256"

pack=$t/packaging
cp -R "$inputs/packaging" "$pack"
chmod -R u+w "$pack"

pack_fit() {
	SOURCE_DATE_EPOCH=$EPOCH PATH="$tools:$PATH" sh "$pack/tools/build-fit.sh" "$1" >"$1.log" 2>&1
}
stage() {
	mkdir "$t/$1"
	cat "$2" >"$t/$1/$IMAGE"
	cat "$3" >"$t/$1/$DTB"
	pack_fit "$t/$1" || fail "build-fit.sh $1 failed: $(cat "$t/$1.log")"
}
stage repack9 "$inputs/pr9/$IMAGE" "$inputs/pr9/$DTB"
is "packing the payload of #9 again with mkimage 2026.10 gives the FIT its CI built, byte for byte" \
	"$(sha "$inputs/pr9/$FIT")" "$(sha "$t/repack9/$FIT")"
stage main "$inputs/pr22/$IMAGE" "$inputs/pr22/$DTB"
unsigned=$t/main/$FIT

historical_sign() {
	"$repo/tools/check-cannoli-fit.sh" --historical-test "$2" "$4/$IMAGE" "$4/$DTB" >"$3.log" 2>&1 &&
		"$repo/tools/sign-fit.sh" "$tools" "$1" "$name" "$2" "$3" >>"$3.log" 2>&1 || fail "signing $3 failed: $(cat "$3.log")"
}
signed=$t/signed.itb
historical_sign "$keydir" "$unsigned" "$signed" "$inputs/pr22"
historical_sign "$keys/foreign" "$unsigned" "$t/foreign.itb" "$inputs/pr22"
historical_sign "$keydir" "$inputs/pr9/$FIT" "$t/signed9.itb" "$inputs/pr9"
for f in "$unsigned" "$signed" "$t/signed9.itb"; do
	echo "# $(sha "$f")  $(size "$f") B  ${f#"$t"/}"
done

echo "# contents of the signed FIT (payload of #22, packaging of #9)"

is "the FIT holds exactly the 15 configurations" "$(echo "$CONFIGS" | sort)" "$(fdtget -l "$signed" /configurations | sort)"
is "the FIT holds exactly kernel-1 and fdt-1" "fdt-1 kernel-1" "$(fdtget -l "$signed" /images | sort | tr '\n' ' ' | sed 's/ $//')"
is "the default is $DEFAULT" "$DEFAULT" "$(fdtget -t s "$signed" /configurations default)"
"$tools/dumpimage" -T flat_dt -p 0 -o "$t/kernel.out" "$signed" >"$t/dumpimage.log" 2>&1 || fail "dumpimage kernel-1: $(cat "$t/dumpimage.log")"
"$tools/dumpimage" -T flat_dt -p 1 -o "$t/fdt.out" "$signed" >"$t/dumpimage.log" 2>&1 || fail "dumpimage fdt-1: $(cat "$t/dumpimage.log")"
if cmp -s "$t/kernel.out" "$inputs/pr22/$IMAGE" && cmp -s "$t/fdt.out" "$inputs/pr22/$DTB"; then
	ok "dumpimage takes out the Image and the DTB of #22 unchanged"
else
	not_ok "dumpimage takes out the Image and the DTB of #22 unchanged"
fi

for f in "$signed pr22" "$t/signed9.itb pr9"; do
	set -- $f
	if "$repo/tools/check-cannoli-fit.sh" --historical-test --signed "$name" "$1" "$inputs/$2/$IMAGE" "$inputs/$2/$DTB" >"$t/check-cannoli-fit.log" 2>&1; then
		ok "check-cannoli-fit.sh --historical-test accepts ${1##*/} with the Image and the DTB of $2"
	else
		not_ok "check-cannoli-fit.sh --historical-test accepts ${1##*/} with the Image and the DTB of $2" "$(cat "$t/check-cannoli-fit.log")"
	fi
	if "$repo/tools/check-cannoli-fit.sh" --historical-test --signed "$name" "$1" "$inputs/pr14/$IMAGE" "$inputs/$2/$DTB" >"$t/check-cannoli-fit.log" 2>&1; then
		not_ok "check-cannoli-fit.sh --historical-test refuses ${1##*/} with the Image of pr14"
	else
		ok "check-cannoli-fit.sh --historical-test refuses ${1##*/} with the Image of pr14"
	fi
done

echo "# the production path refuses these kernels, each with the system of its own CI run"

stage historical14 "$inputs/pr14/$IMAGE" "$inputs/pr14/$DTB"
for f in "pr9 $inputs/pr9/$FIT" "pr14 $t/historical14/$FIT" "pr22 $unsigned"; do
	set -- $f
	python3 -I -c '
import sys, zipfile
with zipfile.ZipFile(sys.argv[1]) as z, open(sys.argv[2], "wb") as f:
    f.write(z.read("system-cannoli-base.sqfs"))
' "$inputs/zip/$1.zip" "$t/system-$1.sqfs"
	if "$repo/tools/sign-fit.sh" --profile cannoli-612 --image "$inputs/$1/$IMAGE" --dtb "$inputs/$1/$DTB" --system "$t/system-$1.sqfs" \
		"$tools" "$keydir" "$name" "$2" "$t/production-$1.itb" >"$t/production-$1.log" 2>&1 ||
		[ -e "$t/production-$1.itb" ] || ! grep -q "the kernel has no slot write guard, it is not one for a slot" "$t/production-$1.log"; then
		not_ok "sign-fit.sh --profile cannoli-612 refuses the kernel of $1: it has no slot write guard" "$(cat "$t/production-$1.log")"
	else
		ok "sign-fit.sh --profile cannoli-612 refuses the kernel of $1: it has no slot write guard"
	fi
	rm -f "$t/system-$1.sqfs"
done

if "$PYTHON" -c 'import libfdt' 2>/dev/null; then
	for f in "main $unsigned pr22" "pr9-ci $inputs/pr9/$FIT pr9"; do
		set -- $f
		if "$PYTHON" "$pack/tools/check_boot_a.py" "$2" --image "$inputs/$3/$IMAGE" --dtb "$inputs/$3/$DTB" >"$t/check_boot_a.log" 2>&1; then
			ok "check_boot_a.py of #9 accepts the unsigned FIT $1"
		else
			not_ok "check_boot_a.py of #9 accepts the unsigned FIT $1" "$(cat "$t/check_boot_a.log")"
		fi
	done
	if "$PYTHON" "$pack/tools/test_check_boot_a.py" "$unsigned" >"$t/test_check_boot_a.log" 2>&1 &&
		! grep -q skipped "$t/test_check_boot_a.log"; then
		ok "test_check_boot_a.py of #9 passes on the unsigned FIT"
	else
		not_ok "test_check_boot_a.py of #9 passes on the unsigned FIT" "$(tail -20 "$t/test_check_boot_a.log")"
	fi
else
	not_ok "check_boot_a.py of #9 runs" "$PYTHON has no pylibfdt"
fi

host() {
	if "$tools/fit_check_sign" -f "$2" -k "$1" -c "$3" >"$t/check.log" 2>&1; then
		echo accept
	else
		echo reject
	fi
}
key_checked() {
	grep -q "^Verifying Hash Integrity for node '$1'\.\.\. $ALGO:$name+" "$t/check.log"
}

echo "# host: each configuration with fit_check_sign against the production control DTB"

for c in $CONFIGS; do
	n=/configurations/$c
	is "$c: kernel-1 and fdt-1, one signature, over both images" \
		"kernel-1 fdt-1 signature-1 $ALGO $name kernel fdt" \
		"$(fdtget -t s "$signed" "$n" kernel) $(fdtget -t s "$signed" "$n" fdt) $(fdtget -l "$signed" "$n" | tr '\n' ' ')$(fdtget -t s "$signed" "$n/signature-1" algo) $(fdtget -t s "$signed" "$n/signature-1" key-name-hint) $(fdtget -t s "$signed" "$n/signature-1" sign-images)"
	got=$(host "$prod_dtb" "$signed" "$c")
	if [ "$got" = accept ] && key_checked "$c"; then
		ok "$c: accepted, with the signature of key $name checked"
	else
		not_ok "$c: accepted, with the signature of key $name checked" "$(tail -8 "$t/check.log")"
	fi
	got=$(host "$prod_dtb" "$t/signed9.itb" "$c")
	if [ "$got" = accept ] && key_checked "$c"; then
		ok "$c: accepted in the signed CI FIT of #9"
	else
		not_ok "$c: accepted in the signed CI FIT of #9" "$(tail -8 "$t/check.log")"
	fi
	is "$c: unsigned is rejected in production and accepted in development" "reject accept" \
		"$(host "$prod_dtb" "$unsigned" "$c") $(host "$dev_dtb" "$unsigned" "$c")"
	is "$c: a foreign key of the same name is rejected" reject "$(host "$prod_dtb" "$t/foreign.itb" "$c")"
done

echo "# host: images that do not match the signature, for each configuration"

swap_kernel() {
	"$PYTHON" -I -c '
import sys
fit, old, new = (open(p, "rb").read() for p in sys.argv[1:4])
assert len(old) == len(new) and old != new and fit.count(old) == 1
open(sys.argv[4], "wb").write(fit.replace(old, new))
' "$signed" "$inputs/pr22/$IMAGE" "$1" "$2"
}
rehash() {
	words=$(sha "$3" | sed 's/\(........\)/0x\1 /g')
	fdtput -t x "$1" "/images/$2/hash-1" value $words
}
set_fdt() {
	bytes=$(od -An -v -tx1 "$2")
	fdtput -t bx "$1" /images/fdt-1 data $bytes
	rehash "$1" fdt-1 "$2"
}
swap_kernel "$inputs/pr14/$IMAGE" "$t/kernel14.itb"
cp "$t/kernel14.itb" "$t/kernel14-rehash.itb"
rehash "$t/kernel14-rehash.itb" kernel-1 "$inputs/pr14/$IMAGE"
cp "$signed" "$t/fdt-same.itb"
set_fdt "$t/fdt-same.itb" "$inputs/pr22/$DTB"
cp "$signed" "$t/fdt9-rehash.itb"
set_fdt "$t/fdt9-rehash.itb" "$inputs/pr9/$DTB"

is "control: the same DTB written back by the same edit is still accepted" accept "$(host "$prod_dtb" "$t/fdt-same.itb" "$DEFAULT")"
for f in kernel14-rehash fdt9-rehash; do
	is "control: $f has consistent hashes, so only its signature is wrong" accept "$(host "$dev_dtb" "$t/$f.itb" "$DEFAULT")"
done
for c in $CONFIGS; do
	is "$c: the real kernel of #14 in place of that of #22 is rejected, hash left" reject "$(host "$prod_dtb" "$t/kernel14.itb" "$c")"
	is "$c: the real kernel of #14, hash recomputed, is rejected" reject "$(host "$prod_dtb" "$t/kernel14-rehash.itb" "$c")"
	is "$c: the real DTB of #9, hash recomputed, is rejected" reject "$(host "$prod_dtb" "$t/fdt9-rehash.itb" "$c")"
done

echo "# host: signatures belong to one configuration"

copy_signature() {
	cp "$signed" "$t/one.itb"
	for p in value hashed-nodes; do
		bytes=$(fdtget -t bx "$signed" "/configurations/$1/signature-1" "$p")
		fdtput -t bx "$t/one.itb" "/configurations/$2/signature-1" "$p" $bytes
	done
}
prev="cannoli-pvt-plastic-recovery"
copy_signature "$DEFAULT" "$DEFAULT"
is "control: a signature written back to its own configuration is still accepted" accept "$(host "$prod_dtb" "$t/one.itb" "$DEFAULT")"
for c in $CONFIGS; do
	cp "$signed" "$t/one.itb"
	fdtput -r "$t/one.itb" "/configurations/$c/signature-1"
	wrong=
	for d in $CONFIGS; do
		want=accept
		[ "$d" != "$c" ] || want=reject
		[ "$(host "$prod_dtb" "$t/one.itb" "$d")" = "$want" ] || wrong="$wrong $d"
	done
	is "$c: without its signature it is rejected, and the other 14 are accepted" "" "$wrong"

	copy_signature "$prev" "$c"
	is "$c: the signature of $prev is rejected" reject "$(host "$prod_dtb" "$t/one.itb" "$c")"
	prev=$c
done

echo "# sandbox: bootm, and od_fit_select() and opendot_boot of the board code; no kernel runs here"

same=yes
for f in fit_boot.c fit_boot.h opendot_fit.c opendot_fit.h opendot_start.h; do
	cmp -s "$board/$f" "$sb/cmd/$f" || same="$f differs"
done
is "the sandbox was built from the board's fit_boot.c, opendot_fit.c and opendot_start.h as they are now" yes "$same"
is "the sandbox control DTB has the key of the production control DTB" \
	"$(fdtget -t x "$prod_dtb" "/signature/key-$name" rsa,modulus) conf" \
	"$(fdtget -t x "$sb_prod" "/signature/key-$name" rsa,modulus) $(fdtget -t s "$sb_prod" "/signature/key-$name" required)"

sandbox() {
	sandbox_run "$t/sb.log" 120 "$sb/u-boot" "$sb_prod" "if load hostfs - $LOAD $1; then $2; fi"
}
bootm() {
	sandbox "$1" "if bootm start $LOAD$2; then echo BOOTM=accept; else echo BOOTM=reject; fi"
	sandbox_bootm
}
used() {
	grep -q "Using '$1' configuration" "$t/sb.log" && grep -q "Verifying Hash Integrity \.\.\. $ALGO:$name+ OK" "$t/sb.log"
}
od_check() {
	sandbox "$1" "od_fit_select $LOAD \${filesize}"
	sandbox_errno SELECT
}
handed() {
	sandbox "$1" "od_fit_select $LOAD \${filesize}; opendot_boot; echo RETURNED=\$?"
	[ "$(sandbox_value SELECT)" = 0 ] && [ "$(sandbox_value RETURNED)" = 1 ] &&
		grep -qF "OpenDot: verified $2 (key required)" "$t/sb.log" &&
		grep -qxF "OpenDot: handing $LOAD#$2 to bootm" "$t/sb.log" &&
		grep -qF "Using '$2' configuration" "$t/sb.log" &&
		grep -qxF "OpenDot: bootm loaded verified $2" "$t/sb.log" &&
		grep -qF "LOADED conf=$2 " "$t/sb.log" &&
		grep -qF "Transferring control to Linux (at address 40200000)" "$t/sb.log"
}

for s in SANDBOX_RAM_SIZE_MB=1536 CMD_FDT=y; do
	grep -qx "CONFIG_$s" "$sb/.config" || fail "sandbox: CONFIG_$s is not set"
done
! grep -q "^CONFIG_WDT_ALARM_SANDBOX=" "$sb/.config" || fail "sandbox: CONFIG_WDT_ALARM_SANDBOX is set"
sandbox_broken_runs "$t/broken.log" "$sb/u-boot" "$sb_prod"

got=$(bootm "$signed" "")
if [ "$got" = accept ] && used "$DEFAULT"; then
	ok "bootm without a configuration name uses $DEFAULT and accepts it"
else
	not_ok "bootm without a configuration name uses $DEFAULT and accepts it" "$(grep -v '^$' "$t/sb.log" | tail -12)"
fi
is "od_fit_select() accepts the signed FIT" 0 "$(od_check "$signed")"
is "od_fit_select() accepts the signed CI FIT of #9" 0 "$(od_check "$t/signed9.itb")"
for c in $CONFIGS; do
	got=$(bootm "$signed" "#$c")
	if [ "$got" = accept ] && used "$c"; then
		ok "$c: bootm accepts it by name, with the signature of key $name checked"
	else
		not_ok "$c: bootm accepts it by name, with the signature of key $name checked" "$(grep -v '^$' "$t/sb.log" | tail -12)"
	fi
	cp "$signed" "$t/one.itb"
	fdtput -t s "$t/one.itb" /configurations default "$c"
	if handed "$t/one.itb" "$c"; then
		ok "$c: as the default it is verified, and bootm is handed and loads that one by name"
	else
		not_ok "$c: as the default it is verified, and bootm is handed and loads that one by name" "$(grep -v '^$' "$t/sb.log" | tail -20)"
	fi
	fdtput -r "$t/one.itb" "/configurations/$c/signature-1"
	is "$c: od_fit_select() and bootm reject it as the default without its signature" "-1 reject" "$(od_check "$t/one.itb") $(bootm "$t/one.itb" "")"
	is "$c: bootm by name rejects unsigned, foreign key, kernel of #14 (hash left, recomputed) and DTB of #9" \
		"reject reject reject reject reject" \
		"$(bootm "$unsigned" "#$c") $(bootm "$t/foreign.itb" "#$c") $(bootm "$t/kernel14.itb" "#$c") $(bootm "$t/kernel14-rehash.itb" "#$c") $(bootm "$t/fdt9-rehash.itb" "#$c")"
done
is "od_fit_select() rejects unsigned, foreign key, kernel of #14 (hash left, recomputed) and DTB of #9" \
	"-1 -1 -74 -1 -1" \
	"$(od_check "$unsigned") $(od_check "$t/foreign.itb") $(od_check "$t/kernel14.itb") $(od_check "$t/kernel14-rehash.itb") $(od_check "$t/fdt9-rehash.itb")"
cp "$signed" "$t/one.itb"
fdtput -t s "$t/one.itb" /configurations default cannoli-none
is "a default that names no configuration is rejected" "-2 reject" "$(od_check "$t/one.itb") $(bootm "$t/one.itb" "")"
cp "$signed" "$t/one.itb"
fdtput -d "$t/one.itb" /configurations default
is "a FIT without a default is rejected" "-2 reject" "$(od_check "$t/one.itb") $(bootm "$t/one.itb" "")"

echo "# limits"

limit=$(sed -n 's/^if \[ "\$bytes" -gt \([0-9]*\) \]; then$/\1/p' "$pack/tools/build-fit.sh")
boot_max=$(($(sed -n 's/^#define OD_BOOT_MAX \(0x[0-9a-f]*\)$/\1/p' "$board/opendot_fit.h")))
[ "$limit" = 12697600 ] && [ "$boot_max" -gt 0 ] || fail "cannot read the limits ('$limit', '$boot_max')"
window() {
	sed -n "s/^$1=\(0x[0-9a-f]*\)\$/\1/p" "$repo/tools/build-bootloader.sh"
}
kernel_size=$(window KERNEL_SIZE)
fdt_size=$(window FDT_SIZE)
load_size=$(window LOAD_SIZE)
[ -n "$kernel_size" ] && [ -n "$fdt_size" ] && [ -n "$load_size" ] || fail "cannot read the windows of build-bootloader.sh"
within() {
	if [ "$2" -le "$3" ]; then
		ok "$1: $2 of $3 B, $(($3 - $2)) B spare"
	else
		not_ok "$1: $2 is over $3 B"
	fi
}
for f in "$signed" "$t/signed9.itb"; do
	within "${f##*/} fits the boot_a limit of #9" "$(size "$f")" "$limit"
	within "${f##*/} fits OD_BOOT_MAX" "$(size "$f")" "$boot_max"
	within "${f##*/} fits the load window of U-Boot" "$(size "$f")" "$((load_size))"
done
echo "# signing 15 configurations adds $(($(size "$signed") - $(size "$unsigned"))) B"
image_size=$(od -An -tu8 -j16 -N8 "$inputs/pr22/$IMAGE" | tr -d ' ')
is "the Image has the arm64 magic and text_offset 0" "41 52 4d 64 0" \
	"$(od -An -tx1 -j56 -N4 "$inputs/pr22/$IMAGE" | sed 's/^ *//') $(od -An -tu8 -j8 -N8 "$inputs/pr22/$IMAGE" | tr -d ' ')"
within "the unpacked kernel (image_size) fits its window" "$image_size" "$((kernel_size))"
within "the DTB fits its window" "$(size "$inputs/pr22/$DTB")" "$((fdt_size))"

room=$((limit - $(size "$unsigned")))
padded() {
	mkdir "$t/$1"
	cp "$inputs/pr22/$DTB" "$t/$1/$DTB"
	{
		cat "$inputs/pr22/$IMAGE"
		head -c "$2" /dev/zero
	} >"$t/$1/$IMAGE"
}
padded synthetic-max "$room"
if pack_fit "$t/synthetic-max"; then
	is "synthetic: zeros after the Image up to exactly the limit are packed" "$limit" "$(size "$t/synthetic-max/$FIT")"
else
	not_ok "synthetic: zeros after the Image up to exactly the limit are packed" "$(cat "$t/synthetic-max.log")"
fi
padded synthetic-over "$((room + 4))"
if pack_fit "$t/synthetic-over"; then
	not_ok "synthetic: 4 B more are refused and nothing is published"
elif grep -q "exceeds the $limit-byte" "$t/synthetic-over.log" && [ ! -e "$t/synthetic-over/$FIT" ]; then
	ok "synthetic: 4 B more are refused and nothing is published"
else
	not_ok "synthetic: 4 B more are refused and nothing is published" "$(cat "$t/synthetic-over.log")"
fi
if [ -f "$t/synthetic-max/$FIT" ]; then
	over=$((limit + $(size "$signed") - $(size "$unsigned")))
	if "$repo/tools/sign-fit.sh" "$tools" "$keydir" "$name" "$t/synthetic-max/$FIT" "$t/synthetic-max-signed.itb" >"$t/synthetic-max-sign.log" 2>&1 ||
		[ -e "$t/synthetic-max-signed.itb" ] ||
		! grep -q "the signed FIT is $over B, over the $limit B" "$t/synthetic-max-sign.log"; then
		not_ok "synthetic: sign-fit.sh refuses the FIT of $limit B, which is $over B once signed" "$(cat "$t/synthetic-max-sign.log")"
	else
		ok "synthetic: sign-fit.sh refuses the FIT of $limit B, which is $over B once signed"
	fi
fi

echo "# reproducibility"

stage again "$inputs/pr22/$IMAGE" "$inputs/pr22/$DTB"
is "packing again gives identical bytes" "$(sha "$unsigned")" "$(sha "$t/again/$FIT")"
historical_sign "$keydir" "$t/again/$FIT" "$t/signed-again.itb" "$inputs/pr22"
is "signing again gives identical bytes" "$(sha "$signed")" "$(sha "$t/signed-again.itb")"
for f in "$unsigned" "$signed"; do
	cp "$f" "$t/one.itb"
	for c in $CONFIGS; do
		fdtput -r "$t/one.itb" "/configurations/$c/signature-1" 2>/dev/null || true
	done
	dtc -q -I dtb -O dts "$t/one.itb" | sha256sum >"$t/$(basename "$f").strip"
done
is "signing adds only the 15 signature nodes" "$(cat "$t/$FIT.strip")" "$(cat "$t/signed.itb.strip")"
rm -rf "$t/one.itb" "$t/synthetic-max" "$t/synthetic-over" "$t/synthetic-max-signed.itb"

echo "# $passed passed, $failed failed"
[ "$failed" -eq 0 ]
