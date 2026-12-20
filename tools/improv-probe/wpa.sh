#!/bin/sh
set -eu
image=${ALOOP_IMAGE:?}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp "$1" "$work/source.tar.gz"
(cd "$work" && echo '912ea06f74e30a8e36fbb68064d6cdff218d8d591db0fc5d75dee6c81ac7fc0a  source.tar.gz' | sha256sum -c -)
cargo test --locked -p opendot-peripherals --lib --no-run --message-format=json >"$work/build"
testbin=$(python3 -c 'import json,sys
exe, = [r["executable"] for r in map(json.loads,sys.stdin) if r.get("executable") and r["profile"]["test"]]
print(exe)' <"$work/build")
user=$(id -u):$(id -g)
if docker info --format "{{json .SecurityOptions}}" | grep -q rootless; then user=0:0; fi
docker run --rm --network none --cap-drop ALL --security-opt=no-new-privileges \
    --user "$user" -v "$work:/build" -w /build "$image" sh -euc '
tar --no-same-owner -xzf source.tar.gz
cd wpa_supplicant-2.11/wpa_supplicant
printf "%s\n" CONFIG_DRIVER_NONE=y CONFIG_CTRL_IFACE=y CONFIG_BACKEND=file CONFIG_TLS=openssl >.config
make -s -j4 wpa_supplicant > /build/log || { tail /build/log; exit 1; }
cp wpa_supplicant /build/wpa'
printf 'improv\n' >"$work/marker"
docker run --rm --network none --cap-drop ALL --cap-add NET_RAW --read-only --tmpfs /run \
    --security-opt=no-new-privileges -v "$work/wpa:/wpa:ro" -v "$testbin:/test:ro" \
    -v "$work/marker:/lab-marker:ro" "$image" sh -euc '
mkdir -m 700 /run/client
echo "ctrl_interface=/run/ctrl
update_config=0
network={
ssid=\"before\"
key_mgmt=NONE
}
network={
ssid=\"off\"
disabled=1
key_mgmt=NONE
}" >/run/conf
cp /run/conf /run/original
/wpa -B -i lo -D none -c /run/conf >/run/log
/test --ignored --exact improv::wifi::tests::driver_none >/run/result || { cat /run/result; exit 1; }
cat /run/result
grep -q "^test result: ok. 1 passed;" /run/result
test -z "$(ls -A /run/client)"
cmp /run/conf /run/original
if grep -q abcdefgh /run/log; then exit 1; fi'
