# shellcheck shell=sh

sandbox_rc=
sandbox_log=
sandbox_escape="s/$(printf '\033')\[[0-9;?]*[A-Za-z]//g; s/$(printf '\r')//g"
sandbox_core=1
prlimit --core=1:1 true 2>/dev/null || sandbox_core=0

sandbox_run() {
	sandbox_log=$1
	sandbox_rc=0
	{
		(
			cd "$(dirname "$1")" && exec timeout -k "${SANDBOX_KILL_AFTER:-5}" "$2" prlimit --core="$sandbox_core:$sandbox_core" "$3" -d "$4" -c "$5"
		) >"$1.raw" 2>&1 </dev/null || sandbox_rc=$?
	} 2>/dev/null
	sed "$sandbox_escape" "$1.raw" >"$1"
}

sandbox_values() {
	sed -n "s/^$1=//p" "$sandbox_log" | tr '\n' ' ' | sed 's/ $//'
}

sandbox_unfinished() {
	echo "unfinished(exit $sandbox_rc, result '$(sandbox_values "$1")')"
}

sandbox_value() {
	if [ "$sandbox_rc" = "${2:-0}" ] && [ "$(grep -c "^$1=." "$sandbox_log")" = 1 ] && [ "$(grep -c "^$1=" "$sandbox_log")" = 1 ]; then
		sed -n "s/^$1=//p" "$sandbox_log"
	else
		sandbox_unfinished "$1"
	fi
}

sandbox_errno() {
	case $sandbox_rc:$(sandbox_values "$1") in
	0:0 | 1:-[1-9] | 1:-[1-9][0-9] | 1:-[1-9][0-9][0-9]) sandbox_value "$1" "$sandbox_rc" ;;
	*) sandbox_unfinished "$1" ;;
	esac
}

sandbox_bootm() {
	case $(sandbox_value BOOTM) in
	accept)
		if [ "$(grep -c '^ *Booting using the fdt blob at 0x46000000$' "$sandbox_log")" = 1 ] &&
			[ "$(grep -c '^Working FDT set to ' "$sandbox_log")" = 1 ] && grep -qx 'Working FDT set to 46000000' "$sandbox_log"; then
			echo accept
		else
			echo "accept without the DTB at 0x46000000"
		fi
		;;
	reject) echo reject ;;
	*) sandbox_unfinished BOOTM ;;
	esac
}

sandbox_broken() {
	if [ "$2" = "$3" ] && ! grep -q 'dumped core' "$sandbox_log"; then
		ok "broken run: $1 is no result"
	else
		not_ok "broken run: $1 is no result" "expected: $3
got: $2
$(tail -5 "$sandbox_log")"
	fi
}

sandbox_broken_runs() {
	crash="md.b 70000000 1"
	for r in accept reject; do
		sandbox_run "$1" 120 "$2" "$3" "echo BOOTM=$r; $crash"
		sandbox_broken "a crash after $r" "$(sandbox_bootm)" "unfinished(exit 134, result '$r')"
	done
	sandbox_run "$1" 120 "$2" "$3" "$crash; echo BOOTM=reject"
	sandbox_broken "a crash before the result" "$(sandbox_bootm)" "unfinished(exit 134, result '')"
	sandbox_run "$1" 120 "$2" "$3" "echo SELECT=-1; $crash"
	sandbox_broken "a crash after an errno" "$(sandbox_errno SELECT)" "unfinished(exit 134, result '-1')"
	sandbox_run "$1" 15 "$2" "$3" "echo BOOTM=reject; while true; do true; done"
	sandbox_broken "a timeout after reject" "$(sandbox_bootm)" "unfinished(exit 124, result 'reject')"
	sandbox_run "$1" 120 "$2" "$3" "echo nothing"
	sandbox_broken "a missing result" "$(sandbox_bootm)" "unfinished(exit 0, result '')"
	sandbox_run "$1" 120 "$2" "$3" "echo BOOTM=reject; echo BOOTM=reject"
	sandbox_broken "a result given twice" "$(sandbox_bootm)" "unfinished(exit 0, result 'reject reject')"
	sandbox_run "$1" 120 "$2" "$3" "echo BOOTM=accept"
	sandbox_broken "an accept that loaded no DTB" "$(sandbox_bootm)" "accept without the DTB at 0x46000000"
}
