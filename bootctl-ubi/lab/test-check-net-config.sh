#!/bin/sh
set -eu
lab=$(cd "$(dirname "$0")" && pwd)
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
grep -v '^CONFIG_LOCALVERSION=' "$lab/kernel.config" > "$dir/good"
cat "$lab/kernel-net.config" >> "$dir/good"
printf '%s\n' '# CONFIG_PCI is not set' 'CONFIG_BPF=y' 'CONFIG_RPS=y' 'CONFIG_USB_OHCI_LITTLE_ENDIAN=y' >> "$dir/good"
sh "$lab/check-net-config.sh" "$dir/good" > /dev/null
refuse() {
	cp "$dir/good" "$dir/case"
	printf '%s\n' "$2" >> "$dir/case"
	if sh "$lab/check-net-config.sh" "$dir/case" > /dev/null 2>&1; then
		echo "accepted: $1" >&2
		exit 1
	fi
}
dropped() {
	grep -vxF "$2" "$dir/good" > "$dir/case"
	if sh "$lab/check-net-config.sh" "$dir/case" > /dev/null 2>&1; then
		echo "accepted: $1" >&2
		exit 1
	fi
}
for sym in NET INET UNIX MISC_FILESYSTEMS UBIFS_FS; do
	dropped "without $sym" "CONFIG_$sym=y"
done
dropped "without the base config" "CONFIG_MTD_UBI=y"
dropped "without the pair version" 'CONFIG_LOCALVERSION="-ubilab-net"'
refuse "NETDEVICES" CONFIG_NETDEVICES=y
refuse "ETHERNET" CONFIG_ETHERNET=y
refuse "a vendor driver" CONFIG_NET_VENDOR_INTEL=y
refuse "WLAN" CONFIG_WLAN=y
refuse "VIRTIO" CONFIG_VIRTIO=y
refuse "VIRTIO_NET" CONFIG_VIRTIO_NET=y
refuse "VIRTIO_MMIO" CONFIG_VIRTIO_MMIO=y
refuse "PCI" CONFIG_PCI=y
refuse "USB" CONFIG_USB=y
refuse "USB_SUPPORT" CONFIG_USB_SUPPORT=y
refuse "MODULES" CONFIG_MODULES=y
refuse "a module" CONFIG_BLK_DEV_LOOP=m
refuse "IPV6" CONFIG_IPV6=y
refuse "WIRELESS" CONFIG_WIRELESS=y
refuse "PCI_MSI is not forbidden alone but PCI is" CONFIG_PCI=y
dropped "without NETDEVICES off" "# CONFIG_NETDEVICES is not set"
refuse "a second loopback-like device" CONFIG_DUMMY=y
echo "check-net-config.sh: all cases behave"
