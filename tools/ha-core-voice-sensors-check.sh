#!/bin/sh
set -eu

image=ghcr.io/home-assistant/home-assistant:2026.12.2@sha256:03c0f60f78b6957be16883a996aca11ba3b8bb9cdde4110e6f926a85cdcb2c6d

if [ $# -ne 1 ] || [ ! -f "$1" ]; then
	echo "usage: $0 STATIC_X86_64_AGENT" >&2
	exit 2
fi
agent=$(realpath "$1")
tools=$(dirname "$(realpath "$0")")
docker image inspect "$image" >/dev/null

idle() {
	awk '/^cpu[0-9]/ { print substr($1, 4), $5 }' /proc/stat
}

if [ -z "${CHECK_CPU:-}" ]; then
	before=$(idle)
	sleep 5
	CHECK_CPU=$({ echo "$before"; idle; } | awk '
		$1 in first { if ($2 - first[$1] > most || best == "") { most = $2 - first[$1]; best = $1 } next }
		{ first[$1] = $2 }
		END { print best }')
fi
echo "on CPU $CHECK_CPU"

network=opendot-ha-voice-sensors-$$

docker network create --internal "$network" >/dev/null
trap 'docker network rm "$network" >/dev/null' EXIT
trap 'exit 130' INT TERM

docker run --rm --init --pull never --name "$network" \
	--network "$network" --dns 127.0.0.1 --read-only --cap-drop ALL --security-opt no-new-privileges \
	--tmpfs /tmp:mode=1777,size=256m --tmpfs /sys:ro,size=4k \
	--mount "type=bind,src=$agent,dst=/agent,readonly" \
	--mount "type=bind,src=$tools,dst=/tools,readonly" \
	--env PYTHONDONTWRITEBYTECODE=1 --env HOME=/tmp --env CHECK_CPU="$CHECK_CPU" \
	--workdir /tmp --entrypoint nice \
	"$image" -n 19 python3 /tools/ha-core-voice-sensors-check.py /agent
