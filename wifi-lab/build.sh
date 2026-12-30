#!/bin/bash
set -euo pipefail
repo=$PWD
work=$(mktemp -d)
out=$repo/kit
mkdir -p "$out"
sudo apt-get update -qq
sudo apt-get install -y -qq build-essential pkg-config libnl-3-dev libnl-genl-3-dev libnl-route-3-dev libssl-dev >/dev/null
cd "$work"
fetch() { curl -fsSL --retry 3 --retry-all-errors --connect-timeout 15 --max-time 60 -o "$3" "$2"; echo "$1  $3" | sha256sum -c -; }
fetch 912ea06f74e30a8e36fbb68064d6cdff218d8d591db0fc5d75dee6c81ac7fc0a https://w1.fi/releases/wpa_supplicant-2.11.tar.gz wpa.tar.gz
fetch 2b3facb632fd4f65e32f4bf82a76b4b72c501f995a4f62e330219fe7aed1747a https://w1.fi/releases/hostapd-2.11.tar.gz hostapd.tar.gz
fetch 3311dff32e746499f4df0d5df04d7eb396382d7e108bb9250e7b519b837043a4 https://busybox.net/downloads/busybox-1.37.0.tar.bz2 busybox.tar.bz2
br=https://gitlab.com/buildroot.org/buildroot/-/raw/2026.02.3/package/busybox
fetch c350d0150bb7feb3231fc6c1b07e05443cb416fc2413d8cb3c756e8ff13cf3b2 $br/busybox.config busybox.config
fetch 76839067af78d35e0c1bdb8e3e45982e882a47bc3f605d91340fb5be6ed74aee $br/udhcpc.script "$out/udhcpc.script"
for f in wpa.tar.gz hostapd.tar.gz busybox.tar.bz2; do tar -xf $f; done
cd "$work/wpa_supplicant-2.11/wpa_supplicant"
sed -e 's/^#\(CONFIG_DPP\|CONFIG_SAE\|CONFIG_SAE_PK\|CONFIG_OWE\|CONFIG_SUITEB\|CONFIG_SUITEB192\|CONFIG_LIBNL32\|CONFIG_INTERNAL_LIBTOMMATH\)/\1/' \
	-e 's/^\(CONFIG_DRIVER_WEXT\|CONFIG_DRIVER_WIRED\|CONFIG_MACSEC\|CONFIG_DRIVER_MACSEC\|CONFIG_IBSS_RSN\|CONFIG_EAP\|CONFIG_IEEE8021X_EAPOL\|CONFIG_FILS\|CONFIG_HS20\|CONFIG_INTERWORKING\|CONFIG_AP\|CONFIG_P2P\|CONFIG_WIFI_DISPLAY\|CONFIG_MESH\|CONFIG_WPS\|CONFIG_CTRL_IFACE_DBUS\|CONFIG_DEBUG_SYSLOG\|CONFIG_SMARTCARD\)/#\1/' \
	-e 's/#\(CONFIG_TLS=openssl\)/\1/' defconfig >.config
make -s -j1 wpa_supplicant wpa_cli >"$work/wpa.txt" 2>&1 || { tail -20 "$work/wpa.txt"; exit 1; }
cp wpa_supplicant wpa_cli "$out/"
cd "$work/hostapd-2.11/hostapd"
printf '%s\n' CONFIG_DRIVER_NL80211=y CONFIG_LIBNL32=y CONFIG_IEEE80211N=y CONFIG_IEEE80211AC=y CONFIG_IEEE80211W=y CONFIG_SAE=y CONFIG_PKCS12=y CONFIG_DEBUG_FILE=y >.config
make -s -j1 hostapd hostapd_cli >"$work/hostapd.txt" 2>&1 || { tail -20 "$work/hostapd.txt"; exit 1; }
cp hostapd hostapd_cli "$out/"
cd "$work/busybox-1.37.0"
sed 's/^CONFIG_TC=y/# CONFIG_TC is not set/' ../busybox.config >.config
(yes "" || true) | make oldconfig >/dev/null
make -s -j1 busybox >"$work/busybox.txt" 2>&1 || { tail -20 "$work/busybox.txt"; exit 1; }
cp busybox "$out/"
cp "$repo"/wifi-lab/variants/S41-* "$out/"
cp "$repo"/wifi-lab/variants/recover-* "$out/"
cp /usr/bin/dash "$out/opendot-watchdog"
chmod u+w "$out/opendot-watchdog"
printf 'network lost for' >>"$out/opendot-watchdog"
ls -l "$out"
