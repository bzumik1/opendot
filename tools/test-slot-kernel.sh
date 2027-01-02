#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
set -eu

if [ $# -ne 0 ] && [ $# -ne 4 ]; then
	echo "usage: $0 [IMAGES HANDOVER_REPO UBOOT_TOOLS_DIR FIT_INPUT_CACHE]" >&2
	echo "Without arguments it checks the rule with synthetic kernels." >&2
	echo "IMAGES is out/build/images of a build with OPENDOT_INSTALLER_KERNEL=1. Its kernels then go through every" >&2
	echo "script that signs, packages, approves or exports a system. No key is made: the key files hold no key." >&2
	exit 2
fi
repo=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
trap 'exit 1' HUP INT TERM
count=0
numbers="the kernel is the installer's: its command line sets the USB numbers of g_serial"
unguarded="the kernel has no slot write guard, it is not one for a slot"
no_slot="does not hold a kernel for a slot with its system"

fail() {
	echo "test-slot-kernel: $*" >&2
	exit 1
}

ends() {
	name=$1
	text=$2
	shift 2
	count=$((count + 1))
	if "$@" >"$work/log" 2>&1; then
		cat "$work/log" >&2
		fail "$name was accepted"
	fi
	grep -qF -e "$text" "$work/log" || {
		cat "$work/log" >&2
		fail "$name: no '$text'"
	}
}

passes() {
	name=$1
	shift
	ends "$name" "$@"
	if grep -qF -e "$numbers" -e "$unguarded" -e "$no_slot" "$work/log"; then
		cat "$work/log" >&2
		fail "$name was refused for its kernel"
	fi
}

binding() {
	python3 -I "$repo/tools/check-system-binding.py" "$@"
}

mkdir "$work/bytes"
python3 -I -c 'import sys; sys.stdout.buffer.write((b"hsqs".ljust(40, b"\0") + (4096).to_bytes(8, "little")).ljust(4096, b"\0"))' >"$work/bytes/system"
printf 'code\0opendot_guard\0more' >"$work/bytes/slot"
printf 'code\0more' >"$work/bytes/plain"
printf 'code\0opendot_guard_x\0more' >"$work/bytes/similar"
passes "a kernel with the guard" "holds 0 built-in zstd initramfs" binding "$work/bytes/slot" "$work/bytes/system"
ends "a kernel without the guard" "$unguarded" binding "$work/bytes/plain" "$work/bytes/system"
ends "a kernel with a similar name" "$unguarded" binding "$work/bytes/similar" "$work/bytes/system"
for entry in idVendor=0x1234 idProduct=2 iSerialNumber=TEXT; do
	printf 'code\0opendot_guard\0quiet g_serial.%s\0more' "$entry" >"$work/bytes/installer"
	ends "a kernel with the guard and $entry" "$numbers" binding "$work/bytes/installer" "$work/bytes/system"
done

if [ $# -eq 0 ]; then
	echo "test-slot-kernel: $count synthetic checks passed"
	exit 0
fi

images=$(realpath "$1")
handover=$(realpath "$2")
uboot=$(realpath "$3")
cache=$(realpath "$4")
image=cannoli-612-Image
dtb=mt8519-amazon-cannoli-ro.dtb
system="system-cannoli-base"
key=opendot-no-key
fit_image=$(sed -n 's/^FIT_IMAGE=//p' "$repo/tools/handover-tools.sh")
commit=$(sed -n 's/^TOOLS_COMMIT=//p' "$repo/tools/handover-tools.sh")

user=$(id -u):$(id -g)
if docker info --format '{{json .SecurityOptions}}' | grep -q rootless; then user=0:0; fi

mkdir "$work/keys" "$work/out"
python3 -I - "$work/keys/$key.crt" <<'INNER'
import hashlib
import sys


def der(tag, *parts):
    body = b"".join(parts)
    size = len(body)
    if size < 128:
        return bytes([tag, size]) + body
    raw = size.to_bytes((size.bit_length() + 7) // 8, "big")
    return bytes([tag, 128 | len(raw)]) + raw + body


def number(value):
    return der(2, value.to_bytes(value.bit_length() // 8 + 1, "big"))


stream = b"".join(hashlib.sha256(b"no key %d" % i).digest() for i in range(16))
modulus = int.from_bytes(stream, "big") | 1 << 4095 | 1
rsa = der(0x30, der(6, bytes.fromhex("2a864886f70d010101")), der(5))
signed = der(0x30, der(6, bytes.fromhex("2a864886f70d01010b")), der(5))
name = der(0x30, der(0x31, der(0x30, der(6, bytes.fromhex("550403")), der(12, b"no key"))))
dates = der(0x30, der(0x17, b"260101000000Z"), der(0x17, b"400101000000Z"))
public = der(0x30, rsa, der(3, b"\0", der(0x30, number(modulus), number(65537))))
body = der(0x30, der(0xA0, number(2)), number(1), signed, name, dates, name, public)
with open(sys.argv[1], "wb") as file:
    file.write(der(0x30, body, signed, der(3, b"\0", bytes(512))))
INNER
openssl x509 -inform DER -in "$work/keys/$key.crt" -out "$work/keys/$key.pem"
mv "$work/keys/$key.pem" "$work/keys/$key.crt"
echo "no key" >"$work/keys/$key.key"
echo "no key" >"$work/keys/approver"
chmod 600 "$work/keys/$key.key" "$work/keys/approver"
fingerprint=$("$repo/tools/fit-key.sh" fingerprint "$work/keys/$key.crt")

in_fit_image() {
	docker run --rm --init --pull=never --network none --read-only --cap-drop ALL \
		--security-opt no-new-privileges --user "$user" --tmpfs /tmp:size=256m,mode=1777 \
		--env PYTHONDONTWRITEBYTECODE=1 --env HOME=/tmp \
		--mount "type=bind,src=$repo,dst=/repo,readonly" \
		--mount "type=bind,src=$uboot,dst=/uboot,readonly" \
		--mount "type=bind,src=$cache/linux/packaging,dst=/packaging,readonly" \
		--mount "type=bind,src=$work,dst=/work" \
		--entrypoint sh "$fit_image" -euc "$1"
}

pair() {
	mkdir "$work/$1"
	cp "$2" "$work/$1/$image"
	cp "$images/$dtb" "$images/$system.sqfs" "$images/$system.manifest" "$work/$1/"
	(cd "$work/$1" && sha256sum "$image" "$dtb" "$system.sqfs" "$system.manifest" >SHA256SUMS)
	echo "commit $commit" >"$work/$1/ORIGIN"
	mkdir -p "$work/package-$1/1.0"
	in_fit_image "mkdir /tmp/fit && cp /work/$1/$image /work/$1/$dtb /tmp/fit/ && PATH=/uboot:\$PATH \
		SOURCE_DATE_EPOCH=1767225600 sh /packaging/tools/build-fit.sh /tmp/fit >/dev/null &&
		cp /tmp/fit/cannoli-612-unsigned.itb /work/$1.itb"
	cp "$work/$1/$image" "$work/$1/$dtb" "$work/$1/$system.sqfs" "$work/$1/$system.manifest" "$work/$1/ORIGIN" "$work/package-$1/1.0/"
	cp "$work/$1.itb" "$work/package-$1/1.0/cannoli-612.itb"
	(cd "$work/package-$1" && find . -type f ! -name SHA256SUMS | LC_ALL=C sort | xargs sha256sum >../sums && mv ../sums SHA256SUMS)
}

check_fit() {
	in_fit_image "/repo/tools/check-cannoli-fit.sh /work/$1.itb /work/$1/$image /work/$1/$dtb /work/$1/$system.sqfs"
}

sign() {
	in_fit_image "/repo/tools/sign-fit.sh --profile cannoli-612 --image /work/$1/$image --dtb /work/$1/$dtb \
		--system /work/$1/$system.sqfs /uboot /work/keys $key /work/$1.itb /work/out/signed.itb"
}

package() {
	"$repo/tools/make-ota-package.sh" "$handover" "$uboot" "$cache" "$work/keys" "$key" "$work/out/package" "1.0=$1"
}

signed_package() {
	rm "$work/package-$1/SHA256SUMS"
	package "$work/package-$1/1.0"
}

approve() {
	"$repo/tools/approve-package.sh" "$work/package-$1" "$work/keys/$key.crt" "$fingerprint" "$work/keys/approver" \
		"$(printf '%064d' 0)" 1 "$handover" "$uboot" "$work/out/approved"
}

export_handover() {
	"$repo/tools/export-handover.sh" "$work/out" "$work/keys" "$key" "$work/$1" "$cache/linux/packaging" "$work/export"
}

cmp -s "$images/$image" "$images/cannoli-612-installer-Image" && fail "the two kernels of the build are the same"
python3 -I - "$images/$image" "$work/bytes/no-guard" <<'INNER'
import sys

data = open(sys.argv[1], "rb").read()
assert data.count(b"\0opendot_guard\0") == 1
open(sys.argv[2], "wb").write(data.replace(b"\0opendot_guard\0", b"\0opendot_other\0"))
INNER
pair slot "$images/$image"
pair installer "$images/cannoli-612-installer-Image"
pair no-guard "$work/bytes/no-guard"

binding "$work/slot/$image" "$work/slot/$system.sqfs"
in_fit_image "/repo/tools/check-cannoli-fit.sh /work/slot.itb /work/slot/$image /work/slot/$dtb /work/slot/$system.sqfs"
count=$((count + 2))
passes "sign-fit.sh with the slot kernel" "$key" sign slot
passes "make-ota-package.sh with the slot kernel" "sign" package "$work/slot"
passes "approve-package.sh with the slot kernel" "does not verify" approve slot
passes "export-handover.sh with the slot kernel" "system binding: slot-policy uboot" export_handover slot
passes "make-ota-package.sh with a signed version and its own kernel" "holds the nodes '', not 'signature-1'" signed_package slot
cp "$work/no-guard.itb" "$work/package-slot/1.0/cannoli-612.itb"
passes "make-ota-package.sh with a signed version and another kernel" "/images/kernel-1 data is not" package "$work/package-slot/1.0"
rm -rf "$work/out" "$work/export"
mkdir "$work/out"

for kernel in installer no-guard; do
	case $kernel in
	installer) reason=$numbers ;;
	*) reason=$unguarded ;;
	esac
	ends "check-system-binding.py, $kernel" "$reason" binding "$work/$kernel/$image" "$work/$kernel/$system.sqfs"
	ends "check-cannoli-fit.sh, $kernel" "$reason" check_fit "$kernel"
	ends "sign-fit.sh, $kernel" "$reason" sign "$kernel"
	ends "make-ota-package.sh, $kernel" "$no_slot" package "$work/$kernel"
	grep -qF "$reason" "$work/log" || fail "make-ota-package.sh gives another reason for $kernel"
	ends "approve-package.sh, $kernel" "$no_slot" approve "$kernel"
	grep -qF "$reason" "$work/log" || fail "approve-package.sh gives another reason for $kernel"
	ends "make-ota-package.sh with a signed version, $kernel" "$no_slot" signed_package "$kernel"
	ends "export-handover.sh, $kernel" "$no_slot" export_handover "$kernel"
	[ -z "$(ls -A "$work/out")" ] || fail "something was written for $kernel"
	[ ! -e "$work/export" ] || fail "an export was begun for $kernel"
done

cp "$images/SHA256SUMS" "$images/cannoli-612-installer-Image" "$images"/*-ram.dtb "$work/slot/"
passes "make-ota-package.sh with a build that has both kernels" "does not list the four files of a build" package "$work/slot"

echo "test-slot-kernel: $count checks passed"
