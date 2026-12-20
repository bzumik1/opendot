#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu

repo=$(cd "$(dirname "$0")/.." && pwd)
out=${OPENDOT_OUT:-$repo/out}/audio-test
board=$repo/buildroot/board/cannoli
dtc=${DTC:-dtc}
cc=${CC:-cc}
pass=0
failed=0

ok() {
	pass=$((pass + 1))
	echo "ok: $*"
}

bad() {
	failed=$((failed + 1))
	echo "FAIL: $*"
}

rm -rf "$out"
mkdir -p "$out"

dtb_case() {
	name=$1
	want=$2
	script=$3
	sed "$script" "$board/mt8519-amazon-cannoli-ro.dts" > "$out/$name.dts"
	"$dtc" -q -I dts -O dtb -i "$board/echo64/dts" -i "$board" -o "$out/$name.dtb" "$out/$name.dts"
	if "$board/check-sound-dtb.sh" "$dtc" "$out/$name.dtb" 2> "$out/$name.err"; then
		got=pass
	else
		got=fail
	fi
	if [ "$got" = "$want" ]; then
		ok "DTB $name: $got"
	else
		bad "DTB $name: $got, expected $want ($(cat "$out/$name.err"))"
	fi
}

dtb_case current pass 's/^//'
dtb_case no-limits fail '/^&sound {$/,/^};$/d'
dtb_case playback-enabled fail 's/^\topendot,amp-registers/\topendot,playback-enabled;\n&/'
dtb_case higher-digital-cap fail 's/<67 1 1 1 1>/<68 1 1 1 1>/'
dtb_case higher-initial fail 's/<0 0 1 1 1>/<1 0 1 1 1>/'
dtb_case no-amp-registers fail '/opendot,amp-registers/d'
dtb_case other-revision fail 's/0x21ff 0xff 0x41/0x21ff 0xff 0x40/'

mutate() {
	name=$1
	shift
	cp "$out/current.dtb" "$out/$name.dtb"
	fdtput -t u "$out/$name.dtb" "$@"
	if "$board/check-sound-dtb.sh" "$dtc" "$out/$name.dtb" 2> "$out/$name.err"; then
		bad "DTB $name accepted"
	else
		ok "DTB $name refused"
	fi
}

pio=$(fdtget -t u "$out/current.dtb" /soc/pinctrl@10005000 phandle)
amp=/soc/i2c@11007000/amplifier@38
mutate wrong-reset-pin "$amp" reset-gpios "$pio" 45 1
mutate inverted-reset "$amp" reset-gpios "$pio" 46 0
mutate wrong-controller "$amp" reset-gpios 0 46 1
mutate inverted-board-reset /cannoli-board amp-reset-gpios "$pio" 46 1
mutate wrong-amp /cannoli-board amp-max98396 "$pio"
mutate wrong-sound /cannoli-board sound-card "$pio"
mutate wrong-codec /sound mediatek,etdm2-out-audio-codec "$pio"

if [ ! -e "$board/rootfs-overlay/etc/init.d/S45audio" ] && sh -n "$board/check-sound-dtb.sh"; then
	ok "no boot mixer script and valid check-sound-dtb.sh"
else
	bad "no boot mixer script and valid check-sound-dtb.sh"
fi

if "$cc" -std=gnu11 -O2 -Wall -Wextra -Werror -static -o "$out/od-alsactl" "$repo/tools/od-alsactl.c"; then
	ok "od-alsactl builds static with -Werror"
else
	bad "od-alsactl does not build"
fi

tool_case() {
	name=$1
	want=$2
	shift 2
	set +e
	"$@" > "$out/$name.out" 2>&1
	got=$?
	set -e
	if [ "$got" = "$want" ]; then
		ok "od-alsactl $name: exit $got"
	else
		bad "od-alsactl $name: exit $got, expected $want: $(cat "$out/$name.out")"
	fi
}

if [ -x "$out/od-alsactl" ]; then
	tool_case usage 2 "$out/od-alsactl"
	tool_case bad-command 2 "$out/od-alsactl" set x 1
	tool_case not-a-number 2 "$out/od-alsactl" put 'Digital Volume' 6x
	tool_case no-device 1 env OD_ALSA_CTL="$out/missing" "$out/od-alsactl" get 'Digital Volume'
	tool_case not-a-control-device 1 env OD_ALSA_CTL=/dev/null "$out/od-alsactl" get 'Digital Volume'
	tool_case long-name 1 env OD_ALSA_CTL=/dev/null "$out/od-alsactl" get "$(printf '%0100d' 0)"
fi

echo "$pass passed, $failed failed"
[ "$failed" -eq 0 ]
