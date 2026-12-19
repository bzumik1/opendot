#!/bin/sh
set -u

ROOT=$(cd "$(dirname "$0")/.." && pwd)
OVERLAY=$ROOT/buildroot/board/cannoli/rootfs-overlay
INIT=$OVERLAY/etc/init.d/S60opendot-agent
SHELL_UNDER_TEST=${1:-sh}
WORK=$(mktemp -d "${TMPDIR:-/tmp}/opendot-init-test.XXXXXX")
failures=0
checks=0

cleanup() {
	rm -rf "$WORK"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

check() {
	checks=$((checks + 1))
	if eval "$1"; then
		echo "ok   $2"
	else
		echo "FAIL $2"
		failures=$((failures + 1))
	fi
}

sed -e 's#^SUPERVISE=.*#SUPERVISE=/bin/false#' -e '/^running()/,/^}/d' "$INIT" > "$WORK/stuck"
sed -i '2a running() { return 0; }' "$WORK/stuck"
for action in stop restart reload; do
	"$SHELL_UNDER_TEST" "$WORK/stuck" "$action" > "$WORK/out" 2>&1
	status=$?
	check '[ "$status" -eq 1 ]' "$action reports a supervisor that does not stop ($status)"
	check '! grep -q -e OK -e already "$WORK/out"' "$action says nothing of success after the failed stop"
done

echo "$checks checks, $failures failed"
[ "$failures" -eq 0 ]
