#!/bin/sh
set -eu
log=${1:?pass the weeklywrite serial log with kernel log level 7}
awk '
function check(ok) {
    if (!ok) {
        print "unexpected weekly write result at line " NR ": " $0 > "/dev/stderr"
        bad=1
        exit 1
    }
}
BEGIN {
    split("none part parity full", modes)
    phase="cut"
}
/LAB FAILED|Kernel panic|panicked|UBIFS error|UBIFS warning|BUG:|WARNING:/ { check(0) }
/^LAB weeklywrite cut=/ {
    check(phase=="cut" && n<24)
    page=int(n/4)+1
    mode=modes[n%4+1]
    slot=(page-1+n%4)%2 ? "b" : "a"
    n++
    check($0=="LAB weeklywrite cut=" n " slot=" slot " write=" page " mode=" mode)
    phase="needed"
    ecc=0
    next
}
/^UBIFS .*: recovery needed$/ {
    check(phase=="needed" && $0=="UBIFS (ubi0:17): recovery needed")
    phase="replay"
    next
}
/^ubi[0-9]+ (error|warning):/ {
    check(phase=="replay" && (mode=="part" || mode=="parity"))
    check(/^ubi0 (error|warning): ubi_io_read: error -74 \(ECC error\) while reading /)
    if ($2=="error:") ecc++
    next
}
/^UBIFS .*: recovery / {
    check(phase=="replay" && $0=="UBIFS (ubi0:17): recovery completed")
    check(ecc==((mode=="part" || mode=="parity") ? 1 : 0))
    phase="recovered"
    next
}
/^LAB weeklywrite recovered=/ {
    check(phase=="recovered")
    complete=(mode=="parity" || mode=="full")
    state=(page<3 || (page==3 && !complete)) ? "previous delay=0" : (page==6 && complete) ? "success delay=604800" : "attempt delay=3600"
    check($0=="LAB weeklywrite recovered=" n " state=" state)
    phase="cut"
    next
}
/^LAB weeklywrite/ {
    check(n==24 && phase=="cut" && $0=="LAB weeklywrite ok resets=24 writes=6 modes=4")
    phase="summary"
    next
}
/^LAB physical power cuts/ { check(phase=="summary" && $0=="LAB physical power cuts: 0"); phase="passed" }
/^LAB PASSED/ { check(phase=="passed" && $0=="LAB PASSED"); phase="shutdown" }
/^reboot: Power down/ { check(phase=="shutdown" && $0=="reboot: Power down"); phase="done" }
END { if (bad || phase!="done") exit 1 }
' "$log"
