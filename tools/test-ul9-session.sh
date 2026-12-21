#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu

repo=$(cd "$(dirname "$0")/.." && pwd)
out=${OPENDOT_OUT:-$repo/out}/ul9-session-test
driver=$repo/buildroot/board/cannoli/echo64/patches/mt8519-612/sound/soc/mediatek/mt8519/mt8519-afe-pcm.c
tool=$repo/tools/ul9-session.c
mendocino=$repo/buildroot/board/cannoli/echo64/patches/mt8519-612/sound/soc/mediatek/mt8519/mendocino.c
dts=$repo/buildroot/board/cannoli/echo64/dts/mt8519-amazon-cannoli.dts
cc=${CC:-cc}
cross=${CROSS_CC:-aarch64-linux-gnu-gcc}
linux=${1:-}
pass=0
failed=0

ok() {
	pass=$((pass + 1))
	echo "ok: $*"
}

bad() {
	failed=$((failed + 1))
	echo "FAIL: $*"
}

build() {
	"$cc" -std=gnu11 -O2 -Wall -Wextra -Werror "$@"
}

cross_build() {
	"$cross" -std=gnu11 -O2 -Wall -Wextra -Werror "$@"
}

kmsg_build() {
	"$cc" -std=c11 -Wall -Wextra -Werror -Wshadow -Wconversion -Wstrict-prototypes -I "$repo/tools" "$@"
}

check() {
	name=$1
	shift
	if "$@"; then
		ok "$name"
	else
		bad "$name"
	fi
}

rm -rf "$out"
mkdir -p "$out/tmp"

check "ul9-session compiles with -Werror" build -c -o "$out/ul9-session.o" "$tool"
check "ul9-session-test compiles with -Werror" build -o "$out/ul9-session-test" "$repo/tools/ul9-session-test.c"
check "ul9-session-test compiles with -Werror for the mute trace child" build -DUL9_MUTE_TRACE -o "$out/ul9-session-test-mt" "$repo/tools/ul9-session-test.c"
if [ -x "$out/ul9-session-test-mt" ]; then
	mkdir -p "$out/tmp-mt"
	if TMPDIR="$out/tmp-mt" "$out/ul9-session-test-mt" > "$out/ul9-session-test-mt.log" 2>&1; then
		ok "fake backend tests with the mute trace child: $(tail -1 "$out/ul9-session-test-mt.log")"
	else
		bad "fake backend tests with the mute trace child: $(grep -E '^(FAIL|FAILED)' "$out/ul9-session-test-mt.log" | head -5 | tr '\n' ' ')"
	fi
fi
mt_limit=$("$cc" -E -dM -DUL9_MUTE_TRACE "$tool" | sed -n 's/^#define CHILD_LIMIT_MS //p')
mt_path=$("$cc" -E -dM -DUL9_MUTE_TRACE "$tool" | sed -n 's/^#define CHILD_PATH //p')
check "mute trace build runs ./ul9-mute-trace for up to 60 s" [ "$mt_limit" = 60000 ] && [ "$mt_path" = '"./ul9-mute-trace"' ]
check "mute trace and assist builds exclude each other" [ -z "$("$cc" -fsyntax-only -DUL9_MUTE_TRACE -DUL9_ASSIST "$tool" 2>&1 >/dev/null | grep -c 'exclude each other' | grep -x 0)" ]
check "mute trace child path is the one fixed string" [ "$(grep -c '"\./ul9-mute-trace"' "$tool")" = 1 ]
check "ul9-kmsg-test compiles with strict warnings" kmsg_build -O2 -o "$out/ul9-kmsg-test" "$repo/tools/ul9-kmsg-test.c"
if [ -x "$out/ul9-kmsg-test" ]; then
	if "$out/ul9-kmsg-test" > "$out/ul9-kmsg-test.log" 2>&1; then
		ok "standalone kernel log tests: $(tail -1 "$out/ul9-kmsg-test.log")"
	else
		bad "standalone kernel log tests: $(grep -E '^FAIL' "$out/ul9-kmsg-test.log" | head -5 | tr '\n' ' ')"
	fi
fi
if printf 'int main(void) { return 0; }\n' | "$cc" -x c -fsanitize=address,undefined -o "$out/sanitizer-probe" - > /dev/null 2>&1; then
	check "ul9-kmsg-test compiles with address and undefined behaviour sanitizers" kmsg_build -O0 -fsanitize=address,undefined -fno-sanitize-recover=all -o "$out/ul9-kmsg-test-san" "$repo/tools/ul9-kmsg-test.c"
	if [ -x "$out/ul9-kmsg-test-san" ]; then
		if "$out/ul9-kmsg-test-san" > "$out/ul9-kmsg-test-san.log" 2>&1; then
			ok "standalone kernel log tests under sanitizers: $(tail -1 "$out/ul9-kmsg-test-san.log")"
		else
			bad "standalone kernel log tests under sanitizers: $(grep -E '^FAIL' "$out/ul9-kmsg-test-san.log" | head -5 | tr '\n' ' ')"
		fi
	fi
else
	echo "skip: no sanitizer runtime, no sanitizer run of the kernel log tests"
fi

limit=$("$cc" -E -dM "$tool" | sed -n 's/^#define CHILD_LIMIT_MS //p')
term=$("$cc" -E -dM "$tool" | sed -n 's/^#define TERM_GRACE_MS //p')
kill=$("$cc" -E -dM "$tool" | sed -n 's/^#define KILL_WAIT_MS //p')
if [ "$limit" -gt 5000 ] && [ "$limit" -le 30000 ] && [ "$term" -ge 1000 ] && [ "$kill" -ge 1000 ]; then
	ok "child limit $limit ms exceeds the 5 s alarm of ul9-energy, grace $term ms, reap wait $kill ms"
else
	bad "child limits $limit $term $kill"
fi

awk '/mt8519_afe_pcm_routes\[\] = \{/ { on = 1; next } on && /^};/ { on = 0 } on' "$driver" |
	sed -n 's/^[[:space:]]*{"\(O[0-9][0-9]\)", "\(I[0-9][0-9]\) Switch", "[A-Za-z0-9_]*"},.*/\1 \2 Switch/p' |
	awk '{ n = substr($1, 2) + 0; if (n == 4 || n == 5 || (n >= 26 && n <= 41)) print }' |
	sort -u > "$out/routed.txt"
awk '/static const struct snd_kcontrol_new mt8519_afe_o[0-9][0-9]_mix\[\] = \{/ { mixer = substr($0, index($0, "afe_o") + 5, 2); on = 1; next }
     on && /^};/ { on = 0 }
     on && match($0, /"I[0-9][0-9] Switch"/) { print "O" mixer " " substr($0, RSTART + 1, RLENGTH - 2) }' "$driver" |
	sort -u > "$out/declared.txt"
if [ -x "$out/ul9-session-test" ]; then
	"$out/ul9-session-test" routes | sort > "$out/table.txt"
fi
if [ "$(wc -l < "$out/routed.txt")" = 112 ] && [ -x "$out/ul9-session-test" ] && cmp -s "$out/routed.txt" "$out/table.txt"; then
	ok "route table equals the 112 DAPM paths of the vendored driver"
else
	bad "route table differs from the vendored driver: $(diff "$out/routed.txt" "$out/table.txt" | head -5 | tr '\n' ' ')"
fi
if [ -z "$(comm -23 "$out/routed.txt" "$out/declared.txt")" ]; then
	ok "every routed switch is also declared by its mixer"
else
	bad "routed but not declared: $(comm -23 "$out/routed.txt" "$out/declared.txt" | tr '\n' ' ')"
fi
if ! grep -q -E '^(O28 I40|O29 I41) Switch$' "$out/routed.txt" && ! grep -q -E '^O28 I40 Switch$|^O29 I41 Switch$' "$out/table.txt"; then
	ok "O28 I40 and O29 I41 are not routed and not in the table"
else
	bad "O28 I40 or O29 I41 is routed"
fi
for want in "O26 I42 Switch" "O27 I43 Switch" "O28 I44 Switch" "O29 I45 Switch"; do
	check "driver routes $want" grep -q -x "$want" "$out/routed.txt"
done

macro() {
	"$cc" -E -dM "$tool" | sed -n "s/^#define $1 \"\\(.*\\)\"\$/\\1/p"
}

card_name=$(macro CARD_NAME)
card_id=$(macro CARD_ID)
adc_name=$(macro ADC_NAME)
check "card id $card_id is the card name $card_name reduced to ASCII letters and digits" [ "$card_id" = "$(printf '%s' "$card_name" | tr -cd 'A-Za-z0-9')" ]
check "mendocino names the card $card_name" grep -q -F ".name = \"$card_name\"," "$mendocino"
check "mendocino platform driver is $(macro CARD_DRIVER)" grep -q -F ".name = \"$(macro CARD_DRIVER)\"," "$mendocino"
check "device tree describes the ti,$adc_name adc" grep -q -F "compatible = \"ti,$adc_name\";" "$dts"

awk '/\/\* BE \*\// { exit } /^\tDAI_LINK_[A-Z0-9_]+( = 0)?,/ { sub(/^\t/, ""); sub(/( = 0)?,.*/, ""); print }' "$mendocino" > "$out/fe-enum.txt"
awk '/^\tMENDOCINO_FE_LINK\(DAI_LINK_/ { split($0, q, "\""); id = $1; sub(/^MENDOCINO_FE_LINK\(/, "", id); sub(/,$/, "", id); name = q[4]; want = 1; next }
     want { dir = $1; sub(/,$/, "", dir); sub(/_only$/, "", dir); print id "\t" name "\t" dir; want = 0 }' "$mendocino" > "$out/fe-links.txt"
if [ "$(wc -l < "$out/fe-links.txt")" = 12 ] && [ "$(cut -f1 "$out/fe-links.txt")" = "$(cat "$out/fe-enum.txt")" ]; then
	ok "mendocino has 12 front-end links, in enum order, before the back ends"
else
	bad "mendocino front-end links: $(wc -l < "$out/fe-links.txt") found"
fi
awk -F'\t' '{ print NR - 1, $3 } NR == 10 { ul9 = $2 } END { print "ul9", 9, ul9 " (*)" }' "$out/fe-links.txt" > "$out/pcms-driver.txt"
if [ -x "$out/ul9-session-test" ]; then
	"$out/ul9-session-test" pcms > "$out/pcms-table.txt"
fi
if [ -x "$out/ul9-session-test" ] && cmp -s "$out/pcms-driver.txt" "$out/pcms-table.txt"; then
	ok "pcm table equals the mendocino links: devices 0-3 playback, 4-11 capture, ul9 is device 9"
else
	bad "pcm table differs from mendocino: $(diff "$out/pcms-driver.txt" "$out/pcms-table.txt" | head -5 | tr '\n' ' ')"
fi

if [ -x "$out/ul9-session-test" ]; then
	if TMPDIR="$out/tmp" "$out/ul9-session-test" > "$out/ul9-session-test.log" 2>&1; then
		ok "fake backend tests: $(tail -1 "$out/ul9-session-test.log")"
	else
		bad "fake backend tests: $(grep -E '^(FAIL|FAILED)' "$out/ul9-session-test.log" | head -5 | tr '\n' ' ')"
	fi
fi

if [ "$(grep -n -E '/\*|//' "$tool" "$repo/tools/ul9-session-test.c" "$repo/tools/ul9-kmsg.h" "$repo/tools/ul9-kmsg-test.c" | grep -v -c ':1:// SPDX-License-Identifier: GPL-2.0-only$')" = 0 ]; then
	ok "no code comments beyond the SPDX line"
else
	bad "comments present"
fi
forbidden=$(grep -n -E '\b(system|popen|execvp|execlp|execl|execle|execv|getenv|setenv|putenv|killpg|pkill|killall|setuid|ptrace)\b' "$tool" || true)
check "no shell, no environment access, no name-based process control: $forbidden" [ -z "$forbidden" ]
check "exactly one execve" [ "$(grep -c 'execve(' "$tool")" = 1 ]
check "exactly one fork" [ "$(grep -c 'fork()' "$tool")" = 1 ]
check "exactly one ELEM_WRITE ioctl" [ "$(grep -c 'SNDRV_CTL_IOCTL_ELEM_WRITE' "$tool")" = 1 ]
check "writes only from enable and rollback" [ "$(grep -c 'put(s, c,' "$tool")" = 2 ]
check "signals only go to the child pid" [ "$(grep -c 'kill(' "$tool")" = "$(grep -c 'kill(pid, SIG\(TERM\|KILL\));' "$tool")" ]
check "no SIGKILL to anything but the child" [ "$(grep -c 'SIGKILL' "$tool")" = 2 ]
check "child path is the one fixed string" [ "$(grep -c '"\./ul9-energy"' "$tool")" = 1 ]
check "exactly one flock, exclusive and non-blocking" [ "$(grep -c 'flock(' "$tool")" = 1 ]
check "the flock is taken on the control descriptor" grep -q 'flock(s->fd, LOCK_EX | LOCK_NB)' "$tool"
check "SIGQUIT is blocked and reset like SIGTERM" [ "$(grep -c 'SIGQUIT' "$tool")" = 2 ]
check "an inherited SIGCHLD disposition is reset before the wait" grep -q 'signal(SIGCHLD, SIG_DFL);' "$tool"
check "the child is waited for through the backend only" [ "$(grep -c 'waitpid(' "$tool")" = 1 ]
check "exit codes are 0 ok, 2 usage, 10 refused, 11 failed, 12 restore unconfirmed" grep -q -F 'enum { RC_OK = 0, RC_USAGE = 2, RC_REFUSED = 10, RC_FAILED = 11, RC_RESTORE = 12 };' "$tool"
check "the tool takes the kernel log from the header and never names the device" sh -c "grep -q -F '#include \"ul9-kmsg.h\"' '$tool' && ! grep -q '/dev/kmsg' '$tool'"
check "the kernel log is opened exactly once" [ "$(grep -c 'ul9_kmsg_open(' "$tool")" = 1 ]
check "the kernel log descriptor is closed exactly once" [ "$(grep -c 'ul9_kmsg_close(' "$tool")" = 1 ]
check "the kernel log is read through the header only" [ "$(grep -c 'ul9_kmsg_drain(' "$tool")" = 1 ]
check "the test replaces all five kernel log operations" [ "$(grep -c '^#define UL9_KMSG_\(OPEN\|FSTAT\|SEEK_END\|READ\|CLOSE\)(' "$repo/tools/ul9-session-test.c")" = 5 ]
check "the test never opens the kernel log device by name" [ -z "$(grep -n '/dev/kmsg' "$repo/tools/ul9-session-test.c")" ]
check "stdio prints only the usage line" [ "$(grep -c 'fprintf(' "$tool")" = 1 ]
check "diagnostics are printed by one write call" [ "$(grep -c '[^a-z_]write(' "$tool")" = 1 ]
check "the diagnostic write is guarded by a poll that cannot block" grep -q -F 'poll(&out, 1, 0)' "$tool"
stdio_line=$(grep -n 'if (check_stdio() < 0)' "$tool" | cut -d: -f1)
diag_line=$(grep -n '^	diag_open();$' "$tool" | cut -d: -f1)
check "the diagnostic descriptor is opened after the standard descriptors are checked" [ "$stdio_line" -lt "$diag_line" ]

cat > "$out/abi.c" <<'EOF_ABI'
#include <sys/ioctl.h>
#include <sound/asound.h>
_Static_assert(SNDRV_CTL_IOCTL_ELEM_INFO == 0xc1105511u, "elem info");
_Static_assert(SNDRV_CTL_IOCTL_ELEM_READ == 0xc4c85512u, "elem read");
_Static_assert(SNDRV_CTL_IOCTL_ELEM_WRITE == 0xc4c85513u, "elem write");
_Static_assert(SNDRV_CTL_IOCTL_CARD_INFO == 0x81785501u, "card info");
int main(void) { return 0; }
EOF_ABI
check "ioctl numbers match the 64-bit kernel ABI on the host" "$cc" -std=gnu11 -c -o "$out/abi-host.o" "$out/abi.c"
if command -v "$cross" > /dev/null 2>&1; then
	check "ioctl numbers match the 64-bit kernel ABI for aarch64" "$cross" -std=gnu11 -c -o "$out/abi-arm64.o" "$out/abi.c"
	check "static aarch64 candidate builds with -Werror" cross_build -static -o "$out/ul9-session-arm64" "$tool"
	readelf=$(echo "$cross" | sed 's/gcc$/readelf/')
	if [ -f "$out/ul9-session-arm64" ] && "$readelf" -h "$out/ul9-session-arm64" | grep -q 'Machine:.*AArch64' &&
	   ! "$readelf" -l "$out/ul9-session-arm64" | grep -q INTERP; then
		ok "candidate is a static AArch64 executable, not executed here"
	else
		bad "candidate is not a static AArch64 executable"
	fi
else
	echo "skip: $cross not found, no aarch64 candidate"
fi

if [ -n "$linux" ]; then
	adc=$linux/sound/soc/codecs/tlv320adcx140.c
	check "kernel keeps only ASCII letters and digits in card ids" grep -q -F 'return isascii(c) && isalnum(c);' "$linux/sound/core/init.c"
	check "kernel names a dynamic front-end pcm after its stream name" grep -q -F '"%s (*)",' "$linux/sound/soc/soc-pcm.c"
	check "kernel pcm id is the name given at creation" grep -q -F 'strscpy(pcm->id, id, sizeof(pcm->id));' "$linux/sound/core/pcm.c"
	check "kernel numbers asoc pcms by link order" grep -q -F 'num = rtd->num;' "$linux/sound/soc/soc-core.c"
	check "adc i2c driver is $(macro ADC_DRIVER)" sh -c "sed -n '/static struct i2c_driver/,/};/p' '$adc' | grep -q '\"$(macro ADC_DRIVER)\"'"
	check "adc i2c name comes from the ti,$adc_name compatible" grep -q -F "{ .compatible = \"ti,$adc_name\" }" "$adc"
	for ch in 1 2 3 4; do
		check "codec CH${ch}_ASI_EN switch" grep -q -F "SND_SOC_DAPM_SWITCH(\"CH${ch}_ASI_EN\"" "$adc"
		check "codec Analog CH$ch Mic Gain Volume 0..42" grep -q -F "SOC_SINGLE_TLV(\"Analog CH$ch Mic Gain Volume\", ADCX140_CH${ch}_CFG1, 2, 42, 0," "$adc"
		check "codec Digital CH$ch Out Volume 0..0xff" grep -q -F -A1 "SOC_SINGLE_TLV(\"Digital CH$ch Out Volume\", ADCX140_CH${ch}_CFG2," "$adc"
		check "codec CH$ch volume default 0xc9 = 201" grep -q -F "{ ADCX140_CH${ch}_CFG2, 0xc9 }," "$adc"
		check "codec CH$ch gain register default 0" grep -q -F "{ ADCX140_CH${ch}_CFG1, 0x00 }," "$adc"
	done
	check "codec ASI channel enable default 0" grep -q -F "{ ADCX140_ASI_OUT_CH_EN, 0x00 }," "$adc"
	check "SOC_SINGLE_TLV access is read, write and tlv read" sh -c "sed -n '/define SOC_SINGLE_TLV(/,/private_value/p' '$linux/include/sound/soc.h' | grep -q 'ACCESS_TLV_READ' && sed -n '/define SOC_SINGLE_TLV(/,/private_value/p' '$linux/include/sound/soc.h' | grep -q 'ACCESS_READWRITE'"
	check "SOC_DAPM_SINGLE_AUTODISABLE sets no access" [ "$(sed -n '/define SOC_DAPM_SINGLE_AUTODISABLE/,/private_value/p' "$linux/include/sound/soc-dapm.h" | grep -c '\.access')" = 0 ]
	check "snd_soc_info_volsw gives boolean for max 1 and count 1" sh -c "sed -n '/^int snd_soc_info_volsw(/,/^}/p' '$linux/sound/soc/soc-ops.c' | grep -q 'SNDRV_CTL_ELEM_TYPE_BOOLEAN'"
fi

echo "ul9-session: $pass passed, $failed failed"
[ "$failed" = 0 ]
