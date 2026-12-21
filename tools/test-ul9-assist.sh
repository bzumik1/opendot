#!/bin/sh
set -eu
repo=$(cd "$(dirname "$0")/.." && pwd)
tmp=$(cd "${TMPDIR:?}" && pwd)
dir=$(mktemp -d "$tmp/ul9-assist.XXXXXXXX")
trap 'rm -rf "$dir"' EXIT
cd "$dir"
build() {
	compiler=$1
	shift
	"$compiler" -std=gnu11 -O2 -Wall -Wextra -Werror "$@"
}
build "${CC:-cc}" "$repo/tools/ul9-assist.c" -o supervisor
build "${CC:-cc}" "$repo/tools/ul9-assist-test.c" -o runner
if command -v "${CROSS_CC:-aarch64-linux-gnu-gcc}" >/dev/null; then
	build "${CROSS_CC:-aarch64-linux-gnu-gcc}" -static "$repo/tools/ul9-assist.c" -o supervisor-arm64
	if command -v qemu-aarch64-static >/dev/null; then
		build "${CROSS_CC:-aarch64-linux-gnu-gcc}" -static "$repo/tools/ul9-assist-test.c" -o runner-arm64
		qemu-aarch64-static ./runner-arm64 credentials
		echo "ARM64 credential packets passed"
	fi
fi
./runner credentials
cp runner opendot-agent-ul9
./runner 2>diagnostics
