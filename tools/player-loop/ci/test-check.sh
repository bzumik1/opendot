#!/bin/sh
set -eu
dir=$(dirname "$0")
file=$(mktemp)
trap 'rm -f "$file"' EXIT
sh "$dir/check.sh" "$1"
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
    's/six_channel_order/other/' \
    '/^ALOOP-PASS$/d' \
    '/^ALOOP-PASS$/p' \
    '/^reboot: Power down$/d' \
    's/ALOOP-PASS/ALOOP-FAIL/'
do
    sed "$change" "$1" >"$file"
    if sh "$dir/check.sh" "$file" >/dev/null; then
        echo "accepted altered report: $change" >&2
        exit 1
    fi
done
echo "Rejected seventeen altered ALSA reports"
