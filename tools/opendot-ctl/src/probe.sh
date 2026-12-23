#!/bin/sh
echo
echo opendot-report 1
one() { [ -r "$2" ] && printf '%s %s\n' "$1" "$(head -c 512 "$2" | tr '\000\r\n\t' '    ')"; }
raw() { [ -r "$2" ] && printf '%s %s\n' "$1" "$(head -c 64 "$2" | hexdump -v -e '1/1 "%02x"')"; }
last() { grep ' opendot-agent: ' /var/log/messages 2> /dev/null | sed -n "s/.* $1: //p" | tail -n 1; }
printf 'kernel %s\n' "$(uname -r)"
one board /sys/firmware/devicetree/base/compatible
for p in slot boot-reason trial fail-count record-seq uboot el fit-sha256; do
  raw "boot.$p" "/sys/firmware/devicetree/base/chosen/opendot,$p"
done
[ -r /etc/opendot/running-system ] && while read -r k v; do
  case $k in slot | slot-policy | bytes | sha256) printf 'system.%s %s\n' "$k" "$v" ;; esac
done < /etc/opendot/running-system
one guard /sys/class/ubi/opendot_guard
printf 'i2c %s\n' "$(cat /sys/bus/i2c/devices/*/name 2> /dev/null | sort -u | tr '\n' ' ')"
if [ -r /sys/class/net/wlan0/operstate ]; then one wifi /sys/class/net/wlan0/operstate; else echo wifi absent; fi
if [ -s /etc/opendot/api.key ]; then echo key present; else echo key absent; fi
if [ -e /run/opendot/reachable ]; then echo reachable yes; else echo reachable no; fi
[ -x /usr/sbin/opendot-agent-supervise ] && printf 'service %s\n' "$(/usr/sbin/opendot-agent-supervise ready 2> /dev/null || echo down)"
command -v opendot-agent > /dev/null && printf 'agent %s\n' "$(opendot-agent status 2> /dev/null | tr '\n' ' ')"
command -v opendot-peripherals > /dev/null && printf 'inventory %s\n' "$(opendot-peripherals inventory 2> /dev/null | tr '\n' ' ')"
printf 'log.microphone %s\n' "$(last microphone)"
printf 'log.ring %s\n' "$(last ring)"
echo end opendot-report
