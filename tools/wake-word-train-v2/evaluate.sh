#!/bin/sh
# SPDX-License-Identifier: MIT OR Apache-2.0
set -eu
T=$(dirname "$(realpath "$0")")
R=/workspace/od-wakeword3/run/round4/astra/${RUN_KIND:-full}
while [ ! -f "$R/sweep-precheck.json" ]; do
    sh "$T/launch.sh" evaluate
done
if [ -f "$R/sweep-selection.json" ] && jq -e '.winner' "$R/sweep-selection.json" >/dev/null; then
    while [ ! -f "$R/paired-selection.json" ]; do
        sh "$T/launch.sh" evaluate paired
    done
fi
