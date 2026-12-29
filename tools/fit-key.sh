#!/bin/sh
set -eu

usage() {
	echo "usage: $0 new DIR NAME [--temporary]" >&2
	echo "       $0 fingerprint CRT" >&2
	echo "PASS_FILE names a file with the passphrase of the new key; without it openssl asks." >&2
	echo "--temporary writes an unencrypted key, only for throwaway test keys outside the repository." >&2
	exit 2
}

fail() {
	echo "fit-key: $*" >&2
	exit 1
}

OPENSSL=${OPENSSL:-openssl}

fingerprint() {
	modulus=$("$OPENSSL" x509 -noout -modulus -in "$1") || fail "cannot read the certificate $1"
	modulus=${modulus#Modulus=}
	case $modulus in
	*[!0-9A-F]*) fail "$1 has no RSA key" ;;
	esac
	[ ${#modulus} -eq 1024 ] || fail "$1 has no RSA-4096 key"
	case $modulus in
	[89A-F]*) ;;
	*) fail "$1 has no RSA-4096 key" ;;
	esac
	modulus=$(printf '%s' "$modulus" | tr 'A-F' 'a-f') || fail "cannot hash the modulus of $1"
	digest=$(printf '%s' "$modulus" | "$OPENSSL" dgst -sha256 -r) || fail "cannot hash the modulus of $1"
	digest=${digest%% *}
	[ ${#digest} -eq 64 ] || fail "cannot hash the modulus of $1"
	echo "$digest"
}

[ $# -ge 2 ] || usage

case $1 in
fingerprint)
	[ $# -eq 2 ] || usage
	[ -f "$2" ] || fail "$2 is not a file"
	fingerprint "$2"
	exit 0
	;;
new) ;;
*) usage ;;
esac

[ $# -eq 3 ] || [ $# -eq 4 ] || usage
dir=$2
name=$3
temporary=no
if [ $# -eq 4 ]; then
	[ "$4" = --temporary ] || usage
	temporary=yes
fi
case $name in
'' | *[!A-Za-z0-9_-]*) fail "NAME must match [A-Za-z0-9_-]+" ;;
esac

repo=$(cd "$(dirname "$0")/.." && pwd -P)
mkdir -p "$dir"
dir=$(cd "$dir" && pwd -P)
case $dir/ in
"$repo"/*) fail "$dir is inside the repository" ;;
esac
chmod 0700 "$dir"
key=$dir/$name.key
crt=$dir/$name.crt
for f in "$key" "$crt"; do
	[ ! -e "$f" ] && [ ! -L "$f" ] || fail "$f exists, not overwriting"
done

umask 077
tmp=$(mktemp -d "$dir/.fit-key.XXXXXX")
complete=no
inode() {
	ls -di "$1" 2>/dev/null | awk 'NR == 1 { print $1 }'
}
placed() {
	staged=$(inode "$2")
	[ -n "$staged" ] && [ "$(inode "$1")" = "$staged" ]
}
cleanup() {
	if [ "$complete" = no ]; then
		! placed "$key" "$tmp/key" || rm -f "$key"
		! placed "$crt" "$tmp/crt" || rm -f "$crt"
	fi
	rm -rf "$tmp"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
if [ "$temporary" = yes ]; then
	"$OPENSSL" genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:4096 -out "$tmp/key"
	passin=
elif [ -n "${PASS_FILE:-}" ]; then
	"$OPENSSL" genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:4096 -aes-256-cbc -pass "file:$PASS_FILE" -out "$tmp/key"
	passin=file:$PASS_FILE
else
	"$OPENSSL" genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:4096 -aes-256-cbc -out "$tmp/key"
	passin=
fi
chmod 0400 "$tmp/key"
"$OPENSSL" req -batch -new -x509 -key "$tmp/key" ${passin:+-passin "$passin"} -sha256 -days 36500 \
	-subj "/O=OpenDot/CN=$name" -out "$tmp/crt"
chmod 0444 "$tmp/crt"
sha=$(fingerprint "$tmp/crt")
ln "$tmp/key" "$key"
ln "$tmp/crt" "$crt"
complete=yes
echo "$key"
echo "$crt"
echo "modulus SHA-256 $sha"
