#!/bin/sh
set -eu

image=${HA_IMAGE:-ghcr.io/home-assistant/home-assistant:2026.12.2@sha256:03c0f60f78b6957be16883a996aca11ba3b8bb9cdde4110e6f926a85cdcb2c6d}

if [ $# -ne 1 ] || [ ! -f "$1" ]; then
	echo "usage: $0 STATIC_X86_64_AGENT_WITH_SIMULATED_ULTRASOUND" >&2
	exit 2
fi
agent=$(realpath "$1")
tools=$(dirname "$(realpath "$0")")
docker image inspect "$image" >/dev/null

name=opendot-ha-ultrasound-$$

trap 'exit 130' INT TERM

docker run --rm --init --pull never --name "$name" \
	--network none --read-only --cap-drop ALL --security-opt no-new-privileges \
	--tmpfs /tmp:mode=1777,size=256m --tmpfs /sys:ro,size=4k \
	--mount "type=bind,src=$agent,dst=/agent,readonly" \
	--mount "type=bind,src=$tools,dst=/tools,readonly" \
	--env PYTHONDONTWRITEBYTECODE=1 --env HOME=/tmp --env CHECK_CPU="${CHECK_CPU:-}" \
	--workdir /tmp --entrypoint nice \
	"$image" -n 19 python3 /tools/ha-core-ultrasound-check.py /agent
