#!/bin/sh
set -eu

image=${HA_IMAGE:-ghcr.io/home-assistant/home-assistant:2026.12.2@sha256:03c0f60f78b6957be16883a996aca11ba3b8bb9cdde4110e6f926a85cdcb2c6d}
seconds=${HA_TIME_CHECK_SECONDS:-210}
cleanup_seconds=${HA_TIME_CHECK_CLEANUP_SECONDS:-20}

if [ $# -ne 1 ] || [ ! -f "$1" ]; then
	echo "usage: $0 STATIC_X86_64_AGENT_TEST" >&2
	exit 2
fi
agent=$(realpath "$1")
tools=$(dirname "$(realpath "$0")")
scratch=
pid=

remove_container() {
	container=$(cat "$scratch/cid" 2>/dev/null) || return 0
	case $container in
	*[!0-9a-f]*) return 0 ;;
	esac
	if [ "${#container}" -eq 64 ]; then
		timeout -k 5 "$cleanup_seconds" docker rm -f "$container" >/dev/null 2>&1 || true
	fi
}

cleanup() {
	status=$?
	trap '' INT TERM HUP
	if [ -n "$pid" ]; then
		kill "$pid" 2>/dev/null || true
		wait "$pid" 2>/dev/null || true
	fi
	if [ -n "$scratch" ]; then
		remove_container
		rm -rf "$scratch"
	fi
	if [ "$status" -eq 124 ] || [ "$status" -eq 137 ]; then
		echo "FAIL: the container did not finish within $seconds s" >&2
	fi
}

run() {
	nice -n 19 timeout -k 10 "$seconds" docker run --rm --init --cidfile "$scratch/cid" --pull never --network none --read-only --cap-drop ALL \
		--security-opt no-new-privileges \
		--tmpfs /tmp:mode=1777,size=256m \
		--mount "type=bind,src=$agent,dst=/agent,readonly" \
		--mount "type=bind,src=$tools,dst=/tools,readonly" \
		--env PYTHONDONTWRITEBYTECODE=1 --env HOME=/tmp \
		--workdir /tmp --entrypoint nice \
		"$image" -n 19 python3 /tools/ha-core-maintenance-time-check.py /agent &
	pid=$!
	result=0
	wait "$pid" || result=$?
	pid=
	return "$result"
}

trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM HUP

timeout -k 5 "$cleanup_seconds" docker image inspect "$image" >/dev/null || exit 1
scratch=$(mktemp -d)
run
