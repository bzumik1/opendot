#!/bin/sh
set -eu
export LC_ALL=C

fail() {
	echo "check-dropbear: $1. Run tools/build-image.sh dropbear-dirclean all." >&2
	exit 1
}

[ -f "$1" ] && [ ! -L "$1" ] && [ -s "$1" ] || fail "no Dropbear at $1"
grep -aqF '(built with MAX_CHANNELS 32)' "$1" || fail "$1 was built without the limit of channels per connection"
