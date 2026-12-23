# shellcheck shell=sh
set -eu
ctl format
ubiupdatevol /dev/ubi0_9 /inputs/system_a
ubiupdatevol /dev/ubi0_7 /inputs/boot_a
ubiupdatevol /dev/ubi0_10 /inputs/system_b
ubiupdatevol /dev/ubi0_8 /inputs/boot_b
ctl record a "$(cat /inputs/bid_a)" "$(cat /inputs/bid_b)"
ctl unmap-userdata
mount -t ubifs ubi0:userdata /mnt/data
key=/mnt/data/techo5-linux/dropbear/dropbear_ed25519_host_key
mkdir -p "${key%/*}"
dropbearkey -t ed25519 -f "$key" > /tmp/key.out
echo "LAB hostkey $(grep '^ssh-ed25519 ' /tmp/key.out | cut -d' ' -f1,2)"
sync
umount /mnt/data
echo "LAB provision ok"
