#!/bin/sh
set -eu

image=${HA_IMAGE:-ghcr.io/home-assistant/home-assistant:2026.12.2@sha256:03c0f60f78b6957be16883a996aca11ba3b8bb9cdde4110e6f926a85cdcb2c6d}

if [ $# -lt 1 ] || [ $# -gt 2 ] || [ ! -f "$1" ] || { [ $# -eq 2 ] && [ ! -d "$2" ]; }; then
	echo "usage: $0 STATIC_X86_64_AGENT [SNAPSHOT_DIR]" >&2
	exit 2
fi
agent=$(realpath "$1")
tools=$(dirname "$(realpath "$0")")
if [ $# -eq 2 ]; then
	snapshots=$(realpath "$2")
	set -- --mount "type=bind,src=$snapshots,dst=/snapshots,readonly"
else
	set --
fi
docker image inspect "$image" >/dev/null

name=opendot-ha-sensors-$$

trap 'exit 130' INT TERM

docker run --rm --init --pull never --name "$name" \
	--network none --read-only --cap-drop ALL --security-opt no-new-privileges \
	--tmpfs /tmp:mode=1777,size=256m --tmpfs /sys:ro,size=4k \
	--mount "type=bind,src=$agent,dst=/agent,readonly" \
	--mount "type=bind,src=$tools,dst=/tools,readonly" \
	"$@" \
	--env PYTHONDONTWRITEBYTECODE=1 --env HOME=/tmp --env CHECK_CPU="${CHECK_CPU:-}" \
	--workdir /tmp --entrypoint nice \
	"$image" -n 19 python3 /tools/ha-core-sensors-check.py /agent
