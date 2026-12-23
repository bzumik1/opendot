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
	shift 3
	sed "$script" "$board/mt8519-amazon-cannoli-ro.dts" > "$out/$name.dts"
	"$dtc" -q -I dts -O dtb -i "$board/echo64/dts" -i "$board" -o "$out/$name.dtb" "$out/$name.dts"
	if "$board/check-sound-dtb.sh" "$dtc" "$out/$name.dtb" "$@" 2> "$out/$name.err"; then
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
dtb_case no-playback fail '/opendot,playback-enabled/d'
dtb_case playback-with-data fail 's/opendot,playback-enabled;/opendot,playback-enabled = <1>;/'
dtb_case playback-in-another-node fail '/opendot,playback-enabled/d; s/^\tadi,dmon-stuck-enable/\topendot,playback-enabled;\n&/'
dtb_case playback-in-two-nodes fail 's/^\tadi,dmon-stuck-enable/\topendot,playback-enabled;\n&/'
dtb_case playback-in-a-child-node fail '/opendot,playback-enabled/d; /^&sound {$/,/^};$/s/^};$/\tchild { opendot,playback-enabled; };\n&/'
dtb_case diagnostic pass '/opendot,playback-enabled/d' --playback-disabled
dtb_case diagnostic-with-playback fail 's/^//' --playback-disabled
dtb_case diagnostic-higher-cap fail '/opendot,playback-enabled/d; s/<67 1 1 1 1>/<68 1 1 1 1>/' --playback-disabled
dtb_case unknown-option fail 's/^//' --playback
dtb_case higher-digital-cap fail 's/<67 1 1 1 1>/<68 1 1 1 1>/'
dtb_case higher-initial fail 's/<0 0 1 1 1>/<1 0 1 1 1>/'
dtb_case no-amp-registers fail '/opendot,amp-registers/d'
dtb_case other-revision fail 's/0x21ff 0xff 0x41/0x21ff 0xff 0x40/'
dtb_case no-amp-monitor-node fail '/^&max98396 {$/,/^};$/d'
dtb_case no-dmon-stuck-enable fail '/adi,dmon-stuck-enable;/d'
dtb_case no-dmon-stuck-threshold fail '/adi,dmon-stuck-threshold-bits/d'
dtb_case other-dmon-stuck-threshold fail 's/adi,dmon-stuck-threshold-bits = <9>/adi,dmon-stuck-threshold-bits = <11>/'
dtb_case no-dmon-magnitude-enable fail '/adi,dmon-magnitude-enable;/d'
dtb_case no-dmon-magnitude-threshold fail '/adi,dmon-magnitude-threshold-bits/d'
dtb_case other-dmon-magnitude-threshold fail 's/adi,dmon-magnitude-threshold-bits = <5>/adi,dmon-magnitude-threshold-bits = <4>/'
dtb_case no-dmon-duration fail '/adi,dmon-duration-ms/d'
dtb_case other-dmon-duration fail 's/adi,dmon-duration-ms = <256>/adi,dmon-duration-ms = <64>/'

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
	tool_case get-opens-read-only 1 env OD_ALSA_CTL="$out" "$out/od-alsactl" get 'Digital Volume'
	tool_case list-opens-read-only 1 env OD_ALSA_CTL="$out" "$out/od-alsactl" list
	tool_case put-opens-read-write 1 env OD_ALSA_CTL="$out" "$out/od-alsactl" put 'Digital Volume' 0
	if ! grep -q 'Is a directory' "$out/get-opens-read-only.out" &&
	   ! grep -q 'Is a directory' "$out/list-opens-read-only.out" &&
	   grep -q "$out: Is a directory" "$out/put-opens-read-write.out"; then
		ok "od-alsactl opens get and list O_RDONLY, put O_RDWR"
	else
		bad "od-alsactl open modes: $(cat "$out/get-opens-read-only.out" "$out/list-opens-read-only.out" "$out/put-opens-read-write.out")"
	fi
fi

if "$cc" -std=gnu11 -O2 -Wall -Wextra -Werror -static -DOD_READ_ONLY -o "$out/od-alsactl-ro" "$repo/tools/od-alsactl.c"; then
	ok "od-alsactl-ro builds static with -Werror"
else
	bad "od-alsactl-ro does not build"
fi

grep -v '^#include' "$repo/tools/od-alsactl.c" | "$cc" -E -P -DOD_READ_ONLY -x c - > "$out/od-alsactl-ro.i"
ro_forbidden=$(grep -o -E 'SNDRV_CTL_IOCTL_ELEM_(WRITE|LIST)|O_RDWR|O_WRONLY|getenv|OD_ALSA_CTL' "$out/od-alsactl-ro.i" | sort -u | tr '\n' ' ')
if [ -z "$ro_forbidden" ] &&
   [ "$(grep -c 'O_RDONLY' "$out/od-alsactl-ro.i")" -eq 1 ] &&
   grep -q '"/dev/snd/controlC0"' "$out/od-alsactl-ro.i"; then
	ok "od-alsactl-ro source has no write, list or device override"
else
	bad "od-alsactl-ro source: ${ro_forbidden:-wrong open flags or device}"
fi

ro_names=$(sed -n '/^static const char \*const readable\[\] = {$/,/^};$/p' "$out/od-alsactl-ro.i" | grep -o '"[^"]*"' | tr '\n' '|')
if [ "$ro_names" = '"Digital Volume"|"Speaker Volume"|"Safe Mode Switch"|"Ramp Up Switch"|"Ramp Down Switch"|"O04 I40 Switch"|"O05 I41 Switch"|' ]; then
	ok "od-alsactl-ro reads only the seven Session A controls"
else
	bad "od-alsactl-ro controls: $ro_names"
fi

if [ -x "$out/od-alsactl-ro" ]; then
	if grep -q -a -F -e OD_ALSA_CTL -e '%s accepted %ld' -e '%s rejected %ld' "$out/od-alsactl" &&
	   ! grep -q -a -F -e OD_ALSA_CTL -e '%s accepted %ld' -e '%s rejected %ld' "$out/od-alsactl-ro" &&
	   grep -q -a /dev/snd/controlC0 "$out/od-alsactl-ro"; then
		ok "od-alsactl-ro binary has the fixed device and no put or override strings"
	else
		bad "od-alsactl-ro binary strings"
	fi
	tool_case ro-usage 2 "$out/od-alsactl-ro"
	tool_case ro-put 2 env OD_ALSA_CTL="$out" "$out/od-alsactl-ro" put 'Digital Volume' 0
	tool_case ro-list 2 env OD_ALSA_CTL="$out" "$out/od-alsactl-ro" list
	tool_case ro-get-extra-arg 2 env OD_ALSA_CTL="$out" "$out/od-alsactl-ro" get 'Digital Volume' 0
	tool_case ro-other-control 2 env OD_ALSA_CTL="$out" "$out/od-alsactl-ro" get 'Amp Enable'
	tool_case ro-long-name 2 env OD_ALSA_CTL="$out" "$out/od-alsactl-ro" get "$(printf '%0100d' 0)"
	if grep -q 'not a Session A control: Amp Enable' "$out/ro-other-control.out" &&
	   ! grep -q -e "$out" -e controlC0 "$out"/ro-*.out; then
		ok "od-alsactl-ro refuses before opening any device"
	else
		bad "od-alsactl-ro refusals: $(cat "$out"/ro-*.out)"
	fi
fi

echo "$pass passed, $failed failed"
[ "$failed" -eq 0 ]
