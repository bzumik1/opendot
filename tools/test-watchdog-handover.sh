#!/bin/sh
set -u

ROOT=$(cd "$(dirname "$0")/.." && pwd)
BOARD=$ROOT/buildroot/board/cannoli
CHECK=$BOARD/stage1/check-watchdog.sh
MAKE_FIT=${MAKE_FIT:-$ROOT/tools/make-ram-linux-fit.sh}
BUSYBOX=${BUSYBOX:-$(command -v busybox)}
PARTS=${*:-config ram audio supervisor}
FAILS=0
TESTS=0
WORK=$(mktemp -d "${TMPDIR:-/tmp}/watchdog-handover-test.XXXXXX")
trap 'rm -rf "${WORK:?}"' EXIT

result() {
	TESTS=$((TESTS + 1))
	if [ "$1" = 0 ]; then
		printf "ok   %s\n" "$2"
	else
		FAILS=$((FAILS + 1))
		printf "FAIL %s\n" "$2"
	fi
}

base_config() {
	cat > "$WORK/config" <<'C'
CONFIG_CMDLINE="console=ttyS0,921600n8 clk_ignore_unused panic=5 rdinit=/init"
CONFIG_CMDLINE_FORCE=y
# CONFIG_BOOT_CONFIG is not set
CONFIG_WATCHDOG=y
CONFIG_WATCHDOG_CORE=y
CONFIG_WATCHDOG_NOWAYOUT=y
CONFIG_WATCHDOG_HANDLE_BOOT_ENABLED=y
CONFIG_WATCHDOG_OPEN_TIMEOUT=120
CONFIG_MEDIATEK_WATCHDOG=y
C
	cat > "$WORK/System.map" <<'C'
ffffffc080000000 T _text
ffffffc080001000 d handle_boot_enabled
ffffffc080001010 d open_timeout
C
	image 1 '\170\000\000\000'
}

image() {
	{
		head -c 4096 /dev/zero
		printf "\\00$1"
		head -c 15 /dev/zero
		printf "$2"
		head -c 64 /dev/zero
	} > "$WORK/Image"
}

accepts() {
	sh "$CHECK" "$WORK/config" "$WORK/System.map" "$WORK/Image" > "$WORK/out" 2>&1
	status=$?
	result "$status" "accepts $1"
	[ "$status" = 0 ] || cat "$WORK/out"
}

rejects() {
	! sh "$CHECK" "$WORK/config" "$WORK/System.map" "$WORK/Image" > "$WORK/out" 2>&1 && grep -qF "$2" "$WORK/out"
	status=$?
	result "$status" "rejects $1"
	[ "$status" = 0 ] || cat "$WORK/out"
}

config_tests() {
	base_config; accepts "the finite open timeout"
	for value in 0 1 119 121 1200 65535 -1 ''; do
		base_config; sed -i "s/^CONFIG_WATCHDOG_OPEN_TIMEOUT=.*/CONFIG_WATCHDOG_OPEN_TIMEOUT=$value/" "$WORK/config"
		rejects "OPEN_TIMEOUT='$value'" "expected only CONFIG_WATCHDOG_OPEN_TIMEOUT=120"
	done
	for value in 0 120; do
		base_config; echo "CONFIG_WATCHDOG_OPEN_TIMEOUT=$value" >> "$WORK/config"
		rejects "a second OPEN_TIMEOUT=$value" "expected only CONFIG_WATCHDOG_OPEN_TIMEOUT=120"
	done
	for name in WATCHDOG MEDIATEK_WATCHDOG WATCHDOG_NOWAYOUT WATCHDOG_HANDLE_BOOT_ENABLED WATCHDOG_OPEN_TIMEOUT CMDLINE_FORCE; do
		base_config; sed -i "/^CONFIG_$name=/d" "$WORK/config"
		rejects "a missing $name" "has no CONFIG_$name"
		base_config; sed -i "s/^CONFIG_$name=.*/# CONFIG_$name is not set/" "$WORK/config"
		rejects "a disabled $name" "CONFIG_$name is not set"
	done
	base_config; sed -i 's/^CONFIG_MEDIATEK_WATCHDOG=y/CONFIG_MEDIATEK_WATCHDOG=m/' "$WORK/config"
	rejects "the watchdog driver as a module" "CONFIG_MEDIATEK_WATCHDOG=m"
	base_config; echo CONFIG_BOOT_CONFIG=y >> "$WORK/config"; rejects "a boot config" "CONFIG_BOOT_CONFIG=y"

	for arg in watchdog.open_timeout=0 watchdog.open-timeout=0 watchdog.handle_boot_enabled=0 watchdog.open_timeout=120 \
		mtk_wdt.nowayout=0 mtk-wdt.nowayout=0 mtk_wdt.timeout=1 '\\"watchdog.open_timeout=0\\"'; do
		base_config; sed -i "s/ rdinit=/ $arg rdinit=/" "$WORK/config"
		rejects "$arg on the command line" "sets a watchdog parameter"
	done
	base_config; sed -i '/^CONFIG_CMDLINE=/d' "$WORK/config"; rejects "no command line" "exactly one CONFIG_CMDLINE"
	base_config; echo 'CONFIG_CMDLINE="watchdog.open_timeout=0"' >> "$WORK/config"
	rejects "two command lines" "exactly one CONFIG_CMDLINE"

	base_config; image 1 '\000\000\000\000'; rejects "an Image with open_timeout 0" "is 0, expected 120"
	base_config; image 1 '\170\001\000\000'; rejects "an Image with open_timeout 376" "is 376, expected 120"
	base_config; image 0 '\170\000\000\000'; rejects "an Image with handle_boot_enabled 0" "handle_boot_enabled in"
	base_config; sed -i 's/.* d open_timeout/ffffffc080100000 b open_timeout/' "$WORK/System.map"
	rejects "open_timeout in .bss, as a kernel built with 0 has it" "lies outside"
	base_config; sed -i '/open_timeout/d' "$WORK/System.map"; rejects "a kernel without open_timeout" "exactly one open_timeout"
	base_config; echo 'ffffffc080001020 d open_timeout' >> "$WORK/System.map"
	rejects "two symbols open_timeout" "exactly one open_timeout"
	base_config; : > "$WORK/Image"; rejects "an empty Image" "lies outside"

	for cfg in CONFIG_WATCHDOG_NOWAYOUT=y CONFIG_WATCHDOG_HANDLE_BOOT_ENABLED=y CONFIG_WATCHDOG_OPEN_TIMEOUT=120; do
		echo "$cfg" > "$WORK/out"
		grep "${cfg%%=*}" "$BOARD/linux.fragment" | cmp -s - "$WORK/out"
		result $? "linux.fragment sets only $cfg"
	done
	[ "$(grep check-watchdog "$BOARD/post-image.sh")" = \
		'sh "$BOARD_DIR/stage1/check-watchdog.sh" "$KCONFIG" "$LINUX_DIR/System.map" "$IMAGE_OUT"' ] &&
		grep -qx 'set -eu' "$BOARD/post-image.sh"
	result $? "post-image.sh checks every build, whatever its slot policy"
}

base_tree() {
	BASE=$WORK/base
	mkdir -p "$BASE/bin" "$BASE/sbin" "$BASE/usr/sbin" "$BASE/dev" "$BASE/sys" "$BASE/proc" "$BASE/realproc"
	cp "$BUSYBOX" "$BASE/bin/busybox"
	for lib in $(ldd "$BUSYBOX" 2> /dev/null | grep -o '/[^ ]*'); do
		mkdir -p "$BASE$(dirname "$lib")"
		cp -L "$lib" "$BASE$lib"
	done
	for a in sh cat grep readlink rm; do
		ln -s busybox "$BASE/bin/$a"
	done
	: > "$BASE/proc/sysrq-trigger"
	printf '#!/bin/sh\nexit 0\n' > "$BASE/usr/sbin/mount"
	cat > "$BASE/usr/sbin/sleep" <<'S'
#!/bin/sh
case "$1" in
5)
	late=
	[ ! -s /proc/sysrq-trigger ] || late=" late"
	echo "fed $(readlink /proc/self/fd/3 || readlink /realproc/self/fd/3)$late" >> /events
	exec /bin/busybox sleep 0.1
	;;
900)
	echo "deadman armed" >> /events
	exec /bin/busybox sleep 1
	;;
esac
exec /bin/busybox sleep 0.1
S
	chmod 0755 "$BASE/usr/sbin/mount" "$BASE/usr/sbin/sleep"
	mkfifo "$BASE/dev/kmsg"
}

ram_init() {
	mkdir -p "$WORK/tools"
	printf '#!/bin/sh\ncp "$(dirname "$2")/overlay.cpio.gz" "$3"\n' > "$WORK/tools/mkimage"
	printf '#!/bin/sh\nexit 0\n' > "$WORK/tools/dtc"
	chmod 0755 "$WORK/tools/mkimage" "$WORK/tools/dtc"
	{
		head -c 16 /dev/zero
		printf '\000\020\000\000\000\000\000\000\012\000\000\000\000\000\000\000'
		head -c 24 /dev/zero
		printf 'ARMd'
		head -c 36 /dev/zero
		printf '%s\n\000' 'OpenDot Safe Mode and ramp switches are read-only' \
			'OpenDot limits verified on %s, speaker playback %s'
	} > "$WORK/ram-Image"
	printf '\320\015\376\355' > "$WORK/ram.dtb"
	out=$1
	shift
	PATH=$WORK/tools:$PATH sh "$MAKE_FIT" --image "$WORK/ram-Image" --dtb "$WORK/ram.dtb" --out "$out.gz" "$@" > "$WORK/out" 2>&1 ||
		cat "$WORK/out"
	gzip -dc "$out.gz" > "$out.cpio"
	bytes=$((0x$(tail -c +55 "$out.cpio" | head -c 8)))
	tail -c +117 "$out.cpio" | head -c "$bytes" > "$out"
}

ram_tree() {
	T=$WORK/t
	rm -rf "${WORK:?}/t"
	cp -a "$BASE" "$T"
	sed 's|^\([[:space:]]*\)sleep |\1/usr/sbin/sleep |' "$1" > "$T/init"
	chmod 0755 "$T/init"
	: > "$T/events"
}

ram_run() {
	exec 3<> "$T/dev/kmsg"
	timeout 3 bwrap --unshare-all --die-with-parent --bind "$T" / --proc /realproc "$@" --clearenv /init \
		< /dev/null > "$T/out" 2>&1 3<&-
	echo END >&3
	timeout 10 sed '/^END$/q' <&3 > "$T/log"
	exec 3<&-
	fed=$(grep -c '^fed /dev/watchdog' "$T/events")
	late=$(grep -c 'late$' "$T/events")
}

verdict() {
	result "$1" "$2"
	[ "$1" = 0 ] || cat "$T/log" "$T/events" "$T/out"
}

ram_tests() {
	base_tree
	ram_init "$WORK/plain"
	ram_init "$WORK/deadman" --deadman 900
	sh -n "$WORK/plain" && sh -n "$WORK/deadman"
	result $? "both RAM inits parse"

	ram_tree "$WORK/plain"; ram_run --dev-bind /dev/null /dev/watchdog
	[ "$fed" -ge 3 ] && [ ! -s "$T/proc/sysrq-trigger" ] && grep -q "watchdog open, fed every 5 s" "$T/log" &&
		grep -q "no deadman" "$T/log" && ! grep -q "not fed" "$T/log"
	verdict $? "RAM diagnostics without a deadman open the watchdog and keep feeding it"

	ram_tree "$WORK/deadman"; ram_run --dev-bind /dev/null /dev/watchdog
	[ "$fed" -ge 3 ] && grep -q "deadman armed" "$T/events" && [ "$(cat "$T/proc/sysrq-trigger")" = b ] &&
		grep -q "deadman 900 s" "$T/log" && grep -q "deadman reset" "$T/log"
	verdict $? "the 900 s deadman is fed until it resets through sysrq b"
	[ "$late" -le 1 ]
	verdict $? "a deadman whose sysrq b fails leaves the watchdog unfed"

	ram_tree "$WORK/deadman"; : > "$T/keepalive"; ram_run --dev-bind /dev/null /dev/watchdog
	[ "$fed" -ge 3 ] && grep -q "deadman armed" "$T/events" && [ ! -s "$T/proc/sysrq-trigger" ] &&
		! grep -q "deadman reset\|not fed" "$T/log"
	verdict $? "/keepalive disarms the 900 s deadman and the feeding goes on"

	ram_tree "$WORK/deadman"; ram_run
	[ "$fed" = 0 ] && [ ! -e "$T/dev/watchdog" ] && grep -q "watchdog not fed" "$T/log" && ! grep -q "watchdog open" "$T/log"
	verdict $? "no watchdog device is reported and no file is made in its place"
	ram_tree "$WORK/deadman"; : > "$T/dev/watchdog"; ram_run
	[ "$fed" = 0 ] && [ ! -s "$T/dev/watchdog" ] && grep -q "watchdog not fed" "$T/log"
	verdict $? "a regular file is not taken for the watchdog"
	ram_tree "$WORK/deadman"; ram_run --bind /dev/null /dev/watchdog
	[ "$fed" = 0 ] && grep -q "watchdog not fed" "$T/log" && ! grep -q "watchdog open" "$T/log"
	verdict $? "a watchdog that does not open is reported"
	ram_tree "$WORK/deadman"; ram_run --dev-bind /dev/full /dev/watchdog
	[ "$fed" = 0 ] && grep -q "watchdog not fed" "$T/log"
	verdict $? "a failed write ends the feeding and is reported"
}

supervises() {
	: > "$WORK/watchdog"
	: > "$WORK/kmsg"
	timeout 20 bwrap --unshare-all --die-with-parent --ro-bind / / --dev /dev --proc /proc --bind "$WORK" "$WORK" \
		--bind "$WORK/watchdog" /dev/watchdog --bind "$WORK/kmsg" /dev/kmsg \
		sh -c "\"\$1\" $2 || exit 1; sleep 2; ls -l /proc/[0-9]*/fd" sh "$WORK/watchdogd" > "$WORK/out" 2>&1
	grep -q ' -> /dev/watchdog$' "$WORK/out" && grep -q '^opendot-watchdogd: timeout unknown, ' "$WORK/kmsg"
	status=$?
	result "$status" "the supervisor keeps the watchdog open and logs when started $1"
	[ "$status" = 0 ] || cat "$WORK/out" "$WORK/kmsg"
}

handover_tree() {
	H=$WORK/handover
	mkdir -p "$H/chosen" "$H/out"
	printf 'b\000' > "$H/chosen/opendot,slot"
	printf '\000\000\000\001' > "$H/chosen/opendot,trial"
	: > "$H/kmsg"
	cat > "$H/init" <<'EOF'
#!/busybox sh
PATH=/bin
/busybox mkdir -p /bin /newroot /layers
/busybox --install -s /bin
/watchdogd || exit 1
mount -t tmpfs tmpfs /layers || exit 1
mkdir -p /layers/lower/run/opendot /layers/upper /layers/work
: > /layers/lower/run/opendot/reachable
mount -t overlay overlay -o lowerdir=/layers/lower,upperdir=/layers/upper,workdir=/layers/work /newroot || exit 1
mkdir -p /newroot/bin /newroot/proc /newroot/sys /newroot/dev /newroot/run /newroot/out
for f in /busybox $LIBS; do
	mkdir -p "/newroot$(dirname "$f")"
	cp "$f" "/newroot$f"
done
cp /system-init /newroot/init
for m in proc sys dev out; do
	mount --move "/$m" "/newroot/$m" || exit 1
done
exec switch_root /newroot /init
EOF
	cat > "$H/system-init" <<'EOF'
#!/busybox sh
PATH=/bin
/busybox --install -s /bin
report() {
	tries=0
	until [ -s /run/opendot/supervisor ] && grep -q "$1" /run/opendot/supervisor; do
		tries=$((tries + 1))
		[ "$tries" -lt 20 ] || return 1
		sleep 1
	done
	cat /run/opendot/supervisor
}
checked_centis() {
	sed -n 's/^checked \([0-9][0-9]*\)\.\([0-9][0-9]\)$/\1\2/p' /run/opendot/supervisor
}
report_after() {
	base=$1
	seen=0
	tries=0
	while [ "$seen" -lt 2 ]; do
		[ "$tries" -lt 30 ] || return 1
		tries=$((tries + 1))
		sleep 1
		now=$(checked_centis)
		[ -n "$now" ] && [ "$now" -gt "$base" ] || continue
		base=$now
		seen=$((seen + 1))
	done
	cat /run/opendot/supervisor
}
sleep 6
[ -f /run/opendot/reachable ] && [ ! -s /run/opendot/reachable ] && [ ! -e /run/opendot/supervisor ] && echo kept > /out/overlay
mount -t tmpfs tmpfs /run
report '^confirmed never$' > /out/first
mkdir /stale
: > /stale/reachable
mount -o bind /stale /run/opendot && [ -f /run/opendot/reachable ] && sleep 11 && [ ! -e /run/opendot/supervisor ] && echo kept > /out/bound
umount /run/opendot
report_after "$(checked_centis)" > /out/unbound
: > /run/opendot/reachable-file
ln -s reachable-file /run/opendot/reachable &&
	[ -L /run/opendot/reachable ] && [ -f /run/opendot/reachable ] &&
	report_after "$(checked_centis)" > /out/symlink
rm /run/opendot/reachable
: > /run/opendot/reachable
report '^confirmed [0-9]' > /out/second
cat /proc/uptime > /out/uptime
cat /proc/sys/kernel/random/boot_id > /out/boot-id
for p in /proc/[0-9]*; do
	[ "$(cat "$p/comm")" = watchdogd ] && kill -KILL "${p#/proc/}"
done
tries=0
while [ -e /run/opendot/supervisor ] && [ "$tries" -lt 10 ]; do
	tries=$((tries + 1))
	sleep 1
done
[ -e /run/opendot/supervisor ] || echo gone > /out/after
EOF
	chmod 0755 "$H/init" "$H/system-init"
}

handover_run() {
	libs=$(ldd "$BUSYBOX" 2> /dev/null | grep -o '/[^ ]*')
	set --
	for lib in $libs; do
		set -- "$@" --ro-bind "$lib" "$lib"
	done
	timeout 90 "$WORK/early-uptime" 20 bwrap --unshare-all --as-pid-1 --die-with-parent --uid 0 --gid 0 --cap-add ALL \
		--proc /proc --dev /dev --dev-bind /dev/null /dev/watchdog --bind "$H/kmsg" /dev/kmsg --tmpfs /sys \
		--ro-bind "$H/chosen" /sys/firmware/devicetree/base/chosen --bind "$H/out" /out \
		--ro-bind "$BUSYBOX" /busybox --ro-bind "$H/init" /init --ro-bind "$H/system-init" /system-init \
		--ro-bind "$WORK/watchdogd-static" /watchdogd "$@" --clearenv --setenv LIBS "$(echo $libs)" /init < /dev/null > "$WORK/out" 2>&1
}

handed_over() {
	result "$1" "$2"
	[ "$1" = 0 ] || tail -n 40 "$WORK/out" "$H/kmsg" "$H"/out/*
}

handover_tests() {
	${CC:-cc} -static -O2 -Wall -Wextra -Werror -o "$WORK/watchdogd-static" "$BOARD/stage1/opendot-watchdogd.c" 2> "$WORK/out"
	result $? "the supervisor compiles as a static program"
	${CC:-cc} -O2 -Wall -Wextra -Werror -o "$WORK/early-uptime" "$ROOT/tools/early-uptime.c" 2> "$WORK/out"
	result $? "the uptime helper compiles for the host"
	handover_tree
	handover_run
	first=$H/out/first
	[ "$(wc -l < "$first")" = 17 ] && grep -qx 'slot b' "$first" && grep -qx 'trial 1' "$first" &&
		grep -qx "boot-id $(cat "$H/out/boot-id")" "$first" && grep -qx 'end' "$first"
	handed_over $? "after switch_root the supervisor reports this boot to the new /run"
	[ -s "$H/out/overlay" ] && grep -qx 'confirmed never' "$first"
	handed_over $? "a marker left in the image while /run is not mounted confirms nothing"
	[ -s "$H/out/bound" ] && grep -qx 'confirmed never' "$H/out/unbound"
	handed_over $? "a marker in a folder that is not on the tmpfs of /run confirms nothing"
	grep -qx 'feed 1' "$first" && grep -qx 'alive 0' "$first" && grep -qx 'keepalive failed' "$first" &&
		grep -qx 'fed never' "$first" && grep -q 'refused a keepalive' "$H/kmsg"
	handed_over $? "a device that refuses the keepalive ioctl is reported as a failed feed"
	sym=$H/out/symlink
	first_checked=$(sed -n 's/^checked \([0-9][0-9]*\)\.\([0-9][0-9]\)$/\1\2/p' "$first")
	sym_checked=$(sed -n 's/^checked \([0-9][0-9]*\)\.\([0-9][0-9]\)$/\1\2/p' "$sym")
	grep -qx 'confirmed never' "$sym" && [ -n "$first_checked" ] && [ -n "$sym_checked" ] &&
		[ "$sym_checked" -gt "$first_checked" ]
	handed_over $? "the supervisor ignores a symlink to an empty reachability marker"
	confirmed=$(sed -n 's/^confirmed \([0-9]*\)\..*/\1/p' "$H/out/second")
	[ "${confirmed:-0}" -ge 20 ] && [ "$confirmed" -le "$(cut -d. -f1 "$H/out/uptime")" ]
	handed_over $? "the confirmation carries the uptime at which it was seen"
	[ -s "$H/out/after" ]
	handed_over $? "the report goes away when the supervisor is killed"
}

marker_tests() {
	removal=$(sed -n '/^rm -f "\$NEWROOT\/run\/opendot\/reachable"/,/^$/p' "$BOARD/stage1/init")
	printf 'log() {\n\techo "$*"\n}\nNEWROOT=$1\n%s\necho continued\n' "$removal" > "$WORK/removal"
	mkdir -p "$WORK/marker/run/opendot"
	: > "$WORK/marker/run/opendot/reachable"
	[ -n "$removal" ] && sh "$WORK/removal" "$WORK/marker" > "$WORK/out" 2>&1 && [ ! -e "$WORK/marker/run/opendot/reachable" ] && echo continued | cmp -s - "$WORK/out"
	result $? "stage 1 removes a marker below the new /run without a word"
	mkdir -p "$WORK/marker/run/opendot/reachable/kept"
	sh "$WORK/removal" "$WORK/marker" > "$WORK/out" 2> /dev/null
	[ "$(wc -l < "$WORK/out")" = 2 ] && grep -q 'reachability marker .* was not removed' "$WORK/out" && tail -n 1 "$WORK/out" | grep -qx continued
	result $? "stage 1 logs a marker it could not remove and goes on"
}

supervisor_tests() {
	marker_tests
	${CC:-cc} -O2 -Wall -o "$WORK/watchdogd" "$BOARD/stage1/opendot-watchdogd.c" 2> "$WORK/out"
	result $? "the supervisor compiles for the host"
	timeout 10 bwrap --unshare-all --die-with-parent --ro-bind / / --dev /dev --proc /proc --bind "$WORK" "$WORK" "$WORK/watchdogd"
	[ $? = 1 ]
	result $? "the supervisor reports a watchdog it cannot open, so stage 1 resets"
	supervises "with a console" ''
	supervises "without an initial console" '0<&- 1>&- 2>&-'
	supervises "without standard output and error" '1>&- 2>&-'
	handover_tests
}

audio_tests() {
	audio_cc=${AUDIO_CC:-aarch64-linux-gnu-gcc}
	if [ -z "${AUDIO_CC:-}" ] && [ "$(uname -m)" = aarch64 ]; then audio_cc=cc; fi
	[ -d "$WORK/base" ] || base_tree
	"$audio_cc" -static -O2 -Wall -Wextra -Werror -DOD_READ_ONLY "$ROOT/tools/od-alsactl.c" -o "$WORK/helper" || exit 1
	ram_init "$WORK/audio" --audio-read-only "$WORK/helper"
	cmp "$WORK/audio" "$ROOT/tools/ram-audio-init.sh" && ! grep -Eq 'keepalive|setsid|sh <' "$WORK/audio"
	result $? "audio overlay has only the dedicated init protocol"
	"$audio_cc" -static -O2 -Wall -Wextra -Werror "$ROOT/tools/od-alsactl.c" -o "$WORK/writable" || exit 1
	cp "$WORK/helper" "$WORK/wrong-arch"
	printf '\076\000' | dd of="$WORK/wrong-arch" bs=1 seek=18 conv=notrunc 2>/dev/null || exit 1
	"$audio_cc" -O2 -Wall -Wextra -Werror -DOD_READ_ONLY "$ROOT/tools/od-alsactl.c" -o "$WORK/dynamic" || exit 1
	for invalid in wrong-arch dynamic writable extras deadline; do
		case "$invalid" in
		wrong-arch|dynamic|writable) set -- --audio-read-only "$WORK/$invalid" ;;
		extras) set -- --audio-read-only "$WORK/helper" --extra-bin "$WORK/helper:/bin/extra" ;;
		deadline) set -- --deadman 900 --audio-read-only "$WORK/helper" ;;
		esac
		! PATH=$WORK/tools:$PATH sh "$MAKE_FIT" --image "$WORK/ram-Image" --dtb "$WORK/ram.dtb" \
			--out "$WORK/bad-$invalid" "$@" > "$WORK/out" 2>&1
		result $? "audio builder refuses $invalid"
	done
	mkdir -p "$BASE/proc/asound" "$BASE/proc/device-tree/sound" "$BASE/sys/class/mtd"
	i=0
	for name in brhgptlk_0 reserve_0 brhgptlk_1 reserve_1 brhgptlk_2 reserve_2 brhgptlk_3 ubi0; do
		m="$BASE/sys/class/mtd/mtd$i"
		mkdir "$m"
		echo "$name" > "$m/name"
		echo 0x0 > "$m/flags"
		i=$((i + 1))
	done
	echo 3407872 > "$BASE/sys/class/mtd/mtd7/offset"
	echo mt-snd-card > "$BASE/proc/asound/cards"
	echo Linux > "$BASE/proc/version"
	echo 'OpenDot Safe Mode and ramp switches are read-only' > "$BASE/messages"
	echo 'OpenDot limits verified on 2-0038, speaker playback disabled' >> "$BASE/messages"
	printf '\000\000\000\103\000\000\000\001\000\000\000\001\000\000\000\001\000\000\000\001' > "$BASE/proc/device-tree/sound/opendot,control-max"
	printf '\000\000\041\377\000\000\000\377\000\000\000\101\000\000\040\257\000\000\000\001\000\000\000\000\000\000\041\017\000\000\000\001\000\000\000\000' > "$BASE/proc/device-tree/sound/opendot,amp-registers"
	cat > "$BASE/usr/sbin/od-alsactl-ro" <<'S'
#!/bin/sh
[ "$#" = 2 ] && [ "$1" = get ] || exit 1
echo "$2" >> /calls
if [ "$2" = 'O05 I41 Switch' ]; then
	[ ! -f /late ] || cat /late >> /messages
	[ ! -f /lost ] || rm /messages
	[ ! -f /droplock ] || { grep -vF 'Safe Mode and ramp switches are read-only' /messages > /messages.new; cat /messages.new > /messages; }
	[ ! -f /driftprop ] || busybox dd if=/proc/device-tree/sound/opendot,control-max bs=1 count=1 2>/dev/null >> /proc/device-tree/sound/opendot,control-max
fi
case $2 in
'Digital Volume') max=67; value=0 ;;
'Speaker Volume') max=1; value=0 ;;
'Safe Mode Switch'|'Ramp Up Switch'|'Ramp Down Switch') max=1; value=1 ;;
'O04 I40 Switch') max=1; value=0 ;;
'O05 I41 Switch') max=1; value=1 ;;
*) exit 1 ;;
esac
[ ! -e /bad ] || value=2
echo "$2 min=0 max=$max values=$value"
S
	chmod +x "$BASE/usr/sbin/od-alsactl-ro"
	for scenario in ok writable first extra missing wrong offset ubi enabled log card feed bad report command truncated nul boot-error afe-ok afe-boot afe-before afe-after stale stalled late-stalled late-error late-fault late-ok lost prefixed missing-lock dup-lock dup-limits reversed wrong-lock wrong-limits drop-lock-pre drop-lock-post control-max-absent control-max-short control-max-trailing control-max-changed amp-registers-absent amp-registers-short amp-registers-trailing amp-registers-changed drift-pre drift-post; do
		ram_tree "$WORK/audio"
		: > "$T/log"
		sed -i -e 's|busybox dmesg|cat /messages|' -e 's| < /dev/ttyGS0 > /dev/ttyGS0 2>\&1||' \
			-e 's|^while :; do sleep 60; done|exit 0|' "$T/init"
		m=$T/sys/class/mtd
		dt=$T/proc/device-tree/sound
		expected=0
		response=refused
		request='REPORT\nREAD\n'
		case $scenario in
		ok) expected=7; response=complete ;;
		boot-error) echo 'I2C bus error' >> "$T/messages" ;;
		afe-ok) echo "mt8519-afe-pcm: registered" >> "$T/messages"; expected=7; response=complete ;;
		afe-boot) echo 'mt8519-afe-pcm: failed to enable clock' >> "$T/messages" ;;
		afe-before) sed -i '/request 5 READ/i\	echo "timeout in mt8519-afe" >> /messages' "$T/init" ;;
		afe-after) echo 'mt8519-afe-pcm: register read -EIO' > "$T/late"; expected=7 ;;
		stale) sed -i '/request 5 READ/i\	echo "timeout in mt65xx" >> /messages' "$T/init" ;;
		stalled) sed -i '/^5)$/a\	exec /bin/busybox sleep 3' "$T/usr/sbin/sleep" ;;
		late-stalled) sed -i '/^		: > \/dev\/ram-audio-fed/i\		[ ! -s /calls ] || /bin/busybox sleep 3' "$T/init"; expected=7 ;;
		late-error) echo 'max98396 test -EREMOTEIO' > "$T/late"; expected=7 ;;
		late-fault) echo 'NACK from cannoli-board-probe' > "$T/late"; expected=7 ;;
		late-ok) echo 'unrelated service timeout' > "$T/late"; expected=7; response=complete ;;
		lost) touch "$T/lost"; expected=7 ;;
		prefixed)
			sed -i '1s/^/[  1.0] mt8519-mendocino: /; 2s/^/[  1.2] mt8519-mendocino: /; 1a unrelated event' "$T/messages"
			expected=7; response=complete ;;
		missing-lock) sed -i '1d' "$T/messages" ;;
		dup-lock) sed -i '1p' "$T/messages" ;;
		dup-limits) sed -i '2p' "$T/messages" ;;
		reversed) sed -i '1h; 1d; 2G' "$T/messages" ;;
		wrong-lock) sed -i '1s/$/ changed/' "$T/messages" ;;
		wrong-limits) sed -i '2s/$/ changed/' "$T/messages" ;;
		drop-lock-pre) sed -i '/request 5 READ/i\	grep -vF "Safe Mode and ramp switches are read-only" /messages > /m2; cat /m2 > /messages' "$T/init" ;;
		drop-lock-post) touch "$T/droplock"; expected=7 ;;
		control-max-absent) rm "$dt/opendot,control-max" ;;
		control-max-short) printf '\000\000\000\103\000\000\000\001\000\000\000\001\000\000\000\001\000\000\000' > "$dt/opendot,control-max" ;;
		control-max-trailing) printf '\000' >> "$dt/opendot,control-max" ;;
		control-max-changed) printf '\000\000\000\177\000\000\000\001\000\000\000\001\000\000\000\001\000\000\000\001' > "$dt/opendot,control-max" ;;
		amp-registers-absent) rm "$dt/opendot,amp-registers" ;;
		amp-registers-short) printf '\000\000\041\377\000\000\000\377\000\000\000\101\000\000\040\257\000\000\000\001\000\000\000\000\000\000\041\017\000\000\000\001\000\000\000' > "$dt/opendot,amp-registers" ;;
		amp-registers-trailing) printf '\000' >> "$dt/opendot,amp-registers" ;;
		amp-registers-changed) printf '\000\000\041\376\000\000\000\377\000\000\000\101\000\000\040\257\000\000\000\001\000\000\000\000\000\000\041\017\000\000\000\001\000\000\000\000' > "$dt/opendot,amp-registers" ;;
		drift-pre) sed -i '/request 5 READ/i\	busybox dd if=/proc/device-tree/sound/opendot,control-max bs=1 count=1 2>/dev/null >> /proc/device-tree/sound/opendot,control-max' "$T/init" ;;
		drift-post) touch "$T/driftprop"; expected=7 ;;
		writable) echo 0x400 > "$m/mtd7/flags" ;;
		first) echo 0x400 > "$m/mtd0/flags" ;;
		extra) mkdir "$m/mtd8"; echo 0x0 > "$m/mtd8/flags" ;;
		missing) rm "$m/mtd2/flags" ;;
		wrong) echo other > "$m/mtd7/name" ;;
		offset) echo 0 > "$m/mtd7/offset" ;;
		ubi) mkdir -p "$T/sys/class/ubi/ubi0" ;;
		enabled) touch "$T/proc/device-tree/sound/opendot,playback-enabled" ;;
		log) : > "$T/messages" ;;
		card) echo Loopback > "$T/proc/asound/cards" ;;
		feed) sed -i 's/^report() {$/report() { feeder=9999999/' "$T/init" ;;
		bad) touch "$T/bad"; expected=1 ;;
		truncated) request='REPORT\nREAD' ;;
		nul) request='REPORT\nREAD\000' ;;
		report) request='REPORT\n' ;;
		command) request='REPORT\necho touched > /wrong\n' ;;
		esac
		: > "$T/calls"
		printf '%b' "$request" | timeout 4 bwrap --unshare-all --die-with-parent --bind "$T" / \
			--dev-bind /dev/null /dev/watchdog --dev-bind /dev/null /dev/null --dev-bind /dev/null /dev/ttyGS0 --clearenv /init > "$T/out" 2>&1 &&
			grep -qx "RAM audio $response" "$T/out" && [ "$(wc -l < "$T/calls")" -eq "$expected" ] && [ ! -e "$T/wrong" ]
		status=$?
		if [ -f "$T/late" ]; then
			grep -Fxq 'RAM audio final log' "$T/out" && grep -Fxq "$(cat "$T/late")" "$T/out" || status=1
		fi
		verdict "$status" "audio $scenario returns $response with $expected mixer reads"
	done
	for fault in missing full; do
		ram_tree "$WORK/audio"
		set --
		if [ "$fault" = full ]; then
			set -- --dev-bind /dev/full /dev/watchdog
		fi
		timeout 2 bwrap --unshare-all --die-with-parent --bind "$T" / "$@" \
			--dev-bind /dev/null /dev/null --dev-bind /dev/null /dev/ttyGS0 --clearenv /init > "$T/out" 2>&1
		[ "$?" = 124 ] && [ ! -e "$T/calls" ] && [ ! -f "$T/dev/ram-audio-fed" ] &&
			{ [ "$fault" = missing ] || [ "$(cat "$T/proc/sysrq-trigger")" = b ]; }
		result $? "audio watchdog $fault keeps PID 1 alive without mixer access"
	done
}

for part in $PARTS; do
	case "$part" in
	config) config_tests ;;
	ram) ram_tests ;;
	audio) audio_tests ;;
	supervisor) supervisor_tests ;;
	*)
		echo "usage: $0 [config] [ram] [audio] [supervisor]" >&2
		exit 2
		;;
	esac
done
echo "$((TESTS - FAILS)) of $TESTS passed"
[ "$FAILS" = 0 ] && [ "$TESTS" -gt 0 ]
