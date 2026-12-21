#!/bin/sh
set -eu

image=ghcr.io/home-assistant/home-assistant@sha256:03c0f60f78b6957be16883a996aca11ba3b8bb9cdde4110e6f926a85cdcb2c6d

if [ "$#" -eq 1 ] && [ "$1" = --print-image ]; then
    echo "$image"
    exit 0
fi
mode=${4:-all}
if [ "$#" -eq 2 ] && { [ "$1" = ubi-ssh ] || [ "$1" = ubi-ssh-rounds ]; } && [ -S "$2/control.sock" ]; then
    mode=$1
elif [ "$mode" = ubi-ssh ] || [ "$mode" = ubi-ssh-rounds ] || [ $# -lt 3 ] || [ $# -gt 6 ] || [ ! -f "$1" ] || [ ! -f "$2" ] || [ ! -f "$3" ]; then
	echo "usage: $0 STATIC_X86_64_CONTROLLER STATIC_X86_64_SIMULATOR STATIC_X86_64_SUPERVISOR [boot|checks|guard|fallback|unclear|outages|rounds|all]" >&2
	echo "       $0 STATIC_X86_64_CONTROLLER STATIC_X86_64_SIMULATOR STATIC_X86_64_SUPERVISOR real|real-rounds APPROVALS_DIR TEST_PACKAGE_DIR" >&2
	echo "       $0 STATIC_X86_64_CONTROLLER STATIC_X86_64_SIMULATOR STATIC_X86_64_SUPERVISOR boot-ssh SOCKET PUBLIC_KEY_HEX" >&2
	echo "       $0 STATIC_X86_64_CONTROLLER STATIC_X86_64_SIMULATOR STATIC_X86_64_SUPERVISOR nand|ubi-update RELAY_VOLUME" >&2
	echo "       $0 ubi-ssh SOCKET_DIR" >&2
	echo "       $0 ubi-ssh-rounds SOCKET_DIR" >&2
	exit 2
fi
if [ "$mode" = ubi-ssh ] || [ "$mode" = ubi-ssh-rounds ]; then
    shared=$(realpath "$2")
    [ ! -L "$shared/control.sock" ] || exit 2
    files=$(find "$shared" -mindepth 1 -maxdepth 1 -print)
    [ "$files" = "$shared/control.sock" ] || exit 2
    uid=$(id -u)
    if docker info --format '{{json .SecurityOptions}}' | grep -q rootless; then uid=0; fi
    set -- --user "$uid" --mount "type=bind,src=$shared,dst=/bench,readonly"
else
	controller=$(realpath "$1")
	simulator=$(realpath "$2")
	supervisor=$(realpath "$3")
	if [ "$mode" = real ] || [ "$mode" = real-rounds ]; then
		approvals=$(realpath "${5:?the directory made by make-ota-test-approvals.sh}")
		refused=$(realpath "${6:?the directory made by make-ota-test-package.sh}")/refused
		set -- --mount "type=bind,src=$approvals,dst=/approvals,readonly" \
			--mount "type=bind,src=$refused,dst=/refused,readonly"
	elif [ "$mode" = boot-ssh ]; then
	    [ "$#" -eq 6 ] && [ -S "$5" ] && [ "${#6}" -eq 64 ] || exit 2
	    case "$6" in *[!0-9a-f]*) exit 2 ;; esac
	    uid=$(id -u)
	    if docker info --format '{{json .SecurityOptions}}' | grep -q rootless; then uid=0; fi
	    set -- --user "$uid" --mount "type=bind,src=$5,dst=/bench.sock,readonly" --env "BOOT_PIN=$6"
	elif [ "$mode" = nand ] || [ "$mode" = ubi-update ]; then
	    [ "$#" -eq 5 ] || exit 2
	    case "$5" in ''|*[!0-9a-f]*) exit 2 ;; esac
	    [ "${#5}" -eq 64 ] || exit 2
	    set -- --mount "type=volume,src=$5,dst=/relay,readonly"
	else
	    set --
	fi
	set -- --mount "type=bind,src=$controller,dst=/controller,readonly" \
		--mount "type=bind,src=$simulator,dst=/simulator,readonly" \
		--mount "type=bind,src=$supervisor,dst=/supervisor,readonly" "$@"
fi
repo=$(dirname "$(dirname "$(realpath "$0")")")

if ! docker image inspect "$image" >/dev/null 2>&1; then
    image=${image#*@}
    [ "$(docker image inspect --format '{{.Id}}' "$image")" = "$image" ] || exit 1
fi

exec nice -n 19 docker run --rm --init --pull=never \
	--network none --read-only --cap-drop ALL --security-opt no-new-privileges \
	--tmpfs /tmp:mode=1777,size=256m \
	--mount "type=bind,src=$repo/tools,dst=/tools,readonly" \
	--mount "type=bind,src=$repo/custom_components,dst=/integration,readonly" \
	"$@" \
	--env PYTHONDONTWRITEBYTECODE=1 --env HOME=/tmp \
	--workdir /tmp --entrypoint nice \
	"$image" -n 19 python3 /tools/ha-ota-check.py "$mode"
