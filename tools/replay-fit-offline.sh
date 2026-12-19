#!/bin/sh
set -eu

usage() {
	echo "usage: $0 CACHE WORK [CPU]" >&2
	echo "CACHE is the local input cache (docs/fit-signatures.md, section 6.1), WORK a new directory outside the repository." >&2
	echo "Builds U-Boot from the commit checked out here and runs all FIT tests on one CPU without network, with a throwaway key on a private tmpfs." >&2
	echo "OPENDOT_DEPLOYED_FIT, OPENDOT_OTHER_SYSTEM, OPENDOT_IMAGE_TRIO and OPENDOT_RUNNING_SYSTEM are passed on to tools/test-load-slot.sh." >&2
	exit 2
}

fail() {
	echo "replay-fit-offline: $*" >&2
	exit 1
}

IMAGE=sha256:03a8af9bcbe26a4166b0777768bc81da1ab9b64d069d4abee28f33c1788837e2

[ $# -eq 2 ] || [ $# -eq 3 ] || usage
repo=$(cd "$(dirname "$0")/.." && pwd)
cache=$(cd "$1" && pwd)
cpu=${3:-0}
deployed=${OPENDOT_DEPLOYED_FIT:-}
other=${OPENDOT_OTHER_SYSTEM:-}
image_trio=${OPENDOT_IMAGE_TRIO:-}
running=${OPENDOT_RUNNING_SYSTEM:-}
for f in "$deployed" "$other" "$running"; do
	case $f in
	'') ;;
	/*) [ -f "$f" ] || fail "$f is not a file" ;;
	*) fail "$f is not an absolute path" ;;
	esac
done
case $image_trio in
'') ;;
/*) [ -d "$image_trio" ] || fail "$image_trio is not a directory" ;;
*) fail "$image_trio is not an absolute path" ;;
esac
[ -z "$(git -C "$repo" status --porcelain)" ] || fail "the checkout has uncommitted changes, and only the commit would be tested"
(cd "$cache" && sha256sum -c --quiet SHA256SUMS) || fail "$cache does not match its SHA256SUMS"
docker image inspect "$IMAGE" >/dev/null 2>&1 || fail "the test container $IMAGE is not loaded; it is in $cache/env/odfit-ci.tar.gz"
mkdir "$2" || fail "WORK must be a new directory"
work=$(cd "$2" && pwd)
case $work/ in
"$repo"/*) rmdir "$work"; fail "WORK must be outside the repository" ;;
esac

mkdir "$work/out" "$work/log"
git clone -q --no-hardlinks --no-checkout "$repo" "$work/src"
git -C "$work/src" checkout -q --detach "$(git -C "$repo" rev-parse HEAD)"
cp -R "$cache/sources" "$work/out/sources"
chmod -R u+w "$work/out/sources"
cat >"$work/run.sh" <<'INNER'
set -eu
umask 077
mkdir /private/tmp
export HOME=/tmp TMPDIR=/private/tmp OPENDOT_JOBS=1 PYTHONPATH=/cache/env/pylibfdt PYTHONDONTWRITEBYTECODE=1
git config --global --add safe.directory '*'
cd /src
echo "commit $(git rev-parse HEAD)"
echo "network interfaces: $(echo /sys/class/net/*)"
echo "keys on: $(stat -f -c %T /private)"
tools/fit-key.sh new /private/key opendot-test --temporary >/log/key.log
crt=/private/key/opendot-test.crt
failed=0
step() {
	log=$1
	shift
	"$@" >"/log/$log" 2>&1 && rc=0 || rc=$?
	echo "$log exit $rc: $(tail -1 "/log/$log")"
	[ "$rc" = 0 ] || failed=1
}
step sandbox-run.log tools/test-sandbox-run.sh
step build.log env OPENDOT_FIT_PUBKEY=$crt OPENDOT_FIT_PUBKEY_SHA256="$(tools/fit-key.sh fingerprint $crt)" tools/build-bootloader.sh /out
[ "$failed" = 0 ] || exit 1
grep '^reused verified' /log/build.log
step fit-signatures.log tools/test-fit-signatures.sh /out /private/key opendot-test
step sign-key.log tools/test-sign-key.sh /out
step cannoli-fit.log tools/test-cannoli-fit.sh /out /private/key opendot-test /cache/bound
step linux-fit-signatures.log tools/test-linux-fit-signatures.sh /out /private/key opendot-test /cache/linux
export OPENDOT_LINUX_FIT=/out/linux-fit-test/signed.itb OPENDOT_TRIO_INPUTS=/cache
step load-slot.log tools/test-load-slot.sh /out /private/key opendot-test
sha256sum /out/u-boot.bin
echo "left in TMPDIR: $(find /private/tmp -mindepth 1 | wc -l)"
kept=$(find /out /log -name 'opendot-test*.key' | wc -l)
echo "throwaway private keys in OUT: $kept"
[ "$kept" = 0 ] || failed=1
[ "$failed" = 0 ]
echo "replay passed"
INNER

container=opendot-replay-$$
trap 'docker rm -f "$container" >/dev/null 2>&1 || true' EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
set --
[ -z "$deployed" ] || set -- "$@" -v "$deployed:/extra/deployed.itb:ro" -e OPENDOT_DEPLOYED_FIT=/extra/deployed.itb
[ -z "$other" ] || set -- "$@" -v "$other:/extra/other.sqfs:ro" -e OPENDOT_OTHER_SYSTEM=/extra/other.sqfs
[ -z "$image_trio" ] || set -- "$@" -v "$image_trio:/extra/trio:ro" -e OPENDOT_IMAGE_TRIO=/extra/trio
[ -z "$running" ] || set -- "$@" -v "$running:/extra/running_system:ro" -e OPENDOT_RUNNING_SYSTEM=/extra/running_system
docker run --rm --name "$container" --network none --ulimit core=1 --tmpfs /private:rw,exec,nosuid,nodev,mode=0700,size=512m \
	-v "$work/src:/src:ro" -v "$work/out:/out" -v "$work/log:/log" -v "$cache:/cache:ro" -v "$work/run.sh:/run.sh:ro" "$@" \
	"$IMAGE" nice -n 19 taskset -c "$cpu" sh /run.sh >"$work/log/replay.log" 2>&1 && rc=0 || rc=$?
cat "$work/log/replay.log"
[ "$rc" = 0 ] && tail -1 "$work/log/replay.log" | grep -qx 'replay passed'
