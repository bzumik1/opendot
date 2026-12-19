#!/bin/sh
set -eu

if [ $# -ne 3 ] || [ ! -d "$1/package" ] || [ ! -d "$1/trust" ] || [ ! -d "$1/refused" ] || [ ! -d "$3" ]; then
	echo "usage: $0 TEST_PACKAGE_DIR HANDOVER_REPO UBOOT_TOOLS_DIR" >&2
	echo "TEST_PACKAGE_DIR is the output of make-ota-test-package.sh." >&2
	exit 2
fi
repo=$(dirname "$(dirname "$(realpath "$0")")")
made=$(realpath "$1")
handover=$(realpath "$2")
uboot=$(realpath "$3")
name=opendot-ota-test
fit=cannoli-612.itb
system="system-cannoli-base"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
trap 'exit 130' INT
trap 'exit 143' HUP TERM
mkdir "$work/out"
count=0

fresh() {
	rm -rf "$work/package"
	cp -R "$made/package" "$work/package"
	crt=$made/trust/$name.crt
	want=$(cat "$made/trust/$name.sha256")
	tools=$uboot
}

sums() {
	(cd "$work/package" && find . -type f ! -name SHA256SUMS | LC_ALL=C sort | xargs sha256sum >"$work/sums" && cp "$work/sums" SHA256SUMS)
}

approve() {
	"$repo/tools/approve-package.sh" "$work/package" "$crt" "$want" "$handover" "$tools" "$work/out/approved" >"$work/log" 2>&1
}

refused() {
	if approve; then
		echo "FAIL: $1: it was approved" >&2
		exit 1
	fi
	grep -qE "$2" "$work/log" || {
		echo "FAIL: $1: refused for another reason:" >&2
		tail -5 "$work/log" >&2
		exit 1
	}
	[ -z "$(ls -A "$work/out")" ] || {
		echo "FAIL: $1: something was left: $(ls -A "$work/out")" >&2
		exit 1
	}
	count=$((count + 1))
	echo "ok: $1: $(grep -oE "$2" "$work/log" | head -1)"
}

edit() {
	python3 -I - "$1" "$2" <<'PATCH'
import re
import sys

path, what = sys.argv[1:]
with open(path, "rb") as file:
    data = bytearray(file.read())
if what == "data":
    data[5000000] ^= 1
elif what == "signature":
    start = data.index(b"configurations\0\0")
    found = list(re.finditer(rb"\0\0\0\x03\0\0\x02\0", data[start:]))
    assert len(found) == 15
    data[start + found[-1].end() + 100] ^= 1
elif what == "default":
    found = list(re.finditer(rb"\0\0\0\x03\0\0\0\x15....(cannoli-pvt-aluminum)\0", data, re.S))
    assert len(found) == 1
    data[found[0].start(1):found[0].end(1)] = b"cannoli-evt-aluminum"
elif what == "short":
    del data[-4096:]
with open(path, "wb") as file:
    file.write(data)
PATCH
}

fresh
approve || { tail -5 "$work/log" >&2; exit 1; }
[ "$(sed -n 's/^build \([^ ]*\) .*/\1/p' "$work/out/approved/approved" | tr '\n' ' ')" = "1.0 1.1 " ]
[ "$(awk '/^build/ { print $6 }' "$work/out/approved/approved" | sort -u | wc -l)" = 2 ]
echo "ok: the package with two different systems is approved"
refused_before=$(sha256sum "$work/out/approved/approved")
if approve; then
	echo "FAIL: an existing output was replaced" >&2
	exit 1
fi
[ "$(sha256sum "$work/out/approved/approved")" = "$refused_before" ]
echo "ok: an existing output is not replaced"
rm -r "$work/out/approved"

cp "$made/refused/foreign.itb" "$work/package/1.1/$fit"
sums
refused "a FIT signed with a foreign key of the same name" "the signature or a hash of .* does not verify"

fresh
cp "$made/refused/unsigned.itb" "$work/package/1.1/$fit"
sums
refused "an unsigned FIT" "No 'signature' subnode found"

fresh
for file in "$system.sqfs" "$system.manifest"; do
	cp "$made/package/1.0/$file" "$work/package/1.1/$file"
done
sums
refused "a signed FIT with the system of the other build" "the kernel is bound to another system"

fresh
cp "$made/refused/mispaired.itb" "$work/package/1.0/$fit"
cp "$made/package/1.1/cannoli-612-Image" "$work/package/1.0/"
sums
refused "another signed FIT next to the older system" "the kernel is bound to another system"

fresh
cp "$made/package/1.1/$fit" "$work/package/1.0/$fit"
sums
refused "a signed FIT that does not hold the kernel beside it" "kernel-1 data is not"

fresh
rm -r "$work/package/1.0"
cp -R "$work/package/1.1" "$work/package/1.2"
sums
refused "one FIT under two versions" "two versions have the same FIT"

fresh
edit "$work/package/1.1/$fit" data
refused "a changed byte" "a file differs from SHA256SUMS"
sums
refused "a changed byte of the kernel with a matching SHA256SUMS" "Bad hash value for|the signature or a hash of .* does not verify"

fresh
edit "$work/package/1.1/$fit" signature
sums
refused "a damaged signature of the last configuration only" "the signature or a hash of cannoli-[a-z-]* does not verify|the signature or a hash of conf-1 does not verify"

fresh
edit "$work/package/1.1/$fit" default
sums
refused "another default configuration, which no signature covers" "configurations default is"

for file in "$fit" "$system.sqfs" "$system.manifest" cannoli-612-Image ORIGIN; do
	fresh
	rm "$work/package/1.1/$file"
	sums
	refused "without $file" "the package is not complete"
done

fresh
edit "$work/package/1.1/$fit" short
sums
refused "a short FIT" "but its header says"

fresh
edit "$work/package/1.1/$system.sqfs" short
sums
refused "a short system" "the system is [0-9]* B, but its superblock says"

fresh
rm "$work/package/SHA256SUMS"
refused "without SHA256SUMS" "the package has no SHA256SUMS"

fresh
sed -i '$d' "$work/package/SHA256SUMS"
refused "a file that SHA256SUMS does not list" "SHA256SUMS does not list exactly"

fresh
ln -sf "$made/package/1.1/$fit" "$work/package/1.1/$fit"
refused "a link in the package" "something else than files and directories"

fresh
rm -r "$work/package"/*
: >"$work/package/SHA256SUMS"
refused "an empty package" "the package holds no version"

fresh
sed -i 's/^commit .*/commit 0000000000000000000000000000000000000000/' "$work/package/1.1/ORIGIN"
sums
refused "a build of another commit" "1.1 is not of commit"

fresh
crt=$made/refused/foreign-key/$name.crt
refused "a foreign certificate" "the certificate has the fingerprint [0-9a-f]*, not the expected"
want=$(docker run --rm --pull=never --network none --mount "type=bind,src=$crt,dst=/crt,readonly" \
	--entrypoint sh \
	"$(sed -n 's/^FIT_IMAGE=//p' "$repo/tools/handover-tools.sh")" -euc \
	"openssl x509 -noout -modulus -in /crt | sed 's/^Modulus=//' | tr 'A-F' 'a-f' | tr -d '\n' | sha256sum | cut -d' ' -f1")
refused "the package checked with a foreign certificate and its fingerprint" "the signature or a hash of .* does not verify"

fresh
cp "$crt" "$work/package/$name.crt"
crt=$work/package/$name.crt
refused "a certificate from the package itself" "the certificate comes from the package"

fresh
mkdir "$work/tools"
cp "$uboot"/* "$work/tools/"
printf '#!/bin/sh\nexit 0\n' >"$work/tools/fit_check_sign"
tools=$work/tools
refused "another fit_check_sign" "the U-Boot tools are not the known ones"

echo "PASS: 2 accepted states and $count refusals"
