#!/bin/sh
set -eu
lab=$(cd "$(dirname "$0")" && pwd)
cfg=${1:?usage: check-net-config.sh DOTCONFIG}
[ -s "$cfg" ] || { echo "no kernel config $cfg" >&2; exit 1; }
bad=0
while IFS= read -r line; do
	case $line in
	CONFIG_LOCALVERSION=*) continue ;;
	esac
	grep -qxF "$line" "$cfg" || { echo "missing $line"; bad=1; }
done < "$lab/kernel.config"
while IFS= read -r line; do
	grep -qxF "$line" "$cfg" || { echo "missing $line"; bad=1; }
done < "$lab/kernel-net.config"
forbidden='NETDEVICES|NET_CORE|ETHERNET|NET_VENDOR_[A-Z0-9_]+|PHYLIB|PHYLINK|MDIO[A-Z0-9_]*|WLAN|WIRELESS|CFG80211|MAC80211|RFKILL|BT|NFC|CAN|WAN|ATM|HAMRADIO|TUN|VETH|DUMMY|IFB|MACVLAN|MACSEC|BONDING|WIREGUARD|PPP|SLIP|NETCONSOLE|NETPOLL|VIRTIO|VIRTIO_[A-Z0-9_]+|USB_SUPPORT|USB|USB_COMMON|USB_GADGET|PCI|MODULES|IPV6|NETFILTER|BRIDGE|VLAN_8021Q|PACKET|XFRM'
if found=$(grep -E "^CONFIG_($forbidden)=" "$cfg"); then
	echo "forbidden in the pair kernel:"
	echo "$found"
	bad=1
fi
if found=$(grep -E '^CONFIG_[A-Z0-9_]+=m$' "$cfg"); then
	echo "modules:"
	echo "$found"
	bad=1
fi
[ "$bad" = 0 ] || exit 1
echo "pair kernel config ok: $cfg"
