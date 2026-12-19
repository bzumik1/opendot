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
	"$OPENSSL" x509 -noout -modulus -in "$1" | sed 's/^Modulus=//' | tr 'A-F' 'a-f' | tr -d '\n' |
		"$OPENSSL" dgst -sha256 -r | cut -d' ' -f1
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

repo=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$dir"
dir=$(cd "$dir" && pwd)
case $dir/ in
"$repo"/*) fail "$dir is inside the repository" ;;
esac
chmod 0700 "$dir"
key=$dir/$name.key
crt=$dir/$name.crt
for f in "$key" "$crt"; do
	[ ! -e "$f" ] || fail "$f exists, not overwriting"
done

umask 077
if [ "$temporary" = yes ]; then
	"$OPENSSL" genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:4096 -out "$key"
	passin=
elif [ -n "${PASS_FILE:-}" ]; then
	"$OPENSSL" genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:4096 -aes-256-cbc -pass "file:$PASS_FILE" -out "$key"
	passin=file:$PASS_FILE
else
	"$OPENSSL" genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:4096 -aes-256-cbc -out "$key"
	passin=
fi
chmod 0400 "$key"
"$OPENSSL" req -batch -new -x509 -key "$key" ${passin:+-passin "$passin"} -sha256 -days 36500 \
	-subj "/O=OpenDot/CN=$name" -out "$crt"
chmod 0444 "$crt"
echo "$key"
echo "$crt"
echo "modulus SHA-256 $(fingerprint "$crt")"
