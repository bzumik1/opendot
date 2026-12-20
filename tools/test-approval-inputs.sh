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
echo "Approval input checks passed"
