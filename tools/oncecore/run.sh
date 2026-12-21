set -euo pipefail
umask 077
ulimit -c 0
[[ $PWD != *[,:]* && $(stat -c %a .) == 700 && $PWD == /*/oncecore.???????? && $(pwd -P) == "$PWD" ]]
[[ $(df -Pm . | awk 'END{print $4}') -gt 9728 ]]
export TMPDIR=$PWD
image=ghcr.io/home-assistant/home-assistant:2026.12.2@sha256:03c0f60f78b6957be16883a996aca11ba3b8bb9cdde4110e6f926a85cdcb2c6d
docker info --format '{{.SecurityOptions}}' | grep -qw name=rootless
run=$(mktemp -d "$PWD/trial.XXXXXXXX")
[[ $(realpath "$run") == "$run" ]]
mkdir "$run/tmp"
trap 'rm -rf -- "$run/tmp" "$run/private"' EXIT
rc=0
nice -n 19 docker run --stop-timeout 5 --rm --init --pull never --cidfile "$run/cid" --network none --dns 127.0.0.1 \
    --read-only --cap-drop ALL --security-opt no-new-privileges --ulimit core=0 --log-driver none \
    --mount "type=bind,src=$run/tmp,dst=/tmp" --mount "type=bind,src=$PWD/fixture,dst=/fixture,readonly" \
    --mount "type=bind,src=$PWD/src/tools,dst=/tools,readonly" \
    -e PYTHONDONTWRITEBYTECODE=1 -e HOME=/tmp -e TMPDIR=/tmp -e OPENBLAS_NUM_THREADS=1 -e OMP_NUM_THREADS=1 \
    --workdir /tmp --entrypoint nice "$image" -n 19 timeout -k 5 240 python3 /tools/oncecore/check.py >"$run/private" 2>&1 || rc=$?
grep -Ex 'seconds [a-z]+ [0-9]+[.][0-9]+|entities restored [0-9]+|satellite (absent|unavailable|available)|verified [a-z]+|frames [0-9]+|passed|normal supervisor=[0-9-]+ child=[0-9-]+ writes=[0-9]+ evidence_refusal=[01] kernel=[01] ready=[01] restored=[01] order=[01]' "$run/private" || :
if [[ $rc == 0 ]]; then grep -qx passed "$run/private"; fi
exit "$rc"
