#!/bin/sh
set -eu
cases=$(dirname "$0")/cases
[ "$(wc -l <"$cases")" -eq 16 ]
[ "$(sort -u "$cases" | wc -l)" -eq 16 ]
if grep -E 'ALOOP-FAIL|panicked|Kernel panic|BUG:|WARNING:' "$1"; then exit 1; fi
awk '
    NR == FNR { names[NR] = $0; next }
    /^test result:/ {
        if (result || done || !/^test result: ok\. 1 passed; 0 failed; 0 ignored;/) exit 1
        result = 1
    }
    /^ALOOP-CLOSED/ {
        if (!result || $0 != "ALOOP-CLOSED " names[++n]) exit 1
        result = 0
    }
    /^ALOOP-PASS/ {
        if (done || n != 16 || result || $0 != "ALOOP-PASS") exit 1
        done = 1
    }
    /^reboot: Power down$/ { if (!done) exit 1; off++ }
    END { if (!done || off != 1) exit 1 }
' "$cases" "$1"
