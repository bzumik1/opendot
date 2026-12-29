#!/bin/sh
set -eu
image=${ALOOP_IMAGE:?}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp "$1" "$work/source.tar.gz"
(cd "$work" && echo '912ea06f74e30a8e36fbb68064d6cdff218d8d591db0fc5d75dee6c81ac7fc0a  source.tar.gz' | sha256sum -c -)
cargo test --locked -p opendot-peripherals --features improv-store --lib --no-run --message-format=json >"$work/build"
testbin=$(python3 -c 'import json,sys
exe, = [r["executable"] for r in map(json.loads,sys.stdin) if r.get("executable") and r["profile"]["test"]]
print(exe)' <"$work/build")
cargo build --locked -p opendot-agent --message-format=json >"$work/agent-build"
agent=$(python3 -c 'import json,sys
exe, = [r["executable"] for r in map(json.loads,sys.stdin) if r.get("executable") and r["target"]["name"]=="opendot-agent"]
print(exe)' <"$work/agent-build")
user=$(id -u):$(id -g)
if docker info --format "{{json .SecurityOptions}}" | grep -q rootless; then user=0:0; fi
docker run --rm --network none --cap-drop ALL --security-opt=no-new-privileges \
    --user "$user" -v "$work:/build" -w /build "$image" sh -euc '
tar --no-same-owner -xzf source.tar.gz
cd wpa_supplicant-2.11/wpa_supplicant
printf "%s\n" CONFIG_DRIVER_NONE=y CONFIG_CTRL_IFACE=y CONFIG_BACKEND=file CONFIG_TLS=openssl CONFIG_SAE=y >.config
make -s -j4 wpa_supplicant wpa_cli > /build/log || { tail /build/log; exit 1; }
cp wpa_cli /build/
cp wpa_supplicant /build/wpa'
sh tools/wifi-config-cases.sh "$work/cases"
sed 's/^run) run ;;$/*) runtime_matches_file ;;/' buildroot/board/cannoli/rootfs-overlay/usr/sbin/opendot-wifi-recover >"$work/compare"
grep -qxF '*) runtime_matches_file ;;' "$work/compare"
docker run --rm --network none --cap-drop ALL --cap-add NET_RAW --read-only --tmpfs /run --tmpfs /tmp \
    --security-opt=no-new-privileges -v "$work/wpa:/wpa:ro" -v "$work/wpa_cli:/usr/bin/wpa_cli:ro" \
    -v "$work/cases:/cases:ro" -v "$work/compare:/compare:ro" "$image" sh -euc '
export OPENDOT_WIFI_RUN=/run/client OPENDOT_WIFI_CTRL=/run/ctrl OPENDOT_WIFI_IFACE=lo
export OPENDOT_PROC=/run/proc OPENDOT_KMSG=/dev/null
mkdir -p /run/client /run/proc
echo 100.00 >/run/proc/uptime
differences=0
different() {
    differences=$((differences + 1))
    echo "$1"
}
for file in /cases/*.conf; do
    name=${file##*/}
    name=${name%.conf}
    accepted=1
    /wpa -B -i lo -D none -c "$file" >/run/log 2>&1 || accepted=0
    if [ "$accepted" = 0 ]; then
        echo ctrl_interface=/run/ctrl >/run/other.conf
        grep -a "^network" "$file" | sed "s/.*/network={\nssid=\"a\"\n}/" >>/run/other.conf
        /wpa -B -i lo -D none -c /run/other.conf >/run/log 2>&1
    fi
    wpa_cli -p /run/ctrl -i lo list_networks | tail -n +2 | sed "s/\[CURRENT\]//" >/run/rows
    cp "$file" /run/client/wpa_supplicant.conf
    compared=0
    sh /compare || compared=$?
    case $compared in 0) compared=match ;; 1) compared=differ ;; 3) compared=unreadable ;; esac
    expected=$(cat "/cases/$name.compared")
    [ "$compared" = "$expected" ] || different "$name: the comparison returns $compared instead of $expected"
    if [ -e "/cases/$name.list" ]; then
        [ "$accepted" = 1 ] || different "$name: wpa_supplicant refuses the file"
        cmp -s /run/rows "/cases/$name.list" || different "$name: wpa_supplicant lists other networks"
    else
        [ "$accepted" = 0 ] || different "$name: wpa_supplicant accepts the file"
    fi
    wpa_cli -p /run/ctrl -i lo terminate >/dev/null
    for i in $(seq 1 100); do
        [ -S /run/ctrl/lo ] || break
        sleep 0.02
    done
    test ! -S /run/ctrl/lo
done
test "$differences" = 0
echo "$(ls /cases/*.conf | wc -l) configuration files read alike"'
docker run --rm --network none --cap-drop ALL --cap-add NET_RAW --read-only --tmpfs /run --tmpfs /tmp \
    --security-opt=no-new-privileges --init -v "$work/wpa:/wpa:ro" -v "$work/wpa_cli:/usr/bin/wpa_cli:ro" \
    -v "$PWD/tools/improv-probe/damage.py:/damage.py:ro" \
    -v "$PWD/buildroot/board/cannoli/rootfs-overlay/usr/sbin/opendot-wifi-recover:/recover:ro" \
    "$image" sh -c 'ln -s "$(command -v busybox)" /run/awk
        PATH=/run:$PATH exec python3 -I /damage.py /recover "$(nproc)"'
printf 'improv\n' >"$work/marker"
sed 's/^run) run ;;$/*) step ;;/' buildroot/board/cannoli/rootfs-overlay/usr/sbin/opendot-wifi-recover >"$work/check"
grep -qxF '*) step ;;' "$work/check"
docker run --rm --network none --cap-drop ALL --cap-add NET_RAW --read-only --tmpfs /run --tmpfs /tmp \
    --tmpfs /data --tmpfs /etc/wpa_supplicant -v "$agent:/usr/bin/opendot-agent:ro" \
    --security-opt=no-new-privileges -v "$work/wpa:/wpa:ro" -v "$testbin:/test:ro" \
    -v "$work/wpa_cli:/usr/bin/wpa_cli:ro" \
    -v "$work/check:/check:ro" \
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
export OPENDOT_WIFI_RUN=/run/client OPENDOT_WIFI_CTRL=/run/ctrl OPENDOT_WIFI_IFACE=lo
export OPENDOT_PROC=/run/proc OPENDOT_KMSG=/dev/null OPENDOT_KILL=false
mkdir -p /run/proc/10 /run/proc/11 /run/proc/12
echo 100.00 > /run/proc/uptime
echo opendot-watchdo >/run/proc/10/comm
echo "network lost for" >/run/proc/10/exe
echo wpa_supplicant >/run/proc/11/comm
echo 11 >/run/client/wpa_supplicant.pid
echo udhcpc >/run/proc/12/comm
echo 12 >/run/client/udhcpc.pid
touch /run/crash
/test --ignored --exact improv::wifi::tests::driver_none >/run/crashlog &
trial=$!
for i in $(seq 1 100); do
    [ ! -f /run/selected ] || break
    sleep 0.05
done
test -f /run/selected
sh /check
test -f /run/client/improv-restore
kill -KILL "$trial"
status=0
wait "$trial" || status=$?
test "$status" = 137
wpa_cli -p /run/ctrl -i lo list_networks | grep -q "lab.*CURRENT"
sh /check
test ! -e /run/client/improv-restore
test -f /run/client/improv-renew
wpa_cli -p /run/ctrl -i lo list_networks > /run/restored
test "$(wc -l </run/restored)" = 3
grep -q "before" /run/restored
if grep -q "before.*DISABLED" /run/restored; then exit 1; fi
grep -q "off.*DISABLED" /run/restored
echo "SIGKILL recovery passed"
touch /run/commit
/test --ignored --exact improv::wifi::tests::driver_none >/run/result || { cat /run/result; exit 1; }
grep -q "^test result: ok. 1 passed;" /run/result
echo "Single active profile after commit passed"
cmp /run/conf /run/original
if grep -q abcdefgh /run/log; then exit 1; fi
wpa_cli -p /run/ctrl -i lo terminate >/dev/null
for i in $(seq 1 100); do
    [ -S /run/ctrl/lo ] || break
    sleep 0.05
done
test ! -S /run/ctrl/lo
printf "%s\n" ctrl_interface=DIR=/run/ctrl update_config=0 >/run/empty.conf
cp /run/empty.conf /run/empty.original
/wpa -B -i lo -D none -c /run/empty.conf >>/run/log
/test --ignored --exact improv::wifi::tests::driver_none >/run/result || { cat /run/result; exit 1; }
grep -q "^test result: ok. 1 passed;" /run/result
test ! -e /run/client/improv-restore
test ! -e /run/client/improv-renew
cmp /run/empty.conf /run/empty.original
if grep -q abcdefgh /run/log; then exit 1; fi
echo "Empty configuration trial and commit passed"
mkdir -m 700 /run/profiles
for POINT in 1 2 3 4; do
    export POINT
    status=0
    /test --ignored --exact improv::store::tests::interrupted_write >/run/interrupted || status=$?
    test "$status" = 76
    REOPEN=1 /test --ignored --exact improv::store::tests::interrupted_write >/run/reopen
    grep -q "^test result: ok. 1 passed;" /run/reopen
    expected=lab
    if [ "$POINT" = 4 ]; then expected=after; fi
    python3 - "$expected" <<"PY"
import hashlib, pathlib, sys
ssid = sys.argv[1].encode()
key = b"abcdefgh" if ssid == b"lab" else b"special\"#phrase"
profile = pathlib.Path("/run/profiles/wpa_supplicant.conf").read_bytes()
psk = hashlib.pbkdf2_hmac("sha1", key, ssid, 4096, 32).hex().encode()
if key in profile or (b"psk=" + psk) not in profile.splitlines():
    sys.exit(1)
PY
    /wpa -i lo -D none -c /run/profiles/wpa_supplicant.conf >/run/profile-log 2>&1 &
    pid=$!
    for i in $(seq 1 100); do
        [ ! -S /run/wpa_supplicant/lo ] || break
        sleep 0.05
    done
    wpa_cli -p /run/wpa_supplicant -i lo list_networks >/run/list
    test "$(wc -l </run/list)" = 2
    test "$(tail -1 /run/list | cut -f2)" = "$expected"
    wpa_cli -p /run/wpa_supplicant -i lo terminate >/dev/null
    wait "$pid"
    echo "Store interruption $POINT passed"
done
mkdir -m 700 /run/wifi /data/opendot
chmod 755 /etc/wpa_supplicant
export OPENDOT_WIFI_RUN=/run/wifi OPENDOT_WIFI_CTRL=/run/wpa_supplicant
boot=/etc/wpa_supplicant/wpa_supplicant.conf
runtime=/run/wifi/wpa_supplicant.conf
saved=/data/opendot/wpa_supplicant.conf
printf "%s\n" ctrl_interface=DIR=/run/wpa_supplicant update_config=0 >/run/publication-empty
for EMPTY_PUBLICATION in 0 1; do
    export EMPTY_PUBLICATION
    for POINT in 1 2 3 4 0; do
        if [ "$EMPTY_PUBLICATION" = 1 ]; then
            rm -f "$boot" "$runtime" "$saved" "$saved.prev" /run/wifi/*.pid
        fi
        status=0
        /test --ignored --exact improv::store::publication::tests::interruption >/run/publog || status=$?
        if [ "$POINT" = 0 ]; then
            test "$status" = 0
            grep -q "^test result: ok. 1 passed;" /run/publog
            marker=/run/wifi/improv-restore
            test ! -e /run/wifi/improv-publish
        else
            test "$status" = 76
            marker=/run/wifi/improv-publish
            test ! -e /run/wifi/improv-restore
        fi
        test -f "$marker"
        test ! -s "$marker"
        test ! -e /run/wifi/improv-renew
        if [ "$EMPTY_PUBLICATION" = 1 ]; then
            case "$POINT" in
                1) test ! -e "$saved"; test ! -e "$boot"; cmp -s "$runtime" /run/publication-empty ;;
                2) test -f "$saved"; test ! -e "$boot"; cmp -s "$runtime" /run/publication-empty ;;
                3) cmp -s "$boot" "$saved"; cmp -s "$runtime" /run/publication-empty ;;
                4|0) cmp -s "$boot" "$saved"; cmp -s "$runtime" "$saved" ;;
            esac
        elif [ "$POINT" = 3 ]; then
            cmp -s "$boot" "$saved"
            if cmp -s "$runtime" "$saved"; then exit 1; fi
        fi
        cp /run/client/*.pid /run/wifi/
        /wpa -i lo -D none -c "$runtime" >/run/profile-log 2>&1 &
        pid=$!
        for i in $(seq 1 100); do
            [ ! -S /run/wpa_supplicant/lo ] || break
            sleep 0.05
        done
        sh /check >/run/publication-recovery 2>&1 || { cat /run/publication-recovery; exit 1; }
        test ! -e /run/wifi/improv-publish
        test ! -e /run/wifi/improv-restore
        test -f /run/wifi/improv-renew
        test ! -s /run/wifi/improv-renew
        wpa_cli -p /run/wpa_supplicant -i lo list_networks >/run/list
        grep -q "^network id" /run/list
        if [ "$EMPTY_PUBLICATION" = 1 ] && [ "$POINT" = 1 ]; then
            test ! -e "$saved"
            test ! -e "$boot"
            cmp -s "$runtime" /run/publication-empty
            test "$(wc -l </run/list)" = 1
        else
            cmp -s "$runtime" "$saved"
            cmp -s "$boot" "$saved"
            expected=after
            if [ "$POINT" = 1 ]; then expected=before; fi
            test "$(wc -l </run/list)" = 2
            test "$(tail -1 /run/list | cut -f2)" = "$expected"
            if grep -Eq "abcdefgh|ijklmnop" "$saved"; then exit 1; fi
        fi
        wpa_cli -p /run/wpa_supplicant -i lo terminate >/dev/null
        wait "$pid"
        if grep -Eq "abcdefgh|ijklmnop|psk=|ssid=" /run/publog /run/profile-log /run/publication-recovery; then exit 1; fi
        rm /run/wifi/improv-renew
        echo "Publication point $POINT (empty runtime start: $EMPTY_PUBLICATION) passed"
    done
done'
