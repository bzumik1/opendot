#!/bin/bash
set -euo pipefail
variants=$1 group=$2 runs=$3 workers=$4
radios=$((4 * workers))
sudo apt-get update -qq
sudo apt-get install -y -qq iw iproute2 iputils-ping dnsmasq-base wireless-regdb tcpdump libnl-3-200 libnl-genl-3-200 libnl-route-3-200 >/dev/null
sudo update-alternatives --set regulatory.db /lib/firmware/regulatory.db-upstream >/dev/null || echo "no upstream regulatory.db"
sudo modprobe -r mac80211_hwsim 2>/dev/null || true
if ! sudo modprobe mac80211_hwsim radios=$radios; then
	sudo apt-get install -y -qq "linux-modules-extra-$(uname -r)" >/dev/null
fi
sudo modprobe -r mac80211_hwsim 2>/dev/null || true
sudo modprobe -r mac80211 2>/dev/null || true
sudo modprobe -r cfg80211 2>/dev/null || true
sudo modprobe mac80211_hwsim radios=$radios
sudo modprobe bridge
sudo udevadm settle
sudo iw reg set "${COUNTRY:-CZ}"
sleep 1
iw reg get | head -12
sudo dmesg | grep -i -E 'regulatory|cfg80211' | tail -5 || true
for path in /opt/kit /opt/box /opt/script /opt/out; do test ! -e "$path"; done
sudo cp -R kit /opt/kit
sudo mkdir -p /opt/box /opt/script /opt/out /etc/wpa_supplicant
sudo chmod -R a+rx /opt/kit
for name in $(/opt/kit/busybox --list); do sudo ln -sf /opt/kit/busybox "/opt/box/$name"; done
printf '#!/bin/sh\nexec /opt/kit/wpa_supplicant -t -d "$@"\n' | sudo tee /opt/box/wpa_supplicant >/dev/null
sudo chmod 755 /opt/box/wpa_supplicant
sudo ln -sf /opt/kit/wpa_cli /opt/box/wpa_cli
for name in ifconfig route; do [ -e "/usr/sbin/$name" ] || sudo ln -s /opt/kit/busybox "/usr/sbin/$name"; done
sudo install -m 755 /opt/kit/udhcpc.script /opt/script/default.script
sudo touch /etc/init.d/S41wifi
echo "kernel $(uname -r), $(nproc) processors"
sudo COUNTRY="${COUNTRY:-CZ}" python3 -I wifi-lab/lab.py "$variants" "$group" "$runs" "$workers"
