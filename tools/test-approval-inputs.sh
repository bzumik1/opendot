#!/bin/sh
set -eu
umask 077
dir=$(dirname "$(realpath "$0")")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
mkdir package tools out
touch trusted.crt approver.pem package/self.crt package/self.pem
ln -s package/self.crt linked.crt
ln -s package/self.pem linked.pem
pin=$(printf '%064d' 1)

pinned=$(sed -n 's/^TOOLS_COMMIT=//p' "$dir/handover-tools.sh")
if [ "$(git -C "$dir" rev-parse --is-shallow-repository 2> /dev/null)" = false ]; then
	git -C "$dir" merge-base --is-ancestor "$pinned" HEAD ||
		{ echo "the pinned tools commit $pinned is not in this history" >&2; exit 1; }
else
	echo "no full history here: the pinned tools commit was not checked"
fi

refuse() {
	expected=$1
	shift
	status=0
	"$dir/approve-package.sh" package "$@" missing-handover tools out/approved >log 2>&1 || status=$?
	if [ "$status" != 1 ] || ! grep -Fq "approve-package.sh: $expected" log || [ -n "$(ls -A out)" ]; then
		cat log >&2
		echo "expected refusal without output: $expected" >&2
		exit 1
	fi
}

for seq in '' 0 01 +1 -1 '1 ' 1.0 10000000000000000000; do
	refuse "the sequence is" trusted.crt "$pin" approver.pem "$pin" "$seq"
done
for bad in "" abc "${pin}0" "F${pin#?}"; do
	refuse "the expected fingerprint is not" trusted.crt "$bad" approver.pem "$pin" 1
	refuse "the expected approver's public key is not" trusted.crt "$pin" approver.pem "$bad" 1
done
for path in package/self linked; do
	refuse "the certificate comes from the package" "$path.crt" "$pin" approver.pem "$pin" 1
	refuse "the approver's key comes from the package" trusted.crt "$pin" "$path.pem" "$pin" 1
done
for mode in 640 604 700; do
	chmod "$mode" approver.pem
	refuse "the approver's key is open to others" trusted.crt "$pin" approver.pem "$pin" 1
done
for mode in 400 600; do
	chmod "$mode" approver.pem
	refuse "missing-handover does not hold the commit" trusted.crt "$pin" approver.pem "$pin" 1
done
good=$(printf '%040d' 7)
for bad in "" " " "${good%?}" "${good}0" "$(echo "$good" | tr 7 A)" "$good;$good" "$good,$good" "*"; do
	OPENDOT_BUILD_COMMITS=$bad refuse "OPENDOT_BUILD_COMMITS" trusted.crt "$pin" approver.pem "$pin" 1
done
OPENDOT_BUILD_COMMITS="$good $good" refuse "missing-handover does not hold the commit" trusted.crt "$pin" approver.pem "$pin" 1
for bad in "" "${good%?}" "${good}0" "$(echo "$good" | tr 7 A)"; do
	OPENDOT_TOOLS_COMMIT=$bad refuse "OPENDOT_TOOLS_COMMIT is not" trusted.crt "$pin" approver.pem "$pin" 1
done
OPENDOT_TOOLS_COMMIT=$good refuse "missing-handover does not hold the commit $good" trusted.crt "$pin" approver.pem "$pin" 1

mkdir -p cache/linux/packaging keys build gitkeys/.git madeout
touch keys/k.key keys/k.crt gitkeys/k.key gitkeys/k.crt
chmod 400 keys/k.key gitkeys/k.key
for file in cannoli-612-Image mt8519-amazon-cannoli-ro.dtb system-cannoli-base.sqfs system-cannoli-base.manifest SHA256SUMS; do
	touch "build/$file"
done
make() {
	expected=$1
	shift
	status=0
	"$dir/make-ota-package.sh" missing-handover tools cache "$@" >log 2>&1 || status=$?
	if [ "$status" != 1 ] || ! grep -Fq "$expected" log || [ -n "$(ls -A madeout)" ]; then
		cat log >&2
		echo "expected refusal without output: $expected" >&2
		exit 1
	fi
}
make "KEY_NAME must match" keys 'bad name' madeout/p "1.0=build"
make "none.key is not a file" keys none madeout/p "1.0=build"
make "is in a git work tree" gitkeys k madeout/p "1.0=build"
chmod 640 keys/k.key
make "the key is open to others" keys k madeout/p "1.0=build"
chmod 400 keys/k.key
make "exists" keys k package "1.0=build"
make "would be in a git work tree" keys k gitkeys/p "1.0=build"
make "is not VERSION=DIR" keys k madeout/p build
for version in '' .1 -1 ../x 'a b' "$(printf '%065d' 1)"; do
	make "bad version name" keys k madeout/p "$version=build"
done
OPENDOT_BUILD_COMMIT=$good make "is given twice" keys k madeout/p "1.0=build" "1.0=build"
make "is not a directory" keys k madeout/p "1.0=missing"
make "has no ORIGIN and OPENDOT_BUILD_COMMIT is not set" keys k madeout/p "1.0=build"
OPENDOT_BUILD_COMMIT=$good make "missing-handover does not hold the commit" keys k madeout/p "1.0=build"
OPENDOT_BUILD_COMMIT=${good%?} make "OPENDOT_BUILD_COMMIT is not 40" keys k madeout/p "1.0=build"
OPENDOT_TOOLS_COMMIT=${good%?} make "OPENDOT_TOOLS_COMMIT is not" keys k madeout/p "1.0=build"
SOURCE_DATE_EPOCH=1x OPENDOT_BUILD_COMMIT=$good make "SOURCE_DATE_EPOCH is not a whole number" keys k madeout/p "1.0=build"
echo "Approval input checks passed"
