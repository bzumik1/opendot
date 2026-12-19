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
name=opendot-service-check-$$

cleanup() {
	docker rm -f "$name" >/dev/null 2>&1 || true
	docker volume rm "$name" >/dev/null 2>&1 || true
}
trap cleanup EXIT
trap 'exit 130' INT TERM
docker volume create "$name" >/dev/null

set -- --pull "${HA_PULL:-missing}" --cpus 1 --network none --read-only \
	--cap-drop ALL --cap-add NET_ADMIN --security-opt no-new-privileges --tmpfs /tmp:mode=1777,size=256m \
	--mount "type=volume,src=$name,dst=/shared" --mount "type=bind,src=$tools,dst=/tools,readonly" \
	--env PYTHONDONTWRITEBYTECODE=1 --env HOME=/tmp --workdir /tmp --entrypoint nice

docker run --detach --init --name "$name" \
	--tmpfs /run:mode=755,exec --tmpfs /var/log:mode=755 --tmpfs /etc/opendot:mode=700 \
	--mount "type=bind,src=$agent,dst=/usr/bin/opendot-agent,readonly" \
	--mount "type=bind,src=$overlay/usr/sbin/opendot-agent-supervise,dst=/usr/sbin/opendot-agent-supervise,readonly" \
	--mount "type=bind,src=$overlay/etc/init.d/S60opendot-agent,dst=/etc/init.d/S60opendot-agent,readonly" \
	"$@" "$image" -n 19 python3 -I /tools/service-bench.py /shared/control >/dev/null

docker run --rm --pid "container:$name" "$@" "$image" -n 19 python3 /tools/ha-core-service-check.py /shared/control || {
	status=$?
	docker logs "$name" >&2
	exit "$status"
}
