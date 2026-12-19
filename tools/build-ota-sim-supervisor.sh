#!/bin/sh
set -eu

[ $# -ge 1 ] || { echo "usage: build-ota-sim-supervisor.sh OUT [COMPILER_FLAG...]" >&2; exit 2; }
out=$1
shift
root=$(cd "$(dirname "$0")/.." && pwd)
wrap=
for f in open ioctl fstatat clock_gettime fork sleep sync reboot \
	bind dup2 pipe fcntl fdopen read write; do
	wrap="$wrap -Wl,--wrap=$f"
done
exec "${CC:-cc}" -O2 -Wall -Wextra -Werror -U_FORTIFY_SOURCE $wrap "$@" \
	"$root/buildroot/board/cannoli/stage1/opendot-watchdogd.c" \
	"$root/bootctl/tests/supervisor/shim.c" -o "$out"
