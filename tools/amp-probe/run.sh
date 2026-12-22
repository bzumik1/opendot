#!/bin/sh
set -eu
here=$(cd "$(dirname "$0")" && pwd)
patches=$here/../../buildroot/patches/linux
src=linux-6.12.120
hash=$(awk -v tar="$src.tar.xz" '$1=="sha256" && $3==tar { print $2 }' "$patches/linux.hash")
printf '%s  %s\n' "$hash" "$1" | sha256sum --check --status
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
tar -xJf "$1" -C "$work" "$src/sound/soc/codecs/max98396.c" "$src/sound/soc/codecs/max98396.h" "$src/sound/soc/soc-ops.c" "$src/sound/core/control.c"
cd "$work/$src"
codec=sound/soc/codecs
extract() {
    sed -n '/^static .* max98396_reset(/,/^#ifdef CONFIG_PM_SLEEP/{ /^#ifdef/!p; }' "$1/max98396.c"
}
mkdir -p "base/$codec"
cp "$codec/max98396.h" "base/$codec/"
sed -e 's/^\tcase 22:$/\tcase 11:/' \
    -e '/^\tswitch (max98396->dmon_mag_threshold) {$/,/^\t}$/s/MAX98396_DMON_STUCK_THRESH_MASK/MAX98396_DMON_MAG_THRESH_MASK/' \
    "$codec/max98396.c" >"base/$codec/max98396.c"
[ "$(diff "$codec/max98396.c" "base/$codec/max98396.c" | grep -c '^>')" = 2 ]
extract "base/$codec" | sed 's/max98396_reset/baseline_reset/g; s/max98396_probe/baseline_probe/g' >baseline.inc
patch -s --batch -F0 -p1 <"$patches/0006-asoc-max98396-propagate-initialization-errors.patch"
patch -s --batch -F0 -p1 <"$patches/0007-asoc-max98396-guard-playback-transitions.patch"
patch -s --batch -F0 -p1 <"$patches/0009-asoc-max98396-stop-on-shutdown-and-remove.patch"
patch -s --batch -F0 -p1 <"$patches/0010-asoc-max98396-verify-card-removal.patch"
patch -s --batch -F0 -p1 <"$patches/0012-asoc-max98396-monitor-cannoli-playback.patch"
patch -s --batch -F0 -p1 <"$patches/0020-asoc-max98396-add-speaker-fault-interface.patch"
patch -s --batch -F0 -p1 <"$patches/0022-asoc-max98396-fix-data-monitor-threshold.patch"
grep -q '^[[:space:]]*\.dev_groups = max98396_speaker_groups,$' "$codec/max98396.c"
grep -q 'ret = max98396_init_monitor(&i2c->dev, max98396);' "$codec/max98396.c"
for id in 98396 98397; do
    sed -n "/^static const struct snd_soc_component_driver soc_codec_dev_max$id = {/,/^};/p" "$codec/max98396.c" >component
    grep -q '^[[:space:]]*\.probe[[:space:]]*= max98396_component_probe,$' component
    grep -q '^[[:space:]]*\.remove[[:space:]]*= max98396_component_remove,$' component
done
extract "$codec" >candidate.inc
sed -n '/^static int max98396_init_monitor(/,/^}/p' "$codec/max98396.c" >>candidate.inc
sed -n '/^static int max98396_component_probe(/,/^}/p' "$codec/max98396.c" >>candidate.inc
sed -n '/^static int max98396_resume(/,/^}/p' "$codec/max98396.c" >>candidate.inc
"${CC:-cc}" -std=gnu11 -Wall -Wextra -Werror -O2 -I. -I"$codec" "$here/test.c" -o test
./test
sed -n '/^static void max98396_cancel_monitor(/,/^static int max98396_dai_set_fmt(/{ /^static int max98396_dai_set_fmt(/!p; }
    /^static ssize_t speaker_fault_show(/,/^__ATTRIBUTE_GROUPS(max98396_speaker);/p
    /^static int max98396_component_probe(/,/^}/p' "$codec/max98396.c" >fault.inc
"${CC:-cc}" -std=gnu11 -Wall -Wextra -Werror -Wno-unused-parameter -Wno-sign-compare -O2 -I. -I"$codec" "$here/fault.c" -o fault
./fault
grep -q '^[[:space:]]*\.remove = max98396_stop,$' "$codec/max98396.c"
grep -q '^[[:space:]]*\.shutdown = max98396_shutdown,$' "$codec/max98396.c"
sed -n '/^static void max98396_cancel_monitor(/,/^#define MAX98396_RATES/{ /^#define MAX98396_RATES/!p; }
    /^static int max98396_dac_event(/,/^}/p
    /^static int max98396_mux_get(/,/^}/p
    /^static int max98396_suspend(/,/^}/p
    /^static int max98396_resume(/,/^}/p
    /^static int max98396_component_probe(/,/^}/p
    /^static void max98396_component_remove(/,/^}/p
    /^static void max98396_stop(/,/^}/p
    /^static void max98396_shutdown(/,/^}/p
    /^static int max98396_mux_put(/,/^}/p' "$codec/max98396.c" >playback.inc
"${CC:-cc}" -std=gnu11 -Wall -Wextra -Werror -Wno-unused-parameter -Wno-sign-compare -O2 -I. -I"$codec" "$here/playback.c" -o playback
./playback
machine=sound/soc/mediatek/mt8519
mkdir -p "$machine"
cp "$here/../../buildroot/board/cannoli/echo64/patches/mt8519-612/$machine/mendocino.c" "$machine/"
patch -s --batch -F0 -p1 <"$patches/0002-asoc-mt8519-mendocino-opendot-control-limits.patch"
patch -s --batch -F0 -p1 <"$patches/0008-asoc-mt8519-validate-speaker-profile.patch"
patch -s --batch -F0 -p1 <"$patches/0011-asoc-mt8519-lock-speaker-switches.patch"
patch -s --batch -F0 -p1 <"$patches/0021-asoc-mt8519-speaker-off-at-stream-end.patch"
sed -n '/^#define MENDOCINO_ETDM_LINK(/,/^$/p' "$machine/mendocino.c" | grep -q '^[[:space:]]*\.ignore_pmdown_time = 1,'
sed -n '/^static struct snd_soc_dai_link mendocino_dai_links/,/^};/p' "$machine/mendocino.c" |
    grep -q '^[[:space:]]*MENDOCINO_ETDM_LINK(DAI_LINK_ETDM2_OUT, "ETDM2_OUT BE",$'
sed -n '/^static int snd_ctl_elem_write(/,/^}/p' sound/core/control.c >write.inc
sed -n '/^#define OPENDOT_CONTROL_NAMES/,/^[[:space:]]*DAI_LINK_NUM/p' "$machine/mendocino.c" >profile.inc
printf '};\n' >>profile.inc
sed -n '/^static int mendocino_control_info(/,/^static const struct snd_soc_ops/{ /^static const struct snd_soc_ops/!p; }
    /^static int mendocino_find_limit(/,/^static struct snd_soc_card mendocino_card/{ /^static struct snd_soc_card mendocino_card/!p; }' "$machine/mendocino.c" >limits.inc
sed -n '/^static int snd_soc_read_signed(/,/^}/p
    /^int snd_soc_info_volsw(/,/^}/p
    /^int snd_soc_get_volsw(/,/^}/p
    /^int snd_soc_put_volsw(/,/^}/p
    /^static int snd_soc_clip_to_platform_max(/,/^}/p
    /^int snd_soc_limit_volume(/,/^}/p' sound/soc/soc-ops.c >volume.inc
sed -n '/^static const struct snd_kcontrol_new max98396_snd_controls\[\]/,/^};/p' "$codec/max98396.c" |
    grep -A1 -E 'SOC_SINGLE(_TLV)?\("(Digital Volume|Speaker Volume|Safe Mode Switch|Ramp Up Switch|Ramp Down Switch)"' |
    sed '/^--$/d' >controls.inc
"${CC:-cc}" -std=gnu11 -Wall -Wextra -Werror -Wno-unused-parameter -Wno-sign-compare -O2 -I. -I"$codec" "$here/limits.c" -o limits
./limits
