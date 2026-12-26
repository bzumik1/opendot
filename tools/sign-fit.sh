#!/bin/sh
set -eu

usage() {
	echo "usage: $0 UBOOT_TOOLS_DIR KEY_DIR KEY_NAME IN.itb OUT.itb" >&2
	echo "UBOOT_TOOLS_DIR holds mkimage, fit_check_sign and fdt_add_pubkey of U-Boot $UBOOT_VERSION." >&2
	echo "PASS_FILE names a file with the key's passphrase; without it openssl asks." >&2
	exit 2
}

UBOOT_VERSION=2026.10
FIT_ALGO=sha256,rsa4096
OPENSSL=${OPENSSL:-openssl}

fail() {
	echo "sign-fit: $*" >&2
	exit 1
}

[ $# -eq 5 ] || usage
tools=$1
keydir=$2
name=$3
in=$4
out=$5

case $name in
'' | *[!A-Za-z0-9_-]*) fail "KEY_NAME must match [A-Za-z0-9_-]+" ;;
esac
for t in mkimage fit_check_sign fdt_add_pubkey; do
	[ -x "$tools/$t" ] || fail "$tools/$t is not executable"
done
version=$("$tools/mkimage" -V)
[ "$version" = "mkimage version $UBOOT_VERSION" ] || fail "$tools/mkimage is '$version', not $UBOOT_VERSION"
[ -f "$keydir/$name.key" ] || fail "$keydir/$name.key is not a file"
[ -f "$keydir/$name.crt" ] || fail "$keydir/$name.crt is not a file"
[ -f "$in" ] || fail "$in is not a file"
[ ! -e "$out" ] && [ ! -L "$out" ] || fail "$out exists, not overwriting"

umask 077
tmp=$(mktemp -d "${TMPDIR:-/tmp}/sign-fit.XXXXXX")
publish=
trap 'rm -rf "$tmp" "${publish:-}"' EXIT
trap 'exit 1' INT TERM
mkdir "$tmp/keys"
"$OPENSSL" pkey -in "$keydir/$name.key" ${PASS_FILE:+-passin "file:$PASS_FILE"} -out "$tmp/keys/$name.key"
"$OPENSSL" pkey -in "$tmp/keys/$name.key" -noout -text | head -1 | grep -q '(4096 bit' ||
	fail "$keydir/$name.key is not an RSA-4096 key"
cp "$keydir/$name.crt" "$tmp/keys/$name.crt"
[ "$("$OPENSSL" pkey -in "$tmp/keys/$name.key" -pubout)" = "$("$OPENSSL" x509 -in "$tmp/keys/$name.crt" -noout -pubkey)" ] ||
	fail "$name.key and $name.crt do not match"

fit=$tmp/fit.itb
cp "$in" "$fit"
timestamp=$(fdtget -t u "$fit" / timestamp) || fail "$in has no /timestamp"
configs=$(fdtget -l "$fit" /configurations) || fail "$in has no /configurations"
[ -n "$configs" ] || fail "$in has no configuration"
default=$(fdtget -t s "$fit" /configurations default) || fail "$in has no default configuration"
printf '%s\n' "$configs" | grep -Fxq -- "$default" || fail "$in has an unknown default configuration"
set -f

for image in $(fdtget -l "$fit" /images); do
	for sub in $(fdtget -l "$fit" "/images/$image"); do
		case $sub in
		signature*) fail "$in is already signed: /images/$image/$sub" ;;
		esac
	done
done

for conf in $configs; do
	case $conf in
	*@*) fail "configuration $conf contains '@'" ;;
	esac
	for sub in $(fdtget -l "$fit" "/configurations/$conf"); do
		case $sub in
		signature*) fail "$in is already signed: /configurations/$conf/$sub" ;;
		esac
	done
	props=$(fdtget -p "$fit" "/configurations/$conf")
	sign=
	for p in $props; do
		case $p in
		description) ;;
		kernel | fdt | ramdisk | loadables)
			sign="$sign $p"
			for image in $(fdtget -t s "$fit" "/configurations/$conf" "$p"); do
				hashed=no
				for sub in $(fdtget -l "$fit" "/images/$image"); do
					case $sub in
					hash*) [ "$(fdtget -t s "$fit" "/images/$image/$sub" algo)" != sha256 ] || hashed=yes ;;
					esac
				done
				[ "$hashed" = yes ] || fail "/images/$image has no sha256 hash"
			done
			;;
		*) fail "configuration $conf has the unsupported property '$p'" ;;
		esac
	done
	case $sign in
	*kernel*) ;;
	*) fail "configuration $conf has no kernel" ;;
	esac
	node=/configurations/$conf/signature-1
	fdtput -c "$fit" "$node"
	fdtput -t s "$fit" "$node" algo "$FIT_ALGO"
	fdtput -t s "$fit" "$node" key-name-hint "$name"
	fdtput -t s "$fit" "$node" sign-images $sign
done

SOURCE_DATE_EPOCH=$timestamp "$tools/mkimage" -F -k "$tmp/keys" "$fit" >"$tmp/mkimage.log" 2>&1 || {
	cat "$tmp/mkimage.log" >&2
	fail "mkimage could not sign $in"
}
rm -f "$tmp/keys/$name.key"

printf '/dts-v1/;\n/ {\n};\n' | dtc -q -I dts -O dtb -p 4096 -o "$tmp/key.dtb" -
"$tools/fdt_add_pubkey" -a "$FIT_ALGO" -k "$tmp/keys" -n "$name" -r conf "$tmp/key.dtb"
for conf in $configs; do
	"$tools/fit_check_sign" -f "$fit" -k "$tmp/key.dtb" -c "$conf" >"$tmp/check.log" 2>&1 || {
		cat "$tmp/check.log" >&2
		fail "configuration $conf does not verify"
	}
	grep -q "^Verifying Hash Integrity for node '$conf'\.\.\. $FIT_ALGO:$name+" "$tmp/check.log" ||
		fail "configuration $conf: no $FIT_ALGO:$name signature check in fit_check_sign's output"
done

publish=$(mktemp -d "$(dirname "$out")/.sign-fit.XXXXXX")
cp "$fit" "$publish/signed.itb"
ln "$publish/signed.itb" "$out"
echo "signed $(printf '%s\n' "$configs" | wc -w | tr -d ' ') configurations with $name ($FIT_ALGO), timestamp $timestamp"
echo "in  $(sha256sum "$in" | cut -d' ' -f1)  $(wc -c <"$in" | tr -d ' ') B"
echo "out $(sha256sum "$out" | cut -d' ' -f1)  $(wc -c <"$out" | tr -d ' ') B"
