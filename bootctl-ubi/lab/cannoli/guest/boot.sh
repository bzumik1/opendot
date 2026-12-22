#!/bin/sh
export PATH=/bin:/sbin:/usr/bin:/usr/sbin:/lab
mode=$1
if [ ! -r "/lab/$mode.sh" ]; then
	echo "LAB FAILED unknown mode $mode"
	exit 1
fi
echo "LAB mode $mode $(uname -r)"
sh "/lab/$mode.sh" || echo "LAB FAILED $mode"
