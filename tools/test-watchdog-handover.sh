#!/bin/sh
set -u

ROOT=$(cd "$(dirname "$0")/.." && pwd)
BOARD=$ROOT/buildroot/board/cannoli
CHECK=$BOARD/stage1/check-watchdog.sh
MAKE_FIT=${MAKE_FIT:-$ROOT/tools/make-ram-linux-fit.sh}
BUSYBOX=${BUSYBOX:-$(command -v busybox)}
PARTS=${*:-config ram supervisor}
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
	for a in sh cat grep readlink; do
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
	grep -q ' -> /dev/watchdog$' "$WORK/out" && grep -q '^opendot-watchdogd: timeout ' "$WORK/kmsg"
	status=$?
	result "$status" "the supervisor keeps the watchdog open and logs when started $1"
	[ "$status" = 0 ] || cat "$WORK/out" "$WORK/kmsg"
}

supervisor_tests() {
	${CC:-cc} -O2 -Wall -o "$WORK/watchdogd" "$BOARD/stage1/opendot-watchdogd.c" 2> "$WORK/out"
	result $? "the supervisor compiles for the host"
	timeout 10 bwrap --unshare-all --die-with-parent --ro-bind / / --dev /dev --proc /proc --bind "$WORK" "$WORK" "$WORK/watchdogd"
	[ $? = 1 ]
	result $? "the supervisor reports a watchdog it cannot open, so stage 1 resets"
	supervises "with a console" ''
	supervises "without an initial console" '0<&- 1>&- 2>&-'
	supervises "without standard output and error" '1>&- 2>&-'
}

for part in $PARTS; do
	case "$part" in
	config) config_tests ;;
	ram) ram_tests ;;
	supervisor) supervisor_tests ;;
	*)
		echo "usage: $0 [config] [ram] [supervisor]" >&2
		exit 2
		;;
	esac
done
echo "$((TESTS - FAILS)) of $TESTS passed"
[ "$FAILS" = 0 ] && [ "$TESTS" -gt 0 ]
