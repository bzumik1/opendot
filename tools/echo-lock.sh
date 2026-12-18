#!/bin/sh
ECHO=$1
ACTION=$2
LOCK=/tmp/opendot-echo.lock
SSH="ssh -o BatchMode=yes -o ConnectTimeout=10 -o ServerAliveInterval=5 -o ServerAliveCountMax=3 -o LogLevel=ERROR"
[ -n "$ECHO" ] && [ -n "$ACTION" ] || { echo "usage: $0 root@ECHO acquire <owner>|release <owner>|status" >&2; exit 2; }
case "$ACTION" in
acquire)
	[ -n "$3" ] || { echo "acquire needs an owner, e.g. \"claude · buildroot boot test\"" >&2; exit 2; }
	OWNER=$(printf '%s' "$3" | tr -d "'")
	$SSH "$ECHO" "if mkdir $LOCK 2>/dev/null; then printf '%s\\n' '$OWNER' > $LOCK/owner; date '+%Y-%m-%dT%H:%M:%S%z' > $LOCK/since; echo 'echo lock acquired'; else echo \"echo lock held by: \$(cat $LOCK/owner 2>/dev/null) since \$(cat $LOCK/since 2>/dev/null)\" >&2; exit 75; fi"
	;;
release)
	[ -n "$3" ] || { echo "release needs the owner given to acquire" >&2; exit 2; }
	OWNER=$(printf '%s' "$3" | tr -d "'")
	$SSH "$ECHO" "if [ \"\$(cat $LOCK/owner 2>/dev/null)\" = '$OWNER' ]; then rm -rf $LOCK && echo 'echo lock released'; else echo \"not released, held by: \$(cat $LOCK/owner 2>/dev/null)\" >&2; exit 75; fi"
	;;
status)
	$SSH "$ECHO" "if [ -d $LOCK ]; then echo \"held by: \$(cat $LOCK/owner 2>/dev/null) since \$(cat $LOCK/since 2>/dev/null)\"; else echo free; fi"
	;;
*)
	echo "unknown action $ACTION" >&2
	exit 2
	;;
esac
