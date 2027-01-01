#!/bin/sh
set -eu

if [ $# -ne 9 ] || [ ! -d "$1" ] || [ ! -f "$2" ] || [ ! -f "$4" ] || [ ! -d "$8" ]; then
	echo "usage: $0 PACKAGE_DIR KEY_NAME.crt EXPECTED_MODULUS_SHA256 APPROVER_KEY.pem EXPECTED_APPROVER_PUBLIC_KEY SEQUENCE HANDOVER_REPO UBOOT_TOOLS_DIR NEW_OUTPUT_DIR" >&2
	echo "The certificate, the approver's key and what is expected of them are the trusted input and must not come from PACKAGE_DIR." >&2
	exit 2
fi
repo=$(dirname "$(dirname "$(realpath "$0")")")
. "$repo/tools/handover-tools.sh"
package=$(realpath "$1")
crt=$(realpath "$2")
want=$3
approver=$(realpath "$4")
public=$5
sequence=$6
cpu=${OPENDOT_CPU:-0}
[ ! -e "$9" ] && [ ! -L "$9" ] || fail "$9 exists"
parent=$(realpath "$(dirname "$9")")
out=$parent/$(basename "$9")

case $crt in
"$package"/*) fail "the certificate comes from the package it should verify" ;;
esac
name=$(basename "$crt" .crt)
case $name in
'' | *[!A-Za-z0-9_-]*) fail "the certificate is not named KEY_NAME.crt" ;;
esac
case $want in
*[!0-9a-f]*) fail "the expected fingerprint is not lowercase hex" ;;
esac
[ ${#want} -eq 64 ] || fail "the expected fingerprint is not 64 hex digits"
case $approver in
"$package"/*) fail "the approver's key comes from the package it should approve" ;;
esac
case $(stat -c %a "$approver") in
400 | 600) ;;
*) fail "the approver's key is open to others, its mode must be 400 or 600" ;;
esac
case $public in
*[!0-9a-f]*) fail "the expected approver's public key is not lowercase hex" ;;
esac
[ ${#public} -eq 64 ] || fail "the expected approver's public key is not 64 hex digits"
case $sequence in
'' | 0* | *[!0-9]*) fail "the sequence is not a whole number from 1" ;;
esac
[ ${#sequence} -le 19 ] || fail "the sequence is too long"
builds=${OPENDOT_BUILD_COMMITS-$TOOLS_COMMIT}
case $builds in
'' | *[!0-9a-f\ ]*) fail "OPENDOT_BUILD_COMMITS is not a list of commits in lower-case hex" ;;
esac
set -f
listed=
for commit in $builds; do
	hex40 "$commit" || fail "OPENDOT_BUILD_COMMITS holds '$commit', which is not 40 lower-case hex digits"
	listed="$listed $commit"
done
set +f
[ -n "$listed" ] || fail "OPENDOT_BUILD_COMMITS names no commit"
builds=${listed# }

work=$(mktemp -d)
stage=
cleanup() {
	rm -rf "$work" ${stage:+"$stage"}
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' HUP TERM
handover_tools "$7" "$8" "$work"
stage=$(mktemp -d "$parent/.approve.XXXXXX")

docker run --rm -i --init --pull=never --network none --read-only \
	--cap-drop ALL --security-opt no-new-privileges \
	--tmpfs /tmp:size=64m \
	--mount "type=bind,src=$work,dst=/handover,readonly" \
	--mount "type=bind,src=$package,dst=/package,readonly" \
	--mount "type=bind,src=$crt,dst=/trust/$name.crt,readonly" \
	--mount "type=bind,src=$stage,dst=/out" \
	--env "COMMIT=$TOOLS_COMMIT" --env "BUILDS=$builds" --env "NAME=$name" --env "WANT=$want" \
	--env "SEQUENCE=$sequence" --env PYTHONDONTWRITEBYTECODE=1 \
	--entrypoint nice "$FIT_IMAGE" -n 19 taskset -c "$cpu" sh -eu <<'CHECK' || fail "nothing was approved"
refuse() {
	echo "refused: $*" >&2
	exit 1
}

sha() {
	sha256sum <"$1" | cut -d' ' -f1
}

got=$(/handover/tools/fit-key.sh fingerprint "/trust/$NAME.crt")
[ "$got" = "$WANT" ] || refuse "the certificate has the fingerprint $got, not the expected $WANT"
openssl x509 -in "/trust/$NAME.crt" -noout -text >/tmp/crt
grep -q 'Public-Key: (4096 bit)' /tmp/crt && grep -q 'Exponent: 65537 (0x10001)' /tmp/crt ||
	refuse "the certificate is not of an RSA-4096 key with the exponent 65537"
printf '/dts-v1/;\n/ {\n};\n' | dtc -q -I dts -O dtb -p 4096 -o /tmp/key.dtb -
/handover/uboot/fdt_add_pubkey -a sha256,rsa4096 -k /trust -n "$NAME" -r conf /tmp/key.dtb
key=/signature/key-$NAME
[ "$(fdtget -l /tmp/key.dtb /signature)" = "key-$NAME" ] &&
	[ "$(fdtget -t s /tmp/key.dtb "$key" required)" = conf ] &&
	[ "$(fdtget -t s /tmp/key.dtb "$key" algo)" = sha256,rsa4096 ] ||
	refuse "the key is not required for configurations"

snapshot=/out/snapshot
cp -R -P /package "$snapshot"
chmod -R u+rwX "$snapshot"
cd "$snapshot"
[ -z "$(find . ! -type f ! -type d)" ] || refuse "the package holds something else than files and directories"
[ -f SHA256SUMS ] || refuse "the package has no SHA256SUMS"
versions=$(find . -mindepth 1 -maxdepth 1 ! -name SHA256SUMS | sed 's,^\./,,' | LC_ALL=C sort)
[ -n "$versions" ] || refuse "the package holds no version"
for version in $versions; do
	case $version in
	[!A-Za-z0-9]* | *[!A-Za-z0-9._-]*) refuse "bad version name" ;;
	esac
	[ ${#version} -le 64 ] || refuse "bad version name"
	for file in ORIGIN cannoli-612-Image cannoli-612.itb mt8519-amazon-cannoli-ro.dtb \
		system-cannoli-base.manifest system-cannoli-base.sqfs; do
		echo "./$version/$file"
	done
done | LC_ALL=C sort >/tmp/expected
[ -s /tmp/expected ] || refuse "bad version name"
find . -type f ! -path ./SHA256SUMS | LC_ALL=C sort >/tmp/present
cmp -s /tmp/expected /tmp/present || refuse "the package is not complete or holds other files: $(diff /tmp/expected /tmp/present | grep '^[<>]' | tr '\n' ' ')"
sed 's/^[0-9a-f]\{64\}  //' SHA256SUMS | LC_ALL=C sort >/tmp/listed
cmp -s /tmp/expected /tmp/listed || refuse "SHA256SUMS does not list exactly the files of the package"
sha256sum -c --quiet SHA256SUMS >&2 || refuse "a file differs from SHA256SUMS"
for version in $versions; do
	python3 -I /handover/check-system-binding.py "$version/cannoli-612-Image" "$version/system-cannoli-base.sqfs" >/dev/null ||
		refuse "$version does not hold a kernel for a slot with its system"
done

signature() {
	configs=$(fdtget -l "$1" /configurations) || refuse "$1 has no configurations"
	[ -n "$configs" ] || refuse "$1 has no configurations"
	for conf in $configs; do
		/handover/uboot/fit_check_sign -f "$1" -k /tmp/key.dtb -c "$conf" >/tmp/log 2>&1 || {
			grep -E "^Verifying Hash Integrity|^Verification failed|^Failed|^No |^Bad |error" /tmp/log >&2 || true
			refuse "$1: the signature or a hash of $conf does not verify with $NAME"
		}
		grep -q "^Verifying Hash Integrity for node '$conf'\.\.\. sha256,rsa4096:$NAME+" /tmp/log ||
			refuse "$1: fit_check_sign reports no signature check of $conf"
		[ "$(grep -c '^sha256+ *$' /tmp/log)" = 2 ] ||
			refuse "$1: fit_check_sign does not report the hashes of the kernel and the DTB of $conf"
	done
	echo "$1: $(echo "$configs" | wc -l) configurations verify with $NAME"
}

mkdir /out/builds
printf 'opendot-ota-approved 2\nsequence %s\n' "$SEQUENCE" >/tmp/approved
fits=
for version in $versions; do
	fit=$version/cannoli-612.itb
	system=$version/system-cannoli-base.sqfs
	[ "$(grep -c '^commit ' "$version/ORIGIN")" = 1 ] || refuse "$version has not exactly one commit line in ORIGIN"
	built=$(sed -n 's/^commit //p' "$version/ORIGIN")
	case $built in
	*[!0-9a-f]*) refuse "$version has a commit line that is not 40 lower-case hex digits" ;;
	esac
	[ ${#built} -eq 40 ] || refuse "$version has a commit line that is not 40 lower-case hex digits"
	case " $BUILDS " in
	*" $built "*) ;;
	*) refuse "$version is not of commit $BUILDS" ;;
	esac
	echo "commit $version $built"
	fit_bytes=$(stat -c %s "$fit")
	system_bytes=$(stat -c %s "$system")
	[ "$fit_bytes" -le 12697600 ] && [ "$system_bytes" -le 131088384 ] || refuse "$version does not fit the slot"
	fit_sha=$(sha "$fit")
	system_sha=$(sha "$system")
	case " $fits " in
	*" $fit_sha "*) refuse "two versions have the same FIT" ;;
	esac
	fits="$fits $fit_sha"
	signature "$fit"
	/handover/tools/check-cannoli-fit.sh --signed "$NAME" "$fit" "$version/cannoli-612-Image" \
		"$version/mt8519-amazon-cannoli-ro.dtb" "$system" || refuse "$version does not fit the profile or its system"
	printf 'format 1\nslot-policy uboot\nbytes %s\nsha256 %s\n' "$system_bytes" "$system_sha" |
		cmp -s - "$version/system-cannoli-base.manifest" || refuse "$version has another manifest"
	mv "$fit" "/out/builds/$fit_sha.itb"
	[ -e "/out/builds/$system_sha.sqfs" ] || mv "$system" "/out/builds/$system_sha.sqfs"
	echo "build $version $fit_bytes $fit_sha $system_bytes $system_sha" >>/tmp/approved
done >/tmp/report
cd /out/builds
for file in *; do
	[ "$(sha "$file")" = "${file%.*}" ] || refuse "$file changed"
done
rm -r "$snapshot"
[ "$(stat -c %s /tmp/approved)" -le 16000 ] || refuse "the list of builds is too long"
{
	echo "key $NAME $WANT"
	echo "tools $COMMIT"
	cat /tmp/report
} >/out/report
cp /tmp/approved /out/approved
CHECK

signature=$(docker run --rm -i --init --pull=never --network none --read-only \
	--cap-drop ALL --security-opt no-new-privileges \
	--tmpfs /tmp:size=1m \
	--mount "type=bind,src=$approver,dst=/approver.pem,readonly" \
	--mount "type=bind,src=$stage/approved,dst=/approved,readonly" \
	--env "PUBLIC=$public" \
	--entrypoint nice "$FIT_IMAGE" -n 19 taskset -c "$cpu" sh -eu <<'SIGN'
refuse() {
	echo "refused: $*" >&2
	exit 1
}

openssl pkey -in /approver.pem -passin pass: -pubout -outform DER -out /tmp/public.der 2>/dev/null ||
	refuse "the approver's key cannot be read"
[ "$(od -An -v -tx1 /tmp/public.der | tr -d ' \n')" = "302a300506032b6570032100$PUBLIC" ] ||
	refuse "the approver's key is not the expected Ed25519 key"
{
	printf 'opendot approved builds 1\0'
	cat /approved
} >/tmp/message
openssl pkeyutl -sign -rawin -inkey /approver.pem -passin pass: -in /tmp/message -out /tmp/signature ||
	refuse "the list was not signed"
openssl pkeyutl -verify -rawin -pubin -keyform DER -inkey /tmp/public.der \
	-in /tmp/message -sigfile /tmp/signature >/dev/null || refuse "the signature does not verify"
od -An -v -tx1 /tmp/signature | tr -d ' \n'
SIGN
) || fail "nothing was approved"
[ ${#signature} -eq 128 ] || fail "the signature has another length"
echo "signature $signature" >>"$stage/approved"
echo "approver $public" >>"$stage/report"
echo "sequence $sequence" >>"$stage/report"

sync "$stage/approved" "$stage/report" "$stage/builds"/* "$stage/builds" "$stage"
mv -nT "$stage" "$out"
[ ! -d "$stage" ] || fail "$out appeared meanwhile"
stage=
sync "$parent"
cat "$out/report" "$out/approved"
