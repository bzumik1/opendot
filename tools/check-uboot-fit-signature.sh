#!/bin/sh
set -eu

usage() {
	echo "usage: $0 DOT_CONFIG U_BOOT_NODTB_BIN" >&2
	exit 2
}

fail() {
	echo "gate failed: $*" >&2
	exit 1
}

[ $# -eq 2 ] || usage
config=$1
bin=$2
[ -f "$config" ] || fail "no such file: $config"
[ -f "$bin" ] || fail "no such file: $bin"

for s in FIT FIT_SIGNATURE RSA RSA_VERIFY SHA256; do
	grep -qx "CONFIG_$s=y" "$config" || fail "$config: CONFIG_$s is not y, FIT signatures would not be verified"
done
for s in 'Failed to verify required signature' rsa4096; do
	grep -aqF "$s" "$bin" || fail "$bin: '$s' is not linked, FIT signatures would not be verified"
done
echo "FIT, FIT_SIGNATURE, RSA, RSA_VERIFY and SHA256 are y; the required-signature check and rsa4096 are linked"
