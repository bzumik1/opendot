#!/bin/sh
set -eu

image=${HA_IMAGE:-ghcr.io/home-assistant/home-assistant:2026.12.2@sha256:03c0f60f78b6957be16883a996aca11ba3b8bb9cdde4110e6f926a85cdcb2c6d}

source=${2:-synthetic}
case $source in
synthetic) check=ha-core-check.py ;;
announcements) check=ha-core-announce-check.py ;;
stall) check=ha-core-stall-check.py ;;
stop) check=ha-core-stop-check.py ;;
answers) check=ha-core-answer-check.py ;;
simulated-ul9 | simulated-ul9:stepped) check=ha-core-input-check.py ;;
simulated-lp5036 | simulated-is31fl3246) check=ha-core-output-check.py ;;
*) check= ;;
esac
if [ $# -lt 1 ] || [ $# -gt 2 ] || [ ! -f "$1" ] || [ -z "$check" ]; then
	echo "usage: $0 STATIC_X86_64_AGENT [synthetic|announcements|answers|stall|stop|simulated-ul9|simulated-ul9:stepped|simulated-lp5036|simulated-is31fl3246]" >&2
	exit 2
fi
case $source in
simulated-*) set -- "$1" --source "$source" ;;
*) set -- "$1" ;;
esac
agent=$(realpath "$1")
tools=$(dirname "$(realpath "$0")")
shift

network=opendot-ha-check-$$

docker network create --internal "$network" >/dev/null
trap 'docker network rm "$network" >/dev/null' EXIT
trap 'exit 130' INT TERM

nice -n 10 docker run --rm --init --pull "${HA_PULL:-missing}" ${HA_CPUS:+--cpus "$HA_CPUS"} \
	--network "$network" --dns 127.0.0.1 --read-only --cap-drop ALL --security-opt no-new-privileges \
	--tmpfs /tmp:mode=1777,size=256m \
	--mount "type=bind,src=$agent,dst=/agent,readonly" \
	--mount "type=bind,src=$tools,dst=/tools,readonly" \
	--env PYTHONDONTWRITEBYTECODE=1 --env HOME=/tmp \
	--workdir /tmp --entrypoint nice \
	"$image" -n "${HA_NICE:-0}" python3 "/tools/$check" /agent "$@"
