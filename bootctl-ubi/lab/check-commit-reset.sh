#!/bin/sh
set -eu
log=${1:?pass the commitreset serial log}
awk '
function check(ok) {
    if (!ok) {
        print "unexpected commit reset result at line " NR ": " $0 > "/dev/stderr"
        bad=1
        exit 1
    }
}
BEGIN {
    split("none part parity full", modes)
    phase="cut"
}
/LAB FAILED|Kernel panic|panicked|BUG:|WARNING:/ { check(0) }
/^LAB commitreset cut=/ {
    check(phase=="cut" && n<16)
    target=n<8 ? "a" : "b"
    change=int(n/4)%2+1
    mode=modes[n%4+1]
    n++
    check($0=="LAB commitreset cut=" n " target=" target " change=" change " mode=" mode)
    phase="recovered"
    next
}
/^LAB commitreset recovered=/ {
    check(phase=="recovered")
    committed=change==2 || mode=="full"
    slot=committed ? target : (target=="a" ? "b" : "a")
    verdict=committed ? "Committed" : "Failed"
    check($0=="LAB commitreset recovered=" n " running=" slot " outcome=" verdict)
    phase="cut"
    next
}
/^LAB commitreset/ {
    check(n==16 && phase=="cut" && $0=="LAB commitreset ok resets=16 signed_replies=32")
    phase="summary"
    next
}
/^LAB physical power cuts/ { check(phase=="summary" && $0=="LAB physical power cuts: 0"); phase="passed" }
/^LAB PASSED/ { check(phase=="passed" && $0=="LAB PASSED"); phase="shutdown" }
/^reboot: Power down/ { check(phase=="shutdown" && $0=="reboot: Power down"); phase="done" }
END { if (bad || phase!="done") exit 1 }
' "$log"
