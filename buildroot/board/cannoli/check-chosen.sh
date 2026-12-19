#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu

DTB=$1

fail() {
	echo "check-chosen: $*" >&2
	exit 1
}

dtc -q -I dtb -O dts -o /dev/null "$DTB" || fail "$DTB does not parse"
nodes=$(fdtget -l "$DTB" /) || fail "the nodes of $DTB cannot be listed"
found=$(printf '%s\n' "$nodes" | awk '/^chosen(@|$)/ { printf "%s ", $0 }')
[ "$found" = "chosen " ] || fail "$DTB does not have exactly one /chosen: $found"
props=$(fdtget -p "$DTB" /chosen) || fail "/chosen of $DTB cannot be listed"
[ -n "$props" ] || fail "/chosen of $DTB has no properties"
bad=$(printf '%s\n' "$props" | awk '/^opendot,/ { printf "%s ", $0 }')
[ -z "$bad" ] || fail "/chosen of $DTB has properties that only U-Boot may set: $bad"
echo "check-chosen: /chosen of $DTB has no opendot,* property"
