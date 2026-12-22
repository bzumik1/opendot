#!/bin/sh
set -eu

[ "$#" -eq 0 ] || { echo "usage: $0" >&2; exit 2; }
repo=$(dirname "$(dirname "$(realpath "$0")")")
image=$(sh "$repo/tools/ha-ota-check.sh" --print-image)
if ! docker image inspect "$image" >/dev/null 2>&1; then
    image=${image#*@}
    [ "$(docker image inspect --format '{{.Id}}' "$image")" = "$image" ] || exit 1
fi

exec nice -n 19 docker run --rm --init --pull=never \
	--network none --read-only --cap-drop ALL --security-opt no-new-privileges \
	--tmpfs /tmp:mode=1777,size=256m \
	--mount "type=bind,src=$repo/tools,dst=/tools,readonly" \
	--mount "type=bind,src=$repo/custom_components,dst=/integration,readonly" \
	--env PYTHONDONTWRITEBYTECODE=1 --env HOME=/tmp \
	--workdir /tmp --entrypoint nice \
	"$image" -n 19 python3 /tools/ha-uboot-check.py
