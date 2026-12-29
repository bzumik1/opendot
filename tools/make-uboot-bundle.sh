#!/bin/sh
set -eu

usage() {
	echo "usage: $0 [--existing] OPENDOT_UBOOT_TOOL UBOOT_B_FIT BL2_LIST APPROVER_KEY.pem EXPECTED_APPROVER_PUBLIC_KEY NEW_BUNDLE" >&2
	echo "BL2_LIST holds the lines printed by '$(basename "$1") bl2'. PASS_FILE names the passphrase of an encrypted key." >&2
	echo "--existing signs a release that is already out again, even if its image names u-boot as the os." >&2
	echo "Without it the tool must know --new: an older one does not check the os of a new release." >&2
	exit 2
}

fail() {
	echo "make-uboot-bundle: $*" >&2
	exit 1
}

kind=--new
if [ "${1:-}" = --existing ]; then
	kind=--existing
	shift
fi
[ $# -eq 6 ] || usage "${1:-opendot-uboot}"
tool=$(realpath "$1")
fit=$(realpath "$2")
list=$(realpath "$3")
approver=$(realpath "$4")
public=$5
out=$6
openssl=${OPENSSL:-openssl}

for file in "$tool" "$fit" "$list" "$approver"; do
	[ -f "$file" ] || fail "no such file: $file"
done
if [ -e "$out" ] || [ -L "$out" ]; then
	fail "$out exists"
fi
case $(stat -c %a "$approver") in
400 | 600) ;;
*) fail "the approver's key is open to others, its mode must be 400 or 600" ;;
esac
case $public in
*[!0-9a-f]*) fail "the expected approver's public key is not lowercase hex" ;;
esac
[ ${#public} -eq 64 ] || fail "the expected approver's public key is not 64 hex digits"

known=$("$tool" 2>&1) || :
case $kind$known in
--new*--new*) ;;
--new*) fail "$tool is older than this script and does not check the os of a new release" ;;
--existing*--existing*) ;;
*) kind= ;;
esac

umask 077
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
trap 'exit 130' INT
trap 'exit 143' HUP TERM

pass=pass:
[ -z "${PASS_FILE:-}" ] || pass=file:$PASS_FILE

"$openssl" pkey -in "$approver" -passin "$pass" -pubout -outform DER -out "$work/public.der" 2>/dev/null ||
	fail "the approver's key cannot be read"
[ "$(od -An -v -tx1 "$work/public.der" | tr -d ' \n')" = "302a300506032b6570032100$public" ] ||
	fail "the approver's key is not the expected Ed25519 key"
"$tool" message ${kind:+"$kind"} "$fit" "$list" "$work/message"
"$openssl" pkeyutl -sign -rawin -inkey "$approver" -passin "$pass" -in "$work/message" -out "$work/signature" ||
	fail "the bundle was not signed"
"$tool" seal ${kind:+"$kind"} "$fit" "$list" "$work/signature" "$public" "$out"
"$tool" verify "$public" "$out"
