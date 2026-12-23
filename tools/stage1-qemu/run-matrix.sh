#!/bin/sh
set -eu
umask 077
outcome=fail
result_dir=

finish() {
	trap - EXIT HUP INT TERM
	case $outcome in
	pass) exit 0 ;;
	partial) exit 3 ;;
	usage) exit 2 ;;
	esac
	if [ -n "$result_dir" ]; then
		echo "RESULT: FAIL (details in $result_dir)" >&2
	else
		echo "RESULT: FAIL" >&2
	fi
	exit 1
}

trap finish EXIT
trap 'exit 1' HUP INT TERM

HERE=$(cd "$(dirname "$0")" && pwd -P)
. "$HERE/lib.sh"
lower_priority "$@"

usage() {
	outcome=usage
	cat >&2 <<USAGE
usage: run-matrix.sh --snapshot-default DIR --snapshot-observer DIR --kernel-image GUARDED_FILE
                     --kernel-image-unguarded FILE --tools-image IMAGE --out NEW_DIR [--timeout SEC] [--max-mb N] [--only SCENARIO]
                     [--guard-userdata 0|1]
exit status: 0 full pass, 1 failure, 2 usage, 3 partial (--only passed)
USAGE
	exit 2
}

default='' observer='' kernel='' kernel_unguarded='' tools='' out='' timeout=120 max_mb=900 only='' guard_userdata=0
only_given=''
while [ $# -gt 0 ]; do
	[ $# -ge 2 ] || usage
	case $1 in
	--snapshot-default) default=$2 ;;
	--snapshot-observer) observer=$2 ;;
	--kernel-image) kernel=$2 ;;
	--kernel-image-unguarded) kernel_unguarded=$2 ;;
	--tools-image) tools=$2 ;;
	--out) out=$2 ;;
	--timeout) timeout=$2 ;;
	--max-mb) max_mb=$2 ;;
	--only) only=$2; only_given=1 ;;
	--guard-userdata) guard_userdata=$2 ;;
	*) usage ;;
	esac
	shift 2
done
require_option --snapshot-default "$default"
require_option --snapshot-observer "$observer"
require_option --kernel-image "$kernel"
require_option --kernel-image-unguarded "$kernel_unguarded"
require_option --tools-image "$tools"
require_option --out "$out"
[ -z "$only_given" ] || require_option --only "$only"
require_positive_int --timeout "$timeout"
require_positive_int --max-mb "$max_mb"
case $guard_userdata in
0 | 1) ;;
*) die "--guard-userdata must be 0 or 1, got '$guard_userdata'" ;;
esac

default=$(abs_dir "$default")
observer=$(abs_dir "$observer")
kernel=$(abs_file "$kernel")
kernel_unguarded=$(abs_file "$kernel_unguarded")
require_bind_safe "the harness directory" "$HERE"
require_bind_safe --snapshot-default "$default"
require_bind_safe --snapshot-observer "$observer"
require_bind_safe --kernel-image "$kernel"
require_bind_safe --kernel-image-unguarded "$kernel_unguarded"
[ "$kernel" != "$kernel_unguarded" ] || die "--kernel-image and --kernel-image-unguarded name the same file"
out=$(new_dir_path "$out") || exit 1
require_rootless_docker
require_image "$tools"
make_private_dir "$out"
result_dir=$out
require_free_space "$out" "$max_mb"
mkdir "$out/inputs" "$out/dtb" "$out/flash" "$out/runs"
started=$(date +%s)
tab=$(printf '\t')
failed=0

utc_now() {
	date -u +%Y-%m-%dT%H:%M:%SZ
}

snapshot_dir() {
	case $1 in
	default) echo "$default" ;;
	observer) echo "$observer" ;;
	*) die "unknown snapshot $1" ;;
	esac
}

kernel_file() {
	case $1 in
	guarded) echo "$kernel" ;;
	unguarded) echo "$kernel_unguarded" ;;
	*) die "unknown kernel variant $1" ;;
	esac
}

tools_image_id=$(image_id "$tools")
docker_version=$(docker version --format '{{.Server.Version}}')
started_utc=$(utc_now)
[ -n "$tools_image_id" ] && [ -n "$docker_version" ] || die "cannot read the tools image id or the Docker version"
{
	echo "tools image $tools $tools_image_id"
	echo "docker $docker_version"
	echo "started $started_utc"
	echo "guard-userdata $guard_userdata"
} > "$out/host.txt"

echo "== inputs"
docker run $SANDBOX --env=PYTHONDONTWRITEBYTECODE=1 --cpus=1 --memory=1g --tmpfs /tmp:rw,size=64m \
	-v "$HERE:/harness:ro" -v "$default:/snap/default:ro" -v "$observer:/snap/observer:ro" \
	-v "$kernel:/kernel/Image:ro" -v "$kernel_unguarded:/kernel/Image-unguarded:ro" -v "$out/inputs:/out" \
	--entrypoint nice "$tools" -n 19 python3 -I /harness/verify_inputs.py \
	--snapshot default=/snap/default --snapshot observer=/snap/observer \
	--kernel-image /kernel/Image --kernel-image-unguarded /kernel/Image-unguarded --harness /harness --out /out < /dev/null

echo "== device tree"
docker run $SANDBOX --cpus=1 --memory=1g --tmpfs /tmp:rw,size=16m -v "$out/dtb:/out" \
	--entrypoint nice "$tools" -n 19 sh -euc '
	qemu-system-aarch64 -M virt,gic-version=3,dumpdtb=/tmp/base.dtb -cpu cortex-a55 -smp 1 -m 512M \
		-nodefaults -no-user-config -nic none -display none
	dtc -I dtb -O dts -o /out/base.dts /tmp/base.dtb 2> /dev/null
	{ qemu-system-aarch64 --version | head -n 1; dtc --version; python3 --version; } > /out/tools.txt
' < /dev/null

build_flash() {
	docker run $SANDBOX --env=PYTHONDONTWRITEBYTECODE=1 --cpus=1 --memory=1g --tmpfs /tmp:rw,size=200m \
		-v "$HERE:/harness:ro" -v "$default:/snap/default:ro" -v "$observer:/snap/observer:ro" -v "$out/flash:/out" \
		--entrypoint nice "$tools" -n 19 python3 -I /harness/build_flash.py \
		--system-a "/snap/$2/images/system-cannoli-base.sqfs" --system-b "/snap/$3/images/system-cannoli-base.sqfs" \
		${4:-} --out "/out/$1.img" < /dev/null
}

echo "== flash images"
build_flash flashA default observer
build_flash flashB observer default
build_flash flashC-bitflip-system_a default observer "--flip-bit-in-a 1048576"
check_cap "$out" "$max_mb"

new_nonce() {
	value=$(od -An -N8 -tx1 /dev/urandom | tr -d ' \n') || return 1
	case $value in
	*[!0-9a-f]*) return 1 ;;
	esac
	[ "${#value}" -eq 16 ] || return 1
	printf '%s\n' "$value"
}

start_scenario() {
	nonce=$(new_nonce) || die "cannot generate a nonce for $1"
	printf '%s\t%s\n' "$1" "$nonce" >> "$out/nonces.tsv" || die "cannot record the nonce of $1"
	mkdir "$out/runs/$1" || die "cannot create the run directory of $1"
}

run_scenario() {
	docker run $SANDBOX --env=PYTHONDONTWRITEBYTECODE=1 --cpus=2 --memory=1500m --tmpfs /tmp:rw,size=256m \
		-v "$HERE:/harness:ro" -v "$4:/kernel/Image:ro" -v "$out/flash/$2.img:/flash.img:ro" \
		-v "$3/initramfs_inc_data:/initramfs:ro" -v "$out/dtb/base.dts:/base.dts:ro" -v "$out/runs/$1:/out" \
		--entrypoint nice "$tools" -n 19 python3 -I /harness/vm.py \
		--scenarios /harness/scenarios.tsv --name "$1" --nonce "$nonce" --timeout "$timeout" \
		--kernel /kernel/Image --initramfs /initramfs --flash /flash.img --base-dts /base.dts \
		--work /tmp --out /out < /dev/null
}

echo "== scenarios"
: > "$out/nonces.tsv"
header=1
ran=0
while IFS=$tab read -r name flash snapshot _ _ _ _ _ variant _ _; do
	[ -z "$header" ] || { header=; continue; }
	[ -z "$only" ] || [ "$only" = "$name" ] || continue
	[ -f "$out/flash/$flash.img" ] || die "scenario $name needs flash image $flash, which was not built"
	snapshot_path=$(snapshot_dir "$snapshot") || exit 1
	kernel_path=$(kernel_file "$variant") || exit 1
	ran=$((ran + 1))
	start_scenario "$name"
	run_scenario "$name" "$flash" "$snapshot_path" "$kernel_path" || {
		echo "container for $name failed" >&2
		failed=1
	}
done < "$HERE/scenarios.tsv"
[ "$ran" -gt 0 ] || die "no scenario matches --only $only"
if [ -z "$only" ] && [ "$ran" -ne "$EXPECTED_SCENARIOS" ]; then
	echo "$ran scenarios ran, a full run needs $EXPECTED_SCENARIOS" >&2
	failed=1
fi
check_cap "$out" "$max_mb"

check_args="--scenarios /harness/scenarios.tsv --runs /out/runs --inputs /out/inputs --nonces /out/nonces.tsv --flash /out/flash --dtb /out/dtb --not-before $started"
[ "$guard_userdata" = 0 ] || check_args="$check_args --guard-userdata"

harness_python() {
	script=$1
	shift
	docker run $SANDBOX --env=PYTHONDONTWRITEBYTECODE=1 --cpus=1 --memory=1g --tmpfs /tmp:rw,size=192m \
		-v "$HERE:/harness:ro" -v "$out:/out:ro" \
		--entrypoint nice "$tools" -n 19 python3 -I "/harness/$script" "$@" < /dev/null
}

selftest_passed() {
	[ "$(tail -n 1 "$1")" = "0 $2 failures" ] || {
		echo "the self-test in $1 did not end with '0 $2 failures'" >&2
		failed=1
	}
}

partial_verdict_passed() {
	expected_tail=$(printf '%s\n%s' \
		"1 of 1 selected scenarios passed, $((EXPECTED_SCENARIOS - 1)) not selected" \
		"PARTIAL: only $only was checked, this does not verify the matrix")
	[ "$(tail -n 2 "$out/summary.txt")" = "$expected_tail" ] || return 1
	awk -v prefix="PASS $only (" 'index($0, prefix) == 1 { count++ } END { exit count != 1 }' "$out/summary.txt"
}

echo "== verdicts"
verdict_status=0
if [ -n "$only" ]; then
	harness_python check_log.py $check_args --only "$only" > "$out/summary.txt" || verdict_status=$?
	wanted_status=$EXIT_PARTIAL
else
	harness_python check_log.py $check_args > "$out/summary.txt" || verdict_status=$?
	wanted_status=0
fi
cat "$out/summary.txt"
[ "$verdict_status" -eq "$wanted_status" ] || failed=1

if [ -n "$only" ]; then
	partial_verdict_passed || {
		echo "the verdict is not '1 of 1 selected scenarios passed' for $only followed by the PARTIAL line" >&2
		failed=1
	}
else
	[ "$(tail -n 1 "$out/summary.txt")" = "$EXPECTED_SCENARIOS of $EXPECTED_SCENARIOS scenarios passed" ] || {
		echo "the verdict is not $EXPECTED_SCENARIOS of $EXPECTED_SCENARIOS scenarios passed" >&2
		failed=1
	}
	echo "== checker self-test on mutated copies of this run's evidence"
	harness_python check_log_test.py $check_args > "$out/selftest.txt" || failed=1
	tail -n 1 "$out/selftest.txt"
	grep '^FAIL' "$out/selftest.txt" || true
	selftest_passed "$out/selftest.txt" "checker self-test"
	echo "== harness self-test on copies of the harness and the scenario table"
	harness_python lab_test.py > "$out/selftest-lab.txt" || failed=1
	tail -n 1 "$out/selftest-lab.txt"
	grep '^FAIL' "$out/selftest-lab.txt" || true
	selftest_passed "$out/selftest-lab.txt" "harness test"
fi

echo "== harness recheck after the verdicts"
harness_python check_log.py $check_args --harness-only > "$out/harness-recheck.txt" || failed=1
cat "$out/harness-recheck.txt"
harness_recheck_passed "$out/harness-recheck.txt" || {
	echo "the harness recheck did not report that the harness files still match the recorded hashes" >&2
	failed=1
}

finished_utc=$(utc_now)
echo "finished $finished_utc" >> "$out/host.txt"
[ "$failed" -eq 0 ] || exit 1
if [ -n "$only" ]; then
	echo "RESULT: PARTIAL (only $only was run and passed; the other scenarios and the self-tests did not run, this is not a verification; details in $out)"
	outcome=partial
	exit 3
fi
echo "RESULT: PASS (details in $out)"
outcome=pass
exit 0
