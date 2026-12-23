# shellcheck shell=sh
set -u
chosen=/sys/firmware/devicetree/base/chosen
fail() {
	echo "LAB FAILED system: $*"
	exit 1
}
mount -t tmpfs -o mode=0755 tmpfs /run
mount -t tmpfs tmpfs /tmp
mkdir -p /run/opendot /etc/opendot
ip link set lo name wlan0
ifconfig wlan0 127.0.0.1 up
route add default dev wlan0
slot=$(tr -d '\0' < "$chosen/opendot,slot")
case $slot in
a) boot=7 system=9 ;;
b) boot=8 system=10 ;;
*) fail "slot $slot" ;;
esac
ctl attach || fail "attach"
ctl fit "$boot" > /tmp/fit.out || fail "no FIT in boot_$slot"
read -r _ fit_sha _ < /tmp/fit.out
chosen_sha=$(od -An -v -tx1 "$chosen/opendot,fit-sha256" | tr -d ' \n')
[ "$fit_sha" = "$chosen_sha" ] || fail "FIT $fit_sha is not the chosen $chosen_sha"
sed 1d /tmp/fit.out > /etc/opendot/system.manifest
bytes=$(sed -n 's/^bytes //p' /etc/opendot/system.manifest)
sha=$(sed -n 's/^sha256 //p' /etc/opendot/system.manifest)
digest=$(dd if="/dev/ubi0_$system" bs=4096 count=$((bytes / 4096)) 2> /dev/null | sha256sum)
[ "${digest%% *}" = "$sha" ] || fail "system_$slot does not match its manifest"
read -r boot_id < /proc/sys/kernel/random/boot_id
printf 'format 1\nboot-id %s\nslot %s\nslot-policy uboot\nbytes %s\nsha256 %s\n' "$boot_id" "$slot" "$bytes" "$sha" \
	> /etc/opendot/running-system.new
chmod 0444 /etc/opendot/running-system.new
mv /etc/opendot/running-system.new /etc/opendot/running-system
mkdir -p /mnt/data
mount -t ubifs -o ro ubi0:userdata /mnt/data || fail "userdata"
cat /mnt/data/techo5-linux/dropbear/dropbear_ed25519_host_key > /etc/dropbear/dropbear_ed25519_host_key
chmod 0600 /etc/dropbear/dropbear_ed25519_host_key
umount /mnt/data
if [ -x /etc/init.d/S42opendot-data ]; then
	cat /dev/kmsg < /dev/null | while IFS= read -r line; do
		case $line in
		*"opendot-data: "*) echo "LAB kmsg $line" ;;
		esac
	done &
	/etc/init.d/S42opendot-data start > /tmp/s42.out 2>&1
fi
sh /etc/init.d/S45opendot-ota start > /tmp/s45.out 2>&1
dropbear -s -j -k -E -r /etc/dropbear/dropbear_ed25519_host_key -p 127.0.0.1:22 2> /run/dropbear.log
setsid /lab/wpa_supplicant > /dev/null 2>&1 < /dev/null &
setsid /lab/udhcpc > /dev/null 2>&1 < /dev/null &
/usr/sbin/opendot-watchdogd
sh /etc/init.d/S99opendot-boot start
echo "LAB system up slot=$slot boot=$boot_id fit=$fit_sha"
exec ctl mux
