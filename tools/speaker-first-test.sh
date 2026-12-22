#!/bin/sh

ROOT=${ROOT:-}
LC_ALL=C
export LC_ALL
AMP=$ROOT/sys/bus/i2c/devices/2-0038
DT_FLAG=$ROOT/proc/device-tree/sound/opendot,playback-enabled
CARD=$ROOT/proc/asound/card0
PID=
MAX_POLLS=80
MAX_SECONDS=8
UNPLUG="UNPLUG THE ECHO NOW: speaker_silence failed, the amplifier may still be on"

usage() {
	echo "usage: $0 check | play VOLUME FILE | silence" >&2
	exit 1
}

refuse() {
	echo "refuse: $*" >&2
	exit 1
}

rd() {
	cat "$1" 2>/dev/null
}

first_line() {
	printf '%s\n' "${1%%
*}"
}

amp_read() {
	ar_all=$(cat "$1" 2>&1; printf 'rc=%s' "$?")
	ar_rc=${ar_all##*rc=}
	ar_text=$(printf '%s' "${ar_all%rc=*}")
	AR_TEXT=$(first_line "$ar_text")
	if [ "$ar_rc" = 0 ]; then
		AR_STATE=on
		return 0
	fi
	case $ar_text in
	*': No data available') AR_STATE=off ;;
	*) AR_STATE=unknown ;;
	esac
	return 1
}

mixer_get() {
	mg_out=$(amixer -c 0 cget "iface=MIXER,name=$1" 2>/dev/null) || return 1
	mg_val=$(printf '%s\n' "$mg_out" | sed -n 's/^ *: values=//p;/^ *: values=/q')
	[ -n "$mg_val" ] || return 1
	printf '%s\n' "$mg_val"
}

mixer_set() {
	amixer -q -c 0 cset "iface=MIXER,name=$1" "$2" >/dev/null 2>&1
}

each_value() {
	ev_pred=$1
	ev_vals=$2
	shift 2
	[ -n "$ev_vals" ] || return 1
	ev_old=$IFS
	IFS=,
	for ev_x in $ev_vals; do
		IFS=$ev_old
		if ! "$ev_pred" "$ev_x" "$@"; then
			return 1
		fi
		IFS=,
	done
	IFS=$ev_old
	return 0
}

is_uint_in() {
	case $1 in
	'' | *[!0-9]*) return 1 ;;
	esac
	[ "${#1}" -le 9 ] || return 1
	[ "$1" -ge "$2" ] && [ "$1" -le "$3" ]
}

is_sint_in() {
	si_v=${1#-}
	case $si_v in
	'' | *[!0-9]*) return 1 ;;
	esac
	[ "${#si_v}" -le 9 ] || return 1
	[ "$1" -ge "$2" ] && [ "$1" -le "$3" ]
}

is_equal() {
	[ "$1" = "$2" ]
}

is_on() {
	case $1 in
	on | 1) return 0 ;;
	esac
	return 1
}

alive() {
	[ -n "$1" ] || return 1
	if { read -r al_line < "/proc/$1/stat"; } 2>/dev/null; then
		al_rest=${al_line##*) }
		case $al_rest in
		Z* | X*) return 1 ;;
		esac
		return 0
	fi
	return 1
}

write_silence() {
	echo 1 > "$AMP/speaker_silence" 2>/dev/null
}

stop_aplay() {
	[ -n "$PID" ] || return 0
	if alive "$PID"; then
		kill "$PID" 2>/dev/null
	fi
	sa_i=0
	while alive "$PID" && [ "$sa_i" -lt 20 ]; do
		sleep 0.1
		sa_i=$((sa_i + 1))
	done
	if alive "$PID"; then
		kill -9 "$PID" 2>/dev/null
	fi
	wait "$PID" 2>/dev/null
	PID=
}

routes_off() {
	mixer_set "O04 I40 Switch" off
	mixer_set "O05 I41 Switch" off
	mixer_set "Digital Volume" 0
}

emergency() {
	trap '' INT TERM HUP
	em_silenced=0
	write_silence && em_silenced=1
	stop_aplay
	echo "STOP: $1"
	[ "$em_silenced" -eq 1 ] || echo "$UNPLUG"
	routes_off
	exit 2
}

do_check() {
	[ -e "$DT_FLAG" ] || refuse "opendot,playback-enabled is missing from the device tree"
	[ -d "$AMP" ] || refuse "amplifier directory $AMP is missing"
	for ck_attr in speaker_fault speaker_silence speaker_pvdd_mv speaker_vbat_mv speaker_temp_mc; do
		[ -e "$AMP/$ck_attr" ] || refuse "$ck_attr is missing"
	done
	ck_fault=$(rd "$AMP/speaker_fault") || refuse "speaker_fault is unreadable"
	[ "$ck_fault" = 0 ] || refuse "speaker_fault reads $ck_fault"
	amp_read "$AMP/speaker_pvdd_mv"
	case $AR_STATE in
	on) refuse "speaker_pvdd_mv is readable, the amplifier is on" ;;
	unknown) refuse "speaker_pvdd_mv failed with an error other than ENODATA: $AR_TEXT" ;;
	esac
	for ck_status in "$CARD"/pcm*/sub*/status; do
		[ -e "$ck_status" ] || refuse "no PCM status files under $CARD"
		ck_state=$(rd "$ck_status") || refuse "cannot read $ck_status"
		[ "$ck_state" = closed ] || refuse "PCM is not closed: $ck_status"
	done
	ck_val=$(mixer_get "Digital Volume") || refuse "cannot read Digital Volume"
	each_value is_uint_in "$ck_val" 0 67 || refuse "Digital Volume reads $ck_val, expected 0..67"
	ck_val=$(mixer_get "Speaker Volume") || refuse "cannot read Speaker Volume"
	each_value is_uint_in "$ck_val" 0 1 || refuse "Speaker Volume reads $ck_val, expected 0..1"
	for ck_ctl in "Safe Mode Switch" "Ramp Up Switch" "Ramp Down Switch"; do
		ck_val=$(mixer_get "$ck_ctl") || refuse "cannot read $ck_ctl"
		each_value is_on "$ck_val" || refuse "$ck_ctl reads $ck_val, expected on"
	done
}

pinned_sums() {
	cat <<'EOF'
1cb85109383106576cd8031e18361ecffc4527bc6d1fa80ca08e749b6e263ba8  left-36.wav
5b331769e4af0ab7bdd63db37878383ec490b16d717c7022a5fb4a66139318e0  right-36.wav
1065ee96ba07d032f194c0a1ad3939a92176ca6a415a4676733b10beb3983fb5  silence.wav
2a5ba398e2f9babfc3b212c566f2057de4402625e4a0551b5e5e85b6d8609a4f  tone-36.wav
ae63d3103584656d977cec87e0bf8ea04962a4723eaecbbdfde5d242175107f4  tone-48.wav
EOF
}

hash_of() {
	ho_sum=$(sha256sum "$1" 2>/dev/null) || return 1
	printf '%s\n' "${ho_sum%% *}"
}

verify_file() {
	vf_file=$1
	[ -f "$vf_file" ] || refuse "$vf_file is not a file"
	vf_name=$(basename "$vf_file")
	vf_sum=$(hash_of "$vf_file") || refuse "cannot hash $vf_file"
	pinned_sums | grep -Fxq "$vf_sum  $vf_name" || refuse "$vf_name does not match a pinned test file"
}

do_play() {
	pl_vol=$1
	pl_file=$2
	case $pl_vol in
	'' | *[!0-9]* | 0[0-9]*) refuse "VOLUME must be an integer 0..67" ;;
	esac
	[ "${#pl_vol}" -le 2 ] && [ "$pl_vol" -le 67 ] || refuse "VOLUME must be an integer 0..67"
	verify_file "$pl_file"
	do_check

	trap 'emergency "interrupted by INT"' INT
	trap 'emergency "interrupted by TERM"' TERM
	trap 'emergency "interrupted by HUP"' HUP

	mixer_set "Digital Volume" "$pl_vol" || emergency "cannot set Digital Volume"
	mixer_set "Speaker Volume" 0 || emergency "cannot set Speaker Volume"
	pl_val=$(mixer_get "Digital Volume") || emergency "cannot read back Digital Volume"
	each_value is_equal "$pl_val" "$pl_vol" || emergency "Digital Volume reads $pl_val, expected $pl_vol"
	pl_val=$(mixer_get "Speaker Volume") || emergency "cannot read back Speaker Volume"
	each_value is_equal "$pl_val" 0 || emergency "Speaker Volume reads $pl_val, expected 0"
	mixer_set "O04 I40 Switch" on || emergency "cannot enable O04 I40 Switch"
	mixer_set "O05 I41 Switch" on || emergency "cannot enable O05 I41 Switch"
	for pl_route in "O04 I40 Switch" "O05 I41 Switch"; do
		pl_val=$(mixer_get "$pl_route") || emergency "cannot read back $pl_route"
		each_value is_on "$pl_val" || emergency "$pl_route reads $pl_val, expected on"
	done

	pl_sum=$(hash_of "$pl_file") || emergency "cannot hash $pl_file before start"
	pinned_sums | grep -Fxq "$pl_sum  $(basename "$pl_file")" || emergency "$pl_file changed after verification"
	aplay -q -D hw:0,1 "$pl_file" </dev/null &
	PID=$!
	pl_start=$(date +%s)
	pl_polls=0
	pl_good=0
	pl_fails=0
	pl_seen=0
	pl_n=0
	pl_pmin=
	pl_pmax=
	pl_vmin=
	pl_vmax=
	pl_tmin=
	pl_tmax=

	while :; do
		sleep 0.1
		pl_polls=$((pl_polls + 1))
		pl_now=$(date +%s)
		if [ "$pl_polls" -gt "$MAX_POLLS" ] || [ $((pl_now - pl_start)) -gt "$MAX_SECONDS" ]; then
			emergency "playback ran longer than $MAX_SECONDS s"
		fi
		pl_f=$(rd "$AMP/speaker_fault") || emergency "speaker_fault is unreadable"
		[ "$pl_f" = 0 ] || emergency "speaker_fault reads $pl_f"
		alive "$PID" || break
		pl_ok=0
		pl_pr=0
		if amp_read "$AMP/speaker_pvdd_mv"; then
			pl_p=$AR_TEXT
			pl_ok=$((pl_ok + 1))
			pl_pr=1
		fi
		if pl_v=$(rd "$AMP/speaker_vbat_mv"); then
			pl_ok=$((pl_ok + 1))
		fi
		if pl_t=$(rd "$AMP/speaker_temp_mc"); then
			pl_ok=$((pl_ok + 1))
		fi
		if [ "$pl_ok" -lt 3 ]; then
			if [ "$pl_seen" -eq 1 ] || [ "$AR_STATE" != off ]; then
				pl_fails=$((pl_fails + 1))
				[ "$pl_fails" -le 5 ] || emergency "measurement reads failed $pl_fails times in a row while aplay runs (pvdd read ok=$pl_pr, ok reads $pl_ok of 3, aplay alive=$(alive "$PID" && echo yes || echo no))"
			fi
		else
			pl_fails=0
			pl_good=$((pl_good + 1))
			if [ "$pl_good" -gt 3 ]; then
				is_uint_in "$pl_p" 4000 18000 || emergency "PVDD $pl_p mV out of range 4000..18000"
				is_uint_in "$pl_v" 3000 5500 || emergency "VBAT $pl_v mV out of range 3000..5500"
				is_sint_in "$pl_t" -1000000 69999 || emergency "temperature $pl_t mC not below 70000"
				pl_n=$((pl_n + 1))
				if [ "$pl_n" -eq 1 ]; then
					pl_pmin=$pl_p pl_pmax=$pl_p pl_vmin=$pl_v pl_vmax=$pl_v pl_tmin=$pl_t pl_tmax=$pl_t
				else
					[ "$pl_p" -lt "$pl_pmin" ] && pl_pmin=$pl_p
					[ "$pl_p" -gt "$pl_pmax" ] && pl_pmax=$pl_p
					[ "$pl_v" -lt "$pl_vmin" ] && pl_vmin=$pl_v
					[ "$pl_v" -gt "$pl_vmax" ] && pl_vmax=$pl_v
					[ "$pl_t" -lt "$pl_tmin" ] && pl_tmin=$pl_t
					[ "$pl_t" -gt "$pl_tmax" ] && pl_tmax=$pl_t
				fi
			fi
		fi
		[ "$pl_pr" -eq 1 ] && pl_seen=1
	done

	wait "$PID"
	pl_rc=$?
	PID=
	[ "$pl_rc" -eq 0 ] || emergency "aplay exited with status $pl_rc"
	[ "$pl_n" -gt 0 ] || emergency "no valid measurement after the settling polls"

	mixer_set "O04 I40 Switch" off || emergency "cannot disable O04 I40 Switch"
	mixer_set "O05 I41 Switch" off || emergency "cannot disable O05 I41 Switch"
	mixer_set "Digital Volume" 0 || emergency "cannot reset Digital Volume"

	pl_i=0
	pl_off=0
	while [ "$pl_i" -lt 10 ]; do
		amp_read "$AMP/speaker_pvdd_mv"
		if [ "$AR_STATE" = off ]; then
			pl_off=1
			break
		fi
		sleep 0.1
		pl_i=$((pl_i + 1))
	done
	if [ "$pl_off" -ne 1 ]; then
		if [ "$AR_STATE" = on ]; then
			emergency "amplifier still on 1 s after playback (speaker_pvdd_mv reads $AR_TEXT)"
		fi
		emergency "amplifier state unknown 1 s after playback (speaker_pvdd_mv failed with an error other than ENODATA: $AR_TEXT)"
	fi
	pl_f=$(rd "$AMP/speaker_fault") || emergency "speaker_fault is unreadable after playback"
	[ "$pl_f" = 0 ] || emergency "speaker_fault reads $pl_f after playback"

	echo "played $pl_file volume $pl_vol pvdd $pl_pmin..$pl_pmax vbat $pl_vmin..$pl_vmax temp $pl_tmin..$pl_tmax fault 0"
}

do_silence() {
	if ! write_silence; then
		echo "$UNPLUG"
		exit 1
	fi
	ds_f=$(rd "$AMP/speaker_fault") || ds_f=unreadable
	if [ "$ds_f" = 1 ]; then
		echo "silence written, speaker_fault reads 1"
	else
		echo "silence written, speaker_fault reads $ds_f (expected 1)"
	fi
}

case ${1:-} in
check)
	[ $# -eq 1 ] || usage
	do_check
	echo "check ok"
	;;
play)
	[ $# -eq 3 ] || usage
	do_play "$2" "$3"
	;;
silence)
	[ $# -eq 1 ] || usage
	do_silence
	;;
*)
	usage
	;;
esac
