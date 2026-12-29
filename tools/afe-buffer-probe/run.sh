#!/bin/sh
set -eu
here=$(cd "$(dirname "$0")" && pwd)
patches=$here/../../buildroot/patches/linux
driver=$here/../../buildroot/board/cannoli/echo64/patches/mt8519-612
afe=sound/soc/mediatek/mt8519
src=linux-6.12.120
hash=$(awk -v tar="$src.tar.xz" '$1=="sha256" && $3==tar { print $2 }' "$patches/linux.hash")
printf '%s  %s\n' "$hash" "$1" | sha256sum --check --status
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
tar -xJf "$1" -C "$work" "$src/sound/core/pcm_memory.c" "$src/include/sound/pcm.h"
cd "$work"
mkdir -p tree/sound/soc/mediatek
cp -R "$driver/$afe" tree/sound/soc/mediatek/
sed -n '/^static inline void snd_pcm_set_runtime_buffer(/,/^}/p' "$src/include/sound/pcm.h" >core.inc
sed -n '/^int snd_pcm_lib_malloc_pages(/,/^}/p
    /^int snd_pcm_lib_free_pages(/,/^}/p' "$src/sound/core/pcm_memory.c" >>core.inc

check() {
    name=$1
    mkdir "$name"
    sed -n '/^struct mt8519_fe_dai_data {/,/^};/p' "tree/$afe/mt8519-afe-common.h" >"$name/data.inc"
    sed -n '/^int mt8519_afe_block_dpidle(/,/^}/p
        /^int mt8519_afe_unblock_dpidle(/,/^}/p' "tree/$afe/mt8519-afe-utils.c" >"$name/driver.inc"
    sed -n '/^static void mt8519_clear_capture_dmabuf(/,/^}/p
        /^static int mt8519_alloc_dmabuf(/,/^}/p
        /^static int mt8519_free_dmabuf(/,/^}/p' "tree/$afe/mt8519-afe-pcm.c" >>"$name/driver.inc"
    "${CC:-cc}" -std=gnu11 -Wall -Wextra -Werror -O2 "-I$name" -I. "$here/test.c" -o "$name/test"
    "$name/test" >"$name/failed"
    printf '%s' "$2" >"$name/expected"
    diff -u "$name/expected" "$name/failed"
    echo "afe-buffer-probe: $name as expected, $(wc -l <"$name/failed") cases failed"
}

clear='capture_cleared
capture_cleared_after_smaller_params
heap_buffer_cleared
grown_heap_buffer_cleared
failed_growth_clears_heap_buffer
growth_clears_preallocated_buffer
failed_growth_clears_preallocated_buffer
'
balance='params_twice_count_once
free_without_params_keeps_other_stream
second_free_keeps_other_stream
sram_after_dram_drops_block_on_free
'
check original "$clear$balance"
patch -s --batch -F0 -p1 -d tree <"$patches/0028-asoc-mt8519-clear-capture-buffer-on-free.patch"
check clear-only "$balance"
patch -s --batch -F0 -p1 -d tree <"$patches/0029-asoc-mt8519-balance-deep-idle-block.patch"
check patched ''
