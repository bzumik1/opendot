#!/bin/sh
set -eu
image=$(sed -n 's/^image=.*:-\(.*\)}/\1/p' tools/ha-core-sensors-check.sh)
test -n "$image"
case $# in
    0) script=ha-core-live-sensors.py ;;
    1)
        script=ha-core-bench-wake.py
        clips=$(realpath "$1")
        for file in word on off; do test -f "$clips/$file.pcm"; done
        set -- --mount "type=bind,src=$clips,dst=/recordings,readonly"
        ;;
    *) exit 2 ;;
esac
dir=$(mktemp -d)
trap 'rm -f "$dir/agent.sock"; rmdir "$dir" 2>/dev/null || true' EXIT
echo "forward the agent to this socket on this machine: $dir/agent.sock"
timeout -k 5 100 docker run --rm -i --init --pull=never --network=none --dns 127.0.0.1 --read-only --cap-drop ALL --security-opt no-new-privileges \
    --tmpfs /tmp:mode=1777,size=256m --tmpfs /sys:ro,size=4k \
    --mount "type=bind,src=$dir,dst=/relay,readonly" \
    --mount "type=bind,src=$PWD/tools,dst=/tools,readonly" \
    --env PYTHONDONTWRITEBYTECODE=1 --env HOME=/tmp --workdir /tmp --entrypoint python3 \
    "$@" "$image" "/tools/$script"
