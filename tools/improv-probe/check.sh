#!/bin/sh
set -eu
log=${1:?}
mode=${2:?}
case $mode in
plain | btvirt) ;;
*) exit 1 ;;
esac
[ -f "$log" ] || exit 1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
status=0
grep -E 'IMPROV-FAIL|Kernel panic|BUG:|WARNING:|panicked at' "$log" || status=$?
[ "$status" = 1 ]
grep -E 'IMPROV|^reboot:' "$log" >"$work/actual" || [ $? = 1 ]
cat >"$work/expected" <<'REPORT'
IMPROV-MANAGED slots=2 skipped=7 duplicate=1 restart=1 stop=1
IMPROV-SERVICE exclusive=1 long=1 stop=1 removed=1
IMPROV-EMPTY prepared=1 duplicate=refused saved=refused readonly=refused
IMPROV-UBIFS saves=2 readonly=1 write_refused=1
IMPROV-BOOT saved=1 country=1 matched=1 changed=refused
IMPROV-PASS dhcp=renew,deconfig controllers=0 absent=refused listeners=3 expired=1 lost=1 closed=1 leaked=0
REPORT
if [ "$mode" = btvirt ]; then
    cat >>"$work/expected" <<'REPORT'
IMPROV-BTVIRT controllers=1 instance=1 expired=1 lost=1 closed=1 restored=1 leaked=0
IMPROV-INTEROP controllers=2 uuid=1 name=1 states=1,2,1 gone=1 restored=1 leaked=0
IMPROV-GATT services=3 characteristics=5 read=1 subscribed=3 refused=1 authorized=1 provisioning=1 persisted=1 result=1 closed=1 restored=1 leaked=0
IMPROV-WIFI trial=1 lease=1 withheld=1 published=2 previous=1 markers=0 deconfig=1 iface=0 readonly=1
IMPROV-PERSIST once=1 early=0 previous=1 readonly=1 write_refused=1 ssid=1 mode=1 matched=1 changed=refused
REPORT
fi
echo 'reboot: Power down' >>"$work/expected"
cmp -s "$work/actual" "$work/expected"
