#!/bin/sh
set -eu

usage() {
	echo "usage: $0 [--profile cannoli-612 --image IMAGE --dtb DTB --system SQFS] UBOOT_TOOLS_DIR KEY_DIR KEY_NAME IN.itb OUT.itb" >&2
	echo "UBOOT_TOOLS_DIR holds mkimage, fit_check_sign and fdt_add_pubkey of U-Boot $UBOOT_VERSION." >&2
	echo "--profile also holds the FIT to the production profile, with the kernel IMAGE and DTB it must carry" >&2
	echo "and the SquashFS that IMAGE must be bound to, all checked before the key is read;" >&2
	echo "a key named opendot-release-* signs nothing without it." >&2
	echo "PASS_FILE names a file with the key's passphrase; without it openssl asks." >&2
	exit 2
}

UBOOT_VERSION=2026.10
FIT_ALGO=sha256,rsa4096
MAX_BOOT_A_BYTES=12697600
OPENSSL=${OPENSSL:-openssl}

fail() {
	echo "sign-fit: $*" >&2
	exit 1
}

repo=$(cd "$(dirname "$0")/.." && pwd)
profile=
profile_image=
profile_dtb=
profile_system=
while [ $# -gt 0 ]; do
	case $1 in
	--profile | --image | --dtb | --system)
		[ $# -ge 2 ] && [ -n "$2" ] || usage
		case $1 in
		--profile) profile=$2 ;;
		--image) profile_image=$2 ;;
		--dtb) profile_dtb=$2 ;;
		--system) profile_system=$2 ;;
		esac
		shift 2
		;;
	-*) usage ;;
	*) break ;;
	esac
done
[ $# -eq 5 ] || usage
tools=$1
keydir=$2
name=$3
in=$4
out=$5

case $name in
'' | *[!A-Za-z0-9_-]*) fail "KEY_NAME must match [A-Za-z0-9_-]+" ;;
esac
case $profile in
'')
	[ -z "$profile_image$profile_dtb$profile_system" ] || fail "--image, --dtb and --system need --profile"
	case $name in
	opendot-release-*) fail "the release key $name signs only with --profile" ;;
	esac
	;;
cannoli-612)
	[ -n "$profile_image" ] && [ -n "$profile_dtb" ] && [ -n "$profile_system" ] ||
		fail "--profile $profile needs --image, --dtb and --system"
	for f in "$profile_image" "$profile_dtb" "$profile_system"; do
		[ -f "$f" ] || fail "$f is not a file"
	done
	;;
*) fail "unknown profile '$profile'" ;;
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
outdir=$(dirname "$out")
[ -d "$outdir" ] && [ -w "$outdir" ] || fail "$outdir is not a writable directory"

umask 077
tmp=
stage=
cleanup() {
	[ -z "$tmp" ] || rm -rf "$tmp"
	[ -z "$stage" ] || rm -f "$stage"
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 141' PIPE
trap 'exit 143' TERM
tmp=$(mktemp -d "${TMPDIR:-/tmp}/sign-fit.XXXXXX")

fit=$tmp/fit.itb
cp "$in" "$fit"
chmod 0600 "$fit"
in_report="$(sha256sum <"$fit" | cut -d' ' -f1)  $(wc -c <"$fit" | tr -d ' ') B"
if [ -n "$profile" ]; then
	cp "$profile_image" "$tmp/Image"
	cp "$profile_dtb" "$tmp/board.dtb"
	cp "$profile_system" "$tmp/system.sqfs"
	"$repo/tools/check-cannoli-fit.sh" "$fit" "$tmp/Image" "$tmp/board.dtb" "$tmp/system.sqfs" ||
		fail "$in with $profile_image, $profile_dtb and $profile_system does not fit the profile $profile"
fi

mkdir "$tmp/keys"
"$OPENSSL" pkey -in "$keydir/$name.key" ${PASS_FILE:+-passin "file:$PASS_FILE"} -out "$tmp/keys/$name.key"
"$OPENSSL" pkey -in "$tmp/keys/$name.key" -noout -text | head -1 | grep -q '(4096 bit' ||
	fail "$keydir/$name.key is not an RSA-4096 key"
cp "$keydir/$name.crt" "$tmp/keys/$name.crt"
[ "$("$OPENSSL" pkey -in "$tmp/keys/$name.key" -pubout)" = "$("$OPENSSL" x509 -in "$tmp/keys/$name.crt" -noout -pubkey)" ] ||
	fail "$name.key and $name.crt do not match"

timestamp=$(fdtget -t u "$fit" / timestamp) || fail "$in has no /timestamp"
configs=$(fdtget -l "$fit" /configurations) || fail "$in has no /configurations"
[ -n "$configs" ] || fail "$in has no configuration"
fdtget -t s "$fit" /configurations default >/dev/null || fail "$in has no default configuration"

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
bytes=$(wc -c <"$fit" | tr -d ' ')
[ "$bytes" -le "$MAX_BOOT_A_BYTES" ] ||
	fail "the signed FIT is $bytes B, over the $MAX_BOOT_A_BYTES B the vendor loader reads from boot_a; $out is not written"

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

if [ -n "$profile" ]; then
	"$repo/tools/check-cannoli-fit.sh" --signed "$name" "$fit" "$tmp/Image" "$tmp/board.dtb" "$tmp/system.sqfs" ||
		fail "the signed FIT does not fit the profile $profile"
fi
out_report="$(sha256sum <"$fit" | cut -d' ' -f1)  $bytes B"

stage=$(mktemp "$outdir/.sign-fit.XXXXXX") || fail "cannot write to $outdir"
cp "$fit" "$stage" || fail "cannot write the signed FIT to $outdir"
sync "$stage" || fail "cannot sync the signed FIT"
cmp -s "$fit" "$stage" || fail "the copy in $outdir differs from the signed FIT"
ln -T "$stage" "$out" || fail "cannot publish $out; nothing is overwritten"
rm -f "$stage"
stage=
sync "$outdir" || fail "$out is complete, but $outdir could not be synced"

echo "signed $(echo $configs | wc -w | tr -d ' ') configurations with $name ($FIT_ALGO), timestamp $timestamp"
echo "profile ${profile:-none: configuration names, default, kernel, DTB and system binding are not checked}"
[ -z "$profile" ] || echo "system $(sha256sum <"$tmp/system.sqfs" | cut -d' ' -f1)  $(wc -c <"$tmp/system.sqfs" | tr -d ' ') B"
echo "in  $in_report"
echo "out $out_report"
