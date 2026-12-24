#!/bin/sh
set -eu

usage() {
	echo "usage: security-fuzz-campaign.sh [--asan] [--replay | --keep] [--seconds N] [--jobs N] [TARGET...]" >&2
	exit 2
}

MODE=run
ASAN=
SECONDS_EACH=60
JOBS=4
while [ "$#" -gt 0 ]; do
	case "$1" in
	--replay) MODE=replay ;;
	--keep) MODE=keep ;;
	--asan) ASAN=1 ;;
	--seconds | --jobs)
		[ "$#" -ge 2 ] || usage
		case "$2" in
		'' | *[!0-9]* | 0*) usage ;;
		esac
		if [ "$1" = --seconds ]; then SECONDS_EACH=$2; else JOBS=$2; fi
		shift
		;;
	-*) usage ;;
	*) break ;;
	esac
	shift
done

ROOT=$(cd "$(dirname "$0")/.." && pwd)
HOST=$(rustc -vV | sed -n 's/^host: //p')
BUILD=$ROOT/security-fuzz/fuzz/target${ASAN:+/asan}
STATE=${SECURITY_FUZZ_STATE:-$BUILD/campaign}
mkdir -p "$STATE"
STATE=$(cd "$STATE" && pwd)
RSS=1024
[ -z "$ASAN" ] || RSS=4096

cd "$ROOT/security-fuzz"
cargo build --quiet --locked --release --bin corpus
CORPUS=$ROOT/security-fuzz/target/release/corpus

cd fuzz
COVERAGE="-Cpasses=sancov-module -Cllvm-args=-sanitizer-coverage-level=4"
COVERAGE="$COVERAGE -Cllvm-args=-sanitizer-coverage-inline-8bit-counters"
COVERAGE="$COVERAGE -Cllvm-args=-sanitizer-coverage-pc-table"
COVERAGE="$COVERAGE -Cllvm-args=-sanitizer-coverage-trace-compares --cfg fuzzing"
BOOTSTRAP=${RUSTC_BOOTSTRAP-}
if [ -n "$ASAN" ]; then
	COVERAGE="$COVERAGE -Zsanitizer=address"
	case "$(rustc -vV | sed -n 's/^release: //p')" in
	*-nightly) ;;
	*) BOOTSTRAP=1 ;;
	esac
fi
RUSTC_BOOTSTRAP=$BOOTSTRAP RUSTFLAGS=$COVERAGE cargo build --quiet --locked --release --target "$HOST" --target-dir "$BUILD"
FUZZER=$BUILD/$HOST/release/any

one() {
	name=$1
	longest=$2
	work=$STATE/$name
	mkdir -p "$work/corpus" "$work/crashes"
	rm -rf "$work/seeds"
	"$CORPUS" unpack "$name" "$work/seeds"
	cd "$work"
	export SECURITY_FUZZ_TARGET="$name"
	if [ "$MODE" = replay ]; then
		set -- -runs=0 seeds
	else
		set -- "-max_total_time=$SECONDS_EACH" -len_control=0 -use_value_profile=1 corpus seeds
	fi
	if ! "$FUZZER" -artifact_prefix=crashes/ "-max_len=$longest" -timeout=20 \
		"-rss_limit_mb=$RSS" "$@" >log 2>&1; then
		echo "FAIL $name: $work/log"
		grep -A2 -m1 panicked log || tail -5 log
		return 1
	fi
	if [ "$MODE" = keep ]; then
		rm -rf small
		mkdir small
		if ! { "$FUZZER" -set_cover_merge=1 -use_counters=0 "-max_len=$longest" \
			-timeout=20 "-rss_limit_mb=$RSS" small seeds corpus >merge.log 2>&1 &&
			"$CORPUS" pack "$name" small; }; then
			echo "FAIL $name: $work/merge.log"
			return 1
		fi
	fi
	echo "ok   $name $(sed -n 's/^\(Done.*\)$/\1/p' log | tail -1)"
}

status=0
running=0
pids=
"$CORPUS" list >"$STATE/targets"
if [ "$#" -eq 0 ]; then
	while read -r name _; do
		set -- "$@" "$name"
	done <"$STATE/targets"
fi
for name in "$@"; do
	if ! cut -d ' ' -f 1 "$STATE/targets" | grep -Fqx -- "$name"; then
		echo "no target $name" >&2
		exit 2
	fi
done
for name in "$@"; do
	longest=$(sed -n "s/^$name //p" "$STATE/targets")
	if [ "$running" -ge "$JOBS" ]; then
		first=${pids%% *}
		pids=${pids#* }
		wait "$first" || status=1
		running=$((running - 1))
	fi
	(one "$name" "$longest") &
	pids="$pids$! "
	running=$((running + 1))
done
for pid in $pids; do
	wait "$pid" || status=1
done
exit "$status"
