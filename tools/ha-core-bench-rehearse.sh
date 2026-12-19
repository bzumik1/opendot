#!/bin/sh
set -eu
[ "$#" = 4 ] || { echo "usage: $0 ARM64_AGENT MODEL CLIPS RECORDINGS" >&2; exit 2; }
image=$(sed -n 's/^image=.*:-\(.*\)}/\1/p' tools/ha-core-sensors-check.sh)
test -n "$image"
runner=$(command -v qemu-aarch64-static)
timeout -k 5 110 docker run --rm --init --pull=never --network=none --dns 127.0.0.1 --read-only --cap-drop ALL --security-opt no-new-privileges \
    --tmpfs /tmp:mode=1777,size=256m --tmpfs /sys:ro,size=4k --tmpfs /relay:mode=700,size=4k \
    --mount "type=bind,src=$PWD/tools,dst=/tools,readonly" \
    --mount "type=bind,src=$(realpath "$runner"),dst=/qemu,readonly" \
    --mount "type=bind,src=$(realpath "$1"),dst=/agent,readonly" \
    --mount "type=bind,src=$(realpath "$2"),dst=/model,readonly" \
    --mount "type=bind,src=$(realpath "$3"),dst=/clips,readonly" \
    --mount "type=bind,src=$(realpath "$4"),dst=/recordings,readonly" \
    --env PYTHONDONTWRITEBYTECODE=1 --env HOME=/tmp --workdir /tmp --entrypoint python3 \
    "$image" /tools/ha-core-bench-rehearse.py
