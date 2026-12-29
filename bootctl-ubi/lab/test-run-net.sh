#!/bin/sh
set -eu
lab=$(cd "$(dirname "$0")" && pwd)
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
mkdir "$dir/root-pair" "$dir/root-dropbear"
printf "init\n" >"$dir/root-dropbear/init"
printf 'init\n' >"$dir/root-pair/init"
printf 'kernel\n' >"$dir/Image"
grep -v '^CONFIG_LOCALVERSION=' "$lab/kernel.config" >"$dir/config"
cat "$lab/kernel-net.config" >>"$dir/config"
export LAB_NET_OUT="$dir" LAB_NET_IMAGE="$dir/Image" LAB_NET_CONFIG="$dir/config"
export PATH="$dir:$PATH"
cat >"$dir/docker" <<'STUB'
#!/bin/sh
[ "$1" != info ] || exit 0
case "$*" in *"--user $(id -u):$(id -g) "*) ;; *) exit 2 ;; esac
case "$LAB_LOG" in
healthdrop*.log) case "$*" in *"GROUPS_ARG=lab.groups=health opendot.health=1 lab.dropbear=1"*) ;; *) exit 2 ;; esac ;;
health*.log) case "$*" in *"GROUPS_ARG=lab.groups=health opendot.health=1"*) ;; *) exit 2 ;; esac ;;
*) case "$*" in *opendot.health*) exit 2 ;; esac ;;
esac
printf '%b' "$TRANSCRIPT"
exit "$RESULT"
STUB
chmod +x "$dir/docker"
run() {
	expected=$1
	export LAB_LOG="$2.log" RESULT="$3" TRANSCRIPT="$4"
	shift 4
	if sh "$lab/run-net.sh" "$@" >"$dir/result" 2>&1; then
		got=pass
	else
		got=fail
	fi
	if [ "$got" != "$expected" ]; then
		cat "$dir/result" >&2
		echo "unexpected $got for $LAB_LOG" >&2
		exit 1
	fi
}
pass='LAB PASSED\r\n'
ok='LAB rounds ok installs=50\r\n'
writers=
observations=
ecc=
recoveries=
reads=
board=
unconfirmed=
stalls=
for slot in a b; do
    board="${board}LAB controller reach slot=$slot transport=pipe stale=refused signed=yes lost=withheld retry=confirmed latched=yes missing=refused precommit_writes=0\n"
    board="${board}LAB controller cannoli slot=$slot writable=refused signed=yes changed=refused writes=0\n"
    board="${board}LAB controller slot-check slot=$slot signed=yes damaged=refused writable=refused writes=0\n"
    board="${board}LAB controller persistent slot=$slot short=tolerated header=tolerated writable=refused restarted=26174 limit=16 writes=0\n"
    board="${board}LAB controller enrollment slot=$slot pin=verified short=refused long=refused mismatch=refused regular=refused writes=0\n"
    board="${board}LAB controller stdio slot=$slot signed=2 invalid=refused writable=refused writes=0\n"
    for copy in 0 1; do
        ecc="${ecc}LAB controller ecc slot=$slot copy=$copy unreadable=refused corrected=relocated records=unchanged\n"
    done
    ecc="${ecc}LAB nand record_changes=0 scrubs=2 other_data_pages=1 detached=yes\n"
    for reason in fallback both-failing no-record; do
        seq=3
        if [ "$reason" = no-record ]; then
            [ "$slot" = a ] || continue
            seq=1
        fi
        recovery="LAB recovery reason=$reason slot=$slot read_errors=4 stalled_writes=0 retry_writes=2 cold=$slot seq=$seq"
        recoveries="$recoveries$recovery\n"
    done
    for scenario in split unsettled; do
        line="LAB trial scenario=$scenario writer=killed copies=2,3 early_settlement=refused watchdog_slot=$slot"
        observations="${observations}LAB controller observation=other-slot current_seq=2 extra_writes=0\nLAB controller observation=undecided current_seq=null extra_writes=0\n"
        if [ "$scenario" = split ]; then
            observations="${observations}LAB controller observation=committed current_seq=3 extra_writes=0\n"
        fi
        writers="$writers$line\n"
        reads="${reads}LAB recovery read_errors=4 extra_writes=0 copies=2,3\n"
    done
    watchdog=b
    [ "$slot" = b ] && watchdog=a
    unconfirmed="${unconfirmed}LAB trial unconfirmed slot=$slot agent=ok signed=yes commit=refused last_feed=295 expired=300 late=refused writes=0 watchdog_slot=$watchdog\n"
    stalls="${stalls}LAB trial stalled_writes=0 last_feed=895 expired=yes watchdog_slot=$watchdog\n"
    for scenario in trial lost; do
        stalls="${stalls}LAB trial stalled_writes=0 retry_writes=2 settled=yes last_feed=930 watchdog_slot=$slot scenario=$scenario\n"
    done
done
guard="LAB Cannoli observer refused QEMU before listening\n"
end="LAB health ok trials=12 recoveries=5\n$pass"
summary="$guard$board$ecc$recoveries$observations$end"
run fail healthnostalls 0 "$writers$reads$unconfirmed$summary" health
wrong=$(printf '%s' "$stalls" | sed 's/stalled_writes=0/stalled_writes=1/g')
run fail healthstalledwrite 0 "$writers$reads$unconfirmed$wrong$summary" health
wrong=$(printf '%s' "$stalls" | sed 's/scenario=lost/scenario=trial/g')
run fail healthlostreceipt 0 "$writers$reads$unconfirmed$wrong$summary" health
wrong=$(printf '%s' "$stalls" | sed 's/last_feed=895/last_feed=900/g')
run fail healthwrongexpiry 0 "$writers$reads$unconfirmed$wrong$summary" health
summary="$stalls$summary"
run fail healthunconfirmedmissing 0 "$writers$reads$summary" health
wrong=$(printf '%s' "$unconfirmed" | sed 's/LAB trial unconfirmed slot=b.*$//')
run fail healthunconfirmedoneslot 0 "$writers$reads$wrong$summary" health
run fail healthunconfirmedduplicate 0 "$writers$reads$unconfirmed$unconfirmed$summary" health
wrong=$(printf '%s' "$unconfirmed" | sed 's/unconfirmed slot=a/unconfirmed slot=b/')
run fail healthunconfirmedwrongslot 0 "$writers$reads$wrong$summary" health
wrong=$(printf '%s' "$unconfirmed" | sed 's/late=refused/late=accepted/g')
run fail healthunconfirmedlate 0 "$writers$reads$wrong$summary" health
wrong=$(printf '%s' "$unconfirmed" | sed 's/watchdog_slot=a/watchdog_slot=b/')
run fail healthunconfirmedwrongwatchdog 0 "$writers$reads$wrong$summary" health
end="$stalls$unconfirmed$end"
run fail healthnoguard 0 "$writers$reads$observations$ecc$recoveries$board$end" health
run fail healthnoboard 0 "$writers$reads$observations$ecc$recoveries$guard$end" health
wrong=$(printf '%s' "$board" | sed 's/slot=b/slot=a/g')
run fail healthduplicateboard 0 "$writers$reads$observations$ecc$recoveries$guard$wrong$end" health
wrong=$(printf '%s' "$board" | sed 's/limit=16/limit=17/g')
run fail healthwronglimit 0 "$writers$reads$observations$ecc$recoveries$guard$wrong$end" health
wrong=$(printf '%s' "$board" | sed 's/pin=verified/pin=missing/g')
run fail healthwrongpin 0 "$writers$reads$observations$ecc$recoveries$guard$wrong$end" health
end="$guard$board$end"
run fail healthnoecc 0 "$writers$reads$observations$recoveries$end" health
wrong=$(printf '%s' "$ecc" | sed 's/copy=1/copy=0/g')
run fail healthduplicateecc 0 "$writers$reads$observations$wrong$recoveries$end" health
wrong=$(printf '%s' "$ecc" | sed 's/scrubs=2/scrubs=1/g')
run fail healthmissingscrub 0 "$writers$reads$observations$wrong$recoveries$end" health
end="$ecc$end"
summary="$recoveries$end"
run fail healthnoobservations 0 "$writers$reads$summary" health
run fail healthduplicateobservations 0 "$observations$observations$writers$reads$summary" health
wrong=$(printf '%s' "$observations" | sed 's/current_seq=null/current_seq=2/g')
run fail healthwrongseq 0 "$wrong$writers$reads$summary" health
end="$observations$end"
summary="$recoveries$end"
run fail healthnorecovery 0 "$writers$reads$end" health
run fail healthduplicaterecovery 0 "$writers$reads$recoveries$summary" health
wrong=$(printf '%s' "$recoveries" | sed 's/cold=b/cold=a/g')
run fail healthwrongslot 0 "$writers$reads$wrong$end" health
wrong=$(printf '%s' "$writers$reads$summary" | sed 's/stdio slot=b/stdio slot=a/g')
run fail healthmissingstdio 0 "$wrong" health
wrong=$(printf '%s' "$writers$reads$summary" | sed 's/slot-check slot=b/slot-check slot=a/g')
run fail healthmissingslot 0 "$wrong" health
run pass health 0 "$writers$reads$summary" health
wrong=$(printf '%s' "$summary" | sed 's/reach slot=a/reach slot=b/')
run fail healthduplicatereach 0 "$writers$reads$wrong" health
wrong=$(printf '%s' "$summary" | sed 's/missing=refused/missing=created/')
run fail healthrecreated 0 "$writers$reads$wrong" health
wrong=$(printf '%s' "$summary" | sed 's/lost=withheld/lost=confirmed/')
run fail healthlostsignature 0 "$writers$reads$wrong" health
wrong=$(printf '%s' "$summary" | sed 's/retry=confirmed/retry=refused/')
run fail healthretryrefused 0 "$writers$reads$wrong" health
wrong=$(printf '%s' "$summary" | sed 's/precommit_writes=0/precommit_writes=1/')
run fail healthprematurewrite 0 "$writers$reads$wrong" health
(
    export LAB_ROOT=root-dropbear
    a='LAB controller dropbear slot=a signed=3 wrong_host=refused recovered=yes slot_checks=2 streamed=2 wrong_pair=refused writes=0\n'
    b='LAB controller dropbear slot=b signed=3 wrong_host=refused recovered=yes slot_checks=2 streamed=2 wrong_pair=refused writes=0\n'
    run fail healthdroppipe 0 "$a$b$writers$reads$summary" health
    summary=$(printf '%s' "$summary" | sed 's/transport=pipe/transport=dropbear/g')
    run pass healthdrop 0 "$a$b$writers$reads$summary" health
    run fail healthdropmissing 0 "$a$writers$reads$summary" health
    run fail healthdroprepeated 0 "$a$a$b$writers$reads$summary" health
)
run fail healthnoreads 0 "$writers$summary" health
run fail healthold 0 "LAB health ok trials=6\n$pass" health
run fail healthmissing 0 "$reads$summary" health
run fail healthduplicate 0 "$writers$writers$reads$summary" health
run fail mixed 0 "LAB health ok trials=10\n$ok$pass" health,rounds
run fail wrongroot 0 "$pass" health
run fail commitmixed 0 "LAB commitreset ok resets=16\n$ok$pass" commitreset,rounds
run fail commitempty 0 "LAB commitreset ok resets=16\n$pass" commitreset
installreset=
n=0
for target in a b; do
    active=a
    [ "$target" = a ] && active=b
    for stage in disable1 disable2 system fit mark1 mark2; do
        installmiss=$installreset
        n=$((n + 1))
        retry=yes
        [ "$stage" = mark2 ] && retry=no
        installreset="${installreset}LAB installreset cut=$n target=$target stage=$stage\n"
        installreset="${installreset}LAB installreset recovered=$n target=$target stage=$stage active=$active stale=refused retry=$retry\n"
    done
done
installok='LAB installreset ok resets=12 stale=12 retries=10\n'
installend="LAB physical power cuts: 0\n${pass}reboot: Power down\n"
run pass installreset 0 "$installreset$installok$installend" installreset
grep -qx 'LAB installreset ok resets=12 stale=12 retries=10' "$dir/installreset.log"
run fail installmixed 0 "$installreset$installok$ok$installend" installreset,rounds
run fail installempty 0 "$installok$installend" installreset
run fail installmissing 0 "$installmiss$installok$installend" installreset
run fail installduplicate 0 "$installreset$installreset$installok$installend" installreset
wrong=$(printf '%s' "$installreset" | sed 's/active=b/active=a/')
run fail installwrongactive 0 "$wrong$installok$installend" installreset
wrong=$(printf '%s' "$installreset" | sed 's/stale=refused/stale=accepted/')
run fail installwrongstale 0 "$wrong$installok$installend" installreset
wrong=$(printf '%s' "$installreset" | sed 's/retry=no/retry=yes/')
run fail installwrongretry 0 "$wrong$installok$installend" installreset
wrong=$(printf '%s' "$installreset" | sed 's/stage=system/stage=fit/')
run fail installwrongstage 0 "$wrong$installok$installend" installreset
run fail installearlypass 0 "$installreset$pass$installok$installend" installreset
run fail installnoend 0 "$installreset$installok$pass" installreset
run fail installnoshutdown 0 "$installreset${installok}LAB physical power cuts: 0\n$pass" installreset
run fail installwrongcuts 0 "$installreset${installok}LAB physical power cuts: 12\n${pass}reboot: Power down\n" installreset
run fail installwarning 0 "$installreset${installok}WARNING: unexpected event\n$installend" installreset
run fail writemixed 0 "LAB weeklywrite ok resets=24\n$ok$pass" weeklywrite,rounds
run fail writeempty 0 "LAB weeklywrite ok resets=24\n$pass" weeklywrite
run fail resetmixed 0 "LAB weeklyreset ok resets=4\n$ok$pass" weeklyreset,rounds
run fail resetempty 0 "LAB weeklyreset ok resets=4\n$pass" weeklyreset
mode_name() {
    case $1 in
    0) echo none ;;
    1) echo part ;;
    2) echo parity ;;
    *) echo full ;;
    esac
}
commitreport=
n=0
while [ "$n" -lt 16 ]; do
    target=a
    [ "$n" -lt 8 ] || target=b
    change=$((n / 4 % 2 + 1))
    mode=$(mode_name $((n % 4)))
    n=$((n + 1))
    running=b
    [ "$target" = a ] || running=a
    outcome=Failed
    if [ "$change" = 2 ] || [ "$mode" = full ]; then
        running=$target
        outcome=Committed
    fi
    commitreport="${commitreport}LAB commitreset cut=$n target=$target change=$change mode=$mode\nLAB commitreset recovered=$n running=$running outcome=$outcome\n"
done
commitreport="${commitreport}LAB commitreset ok resets=16 signed_replies=32\n"
writereport=
n=0
while [ "$n" -lt 24 ]; do
    page=$((n / 4 + 1))
    mode=$(mode_name $((n % 4)))
    slot=a
    [ $(((page - 1 + n % 4) % 2)) -eq 0 ] || slot=b
    n=$((n + 1))
    complete=no
    case $mode in parity | full) complete=yes ;; esac
    state="attempt delay=3600"
    if [ "$page" -lt 3 ] || { [ "$page" -eq 3 ] && [ "$complete" = no ]; }; then
        state="previous delay=0"
    elif [ "$page" -eq 6 ] && [ "$complete" = yes ]; then
        state="success delay=604800"
    fi
    writereport="${writereport}LAB weeklywrite cut=$n slot=$slot write=$page mode=$mode\nUBIFS (ubi0:17): recovery needed\n"
    case $mode in part | parity) writereport="${writereport}ubi0 error: ubi_io_read: error -74 (ECC error) while reading 0\n" ;; esac
    writereport="${writereport}UBIFS (ubi0:17): recovery completed\nLAB weeklywrite recovered=$n state=$state\n"
done
writereport="${writereport}LAB weeklywrite ok resets=24 writes=6 modes=4\n"
for group in commitreset weeklywrite; do
    report=$commitreport
    [ "$group" = commitreset ] || report=$writereport
    finish="LAB physical power cuts: 0\n${pass}"
    run pass "${group}shutdown" 0 "$report${finish}reboot: Power down\n" "$group"
    run fail "${group}shutdownfailed" 0 "$report${finish}reboot: Power down failed\n" "$group"
    run fail "${group}shutdownmissing" 0 "$report$finish" "$group"
    run fail "${group}shutdownduplicate" 0 "$report${finish}reboot: Power down\nreboot: Power down\n" "$group"
    run fail "${group}shutdownmalformedfirst" 0 "$report${finish}reboot: Power down failed\nreboot: Power down\n" "$group"
done
run pass single 0 "$ok$pass" rounds
grep -qx 'LAB rounds ok installs=50' "$dir/single.log"
run pass multi 0 "LAB watch ok installs=4\n$ok$pass" rounds,watch
run fail stale 0 "$pass" rounds
run fail incomplete 0 "$ok$pass" watch,rounds
run fail repeated 0 "$ok$ok$pass" rounds
run fail duplicate 0 "$ok$pass" rounds,rounds
run fail empty 0 "$ok$pass" rounds,
run fail extra 0 "$ok$pass" rounds watch
run fail panic 0 "Kernel panic\n$ok$pass" rounds
run fail missing 0 "$ok" rounds
run fail timeout 124 "$ok$pass" rounds
grep -qx 'LAB PASSED' "$dir/timeout.log"
echo "pair runner checks passed"
