#!/bin/sh
set -eu

image=${HA_IMAGE:-ghcr.io/home-assistant/home-assistant:2026.12.2@sha256:03c0f60f78b6957be16883a996aca11ba3b8bb9cdde4110e6f926a85cdcb2c6d}

source=${2:-synthetic}
case $source in
synthetic) check=ha-core-check.py ;;
announcements) check=ha-core-announce-check.py ;;
output-failure) check=ha-core-output-failure-check.py ;;
stall) check=ha-core-stall-check.py ;;
loss) check=ha-core-loss-check.py ;;
reconnect) check=ha-core-reconnect-check.py ;;
stop) check=ha-core-stop-check.py ;;
answers | flite) check=ha-core-answer-check.py ;;
early-answers | conversion) check=ha-core-early-answer-check.py ;;
connection-answers) check=ha-core-connection-answer-check.py ;;
follow-up) check=ha-core-follow-up-check.py ;;
wake-light | wake-light:stepped | wake-light:age50 | wake-light:age50:stepped | wake-light-gap | wake-light-gap:stepped | wake-light-answer | wake-light-answer:stepped | wake-light-feedback | wake-light-feedback:stepped | wake-light-reconnect | wake-light-loss) check=ha-core-light-check.py ;;
wake | wake:stepped | wake:age50 | wake:age50:stepped) check=ha-core-wake-check.py ;;
wake-audio | wake-audio:stepped) check=ha-core-wake-audio-check.py ;;
wake-audio-app | wake-audio-app:stepped) check=ha-core-wake-audio-app-check.py ;;
wake-media | wake-media:stepped) check=ha-core-wake-media-check.py ;;
simulated-ul9 | simulated-ul9:stepped | simulated-ul9:age50 | simulated-ul9:age50:stepped) check=ha-core-input-check.py ;;
simulated-lp5036 | simulated-is31fl3246) check=ha-core-output-check.py ;;
simulated-dl2 | simulated-dl2:control) check=ha-core-dl2-check.py ;;
satellite | satellite-soak) check=ha-core-satellite-check.py ;;
media) check=ha-core-media-check.py ;;
player) check=ha-core-player-check.py ;;
timers | timers-unattended) check=ha-core-timers-check.py ;;
https) check=ha-core-https-check.py ;;
https-choice) check=ha-core-https-choice-check.py ;;
*) check= ;;
esac
case $source in
wake-audio-app*) most=5 files=yes ;;
wake* | satellite*) most=4 files=yes ;;
early-answers | conversion | connection-answers | https-choice) most=4 files= ;;
follow-up) most=6 files=yes ;;
*) most=2 files= ;;
esac
if [ $# -lt 1 ] || [ $# -gt $most ] || [ ! -f "$1" ] || [ -z "$check" ] ||
	{ [ -n "$files" ] && { [ ! -f "${3:-}" ] || [ ! -d "${4:-}" ]; }; } ||
	{ [ $most = 5 ] && [ ! -d "${5:-}" ]; }; then
	echo "usage: $0 STATIC_X86_64_AGENT [synthetic|announcements|output-failure|answers|flite|stall|loss|reconnect|stop|simulated-ul9|simulated-ul9:stepped|simulated-ul9:age50|simulated-ul9:age50:stepped|simulated-lp5036|simulated-is31fl3246|simulated-dl2|simulated-dl2:control|media|player|timers|timers-unattended|https|https-choice]" >&2
	echo "       $0 STATIC_X86_64_AGENT wake-light|wake-light:stepped|wake-light:age50|wake-light:age50:stepped|wake-light-gap|wake-light-gap:stepped|wake-light-answer|wake-light-answer:stepped|wake-light-feedback|wake-light-feedback:stepped|wake-light-reconnect|wake-light-loss|wake|wake:stepped|wake:age50|wake:age50:stepped|wake-audio|wake-audio:stepped|wake-media|wake-media:stepped|satellite|satellite-soak MODEL RECORDINGS" >&2
	echo "       $0 STATIC_X86_64_AGENT wake-audio-app|wake-audio-app:stepped MODEL RECORDINGS APP_DATA" >&2
	echo "       $0 STATIC_X86_64_AGENT early-answers [--only CASE,...]" >&2
	echo "       $0 STATIC_X86_64_AGENT conversion [--repeat N]" >&2
	echo "       $0 STATIC_X86_64_AGENT connection-answers [--only CASE,...]" >&2
	echo "       STATIC_X86_64_AGENT for https-choice is a debug build with --cfg opendot_test_authority; [--measure=N]" >&2
	echo "       $0 STATIC_X86_64_AGENT follow-up MODEL RECORDINGS [--only CASE,...]" >&2
	echo "       HA_SOAK_MINUTES=N sets the length of satellite-soak, default 30" >&2
	exit 2
fi
agent=$(realpath "$1")
tools=$(dirname "$(realpath "$0")")
if [ $most = 5 ] && [ -z "${HA_APP:-}" ]; then
	exec sh "$tools/ha-core-wake-audio-app.sh" "$@"
fi
model=/dev/null
recordings=/dev/null
case $source in
flite)
	recordings=$(mktemp -d)
	trap 'rm -rf "$recordings"' EXIT
	python3 -B "$tools/flite_answer.py" "$recordings/reply.wav"
	set -- "$1" --flite /recordings/reply.wav
	;;
simulated-dl2) set -- "$1" ;;
early-answers | conversion | connection-answers | https-choice)
	first=$1
	shift 2
	[ "$source" != conversion ] || set -- --conversion "$@"
	set -- "$first" "$@"
	;;
follow-up)
	first=$1
	model=$(realpath "$3")
	recordings=$(realpath "$4")
	shift 4
	set -- "$first" /model /recordings "$@"
	;;
timers-unattended) set -- "$1" --unattended ;;
simulated-dl2:control) set -- "$1" --output simulated --expect-refusal ;;
simulated-*) set -- "$1" --source "$source" ;;
wake-light*)
	model=$(realpath "$3")
	recordings=$(realpath "$4")
	case $source in
	wake-light-reconnect) set -- "$1" /model /recordings --lost-stop record ;;
	wake-light-loss) set -- "$1" /model /recordings --lost-stop cancel ;;
	wake-light-gap*) set -- "$1" /model /recordings --gap --source "simulated-ul9${source#wake-light-gap}" ;;
	wake-light-feedback*) set -- "$1" /model /recordings --feedback --source "simulated-ul9${source#wake-light-feedback}" ;;
	wake-light-answer*) set -- "$1" /model /recordings --answers --source "simulated-ul9${source#wake-light-answer}" ;;
	*) set -- "$1" /model /recordings --source "simulated-ul9${source#wake-light}" ;;
	esac
	;;
satellite*)
	model=$(realpath "$3")
	recordings=$(realpath "$4")
	case $source in
	satellite-soak) set -- "$1" /model /recordings --minutes "${HA_SOAK_MINUTES:-30}" ;;
	*) set -- "$1" /model /recordings ;;
	esac
	;;
wake-audio-app*)
	model=$(realpath "$3")
	recordings=$(realpath "$4")
	set -- "$1" /model /recordings --source "simulated-ul9${source#wake-audio-app}"
	;;
wake-audio*)
	model=$(realpath "$3")
	recordings=$(realpath "$4")
	set -- "$1" /model /recordings --source "simulated-ul9${source#wake-audio}"
	;;
wake-media*)
	model=$(realpath "$3")
	recordings=$(realpath "$4")
	set -- "$1" /model /recordings --source "simulated-ul9${source#wake-media}"
	;;
wake*)
	model=$(realpath "$3")
	recordings=$(realpath "$4")
	set -- "$1" /model /recordings --source "simulated-ul9${source#wake}"
	;;
*) set -- "$1" ;;
esac
shift

hosts=
[ "$source" != https-choice ] || hosts=yes

overlay=
if [ "$source" = loss ] || [ "$source" = wake-light-loss ]; then
	scratch=$(mktemp -d "$PWD/target/ha-loss.XXXXXXXX")
	trap 'rm -rf "$scratch"' EXIT
	trap 'exit 130' INT TERM
	module=/usr/src/homeassistant/homeassistant/components/esphome/assist_satellite.py
	docker run --rm --pull "${HA_PULL:-missing}" --network none --read-only --cap-drop ALL \
	    --security-opt no-new-privileges --entrypoint cat "$image" "$module" >"$scratch/original.py"
	(
	    cd "$scratch"
	    echo "0901223e5c6eba644ccc56e703c3cbe0aca2f0d6a4d27b9d59e0334653c51ff4  original.py" | sha256sum -c -
	    patch -F0 --batch -o patched.py original.py <"$tools/ha-core-loss.patch"
	    echo "241dc1d4a47cc1c457088dfcaedf39453ed7b61923b0ca8448d6ccc81e209f65  patched.py" | sha256sum -c -
	    chmod 444 patched.py
	)
	overlay="type=bind,src=$scratch/patched.py,dst=$module,readonly"
fi
trap 'exit 130' INT TERM

if [ -z "${HA_APP:-}" ]; then
	network=none dns=--dns=127.0.0.1 cidfile='' control=''
else
	network=container:$(cat "$HA_APP/holder.id") dns='' cidfile=--cidfile=$HA_APP/check.id
	control=--mount=type=bind,src=$HA_APP/control,dst=/control
fi

nice -n 10 docker run --rm --init --pull "${HA_PULL:-missing}" ${HA_CPUS:+--cpus "$HA_CPUS"} \
	${hosts:+--add-host home.test:127.0.0.1 --add-host second.test:127.0.0.1 --add-host other.test:127.0.0.1} \
	${overlay:+--mount "$overlay"} --network "$network" ${dns:+"$dns"} ${cidfile:+"$cidfile"} ${control:+"$control"} \
	--read-only --cap-drop ALL --security-opt no-new-privileges \
	--tmpfs /tmp:mode=1777,size=256m \
	--mount "type=bind,src=$agent,dst=/agent,readonly" \
	--mount "type=bind,src=$tools,dst=/tools,readonly" \
	--mount "type=bind,src=$model,dst=/model,readonly" \
	--mount "type=bind,src=$recordings,dst=/recordings,readonly" \
	--env PYTHONDONTWRITEBYTECODE=1 --env HOME=/tmp \
	--workdir /tmp --entrypoint nice \
	"$image" -n "${HA_NICE:-0}" python3 "/tools/$check" /agent "$@"
