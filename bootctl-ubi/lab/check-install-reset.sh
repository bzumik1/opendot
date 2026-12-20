#!/bin/sh
set -eu
log=${1:?pass the installreset serial log}
awk '
function check(ok) {
    if (!ok) {
        print "unexpected install reset result at line " NR ": " $0 > "/dev/stderr"
        bad=1
        exit 1
    }
}
BEGIN {
    split("disable1 disable2 system fit mark1 mark2", stages)
    phase="cut"
}
/LAB FAILED|Kernel panic|panicked|BUG:|WARNING:/ { check(0) }
/^LAB installreset cut=/ {
    check(phase=="cut" && n<12)
    target=n<6 ? "a" : "b"
    stage=stages[n%6+1]
    n++
    check($0=="LAB installreset cut=" n " target=" target " stage=" stage)
    phase="recovered"
    next
}
/^LAB installreset recovered=/ {
    check(phase=="recovered")
    active=target=="a" ? "b" : "a"
    retry=stage=="mark2" ? "no" : "yes"
    check($0=="LAB installreset recovered=" n " target=" target " stage=" stage " active=" active " stale=refused retry=" retry)
    phase="cut"
    next
}
/^LAB installreset/ {
    check(n==12 && phase=="cut" && $0=="LAB installreset ok resets=12 stale=12 retries=10")
    phase="summary"
    next
}
/^LAB physical power cuts/ { check(phase=="summary" && $0=="LAB physical power cuts: 0"); phase="passed" }
/^LAB PASSED/ { check(phase=="passed" && $0=="LAB PASSED"); phase="shutdown" }
/^reboot: Power down/ { check(phase=="shutdown" && $0=="reboot: Power down"); phase="done" }
END { if (bad || phase!="done") exit 1 }
' "$log"
