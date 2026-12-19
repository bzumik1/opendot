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
image=$(sed -n 's/^FIT_IMAGE=//p' "$repo/tools/handover-tools.sh")
work=$(mktemp -d)
keys=$(mktemp -d /dev/shm/ota-approve.XXXXXX)
trap 'rm -rf "$work" "$keys"' EXIT
trap 'exit 130' INT
trap 'exit 143' HUP TERM
mkdir "$work/out"
count=0

[ "$(stat -f -c %T "$keys")" = tmpfs ] || { echo "/dev/shm is not a tmpfs" >&2; exit 1; }

openssl_here() {
	docker run --rm -i --pull=never --network none --read-only --cap-drop ALL \
		--security-opt no-new-privileges --tmpfs /tmp:size=1m "$@"
}

raw_public() {
	openssl_here --entrypoint sh "$image" -euc \
		'cat >/tmp/k; openssl pkey -in /tmp/k -pubout -outform DER | tail -c 32 | od -An -v -tx1 | tr -d " \n"' <"$1"
}

umask 077
for key in approver other; do
	openssl_here --entrypoint openssl "$image" genpkey -algorithm ed25519 >"$keys/$key.pem"
done
openssl_here --entrypoint openssl "$image" genpkey -algorithm x25519 >"$keys/x25519.pem"
openssl_here --entrypoint openssl "$image" genpkey -algorithm ed25519 -aes256 -pass pass:test >"$keys/locked.pem"
umask 022
approver_public=$(raw_public "$keys/approver.pem")
other_public=$(raw_public "$keys/other.pem")

fresh() {
	rm -rf "$work/package"
	cp -R "$made/package" "$work/package"
	crt=$made/trust/$name.crt
	want=$(cat "$made/trust/$name.sha256")
	tools=$uboot
	approver=$keys/approver.pem
	public=$approver_public
	sequence=7
}

sums() {
	(cd "$work/package" && find . -type f ! -name SHA256SUMS | LC_ALL=C sort | xargs sha256sum >"$work/sums" && cp "$work/sums" SHA256SUMS)
}

approve() {
	"$repo/tools/approve-package.sh" "$work/package" "$crt" "$want" "$approver" "$public" "$sequence" \
		"$handover" "$tools" "$work/out/approved" >"$work/log" 2>&1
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
list=$work/out/approved/approved
[ "$(sed -n 1,2p "$list")" = "opendot-ota-approved 2
sequence 7" ]
[ "$(tail -n 1 "$list" | grep -cE '^signature [0-9a-f]{128}$')" = 1 ]
[ "$(grep -c '^signature' "$list")" = 1 ]
verify() {
	openssl_here --env "PUBLIC=$1" --entrypoint python3 "$image" -I -c '
import os, subprocess, sys
body, _, signature = sys.stdin.buffer.read().rpartition(b"signature ")
for name, data in (("m", b"opendot approved builds 1\0" + body), ("s", bytes.fromhex(signature.decode())),
                   ("k", bytes.fromhex("302a300506032b6570032100" + os.environ["PUBLIC"]))):
    with open("/tmp/" + name, "wb") as file:
        file.write(data)
sys.exit(subprocess.run(["openssl", "pkeyutl", "-verify", "-rawin", "-pubin", "-keyform", "DER", "-inkey", "/tmp/k",
                         "-in", "/tmp/m", "-sigfile", "/tmp/s"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode)'
}
verify "$approver_public" <"$list"
if verify "$other_public" <"$list"; then
	echo "FAIL: the signature verifies with another key" >&2
	exit 1
fi
if sed 's/^sequence 7$/sequence 8/' "$list" | verify "$approver_public"; then
	echo "FAIL: the signature does not cover the sequence" >&2
	exit 1
fi
grep -qx "approver $approver_public" "$work/out/approved/report"
if grep -rq "PRIVATE KEY" "$work/out" "$work/log"; then
	echo "FAIL: the private key was written out" >&2
	exit 1
fi
echo "ok: the list is signed by the approver, with its sequence"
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
mv "$work/package/1.1" "$work/package/$(printf '%065d' 1)"
sums
refused "a version name that no device accepts" "bad version name"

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
	"$image" -euc \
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

fresh
public=$other_public
refused "a key other than the expected approver's" "the approver's key is not the expected Ed25519 key"

fresh
approver=$keys/x25519.pem
public=$(raw_public "$approver")
refused "a key of another kind" "the approver's key is not the expected Ed25519 key"

fresh
approver=$keys/locked.pem
refused "a key behind a passphrase" "the approver's key cannot be read"

fresh
cp "$keys/approver.pem" "$keys/open.pem"
chmod 640 "$keys/open.pem"
approver=$keys/open.pem
refused "an approver's key that others can read" "the approver's key is open to others"

fresh
cp "$made/trust/$name.crt" "$work/package/approver.pem"
chmod 600 "$work/package/approver.pem"
approver=$work/package/approver.pem
refused "an approver's key from the package itself" "the approver's key comes from the package"

for sequence in 0 01 -1 1x 10000000000000000000; do
	fresh_sequence=$sequence
	fresh
	sequence=$fresh_sequence
	refused "the sequence $sequence" "the sequence is (not a whole number from 1|too long)"
done

echo "PASS: 3 accepted states and $count refusals"
