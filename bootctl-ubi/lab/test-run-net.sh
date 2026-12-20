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
for slot in a b; do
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
done
guard="LAB Cannoli observer refused QEMU before listening\n"
end="LAB health ok trials=10 recoveries=5\n$pass"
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
(
    export LAB_ROOT=root-dropbear
    a='LAB controller dropbear slot=a signed=3 wrong_host=refused recovered=yes slot_checks=2 streamed=2 wrong_pair=refused writes=0\n'
    b='LAB controller dropbear slot=b signed=3 wrong_host=refused recovered=yes slot_checks=2 streamed=2 wrong_pair=refused writes=0\n'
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
