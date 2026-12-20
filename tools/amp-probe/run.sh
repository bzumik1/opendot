#!/bin/sh
set -eu
here=$(cd "$(dirname "$0")" && pwd)
patches=$here/../../buildroot/patches/linux
src=linux-6.12.120
hash=$(awk -v tar="$src.tar.xz" '$1=="sha256" && $3==tar { print $2 }' "$patches/linux.hash")
printf '%s  %s\n' "$hash" "$1" | sha256sum --check --status
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
tar -xJf "$1" -C "$work" "$src/sound/soc/codecs/max98396.c" "$src/sound/soc/codecs/max98396.h"
cd "$work/$src"
codec=sound/soc/codecs
extract() {
    sed -n '/^static .* max98396_reset(/,/^#ifdef CONFIG_PM_SLEEP/{ /^#ifdef/!p; }' "$codec/max98396.c"
}
extract | sed 's/max98396_reset/baseline_reset/g; s/max98396_probe/baseline_probe/g' >baseline.inc
patch -s --batch -F0 -p1 <"$patches/0006-asoc-max98396-propagate-initialization-errors.patch"
extract >candidate.inc
sed -n '/^static int max98396_resume(/,/^}/p' "$codec/max98396.c" >>candidate.inc
"${CC:-cc}" -std=gnu11 -Wall -Wextra -Werror -O2 -I. -I"$codec" "$here/test.c" -o test
./test
patch -s --batch -F0 -p1 <"$patches/0007-asoc-max98396-guard-playback-transitions.patch"
sed -n '/^static int max98396_trip(/,/^#define MAX98396_RATES/{ /^#define MAX98396_RATES/!p; }
    /^static int max98396_dac_event(/,/^}/p
    /^static int max98396_mux_get(/,/^}/p
    /^static int max98396_suspend(/,/^}/p
    /^static int max98396_resume(/,/^}/p
    /^static int max98396_mux_put(/,/^}/p' "$codec/max98396.c" >playback.inc
"${CC:-cc}" -std=gnu11 -Wall -Wextra -Werror -Wno-unused-parameter -Wno-sign-compare -O2 -I. -I"$codec" "$here/playback.c" -o playback
./playback
