#!/bin/sh
set -eu
ip link set lo up
ip link add wlan0 type veth peer name wlan1
ip addr add 192.0.2.7/24 dev wlan0
ip link set wlan1 up
ip link set wlan0 up
ip route add default via 192.0.2.1 dev wlan0
mount -t tmpfs tmpfs /run
awk '$1 == "wlan0" && $2 == "00000000" && $3 == "010200C0"' /proc/net/route | grep -q .
awk '$1 == "wlan0" && $2 == "000200C0"' /proc/net/route | grep -q .
grep -q '^[0-9]* [0-9]* [0-9:]* / /run .* - tmpfs ' /proc/self/mountinfo
echo "namespace ready: wlan0 192.0.2.7/24, default via 192.0.2.1, tmpfs /run"
cd "${IMPROV_BLE_DIR:?}"
exec "$1" --ignored --test-threads=1
