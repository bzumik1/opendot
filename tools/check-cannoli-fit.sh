#!/bin/sh
set -eu

usage() {
	echo "usage: $0 [--signed KEY_NAME] FIT.itb IMAGE DTB SYSTEM.sqfs" >&2
	echo "       $0 --historical-test [--signed KEY_NAME] FIT.itb IMAGE DTB" >&2
	echo "Checks a cannoli boot_a FIT against the cannoli-612 profile of docs/fit-signatures.md, section 3.1:" >&2
	echo "an unsigned one, or with --signed one that carries one signature node of KEY_NAME per configuration." >&2
	echo "IMAGE must carry the manifest of a U-Boot build bound to SYSTEM." >&2
	echo "--historical-test leaves that out, for tests with kernels from before the manifest; nothing may be released on it." >&2
	echo "It verifies no signature and does not show what a device will select." >&2
	exit 2
}

LIMIT=12697600
DEFAULT=cannoli-pvt-aluminum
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

fail() {
	echo "check-cannoli-fit: $*" >&2
	exit 1
}

historical=
if [ "${1:-}" = --historical-test ]; then
	historical=yes
	shift
fi
signer=
if [ "${1:-}" = --signed ]; then
	[ $# -ge 2 ] || usage
	signer=$2
	shift 2
	case $signer in
	'' | *[!A-Za-z0-9_-]*) fail "KEY_NAME must match [A-Za-z0-9_-]+" ;;
	esac
fi
if [ -n "$historical" ]; then
	[ $# -eq 3 ] || usage
else
	[ $# -eq 4 ] || usage
fi
repo=$(cd "$(dirname "$0")/.." && pwd)
fit=$1
image=$2
dtb=$3
system=${4:-}
for f in "$fit" "$image" "$dtb" ${system:+"$system"}; do
	[ -f "$f" ] || fail "$f is not a file"
done

hex() {
	od -An -v -tx1 "$@" | tr -d ' \n'
}

prop() {
	fdtget -t r "$fit" "$1" "$2" 2>/dev/null | head -c -1
}

names() {
	LC_ALL=C sort | tr '\n' ' ' | sed 's/ $//'
}

words() {
	printf '%s\n' "$@" | names
}

children() {
	got=$(fdtget -l "$fit" "$1" 2>/dev/null) || fail "no node $1"
	got=$(printf '%s\n' "$got" | names)
	[ "$got" = "$2" ] || fail "$1 holds the nodes '$got', not '$2'"
}

properties() {
	got=$(fdtget -p "$fit" "$1" 2>/dev/null) || fail "no node $1"
	got=$(printf '%s\n' "$got" | names)
	[ "$got" = "$2" ] || fail "$1 holds the properties '$got', not '$2'"
}

strings() {
	node=$1
	p=$2
	shift 2
	[ "$(prop "$node" "$p" | hex)" = "$(printf '%s\0' "$@" | hex)" ] ||
		fail "$node $p is '$(fdtget -t s "$fit" "$node" "$p" 2>/dev/null || true)', not '$*'"
}

cell() {
	got=$(prop "$1" "$2" | hex)
	[ "$got" = "$3" ] || fail "$1 $2 is 0x$got, not 0x$3"
}

payload() {
	prop "$1" data | cmp -s - "$2" || fail "$1 data is not $2"
	[ "$(prop "$1/hash-1" value | hex)" = "$(sha256sum <"$2" | cut -d' ' -f1)" ] ||
		fail "$1/hash-1 is not the SHA-256 of $2"
}

bytes=$(wc -c <"$fit" | tr -d ' ')
[ "$bytes" -le "$LIMIT" ] || fail "$fit is $bytes B, over the $LIMIT B the vendor loader reads from boot_a"
[ "$(head -c 4 "$fit" | hex)" = d00dfeed ] || fail "$fit is not a FIT"
total=$((0x$(hex -j4 -N4 "$fit")))
[ "$total" -eq "$bytes" ] || fail "$fit is $bytes B, but its header says $total B"

[ "$(hex -j56 -N4 "$image")" = 41524d64 ] || fail "$image is not an arm64 Image"
[ "$(head -c 4 "$dtb" | hex)" = d00dfeed ] || fail "$dtb is not a DTB"
[ "$(fdtget -t r "$dtb" / compatible 2>/dev/null | head -c -1 | hex)" = "$(printf '%s\0' amazon,cannoli mediatek,mt8519 | hex)" ] ||
	fail "$dtb is not compatible with amazon,cannoli, mediatek,mt8519"

children / "configurations images"
properties / "$(words timestamp description '#address-cells')"
cell / '#address-cells' 00000001
[ "$(prop / timestamp | wc -c | tr -d ' ')" = 4 ] || fail "/ timestamp is not one cell"
properties /images ""
children /images "fdt-1 kernel-1"
properties /images/kernel-1 "$(words description data type arch os compression load entry)"
properties /images/fdt-1 "$(words description data type arch compression load)"
for i in kernel-1 fdt-1; do
	children "/images/$i" hash-1
	children "/images/$i/hash-1" ""
	properties "/images/$i/hash-1" "algo value"
	strings "/images/$i/hash-1" algo sha256
	strings "/images/$i" arch arm64
	strings "/images/$i" compression none
done
strings /images/kernel-1 type kernel
strings /images/kernel-1 os linux
cell /images/kernel-1 load 40200000
cell /images/kernel-1 entry 40200000
strings /images/fdt-1 type flat_dt
cell /images/fdt-1 load 46000000
payload /images/kernel-1 "$image"
payload /images/fdt-1 "$dtb"

children /configurations "$(printf '%s\n' "$CONFIGS" | names)"
properties /configurations default
strings /configurations default "$DEFAULT"
for c in $CONFIGS; do
	n=/configurations/$c
	properties "$n" "description fdt kernel"
	strings "$n" kernel kernel-1
	strings "$n" fdt fdt-1
	if [ -z "$signer" ]; then
		children "$n" ""
		continue
	fi
	children "$n" signature-1
	s=$n/signature-1
	children "$s" ""
	properties "$s" "$(words algo key-name-hint sign-images value signer-name signer-version timestamp hashed-nodes hashed-strings)"
	strings "$s" algo sha256,rsa4096
	strings "$s" key-name-hint "$signer"
	strings "$s" sign-images kernel fdt
	strings "$s" hashed-nodes / "$n" /images/kernel-1 /images/kernel-1/hash-1 /images/fdt-1 /images/fdt-1/hash-1
	[ "$(prop "$s" value | wc -c | tr -d ' ')" = 512 ] || fail "$s value is not 512 B"
done

if [ -n "$historical" ]; then
	echo "HISTORICAL TEST ONLY: the system binding is not checked"
else
	python3 -I "$repo/tools/check-system-binding.py" "$image" "$system" || fail "$image is not bound to $system for U-Boot slots"
fi
echo "cannoli-612 profile: $(printf '%s\n' "$CONFIGS" | wc -l | tr -d ' ') configurations, default $DEFAULT, ${signer:+signature nodes of $signer, }$bytes of $LIMIT B"
