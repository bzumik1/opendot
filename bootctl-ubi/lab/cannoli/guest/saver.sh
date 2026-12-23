#!/bin/sh
set -u
number=$1
while :; do
	number=$((number + 1))
	line=0
	while [ "$line" -lt 100 ]; do
		echo "value $number"
		line=$((line + 1))
	done > /tmp/save.new
	if /usr/bin/opendot-data-save room-temp.conf < /tmp/save.new > /tmp/save.out 2>&1; then
		echo "LAB saved $number"
	else
		echo "LAB refused $number $(cat /tmp/save.out)"
		sleep 1
	fi
done > /dev/console
