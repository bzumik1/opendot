# shellcheck shell=bash
set -euo pipefail
umask 077
ulimit -c 0
[[ $PWD != *[,:]* && $(stat -c %a .) == 700 && $PWD == /*/oncecore.???????? && $(pwd -P) == "$PWD" ]]
[[ $(df -Pm . | awk 'END{print $4}') -gt 9728 ]]
export TMPDIR=$PWD
image=ghcr.io/home-assistant/home-assistant:2026.12.2@sha256:03c0f60f78b6957be16883a996aca11ba3b8bb9cdde4110e6f926a85cdcb2c6d
docker info --format '{{.SecurityOptions}}' | grep -w name=rootless >/dev/null
run=$(mktemp -d "$PWD/trial.XXXXXXXX")
[[ $(realpath "$run") == "$run" ]]
case_name=${1-}
control=0
if [[ $case_name == tapstop ]]; then control=1; case_name=tapmute; fi
[[ $# -le 1 ]]
case "$case_name" in
    "") ;;
    speech|reverse|silence|tap|tapfast|tapmute) [[ -f speech.whl ]] ;;
    *) exit 2 ;;
esac
mkdir "$run/tmp"
mounts=()
worker=
cleanup() {
    if [[ -n $worker ]]; then
        touch "$run/stop"
        wait "$worker" || :
    fi
    rm -rf -- "$run/tmp" "$run/private" "$run/exchange" "$run/stimulus" "$run/speech.wav" "$run/wheel"
}
trap cleanup EXIT
if [[ -n $case_name ]]; then
    mkdir "$run"/{stimulus,exchange}
    bash src/tools/oncecore/host.sh "$run" "$case_name"
    bash src/tools/oncecore/host.sh "$run" &
    worker=$!
    mounts=(--mount "type=bind,src=$run/stimulus,dst=/stimulus,readonly"
            --mount "type=bind,src=$run/exchange,dst=/exchange")
fi
rc=0
nice -n 19 docker run --stop-timeout 5 --rm --init --pull never --cidfile "$run/cid" --network none --dns 127.0.0.1 \
    -e ONCECORE_CONTROL="$control" -e ONCECORE_CASE="$case_name" "${mounts[@]}" \
    --read-only --cap-drop ALL --security-opt no-new-privileges --ulimit core=0 --log-driver none \
    --mount "type=bind,src=$run/tmp,dst=/tmp" --mount "type=bind,src=$PWD/fixture,dst=/fixture,readonly" \
    --mount "type=bind,src=$PWD/src/tools,dst=/tools,readonly" \
    -e PYTHONDONTWRITEBYTECODE=1 -e HOME=/tmp -e TMPDIR=/tmp -e OPENBLAS_NUM_THREADS=1 -e OMP_NUM_THREADS=1 \
    --workdir /tmp --entrypoint nice "$image" -n 19 timeout -k 5 240 python3 /tools/oncecore/check.py >"$run/private" 2>&1 || rc=$?
grep -Ex 'seconds [a-z]+ [0-9]+[.][0-9]+|entities restored [0-9]+|satellite (absent|unavailable|available)|verified [a-z]+|frames [0-9]+|passed|(normal|disconnect) supervisor=[0-9-]+ child=[0-9-]+ writes=[0-9]+ evidence_refusal=[01] kernel=[01] ready=[01] restored=[01] order=[01]' "$run/private" || :
if [[ $rc != 0 ]]; then exit "$rc"; fi
grep -qx passed "$run/private"
if [[ $case_name == tapmute ]]; then
    [[ ! -e $run/exchange/request && ! -e $run/decoded && ! -e $run/silent ]]
    touch "$run/stop"
    wait "$worker"
    worker=
fi
if [[ -n $worker ]]; then
    wait "$worker"
    worker=
    if [[ $case_name == tap || $case_name == tapfast ]]; then
        cmp -s "$run/exchange/filtered" "$run/exchange/request"
    else
        cmp -s "$run/stimulus/input" "$run/exchange/request"
    fi
    if [[ $case_name == silence ]]; then
        [[ -f $run/silent && ! -e $run/decoded && ! -s $run/exchange/result ]]
    else
        [[ -f $run/decoded && ! -e $run/silent ]]
    fi
    echo "verified transport and worker"
fi
