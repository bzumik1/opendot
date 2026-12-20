#!/bin/sh
export PATH=/usr/sbin:/sbin:/bin

nand_read_only() {
	set -- /sys/class/mtd/mtd*/flags
	[ "$#" = 8 ] || return 1
	i=0
	for name in brhgptlk_0 reserve_0 brhgptlk_1 reserve_1 brhgptlk_2 reserve_2 brhgptlk_3 ubi0; do
		base=/sys/class/mtd/mtd$i
		[ "$(cat "$base/name")" = "$name" ] &&
			[ "$(cat "$base/flags")" = 0x0 ] || return 1
		i=$((i + 1))
	done
	[ "$(cat /sys/class/mtd/mtd7/offset)" = 3407872 ] &&
		[ ! -e /sys/class/ubi/ubi0 ]
}

feeding() {
	kill -0 "$feeder" && [ -f /dev/ram-audio-fed ]
}

next_feed() {
	feeding && rm -f /dev/ram-audio-fed || return 1
	for _ in 1 2 3 4 5 6 7; do
		sleep 1 || return 1
		kill -0 "$feeder" || return 1
		[ ! -f /dev/ram-audio-fed ] || return 0
	done
	return 1
}

snapshot() {
	busybox dmesg > /dev/ram-audio-log || return 1
	if [ "$1" = show ]; then
		cat /dev/ram-audio-log || return 1
	fi
	component='i2c|mt65xx|max98396|mt8519-mendocino|mt8519-afe|cannoli-board-probe'
	fault='error|fail|timeout|nack|-EIO|-ETIMEDOUT|-ENXIO|-EREMOTEIO'
	grep -Eiq "Reset failed|($component).*($fault)|($fault).*($component)" /dev/ram-audio-log
	[ "$?" = 1 ]
}

speaker_ready() {
	messages=$(grep -Eo 'OpenDot (Safe Mode|limits verified).*' /dev/ram-audio-log) || return 1
	[ "$messages" = 'OpenDot Safe Mode and ramp switches are read-only
OpenDot limits verified on 2-0038, speaker playback disabled' ]
}

sound_properties() {
	maxima=$(busybox od -An -v -tx1 /proc/device-tree/sound/opendot,control-max) || return 1
	registers=$(busybox od -An -v -tx1 /proc/device-tree/sound/opendot,amp-registers) || return 1
	limits=$(printf '%s' "$maxima" | busybox tr -d ' \n') || return 1
	checks=$(printf '%s' "$registers" | busybox tr -d ' \n') || return 1
	[ "$limits" = 0000004300000001000000010000000100000001 ] &&
		[ "$checks" = 000021ff000000ff00000041000020af00000001000000000000210f0000000100000000 ]
}

ready() {
	feeding && nand_read_only &&
		[ -d /proc/device-tree/sound ] &&
		[ ! -e /proc/device-tree/sound/opendot,playback-enabled ] &&
		sound_properties && speaker_ready &&
		grep -Fq 'mt-snd-card' /proc/asound/cards
}

control() {
	feeding || return 1
	line=$(od-alsactl-ro get "$1") || return 1
	printf '%s\n' "$line"
	case "$line" in
	"$1 min=0 max=$2 values=$3") [ "$3" != route ] ;;
	"$1 min=0 max=1 values=1") [ "$3" = route ] ;;
	"$1 min=0 max=1 values=0") [ "$3" = route ] ;;
	*) return 1 ;;
	esac
}

request() {
	bytes=$(busybox dd bs=1 count="$1" 2> /dev/null | busybox od -An -tx1) || return 1
	[ -n "$bytes" ] && [ "$bytes" = "$(printf '%s\n' "$2" | busybox od -An -tx1)" ]
}

report() {
	snapshot show || return 1
	ready || return 1
	cat /proc/version /proc/asound/cards || return 1
	printf '%s\n' "$maxima" "$registers" || return 1
	echo 'RAM audio awaiting READ'
	request 5 READ && next_feed || return 1
	if ! snapshot check || ! ready; then
		cat /dev/ram-audio-log
		return 1
	fi
	outcome=0
	control 'Digital Volume' 67 0 &&
		control 'Speaker Volume' 1 0 &&
		control 'Safe Mode Switch' 1 1 &&
		control 'Ramp Up Switch' 1 1 &&
		control 'Ramp Down Switch' 1 1 &&
		control 'O04 I40 Switch' 1 route &&
		control 'O05 I41 Switch' 1 route || outcome=1
	next_feed || outcome=1
	echo 'RAM audio final log'
	snapshot show && ready && [ "$outcome" = 0 ]
}

feed() {
	while printf . >&3; do
		: > /dev/ram-audio-fed || break
		sleep 5 || break
	done
	rm -f /dev/ram-audio-fed
}

session() {
	mount -t proc proc /proc && mount -t sysfs sysfs /sys &&
		mount -t devtmpfs devtmpfs /dev || return 1
	[ -c /dev/watchdog ] || return 1
	feed 3> /dev/watchdog &
	feeder=$!
	(
		sleep 900
		kill "$feeder"
		echo b > /proc/sysrq-trigger
	) &
	while [ ! -c /dev/ttyGS0 ] || [ ! -f /dev/ram-audio-fed ]; do
		kill -0 "$feeder" || return 1
		sleep 1
	done
	{
		request 7 REPORT && report &&
			echo 'RAM audio complete' || echo 'RAM audio refused'
	} < /dev/ttyGS0 > /dev/ttyGS0 2>&1
}

session
while :; do sleep 60; done
