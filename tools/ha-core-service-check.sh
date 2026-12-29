#!/bin/sh
set -eu

image=${HA_IMAGE:-ghcr.io/home-assistant/home-assistant:2026.12.2@sha256:03c0f60f78b6957be16883a996aca11ba3b8bb9cdde4110e6f926a85cdcb2c6d}

if [ $# -ne 1 ] || [ ! -f "$1" ]; then
	echo "usage: $0 STATIC_X86_64_AGENT" >&2
	exit 2
fi
agent=$(realpath "$1")
tools=$(dirname "$(realpath "$0")")
overlay=$(realpath "$tools/../buildroot/board/cannoli/rootfs-overlay")
state=
volume=
foreground=

is_id() {
	case $1 in
	'' | *[!0-9a-f]*) return 1 ;;
	esac
	[ "${#1}" -eq 64 ]
}

read_id() {
	id=$(cat "$1" 2>/dev/null) || return 1
	is_id "$id" || return 1
	echo "$id"
}

bounded() {
	timeout -k 5 20 "$@"
}

cleanup() {
	trap '' HUP INT TERM
	if [ -n "$foreground" ]; then
		kill "$foreground" 2>/dev/null || true
	fi
	if [ -n "$state" ]; then
		for cidfile in "$state/foreground.cid" "$state/detached.cid"; do
			if id=$(read_id "$cidfile"); then
				bounded docker rm -f "$id" >/dev/null 2>&1 || true
			fi
		done
	fi
	if [ -n "$volume" ]; then
		bounded docker volume rm "$volume" >/dev/null 2>&1 || true
	fi
	if [ -n "$state" ]; then
		rm -rf "$state"
	fi
}
trap cleanup EXIT
trap 'exit 130' HUP INT TERM
state=$(mktemp -d)
created=$(docker volume create) || created=
if ! is_id "$created"; then
	echo "docker volume create did not return a volume ID" >&2
	exit 1
fi
volume=$created

set -- --pull "${HA_PULL:-missing}" --cpus 1 --network none --read-only \
	--cap-drop ALL --cap-add NET_ADMIN --security-opt no-new-privileges --tmpfs /tmp:mode=1777,size=256m \
	--mount "type=volume,src=$volume,dst=/shared" --mount "type=bind,src=$tools,dst=/tools,readonly" \
	--env PYTHONDONTWRITEBYTECODE=1 --env HOME=/tmp --workdir /tmp --entrypoint nice

docker run --detach --init --cidfile "$state/detached.cid" --cap-add SYS_PTRACE \
	--tmpfs /run:mode=755,exec --tmpfs /var/log:mode=755 --tmpfs /etc/opendot:mode=700 \
	--mount "type=bind,src=$agent,dst=/usr/bin/opendot-agent,readonly" \
	--mount "type=bind,src=$overlay/usr/sbin/opendot-agent-supervise,dst=/usr/sbin/opendot-agent-supervise,readonly" \
	--mount "type=bind,src=$overlay/etc/init.d/S60opendot-agent,dst=/etc/init.d/S60opendot-agent,readonly" \
	"$@" "$image" -n 19 python3 -I /tools/service-bench.py /shared/control >/dev/null
detached=$(read_id "$state/detached.cid") || {
	echo "docker did not record the detached container ID" >&2
	exit 1
}

docker run --rm --sig-proxy=false --cidfile "$state/foreground.cid" --pid "container:$detached" "$@" "$image" -n 19 python3 /tools/ha-core-service-check.py /shared/control &
foreground=$!
status=0
wait "$foreground" || status=$?
foreground=
if [ "$status" -ne 0 ]; then
	bounded docker logs "$detached" >&2 || true
	exit "$status"
fi
