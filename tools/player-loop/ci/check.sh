#!/bin/sh
set -eu
cases=$(dirname "$0")/cases
total=35
groups='1,18 19,21 22,35'
[ "$(wc -l <"$cases")" -eq "$total" ]
[ "$(grep -c '^[^[:space:]][^[:space:]]*$' "$cases")" -eq "$total" ]
[ "$(sort -u "$cases" | wc -l)" -eq "$total" ]
printf '%s\n' "$groups" | awk -v total="$total" '
    NR != 1 || $0 !~ /^[1-9][0-9]*,[1-9][0-9]* [1-9][0-9]*,[1-9][0-9]* [1-9][0-9]*,[1-9][0-9]*$/ { exit 1 }
    {
        expect = 1
        for (i = 1; i <= NF; i++) {
            split($i, bounds, ",")
            if (bounds[1] + 0 != expect || bounds[2] + 0 < bounds[1] + 0) exit 1
            expect = bounds[2] + 1
        }
        if (expect != total + 1) exit 1
    }
'

check_log() {
    case $1 in -*) return 1 ;; esac
    [ -f "$1" ] || return 1
    if grep -E 'ALOOP-FAIL|panicked|Kernel panic|BUG:|WARNING:' "$1"; then return 1; fi
    awk -v first="$2" -v last="$3" '
        NR == FNR { if (FNR >= first && FNR <= last) names[FNR - first + 1] = $0; next }
        /^test result:/ {
            if (result || done || !/^test result: ok\. 1 passed; 0 failed; 0 ignored;/) exit 1
            result = 1
        }
        /^ALOOP-CLOSED/ {
            if (!result || $0 != "ALOOP-CLOSED " names[++n]) exit 1
            result = 0
        }
        /^ALOOP-PASS/ {
            if (done || n != last - first + 1 || result || $0 != "ALOOP-PASS") exit 1
            done = 1
        }
        /^reboot: Power down$/ { if (!done) exit 1; off++ }
        END { if (!done || off != 1) exit 1 }
    ' "$cases" "$1"
}

check_split() {
    for range in $groups; do
        [ $# -gt 0 ] || return 1
        check_log "$1" "${range%,*}" "${range#*,}" || return 1
        shift
    done
    [ $# -eq 0 ]
}

case ${1-} in
    --groups)
        [ $# -eq 1 ]
        printf '%s\n' "$groups"
        ;;
    --split)
        shift
        check_split "$@"
        ;;
    *)
        [ $# -eq 1 ]
        check_log "$1" 1 "$total"
        ;;
esac
