#!/bin/sh
set -eu

if [ $# -ne 4 ] || [ ! -d "$1/package" ] || [ ! -d "$1/trust" ] || [ ! -d "$3" ]; then
	echo "usage: $0 TEST_PACKAGE_DIR HANDOVER_REPO UBOOT_TOOLS_DIR NEW_OUTPUT_DIR" >&2
	echo "TEST_PACKAGE_DIR is the output of make-ota-test-package.sh. The approver's keys are throwaway ones in tmpfs." >&2
	exit 2
fi
repo=$(dirname "$(dirname "$(realpath "$0")")")
. "$repo/tools/handover-tools.sh"
made=$(realpath "$1")
handover=$(realpath "$2")
uboot=$(realpath "$3")
[ ! -e "$4" ] && [ ! -L "$4" ] || fail "$4 exists"
parent=$(realpath "$(dirname "$4")")
out=$parent/$(basename "$4")
name=opendot-ota-test

keys=$(mktemp -d /dev/shm/ota-approvals.XXXXXX)
work=
cleanup() {
	rm -rf "$keys" ${work:+"$work"}
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' HUP TERM
[ "$(stat -f -c %T "$keys")" = tmpfs ] || fail "/dev/shm is not a tmpfs"
work=$(mktemp -d "$parent/.approvals.XXXXXX")
mkdir "$work/out"

(
	umask 077
	for who in approver foreign; do
		docker run --rm --pull=never --network none --read-only --cap-drop ALL \
			--security-opt no-new-privileges --entrypoint openssl "$FIT_IMAGE" \
			genpkey -algorithm ed25519 >"$keys/$who.pem"
		docker run --rm -i --pull=never --network none --read-only --cap-drop ALL \
			--security-opt no-new-privileges --tmpfs /tmp:size=1m --entrypoint sh "$FIT_IMAGE" -euc \
			'cat >/tmp/k; openssl pkey -in /tmp/k -pubout -outform DER | tail -c 32 | od -An -v -tx1 | tr -d " \n"' \
			<"$keys/$who.pem" >"$keys/$who.pub"
	done
)

approve() {
	list=$1
	who=$2
	sequence=$3
	shift 3
	rm -rf "$work/package"
	mkdir "$work/package"
	for version in "$@"; do
		cp -R "$made/package/$version" "$work/package/$version"
	done
	(cd "$work/package" && find . -type f ! -name SHA256SUMS | LC_ALL=C sort | xargs sha256sum >"$work/sums")
	cp "$work/sums" "$work/package/SHA256SUMS"
	"$repo/tools/approve-package.sh" "$work/package" "$made/trust/$name.crt" "$(cat "$made/trust/$name.sha256")" \
		"$keys/$who.pem" "$(cat "$keys/$who.pub")" "$sequence" "$handover" "$uboot" "$work/out/$list"
}

approve first approver 1 1.0
approve second approver 2 1.0 1.1
approve conflict approver 2 1.1
approve dropped approver 3 1.1
approve foreign foreign 3 1.0 1.1
(umask 022 && cat "$keys/approver.pub" >"$work/out/approver.pub")
if grep -rq "PRIVATE KEY" "$work/out"; then
	fail "a private key is in the output"
fi
mv -nT "$work/out" "$out"
[ ! -d "$work/out" ] || fail "$out appeared meanwhile"
echo "made $out"
