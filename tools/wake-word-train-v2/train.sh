#!/bin/sh
# SPDX-License-Identifier: MIT OR Apache-2.0
set -eu
T=$(dirname "$(realpath "$0")")
R=/workspace/od-wakeword3/run/round4/astra/${RUN_KIND:-full}
while [ ! -f "$R/trained.json" ]; do
    NEED_MB=96 sh "$T/launch.sh" schedule
done
