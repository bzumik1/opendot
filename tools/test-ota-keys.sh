#!/bin/sh
set -u

ROOT=$(cd "$(dirname "$0")/.." && pwd)
KEYS=$ROOT/tools/ota-keys.sh
SHELL_UNDER_TEST=${1:-sh}
WORK=$(mktemp -d "${TMPDIR:-/tmp}/opendot-ota-keys-test.XXXXXX")
failures=0
checks=0

trap 'rm -rf "$WORK"' EXIT
trap 'exit 130' INT TERM

check() {
	checks=$((checks + 1))
	if eval "$1"; then
		echo "ok   $2"
	else
		echo "FAIL $2"
		failures=$((failures + 1))
	fi
}

keys() {
	"$SHELL_UNDER_TEST" "$KEYS" "$@" > "$WORK/out" 2> "$WORK/err"
	last=$?
	return "$last"
}

refused() {
	keys "$@"
	[ "$last" = 1 ]
}

PREFIX=AAAAC3NzaC1lZDI1NTE5AAAAI
A=$(printf 'A%.0s' $(seq 43))
B=$(printf 'B%.0s' $(seq 43))
HEX=$(printf 'c%.0s' $(seq 64))

check 'keys approver "$WORK/ap"' "approver makes a key"
check '[ "$(stat -c %a "$WORK/ap/approver.pem")" = 600 ] && [ "$(stat -c %a "$WORK/ap")" = 700 ]' "the approver key is mode 0600 in a 0700 directory"
check 'grep -Eqx "[0-9a-f]{64}" "$WORK/ap/approver.pub" && [ "$(wc -c < "$WORK/ap/approver.pub")" = 65 ]' "approver.pub is 64 hex digits and a newline"
check '! grep -q "PRIVATE" "$WORK/out" "$WORK/err" && grep -q "$(cat "$WORK/ap/approver.pub")" "$WORK/out"' "only the public value is printed"
check '[ "$(openssl pkey -in "$WORK/ap/approver.pem" -pubout -outform DER | tail -c 32 | od -An -v -tx1 | tr -d " \n")" = "$(cat "$WORK/ap/approver.pub")" ]' "approver.pub is the public half of approver.pem"

check 'openssl pkey -in "$WORK/ap/approver.pem" -passin pass: -pubout -outform DER -out "$WORK/public.der" 2> /dev/null' "the key is readable the way approve-package.sh reads it"
check '[ "$(od -An -v -tx1 "$WORK/public.der" | tr -d " \n")" = "302a300506032b6570032100$(cat "$WORK/ap/approver.pub")" ]' "its public key has the form approve-package.sh expects"
printf 'opendot approved builds 1\0sequence 1\n' > "$WORK/message"
check 'openssl pkeyutl -sign -rawin -inkey "$WORK/ap/approver.pem" -passin pass: -in "$WORK/message" -out "$WORK/signature" && openssl pkeyutl -verify -rawin -pubin -keyform DER -inkey "$WORK/public.der" -in "$WORK/message" -sigfile "$WORK/signature" > /dev/null && [ "$(wc -c < "$WORK/signature")" = 64 ]' "it signs and verifies a 64-byte signature as approve-package.sh does"
check 'grep -q -e "-passin pass: -pubout -outform DER" "$ROOT/tools/approve-package.sh"' "approve-package.sh still reads the key that way"

check 'refused approver "$WORK/ap"' "approver does not overwrite"
check 'refused approver "$ROOT/ota-keys-test-never"  && [ ! -e "$ROOT/ota-keys-test-never" ] && grep -q "inside a git work tree" "$WORK/err"' "approver refuses a directory in the work tree"
check 'refused approver "$ROOT/ota-keys-test-never/deeper" && [ ! -e "$ROOT/ota-keys-test-never" ]' "approver refuses a directory below a new one in the work tree"
ln -s "$WORK/ap" "$WORK/link"
check 'refused approver "$WORK/link"' "approver refuses a symbolic link"
check 'keys approver "$WORK/deep/er/ap2" && [ -f "$WORK/deep/er/ap2/approver.pem" ]' "approver makes missing parents"

check 'keys device "$WORK/dev"' "device makes a seed"
check '[ "$(wc -c < "$WORK/dev/device.seed")" = 32 ] && [ "$(stat -c %a "$WORK/dev/device.seed")" = 600 ]' "device.seed is 32 bytes, mode 0600"
check 'grep -Eqx "[0-9a-f]{64}" "$WORK/dev/device.pub" && ! grep -q "$(od -An -v -tx1 "$WORK/dev/device.seed" | tr -d " \n")" "$WORK/out"' "device.pub is hex and the seed is not printed"
check 'refused device "$WORK/dev"' "device does not overwrite"
check 'refused device "$ROOT/ota-keys-test-never" && [ ! -e "$ROOT/ota-keys-test-never" ]' "device refuses a directory in the work tree"
perl -e 'print pack("H*", "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60")' > "$WORK/rfc.seed"
mkdir "$WORK/rfc"
cp "$WORK/rfc.seed" "$WORK/rfc/device.seed"
rm -f "$WORK/rfc/device.pub"
printf 'd75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a\n' > "$WORK/rfc/device.pub"
mkdir "$WORK/en"
echo "$HEX" > "$WORK/en/controller.pub"
echo "ssh-ed25519 $PREFIX$A" > "$WORK/en/install.pub"
echo "ssh-ed25519 $PREFIX$B" > "$WORK/en/control.pub"
check 'keys bundle "$WORK/rfc" "$WORK/ap/approver.pub" "$WORK/en" "$WORK/rfc.tar"' "device.pub equal to the RFC 8032 public key of its seed is accepted"
rm -f "$WORK/rfc.tar"
printf 'e75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a\n' > "$WORK/rfc/device.pub"
check 'refused bundle "$WORK/rfc" "$WORK/ap/approver.pub" "$WORK/en" "$WORK/rfc.tar" && grep -q "does not belong" "$WORK/err" && [ ! -e "$WORK/rfc.tar" ]' "a device.pub that does not belong to the seed is refused"

check 'keys bundle "$WORK/dev" "$WORK/ap/approver.pub" "$WORK/en" "$WORK/ota.tar"' "bundle makes a tar"
check 'tar -tvf "$WORK/ota.tar" > "$WORK/list" && [ "$(wc -l < "$WORK/list")" = 7 ]' "the tar has two directories and five files"
check '(umask 022 && mkdir "$WORK/unpacked" && tar -xf "$WORK/ota.tar" -C "$WORK/unpacked") && [ "$(stat -c %a "$WORK/unpacked/opendot")" = 700 ] && [ "$(stat -c %a "$WORK/unpacked/opendot/ota")" = 700 ]' "both directories are private after unpacking"
check 'grep -q "^drwx------ 0/0 .* opendot/$" "$WORK/list" && grep -q "^drwx------ 0/0 .* opendot/ota/$" "$WORK/list" && [ "$(grep -c "^-rw------- 0/0 " "$WORK/list")" = 5 ]' "directories 0700, files 0600, owner root"
check '! grep -q "[^a]/\.\./\|^/" "$WORK/list"' "no unsafe path"
check '[ "$(tar -xOf "$WORK/ota.tar" opendot/ota/device.seed | cmp - "$WORK/dev/device.seed"; echo $?)" = 0 ] && [ "$(tar -xOf "$WORK/ota.tar" opendot/ota/approver.pub)" = "$(cat "$WORK/ap/approver.pub")" ] && [ "$(tar -xOf "$WORK/ota.tar" opendot/ota/controller.pub)" = "$HEX" ]' "the contents are the inputs"
check 'keys bundle "$WORK/dev" "$WORK/ap/approver.pub" "$WORK/en" "$WORK/ota2.tar" && cmp "$WORK/ota.tar" "$WORK/ota2.tar"' "the tar is deterministic"
check '! grep -q "$(od -An -v -tx1 "$WORK/dev/device.seed" | tr -d " \n")" "$WORK/out"' "bundle prints no seed"
check 'refused bundle "$WORK/dev" "$WORK/ap/approver.pub" "$WORK/en" "$WORK/ota.tar" && grep -q "not overwriting" "$WORK/err"' "bundle does not overwrite"
check 'refused bundle "$WORK/dev" "$WORK/ap/approver.pub" "$WORK/en" "$ROOT/ota-keys-test-never.tar" && [ ! -e "$ROOT/ota-keys-test-never.tar" ]' "bundle refuses an output in the work tree"

bad() {
	rm -rf "$WORK/bd" "$WORK/bd.tar"
	mkdir "$WORK/bd"
	cp "$WORK/dev/device.seed" "$WORK/bd/device.seed"
	cp -R "$WORK/en" "$WORK/ben"
	cp "$WORK/ap/approver.pub" "$WORK/bap.pub"
	eval "$1"
	refused bundle "$WORK/bd" "$WORK/bap.pub" "$WORK/ben" "$WORK/bd.tar" && [ ! -e "$WORK/bd.tar" ]
	rc=$?
	rm -rf "$WORK/ben"
	return "$rc"
}
check 'bad "head -c 31 /dev/zero > \"\$WORK/bd/device.seed\""' "a short seed is refused"
check 'bad "rm \"\$WORK/bd/device.seed\""' "a missing seed is refused"
check 'bad "rm \"\$WORK/bd/device.seed\"; ln -s \"\$WORK/dev/device.seed\" \"\$WORK/bd/device.seed\""' "a symlinked seed is refused"
check 'bad "echo zz > \"\$WORK/bap.pub\""' "a bad approver.pub is refused"
check 'bad "echo ABCDEF > \"\$WORK/ben/controller.pub\""' "a bad controller.pub is refused"
check 'bad "cp \"\$WORK/bap.pub\" \"\$WORK/ben/controller.pub\""' "an approver that is also the controller is refused"
check 'bad "echo ssh-ed25519 x > \"\$WORK/ben/install.pub\""' "a bad install.pub is refused"
check 'bad "cp \"\$WORK/ben/install.pub\" \"\$WORK/ben/control.pub\""' "install.pub equal to control.pub is refused"
check 'bad "rm \"\$WORK/ben/control.pub\""' "a missing control.pub is refused"
check 'keys bundle "$WORK/dev" "$WORK/ap/approver.pub" "$WORK/en"; [ "$last" = 2 ]; keys frobnicate; [ "$last" = 2 ]' "wrong arguments are refused with the usage"
check '[ ! -e "$ROOT/ota-keys-test-never" ] && [ ! -e "$ROOT/ota-keys-test-never.tar" ]' "nothing was left in the work tree"

echo "$checks checks, $failures failures"
[ "$failures" = 0 ]
