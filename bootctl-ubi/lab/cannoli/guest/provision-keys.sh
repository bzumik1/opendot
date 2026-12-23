# shellcheck shell=sh
set -eu
ctl attach
mount -t ubifs ubi0:userdata /mnt/data
tar -x -f /inputs/bundle.tar -C /mnt/data
sync
ls -l /mnt/data/opendot/ota | wc -l
umount /mnt/data
echo "LAB provision-keys ok"
