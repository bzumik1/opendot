#!/bin/sh
set -eu

image=${APP_IMAGE:-ghcr.io/ohf-voice/app-voice-support-standalone@sha256:580767dfa9bcc0c7d39a56f5a31416cf4ca9022362fb88cc2a0f2bb71c930381}
tools=$(dirname "$(realpath "$0")")
data=$(realpath "$5")
scratch=$(mktemp -d)
follower='' check=''

remove() {
	[ ! -s "$scratch/$1" ] || docker rm -f -v "$(cat "$scratch/$1")" >/dev/null 2>&1 || :
}

cleanup() {
	trap '' INT TERM
	waited=0
	while [ -n "$check" ] && kill -0 "$check" 2>/dev/null && [ "$waited" -lt 100 ]; do
		remove check.id
		sleep 0.2
		waited=$((waited + 1))
	done
	[ -z "$follower" ] || kill "$follower" 2>/dev/null || :
	remove app.id
	remove holder.id
	rm -rf "$scratch"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

start_app() {
	if [ -n "${HA_APP_WRITABLE:-}" ]; then
		mkdir "$scratch/data" "$scratch/data/models"
		set -- --mount "type=bind,src=$scratch/data,dst=/data" \
			--mount "type=bind,src=$data/models,dst=/data/models,readonly"
	else
		set -- --mount "type=bind,src=$data,dst=/data,readonly"
	fi
	docker run -d --pull "${HA_PULL:-missing}" --cidfile "$scratch/app.id" --network "container:$holder" \
		--read-only --tmpfs /tmp --cap-drop ALL --security-opt no-new-privileges "$@" "$image" --no-mdns >/dev/null
}

follow() {
	[ -z "$follower" ] || kill "$follower" 2>/dev/null || :
	docker logs -f "$app" >"$scratch/control/app.log" 2>&1 &
	follower=$!
}

running() {
	[ "$(docker inspect -f '{{.State.Running}}' "$app")" = true ]
}

memory() {
	echo "== memory of the app's processes, $1"
	docker exec "$app" sh -c 'for p in /proc/[0-9]*; do
		[ "$p" = "/proc/$$" ] || grep -E "^(Name|VmRSS|VmHWM):" "$p/status" | tr "\n" " "
		echo
	done 2>/dev/null | grep .' || :
}

hang() {
	docker kill --signal STOP "$app" >/dev/null &&
		docker exec "$app" grep -q '^State:[[:space:]]*T' /proc/1/status
}

mkdir "$scratch/control"
docker run -d --pull "${HA_PULL:-missing}" --cidfile "$scratch/holder.id" --init --network none --dns 127.0.0.1 \
	--read-only --cap-drop ALL --security-opt no-new-privileges --no-healthcheck --entrypoint sleep "$image" infinity >/dev/null
holder=$(cat "$scratch/holder.id")
start_app
app=$(cat "$scratch/app.id")
follow
waited=0
until grep -q "Second opinion and placement ready" "$scratch/control/app.log"; do
	if ! running || [ "$waited" -ge 240 ]; then
		cat "$scratch/control/app.log" >&2
		echo "the app did not become ready" >&2
		exit 1
	fi
	sleep 0.5
	waited=$((waited + 1))
done

memory ready
[ -z "${HA_APP_CASES:-}" ] || printf '%s\n' "$HA_APP_CASES" >"$scratch/control/cases"
[ -z "${HA_APP_REFRESH:-}" ] || : >"$scratch/control/refresh"
HA_APP="$scratch" sh "$tools/ha-core-check.sh" "$@" &
check=$!
while kill -0 "$check" 2>/dev/null; do
	if [ -f "$scratch/control/request" ]; then
		read -r number word <"$scratch/control/request"
		rm "$scratch/control/request"
		result=ok
		case $word in
		pause) hang || result=failed ;;
		unpause) docker kill --signal CONT "$app" >/dev/null || result=failed ;;
		kill) docker kill "$app" >/dev/null || result=failed ;;
		start)
			if docker start "$app" >/dev/null; then
				follow
			else
				result=failed
			fi
			;;
		*) result=refused ;;
		esac
		printf '%s %s\n' "$number" "$result" >"$scratch/control/answer.tmp"
		mv "$scratch/control/answer.tmp" "$scratch/control/answer"
	fi
	sleep 0.02
done
status=0
wait "$check" || status=$?

if running; then
	memory "after the check"
	echo "== files under /data and /tmp of the app, models left out"
	docker exec "$app" find /data /tmp -path /data/models -prune -o -print || :
fi
echo "== app log"
cat "$scratch/control/app.log"
exit "$status"
