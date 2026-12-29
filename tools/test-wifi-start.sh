#!/bin/sh
set -eu

IMAGE=${IMAGE:-docker.io/library/alpine:3.21@sha256:bc21487101ae47172509130ee1092cc273a831968d64b617776d1f69c81e42ab}
PREFIX=${PREFIX:-opendot-wifi-test}

uptime_cs() {
	read -r now _ < /proc/uptime
	now=${now%.*}${now#*.}
}

last_pid() {
	read -r _ _ _ _ pid < /proc/loadavg
}

write_stubs() {
	mkdir -p /stub /t
	cat > /stub/wpa_supplicant <<-'EOF'
		#!/bin/sh
		read -r now _ < /proc/uptime
		echo "${now%.*}${now#*.}" > /t/wpa
	EOF
	cat > /stub/wpa_cli <<-'EOF'
		#!/bin/sh
		echo >> /t/calls
		[ "$MODE" != hang ] || sleep 2
		read -r start < /t/wpa
		read -r now _ < /proc/uptime
		if [ "$ASSOC" != never ] && [ $((${now%.*}${now#*.} - start)) -ge "$ASSOC" ]; then
			if [ "$MODE" = lost ] && [ -f /t/seen ]; then
				echo wpa_state=SCANNING
			else
				: > /t/seen
				echo wpa_state=COMPLETED
			fi
		else
			[ "$MODE" != fail ] || exit 255
			echo wpa_state=SCANNING
		fi
	EOF
	cat > /stub/udhcpc <<-'EOF'
		#!/bin/sh
		read -r now _ < /proc/uptime
		echo "${now%.*}${now#*.}" > /t/dhcp
	EOF
	printf '#!/bin/sh\n' > /stub/start-stop-daemon
	chmod +x /stub/*
}

wait_for_connect() {
	read -r connect < /run/wifi/connect.pid
	mkfifo /t/tick
	exec 8<> /t/tick
	while [ ! -e /run/wifi/names.pid ]; do
		state=Z
		read -r _ _ state _ < "/proc/$connect/stat" 2> /dev/null || :
		[ "$state" != Z ] || break
		# shellcheck disable=SC3045
		read -r -t 0.1 _ <&8 || :
	done
}

inside() {
	write_stubs
	export PATH="/stub:$PATH"
	mkdir -p /etc/init.d /etc/wpa_supplicant
	cp /S41wifi /etc/init.d/S41wifi
	printf 'network={\n\tssid="test"\n}\n' > /etc/wpa_supplicant/wpa_supplicant.conf
	case "$WLAN" in
	0) ip link add wlan0 type dummy ;;
	never) ;;
	*) (sleep "$WLAN" && ip link add wlan0 type dummy) & ;;
	esac
	uptime_cs
	begin=$now
	if [ -n "$STOP_AFTER" ]; then
		sh /etc/init.d/S41wifi start > /dev/null
		read -r connect < /run/wifi/connect.pid
		sleep "$STOP_AFTER"
		sh /etc/init.d/S41wifi stop > /dev/null
		sleep 3
		state=gone
		grep -q S41wifi "/proc/$connect/cmdline" 2> /dev/null && state=running
		dhcp=not-started
		[ -f /t/dhcp ] && dhcp=started
		echo "$NAME connect=$state udhcpc=$dhcp"
		return
	fi
	last_pid
	first=$pid
	sh /etc/init.d/S41wifi start > /dev/null
	wait_for_connect
	last_pid
	procs=$((pid - first - 2))
	uptime_cs
	total=$(((now - begin) * 10))
	wpa=-
	delay=-
	if [ -f /t/wpa ]; then
		read -r start < /t/wpa
		wpa=$(((start - begin) * 10))
		[ "$ASSOC" = never ] || { read -r dhcp < /t/dhcp; delay=$(((dhcp - start - ASSOC) * 10)); }
	fi
	calls=0
	[ ! -f /t/calls ] || calls=$(wc -l < /t/calls)
	line=$(sed -n 's/^[0-9:]* \(.*associated.*\|no wlan0.*\)/\1/p' /run/wifi/wifi.log)
	echo "$NAME delay_ms=$delay wpa_supplicant_at_ms=$wpa total_ms=$total processes=$procs wpa_cli_calls=$calls log='$line'"
}

run() {
	name=$1 assoc=$2 wlan=$3 mode=$4 stop_after=$5
	shift 5
	docker run --rm --name "$PREFIX-$$-$name" --cap-add NET_ADMIN "$@" \
		-e NAME="$name" -e ASSOC="$assoc" -e WLAN="$wlan" -e MODE="$mode" -e STOP_AFTER="$stop_after" \
		-v "$self:/test.sh:ro" -v "$script:/S41wifi:ro" \
		"$IMAGE" timeout 600 sh /test.sh inside > "$out/$name" 2>&1 || echo "$name FAILED" >> "$out/$name"
}

delays() {
	i=0
	while [ "$i" -lt 20 ]; do
		run "assoc$((400 + i * 5))" $((400 + i * 5)) 0 ok "" &
		i=$((i + 1))
	done
	wait
	cat "$out"/*
	sed -n 's/.* delay_ms=\([0-9-]*\).*/\1/p' "$out"/* | sort -n | awk '
		{ v[NR] = $1; sum += $1 }
		END { if (NR != 20) exit 1; printf "n=%d median=%.0f mean=%.0f p95=%d max=%d ms\n", NR, (v[int((NR + 1) / 2)] + v[int(NR / 2) + 1]) / 2, sum / NR, v[int(NR * 0.95 + 0.999)], v[NR] }'
}

conditions() {
	run at-once 0 0 ok "" &
	run never never 0 ok "" &
	run no-wlan0 never never ok "" &
	run late-wlan0 400 3.5 ok "" &
	run cli-hangs 400 0 hang "" &
	run cli-hangs-never never 0 hang "" &
	run cli-fails 400 0 fail "" &
	run cli-fails-never never 0 fail "" &
	run lost-again 400 0 lost "" &
	run stop-early never 0 ok 2 &
	run stop-late never 0 ok 30 &
	run stop-no-wlan0 never never ok 2 &
	wait
	run slow-cpu 450 0 ok "" --cpus 0.1
	cat "$out"/*
}

if [ "${1:-}" = inside ]; then
	inside
	exit
fi

here=$(cd "$(dirname "$0")" && pwd)
self=$here/$(basename "$0")
script=${2:-$here/../buildroot/board/cannoli/rootfs-overlay/etc/init.d/S41wifi}
script=$(cd "$(dirname "$script")" && pwd)/$(basename "$script")
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
case "${1:-delays}" in
delays) delays ;;
conditions) conditions ;;
*) echo "usage: $0 {delays|conditions} [S41wifi]" >&2; exit 2 ;;
esac
