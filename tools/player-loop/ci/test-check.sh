#!/bin/sh
set -eu
dir=$(dirname "$0")
mode=
if [ "${1-}" = --split ]; then
    mode=--split
    shift
fi
count=$#
for report; do
    case $report in -*) exit 2 ;; esac
done
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
check_set() { sh "$dir/check.sh" ${mode:+"$mode"} "$@" >/dev/null 2>&1; }
accepts() {
    altered=$1
    slot=0
    set --
    while [ "$slot" -lt "$count" ]; do
        slot=$((slot + 1))
        if [ "$slot" -eq "$altered" ]; then
            set -- "$@" "$tmp/work"
        else
            set -- "$@" "$tmp/orig.$slot"
        fi
    done
    check_set "$@"
}
rejects() {
    if check_set "$@"; then
        echo "accepted malformed report set" >&2
        exit 1
    fi
}
sh "$dir/check.sh" ${mode:+"$mode"} "$@"
index=0
for report; do
    index=$((index + 1))
    cp "$report" "$tmp/orig.$index"
done
if ! accepts 0; then
    echo "intact copied reports rejected" >&2
    exit 1
fi
index=0
while [ "$index" -lt "$count" ]; do
    index=$((index + 1))
    cp "$tmp/orig.$index" "$tmp/work"
    if ! accepts "$index"; then
        echo "intact work copy of report $index rejected" >&2
        exit 1
    fi
done
marker=$(grep 'ALOOP-CLOSED' "$dir/init")
index=0
while [ "$index" -lt "$count" ]; do
    index=$((index + 1))
    while IFS= read -r line; do
        case $line in
            "ALOOP-CLOSED "*)
                export test="${line#ALOOP-CLOSED }"
                printf '127.0.0.1:'
                eval "$marker"
                ;;
            *) printf '%s\n' "$line" ;;
        esac
    done <"$tmp/orig.$index" >"$tmp/work"
    if ! accepts "$index"; then
        echo "marker of the guest after an unfinished line rejected in report $index" >&2
        exit 1
    fi
done
rejected=0
for change in \
    '/^ALOOP-CLOSED .*missing_mute_evidence_never_opens_alsa$/d' \
    '/^test result:/d' \
    's/1 passed/0 passed/' \
    '/^ALOOP-CLOSED voice_input::tests::ring_wake::ul9_timed_ring_wake$/d' \
    '/^ALOOP-CLOSED voice_input::tests::ring_interrupt::ul9_timed_ring_mute$/d' \
    '/^ALOOP-CLOSED voice_input::tests::ring_interrupt::ul9_timed_ring_failure$/d' \
    '/^ALOOP-CLOSED voice_input::tests::ring_interrupt::ul9_timed_ring_client$/d' \
    '/^ALOOP-CLOSED .*timed_gate$/d' \
    '/^ALOOP-CLOSED .*agent_cli_voice_handoff$/d' \
    '/^ALOOP-CLOSED .*agent_cli_voice_answer$/d' \
    '/^ALOOP-CLOSED .*agent_cli_voice_reconnect$/d' \
    '/^ALOOP-CLOSED .*timed_mute$/p' \
    's/^ALOOP-CLOSED .*timed_mute$/127.0.0.1:&/' \
    's/six_channel_order/other/' \
    '/^ALOOP-PASS$/d' \
    '/^ALOOP-PASS$/p' \
    '/^reboot: Power down$/d' \
    's/ALOOP-PASS/ALOOP-FAIL/'
do
    effective=0
    index=0
    while [ "$index" -lt "$count" ]; do
        index=$((index + 1))
        sed "$change" "$tmp/orig.$index" >"$tmp/work"
        if cmp -s "$tmp/orig.$index" "$tmp/work"; then
            continue
        fi
        effective=$((effective + 1))
        if accepts "$index"; then
            echo "accepted altered report $index: $change" >&2
            exit 1
        fi
    done
    if [ "$effective" -eq 0 ]; then
        echo "mutation changed no report: $change" >&2
        exit 1
    fi
    rejected=$((rejected + effective))
done
structural=0
for kind in inject drop; do
    index=0
    while [ "$index" -lt "$count" ]; do
        index=$((index + 1))
        report=$tmp/orig.$index
        case $kind in
            inject)
                awk '/^ALOOP-PASS$/ { print "ALOOP-FAIL" } { print }' "$report" >"$tmp/work"
                delta=1
                ;;
            drop)
                awk 'NR == FNR { if (/^test result:/) result = FNR; if (/^ALOOP-CLOSED/) closed = FNR; next } FNR != result && FNR != closed' "$report" "$report" >"$tmp/work"
                delta=-2
                ;;
        esac
        if [ "$(wc -l <"$tmp/work")" -ne "$(($(wc -l <"$report") + delta))" ]; then
            echo "structural mutation $kind changed report $index unexpectedly" >&2
            exit 1
        fi
        if accepts "$index"; then
            echo "accepted $kind-altered report $index" >&2
            exit 1
        fi
        structural=$((structural + 1))
    done
done
if [ -n "$mode" ]; then
    expected=30
    rejects "$tmp/orig.2" "$tmp/orig.1" "$tmp/orig.3"
    rejects "$tmp/orig.1" "$tmp/orig.3" "$tmp/orig.2"
    rejects "$tmp/orig.3" "$tmp/orig.2" "$tmp/orig.1"
    rejects "$tmp/orig.2" "$tmp/orig.3" "$tmp/orig.1"
    rejects "$tmp/orig.3" "$tmp/orig.1" "$tmp/orig.2"
    rejects "$tmp/orig.1" "$tmp/orig.2"
    rejects "$tmp/orig.1" "$tmp/orig.3"
    rejects "$tmp/orig.2" "$tmp/orig.3"
    rejects "$tmp/orig.1" "$tmp/orig.2" "$tmp/orig.3" "$tmp/orig.3"
else
    expected=18
    rejects
    rejects "$tmp/orig.1" "$tmp/orig.1"
fi
if [ "$rejected" -ne "$expected" ]; then
    echo "rejected $rejected altered reports, expected $expected" >&2
    exit 1
fi
if [ -n "$mode" ]; then
    echo "Rejected $rejected altered and $structural structurally altered ALSA split reports"
else
    echo "Rejected eighteen altered ALSA reports"
fi
