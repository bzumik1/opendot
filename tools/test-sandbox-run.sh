#!/bin/sh
set -eu

repo=$(cd "$(dirname "$0")/.." && pwd)
t=$(mktemp -d "${TMPDIR:-/tmp}/sandbox-run-test.XXXXXX")
trap 'rm -rf "${t:?}"' EXIT INT TERM
. "$repo/tools/sandbox-run.sh"

passed=0
failed=0

is() {
	if [ "$2" = "$3" ]; then
		passed=$((passed + 1))
		echo "ok $passed - $1"
	else
		failed=$((failed + 1))
		echo "not ok - $1"
		echo "#   expected: $2"
		echo "#   got: $3"
	fi
}

cat >"$t/u-boot" <<'FAKE'
#!/bin/sh
eval "$4"
FAKE
chmod +x "$t/u-boot"

run() {
	sandbox_run "$t/log" "${limit:-20}" "$t/u-boot" none "$1"
}
bootm() {
	run "$1"
	sandbox_bootm
}
errno() {
	run "$1"
	sandbox_errno SELECT
}
value() {
	run "$1"
	sandbox_value X
}

fdt="echo '   Booting using the fdt blob at 0x46000000'; echo 'Working FDT set to 46000000'"
is "an accept with its DTB" accept "$(bootm "$fdt; echo BOOTM=accept")"
is "an accept behind carriage returns and escape sequences" accept "$(bootm "$fdt; printf 'BOOTM=accept\033[0m\r\n\033[?25h'")"
is "a reject" reject "$(bootm "echo BOOTM=reject")"
is "an accept without a DTB" "accept without the DTB at 0x46000000" "$(bootm "echo BOOTM=accept")"
is "an accept with the DTB elsewhere" "accept without the DTB at 0x46000000" \
	"$(bootm "echo '   Booting using the fdt blob at 0x47000000'; echo 'Working FDT set to 47000000'; echo BOOTM=accept")"
is "an accept with a second DTB" "accept without the DTB at 0x46000000" "$(bootm "$fdt; echo 'Working FDT set to 47000000'; echo BOOTM=accept")"
for r in accept reject; do
	for signal in ABRT:134 SEGV:139 KILL:137 ALRM:142; do
		is "SIG${signal%:*} after $r" "unfinished(exit ${signal#*:}, result '$r')" "$(bootm "$fdt; echo BOOTM=$r; kill -${signal%:*} \$\$")"
	done
	is "exit 1 after $r" "unfinished(exit 1, result '$r')" "$(bootm "$fdt; echo BOOTM=$r; exit 1")"
	is "$r twice" "unfinished(exit 0, result '$r $r')" "$(bootm "$fdt; echo BOOTM=$r; echo BOOTM=$r")"
done
is "accept and reject" "unfinished(exit 0, result 'accept reject')" "$(bootm "$fdt; echo BOOTM=accept; echo BOOTM=reject")"
is "SIGABRT before a result" "unfinished(exit 134, result '')" "$(bootm "kill -ABRT \$\$")"
is "no result" "unfinished(exit 0, result '')" "$(bootm "echo nothing")"
is "an empty result" "unfinished(exit 0, result '')" "$(bootm "echo BOOTM=")"
is "an unknown result" "unfinished(exit 0, result 'maybe')" "$(bootm "echo BOOTM=maybe")"
is "a result inside a line" "unfinished(exit 0, result '')" "$(bootm "echo 'no BOOTM=reject'")"
limit=1
is "a timeout after a reject" "unfinished(exit 124, result 'reject')" "$(bootm "echo BOOTM=reject; exec sleep 30")"
SANDBOX_KILL_AFTER=1
is "a timeout that ignores SIGTERM" "unfinished(exit 137, result 'reject')" "$(bootm "trap '' TERM; echo BOOTM=reject; while :; do :; done")"
limit=

is "errno 0" 0 "$(errno "echo SELECT=0")"
is "errno -1" -1 "$(errno "echo SELECT=-1; exit 1")"
is "errno -116" -116 "$(errno "echo SELECT=-116; exit 1")"
is "errno 0 with exit 1" "unfinished(exit 1, result '0')" "$(errno "echo SELECT=0; exit 1")"
is "errno -1 with exit 0" "unfinished(exit 0, result '-1')" "$(errno "echo SELECT=-1")"
is "errno -1 and SIGABRT" "unfinished(exit 134, result '-1')" "$(errno "echo SELECT=-1; kill -ABRT \$\$")"
is "errno -1 twice" "unfinished(exit 1, result '-1 -1')" "$(errno "echo SELECT=-1; echo SELECT=-1; exit 1")"
is "no errno" "unfinished(exit 1, result '')" "$(errno "exit 1")"
is "a positive errno" "unfinished(exit 1, result '5')" "$(errno "echo SELECT=5; exit 1")"

is "a value" "a b" "$(value "echo X=a b")"
is "a value with exit 1" "unfinished(exit 1, result 'a')" "$(value "echo X=a; exit 1")"
is "standard input is empty" "" "$(run "cat"; cat "$t/log")"
run "ulimit -c"
is "core dumps are off" 0 "$(cat "$t/log")"

echo "# $passed passed, $failed failed"
[ "$failed" -eq 0 ]
