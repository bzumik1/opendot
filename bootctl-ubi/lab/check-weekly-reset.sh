#!/bin/sh
set -eu
log=${1:?pass the weeklyreset serial log with kernel log level 7}
if grep -E 'LAB FAILED|Kernel panic|panicked|UBIFS error|UBI error|BUG:|WARNING:' "$log"; then exit 1; fi
grep -E '^LAB (weeklyreset|physical power cuts|PASSED)|^UBIFS .*: recovery |^reboot: Power down' "$log" | diff -u /dev/fd/3 - 3<<'EXPECTED'
LAB weeklyreset reset=1
UBIFS (ubi0:17): recovery needed
UBIFS (ubi0:17): recovery completed
LAB weeklyreset recovered=1 slot=a interval=604800
LAB weeklyreset reset=2
UBIFS (ubi0:17): recovery needed
UBIFS (ubi0:17): recovery completed
LAB weeklyreset recovered=2 slot=a interval=3600
LAB weeklyreset complete=a
LAB weeklyreset reset=3
UBIFS (ubi0:17): recovery needed
UBIFS (ubi0:17): recovery completed
LAB weeklyreset recovered=3 slot=b interval=604800
LAB weeklyreset reset=4
UBIFS (ubi0:17): recovery needed
UBIFS (ubi0:17): recovery completed
LAB weeklyreset recovered=4 slot=b interval=3600
LAB weeklyreset complete=b
LAB weeklyreset ok resets=4 successes=2 attempts=2 retries=2
LAB physical power cuts: 0
LAB PASSED
reboot: Power down
EXPECTED
