#!/bin/sh
set -u

ROOT=$(cd "$(dirname "$0")/.." && pwd)
BUILD_IMAGE=$ROOT/tools/build-image.sh
REVISION=$(git -C "$ROOT" describe --always --dirty --abbrev=40 --exclude='*')
POST_BUILD=$ROOT/buildroot/board/cannoli/post-build.sh
SHELL_UNDER_TEST=${1:-sh}
WORK=$(mktemp -d "${TMPDIR:-/tmp}/opendot-image-https-test.XXXXXX")
failures=0
checks=0

cleanup() {
	rm -rf "$WORK"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

check() {
	checks=$((checks + 1))
	if eval "$1"; then
		echo "ok   $2"
	else
		echo "FAIL $2"
		failures=$((failures + 1))
	fi
}

status=0

status_zero() {
	[ "$status" -eq 0 ]
}

status_nonzero() {
	[ "$status" -ne 0 ]
}

mkdir -p "$WORK/bin" "$WORK/out/build/images"
: > "$WORK/out/build/images/cannoli-612-Image"
: > "$WORK/out/build/images/mt8519-amazon-cannoli-ro.dtb"
: > "$WORK/out/build/images/mt8519-amazon-cannoli-ram.dtb"
: > "$WORK/out/build/images/system-cannoli-base.sqfs"

cat > "$WORK/bin/docker" <<'STUB'
#!/bin/sh
{
	echo "-- $1"
	for arg in "$@"; do
		case $arg in
		*'
'*) arg='<script>' ;;
		esac
		printf '%s\n' "$arg"
	done
} >> "$FAKE_DIR/docker.log"
[ "$1" != build ] || cat > /dev/null
exit 0
STUB
cat > "$WORK/bin/cargo" <<'STUB'
#!/bin/sh
kind=cargo
binary=opendot-agent
content=
for arg in "$@"; do
	[ "$arg" != opendot-boot-observe ] || { kind=observer; binary=opendot-boot-observe; }
	[ "$arg" != opendot-improv ] || { kind=improv; binary=opendot-improv; }
	[ "$arg" != opendot-data-save ] || { kind=datastore; binary=opendot-data-save; }
	[ "$arg" != ul9-ring ] || { kind=ul9; content=opendot-agent-ul9; }
	[ "$arg" != ul9-button ] || { kind=ul9; content=opendot-agent-ul9; }
	[ "$arg" != satellite-ring,announce-https,speaker-output ] || { kind=ul9; content=opendot-agent-satellite; }
done
: "${content:=$binary}"
echo "$kind" >> "@WORK@/cargo.order"
pwd > "@WORK@/$kind.cwd"
env > "@WORK@/$kind.env"
printf '%s\n' "$@" > "@WORK@/$kind.args"
mkdir -p "$CARGO_TARGET_DIR/aarch64-unknown-linux-musl/release"
echo "$content" > "$CARGO_TARGET_DIR/aarch64-unknown-linux-musl/release/$binary"
[ ! -e "@WORK@/$kind.nobinary" ] || rm -f "$CARGO_TARGET_DIR/aarch64-unknown-linux-musl/release/$binary"
[ "$kind" = cargo ] || echo "{\"reason\":\"compiler-artifact\",\"stub\":\"$kind\"}"
echo '{"reason":"compiler-artifact","stub":true}'
echo "cargo stub diagnostic" >&2
if [ -e "@WORK@/$kind.fail" ]; then
	echo '{"reason":"build-finished","success":false}'
	exit 101
fi
echo '{"reason":"build-finished","success":true}'
STUB
cat > "$WORK/bin/rustc" <<'STUB'
#!/bin/sh
pwd > "@WORK@/rustc.cwd"
env > "@WORK@/rustc.env"
printf '%s\n' "$@" > "@WORK@/rustc.args"
if [ -e "@WORK@/rustc.fail" ]; then
	echo "rustc stub failure" >&2
	exit 1
fi
if [ -e "@WORK@/rustc.empty" ]; then
	exit 0
fi
echo "@WORK@/sysroot"
STUB
sed -i "s#@WORK@#$WORK#g" "$WORK/bin/cargo" "$WORK/bin/rustc"
chmod 755 "$WORK/bin/docker" "$WORK/bin/cargo" "$WORK/bin/rustc"
export FAKE_DIR=$WORK

run_build_image() {
	rm -f "$WORK/docker.log"
	env -u OPENDOT_AGENT_HTTPS -u OPENDOT_BOOT_OBSERVER -u OPENDOT_IMPROV -u OPENDOT_UL9_RING -u OPENDOT_UL9_BUTTON -u OPENDOT_MUTE_DIAG -u OPENDOT_SATELLITE -u OPENDOT_UBOOT_UPDATES -u OPENDOT_WRITABLE_DATA -u OPENDOT_WAKE_WORD -u OPENDOT_LOCAL_STOP -u OPENDOT_OTA PATH="$WORK/bin:$PATH" OPENDOT_OUT="$WORK/out" OPENDOT_LOCAL_DIR="$WORK/none" \
		OPENDOT_JOBS=3 OPENDOT_STOCK_LOADER=0 "$@" > "$WORK/image.out" 2>&1
}

build_image() {
	value=$1
	shift
	run_build_image env OPENDOT_AGENT_HTTPS="$value" "$SHELL_UNDER_TEST" "$BUILD_IMAGE" "$@"
}

expected_run() {
	cat <<RUN
-- run
run
--rm
-v
$ROOT:/opendot:ro
-v
$WORK/out:/out
-e
OPENDOT_LOCAL_DIR=/local
-e
BUILDROOT_VERSION=2026.02.3
-e
BUILDROOT_COMMIT=679b9ead7620bbf193620d1ebf56f53c1764d37a
-e
BR2_DL_DIR=/out/dl
-e
JOBS=3
-e
TARGETS=$1
-e
STOCK_LOADER=${4:-0}
-e
OPENDOT_AGENT_HTTPS=$2
-e
OPENDOT_BOOT_OBSERVER=${3:-0}
-e
OPENDOT_IMPROV=${5:-0}
-e
OPENDOT_UL9_RING=${6:-0}
-e
OPENDOT_UL9_BUTTON=${7:-0}
-e
OPENDOT_MUTE_DIAG=${8:-0}
-e
OPENDOT_SATELLITE=${9:-0}
-e
OPENDOT_UBOOT_UPDATES=${10:-0}
-e
OPENDOT_WRITABLE_DATA=${11:-0}
-e
OPENDOT_WAKE_WORD=${12:-stock}
-e
OPENDOT_LOCAL_STOP=${13:-0}
-e
OPENDOT_REVISION=$REVISION
opendot-buildroot
sh
-euc
<script>
RUN
}

run_logged() {
	sed -n '/^-- run$/,$p' "$WORK/docker.log"
}

run_build_image "$SHELL_UNDER_TEST" "$BUILD_IMAGE"
status=$?
expected_run all 0 > "$WORK/expected"
run_logged > "$WORK/actual"
check 'status_zero' "build-image without the variable succeeds"
check 'grep -qx -e "-- build" "$WORK/docker.log"' "build-image builds the container image first"
check 'cmp -s "$WORK/expected" "$WORK/actual"' "build-image without the variable passes OPENDOT_AGENT_HTTPS=0, OPENDOT_BOOT_OBSERVER=0 and OPENDOT_IMPROV=0 and nothing else new"

build_image 0 all
status=$?
run_logged > "$WORK/actual"
check 'status_zero' "build-image with 0 succeeds"
check 'cmp -s "$WORK/expected" "$WORK/actual"' "build-image with 0 passes OPENDOT_AGENT_HTTPS=0"

build_image 1 all
status=$?
run_logged > "$WORK/actual"
expected_run all 1 > "$WORK/expected"
check 'status_zero' "build-image with 1 succeeds"
check 'cmp -s "$WORK/expected" "$WORK/actual"' "build-image with 1 passes OPENDOT_AGENT_HTTPS=1 and nothing else changes"

build_image 1 linux-rebuild all
status=$?
run_logged > "$WORK/actual"
expected_run "linux-rebuild all" 1 > "$WORK/expected"
check 'status_zero && cmp -s "$WORK/expected" "$WORK/actual"' "build-image with 1 keeps the target arguments"

for value in "" 2 yes true " 1" "1 " 01 -1 0x1 "1;0"; do
	build_image "$value" all
	status=$?
	check 'status_nonzero && [ ! -e "$WORK/docker.log" ] && grep -q "OPENDOT_AGENT_HTTPS must be 0 or 1" "$WORK/image.out"' "build-image refuses OPENDOT_AGENT_HTTPS='$value' before any docker call"
done

for https in 0 1; do
	for observer in 0 1; do
		run_build_image env OPENDOT_AGENT_HTTPS="$https" OPENDOT_BOOT_OBSERVER="$observer" "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
		status=$?
		run_logged > "$WORK/actual"
		expected_run all "$https" "$observer" > "$WORK/expected"
		check 'status_zero && cmp -s "$WORK/expected" "$WORK/actual"' "build-image passes OPENDOT_BOOT_OBSERVER=$observer right after OPENDOT_AGENT_HTTPS=$https"
	done
done

for value in "" 2 yes true " 1" "1 " 01 -1 0x1 "1;0"; do
	run_build_image env OPENDOT_BOOT_OBSERVER="$value" "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
	status=$?
	check 'status_nonzero && [ ! -e "$WORK/docker.log" ] && grep -q "OPENDOT_BOOT_OBSERVER must be 0 or 1" "$WORK/image.out"' "build-image refuses OPENDOT_BOOT_OBSERVER='$value' before any docker call"
done

run_build_image env OPENDOT_BOOT_OBSERVER=1 OPENDOT_STOCK_LOADER=1 "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
status=$?
check 'status_nonzero && [ ! -e "$WORK/docker.log" ] && grep -qi "stock.loader" "$WORK/image.out"' "build-image refuses the observer with the stock loader before any docker call"

run_build_image env OPENDOT_BOOT_OBSERVER=0 OPENDOT_STOCK_LOADER=1 "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
status=$?
run_logged > "$WORK/actual"
expected_run all 0 0 1 > "$WORK/expected"
check 'status_zero && cmp -s "$WORK/expected" "$WORK/actual"' "build-image without the observer still accepts the stock loader"

for https in 0 1; do
	for observer in 0 1; do
		for improv in 0 1; do
			run_build_image env OPENDOT_AGENT_HTTPS="$https" OPENDOT_BOOT_OBSERVER="$observer" OPENDOT_IMPROV="$improv" "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
			status=$?
			run_logged > "$WORK/actual"
			expected_run all "$https" "$observer" 0 "$improv" > "$WORK/expected"
			check 'status_zero && cmp -s "$WORK/expected" "$WORK/actual"' "build-image passes OPENDOT_IMPROV=$improv right after OPENDOT_BOOT_OBSERVER=$observer with OPENDOT_AGENT_HTTPS=$https"
		done
	done
done

run_build_image env OPENDOT_AGENT_HTTPS=1 OPENDOT_IMPROV=1 "$SHELL_UNDER_TEST" "$BUILD_IMAGE" linux-rebuild all
status=$?
run_logged > "$WORK/actual"
expected_run "linux-rebuild all" 1 0 0 1 > "$WORK/expected"
check 'status_zero && cmp -s "$WORK/expected" "$WORK/actual"' "build-image with improv keeps the target arguments"

for value in "" 2 yes true " 1" "1 " 01 -1 0x1 "1;0"; do
	run_build_image env OPENDOT_IMPROV="$value" "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
	status=$?
	check 'status_nonzero && [ ! -e "$WORK/docker.log" ] && grep -q "OPENDOT_IMPROV must be 0 or 1" "$WORK/image.out"' "build-image refuses OPENDOT_IMPROV='$value' before any docker call"
done

for observer in 0 1; do
	run_build_image env OPENDOT_IMPROV=1 OPENDOT_BOOT_OBSERVER="$observer" OPENDOT_STOCK_LOADER=1 "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
	status=$?
	check 'status_nonzero && [ ! -e "$WORK/docker.log" ] && grep -qi "stock.loader" "$WORK/image.out"' "build-image refuses improv with the stock loader and OPENDOT_BOOT_OBSERVER=$observer before any docker call"
done

run_build_image env OPENDOT_IMPROV=0 OPENDOT_STOCK_LOADER=1 "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
status=$?
run_logged > "$WORK/actual"
expected_run all 0 0 1 0 > "$WORK/expected"
check 'status_zero && cmp -s "$WORK/expected" "$WORK/actual"' "build-image without improv still accepts the stock loader"

for https in 0 1; do
	for observer in 0 1; do
		for improv in 0 1; do
			for ul9 in 0 1; do
				run_build_image env OPENDOT_AGENT_HTTPS="$https" OPENDOT_BOOT_OBSERVER="$observer" OPENDOT_IMPROV="$improv" OPENDOT_UL9_RING="$ul9" "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
				status=$?
				run_logged > "$WORK/actual"
				expected_run all "$https" "$observer" 0 "$improv" "$ul9" > "$WORK/expected"
				check 'status_zero && cmp -s "$WORK/expected" "$WORK/actual"' "build-image passes OPENDOT_UL9_RING=$ul9 right after OPENDOT_IMPROV=$improv with OPENDOT_BOOT_OBSERVER=$observer and OPENDOT_AGENT_HTTPS=$https"
			done
		done
	done
done

run_build_image env OPENDOT_UL9_RING=1 "$SHELL_UNDER_TEST" "$BUILD_IMAGE" linux-rebuild all
status=$?
run_logged > "$WORK/actual"
expected_run "linux-rebuild all" 0 0 0 0 1 > "$WORK/expected"
check 'status_zero && cmp -s "$WORK/expected" "$WORK/actual"' "build-image with the ul9 ring keeps the target arguments"

for value in "" 2 yes true " 1" "1 " 01 -1 0x1 "1;0"; do
	run_build_image env OPENDOT_UL9_RING="$value" "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
	status=$?
	check 'status_nonzero && [ ! -e "$WORK/docker.log" ] && grep -q "OPENDOT_UL9_RING must be 0 or 1" "$WORK/image.out"' "build-image refuses OPENDOT_UL9_RING='$value' before any docker call"
done

for https in 0 1; do
	for observer in 0 1; do
		for improv in 0 1; do
			run_build_image env OPENDOT_UL9_RING=1 OPENDOT_AGENT_HTTPS="$https" OPENDOT_BOOT_OBSERVER="$observer" OPENDOT_IMPROV="$improv" OPENDOT_STOCK_LOADER=1 "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
			status=$?
			check 'status_nonzero && [ ! -e "$WORK/docker.log" ] && grep -q "requires OpenDot U-Boot" "$WORK/image.out"' "build-image refuses the ul9 ring with the stock loader before any docker call (HTTPS=$https observer=$observer improv=$improv)"
		done
	done
done

run_build_image env OPENDOT_UL9_RING=1 OPENDOT_STOCK_LOADER=1 "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
status=$?
check 'status_nonzero && [ ! -e "$WORK/docker.log" ] && grep -q "OPENDOT_UL9_RING requires OpenDot U-Boot" "$WORK/image.out"' "build-image names the ul9 ring when it alone conflicts with the stock loader"

run_build_image env OPENDOT_UL9_RING=0 OPENDOT_STOCK_LOADER=1 "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
status=$?
run_logged > "$WORK/actual"
expected_run all 0 0 1 0 0 > "$WORK/expected"
check 'status_zero && cmp -s "$WORK/expected" "$WORK/actual"' "build-image without the ul9 ring still accepts the stock loader"

run_build_image env OPENDOT_UL9_RING=2 OPENDOT_IMPROV=2 "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
status=$?
check 'status_nonzero && [ ! -e "$WORK/docker.log" ]' "build-image refuses simultaneous malformed values before any docker call"

for https in 0 1; do
	for observer in 0 1; do
		for improv in 0 1; do
			run_build_image env OPENDOT_AGENT_HTTPS="$https" OPENDOT_BOOT_OBSERVER="$observer" OPENDOT_IMPROV="$improv" OPENDOT_UL9_RING=0 OPENDOT_UL9_BUTTON=1 "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
			status=$?
			run_logged > "$WORK/actual"
			expected_run all "$https" "$observer" 0 "$improv" 0 1 > "$WORK/expected"
			check 'status_zero && cmp -s "$WORK/expected" "$WORK/actual"' "build-image passes OPENDOT_UL9_BUTTON=1 right after OPENDOT_UL9_RING=0 with OPENDOT_IMPROV=$improv, OPENDOT_BOOT_OBSERVER=$observer and OPENDOT_AGENT_HTTPS=$https"
		done
	done
done

run_build_image env OPENDOT_UL9_BUTTON=1 "$SHELL_UNDER_TEST" "$BUILD_IMAGE" linux-rebuild all
status=$?
run_logged > "$WORK/actual"
expected_run "linux-rebuild all" 0 0 0 0 0 1 > "$WORK/expected"
check 'status_zero && cmp -s "$WORK/expected" "$WORK/actual"' "build-image with the ul9 button keeps the target arguments"

run_build_image env OPENDOT_UL9_RING=1 OPENDOT_UL9_BUTTON=0 "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
status=$?
run_logged > "$WORK/actual"
expected_run all 0 0 0 0 1 0 > "$WORK/expected"
check 'status_zero && cmp -s "$WORK/expected" "$WORK/actual"' "build-image keeps the ul9 ring selection with the button explicitly off"

for value in "" 2 yes true " 1" "1 " 01 -1 0x1 "1;0"; do
	run_build_image env OPENDOT_UL9_BUTTON="$value" "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
	status=$?
	check 'status_nonzero && [ ! -e "$WORK/docker.log" ] && grep -q "OPENDOT_UL9_BUTTON must be 0 or 1" "$WORK/image.out"' "build-image refuses OPENDOT_UL9_BUTTON='$value' before any docker call"
done

for https in 0 1; do
	for observer in 0 1; do
		for improv in 0 1; do
			run_build_image env OPENDOT_UL9_BUTTON=1 OPENDOT_AGENT_HTTPS="$https" OPENDOT_BOOT_OBSERVER="$observer" OPENDOT_IMPROV="$improv" OPENDOT_STOCK_LOADER=1 "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
			status=$?
			check 'status_nonzero && [ ! -e "$WORK/docker.log" ] && grep -q "requires OpenDot U-Boot" "$WORK/image.out"' "build-image refuses the ul9 button with the stock loader before any docker call (HTTPS=$https observer=$observer improv=$improv)"
			run_build_image env OPENDOT_UL9_BUTTON=1 OPENDOT_UL9_RING=1 OPENDOT_AGENT_HTTPS="$https" OPENDOT_BOOT_OBSERVER="$observer" OPENDOT_IMPROV="$improv" "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
			status=$?
			check 'status_nonzero && [ ! -e "$WORK/docker.log" ] && grep -q "OPENDOT_UL9_BUTTON is incompatible with OPENDOT_UL9_RING=1" "$WORK/image.out"' "build-image refuses the ul9 button together with the ul9 ring before any docker call (HTTPS=$https observer=$observer improv=$improv)"
		done
	done
done

run_build_image env OPENDOT_UL9_BUTTON=1 OPENDOT_STOCK_LOADER=1 "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
status=$?
check 'status_nonzero && [ ! -e "$WORK/docker.log" ] && grep -q "OPENDOT_UL9_BUTTON requires OpenDot U-Boot" "$WORK/image.out"' "build-image names the ul9 button when it alone conflicts with the stock loader"

run_build_image env OPENDOT_UL9_BUTTON=0 OPENDOT_STOCK_LOADER=1 "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
status=$?
run_logged > "$WORK/actual"
expected_run all 0 0 1 0 0 0 > "$WORK/expected"
check 'status_zero && cmp -s "$WORK/expected" "$WORK/actual"' "build-image without the ul9 button still accepts the stock loader"

for diag in 0 1; do
	run_build_image env OPENDOT_MUTE_DIAG="$diag" OPENDOT_UL9_BUTTON=1 "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
	status=$?
	expected_run all 0 0 0 0 0 1 "$diag" > "$WORK/expected"
	run_logged > "$WORK/actual"
	check 'status_zero && cmp -s "$WORK/expected" "$WORK/actual"' "build-image passes OPENDOT_MUTE_DIAG=$diag with the ul9 button"
done
for value in "" 2 yes 01 "1 "; do
	run_build_image env OPENDOT_MUTE_DIAG="$value" "$SHELL_UNDER_TEST" "$BUILD_IMAGE"
	status=$?
	check 'status_nonzero && [ ! -e "$WORK/docker.log" ] && grep -q "OPENDOT_MUTE_DIAG must be 0 or 1" "$WORK/image.out"' "build-image refuses invalid mute diagnostic mode"
done
run_build_image env OPENDOT_MUTE_DIAG=1 OPENDOT_STOCK_LOADER=1 "$SHELL_UNDER_TEST" "$BUILD_IMAGE"
status=$?
check 'status_nonzero && [ ! -e "$WORK/docker.log" ] && grep -q "OPENDOT_MUTE_DIAG requires OpenDot U-Boot" "$WORK/image.out"' "build-image refuses mute diagnostics with the stock loader"

for value in 0 1; do
	run_build_image env OPENDOT_SATELLITE="$value" "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
	status=$?
	expected_run all 0 0 0 0 0 0 "$value" "$value" > "$WORK/expected"
	run_logged > "$WORK/actual"
	check 'status_zero && cmp -s "$WORK/expected" "$WORK/actual"' "build-image passes OPENDOT_SATELLITE=$value, which implies OPENDOT_MUTE_DIAG=$value"
done
run_build_image env OPENDOT_SATELLITE=1 OPENDOT_MUTE_DIAG=0 "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
status=$?
expected_run all 0 0 0 0 0 0 1 1 > "$WORK/expected"
run_logged > "$WORK/actual"
check 'status_zero && cmp -s "$WORK/expected" "$WORK/actual"' "build-image turns the mute diagnostics on for the satellite even when they are set to 0"
run_build_image env OPENDOT_SATELLITE=0 OPENDOT_MUTE_DIAG=1 "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
status=$?
expected_run all 0 0 0 0 0 0 1 0 > "$WORK/expected"
run_logged > "$WORK/actual"
check 'status_zero && cmp -s "$WORK/expected" "$WORK/actual"' "build-image keeps the mute diagnostics without the satellite"
for value in "" 2 yes 01 "1 "; do
	run_build_image env OPENDOT_SATELLITE="$value" "$SHELL_UNDER_TEST" "$BUILD_IMAGE"
	status=$?
	check 'status_nonzero && [ ! -e "$WORK/docker.log" ] && grep -q "OPENDOT_SATELLITE must be 0 or 1" "$WORK/image.out"' "build-image refuses OPENDOT_SATELLITE='$value' before any docker call"
done
run_build_image env OPENDOT_SATELLITE=1 OPENDOT_STOCK_LOADER=1 "$SHELL_UNDER_TEST" "$BUILD_IMAGE"
status=$?
check 'status_nonzero && [ ! -e "$WORK/docker.log" ] && grep -q "OPENDOT_SATELLITE requires OpenDot U-Boot" "$WORK/image.out"' "build-image refuses the satellite with the stock loader"
for other in OPENDOT_UL9_RING OPENDOT_UL9_BUTTON; do
	run_build_image env OPENDOT_SATELLITE=1 "$other=1" "$SHELL_UNDER_TEST" "$BUILD_IMAGE"
	status=$?
	check 'status_nonzero && [ ! -e "$WORK/docker.log" ] && grep -q "OPENDOT_SATELLITE is incompatible with OPENDOT_UL9_RING=1 and OPENDOT_UL9_BUTTON=1" "$WORK/image.out"' "build-image refuses the satellite together with $other=1"
done

for updates in 0 1; do
	run_build_image env OPENDOT_UBOOT_UPDATES="$updates" OPENDOT_OTA=1 "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
	status=$?
	expected_run all 0 0 0 0 0 0 0 0 "$updates" | sed "s#^$WORK/out:/out\$#&\n-e\nOPENDOT_OTA=1#" > "$WORK/expected"
	run_logged > "$WORK/actual"
	check 'status_zero && cmp -s "$WORK/expected" "$WORK/actual"' "build-image passes OPENDOT_UBOOT_UPDATES=$updates"
done
for value in "" 2 yes 01 "1 "; do
	run_build_image env OPENDOT_UBOOT_UPDATES="$value" OPENDOT_OTA=1 "$SHELL_UNDER_TEST" "$BUILD_IMAGE"
	status=$?
	check 'status_nonzero && [ ! -e "$WORK/docker.log" ] && grep -q "OPENDOT_UBOOT_UPDATES must be 0 or 1" "$WORK/image.out"' "build-image refuses OPENDOT_UBOOT_UPDATES='$value' before any docker call"
done
run_build_image env OPENDOT_UBOOT_UPDATES=1 OPENDOT_OTA=1 OPENDOT_STOCK_LOADER=1 "$SHELL_UNDER_TEST" "$BUILD_IMAGE"
status=$?
check 'status_nonzero && [ ! -e "$WORK/docker.log" ] && grep -q "OPENDOT_UBOOT_UPDATES requires OpenDot U-Boot" "$WORK/image.out"' "build-image refuses loader updates with the stock loader"
for ota in unset 0; do
	set -- env OPENDOT_UBOOT_UPDATES=1
	[ "$ota" = unset ] || set -- "$@" OPENDOT_OTA="$ota"
	run_build_image "$@" "$SHELL_UNDER_TEST" "$BUILD_IMAGE"
	status=$?
	check 'status_nonzero && [ ! -e "$WORK/docker.log" ] && grep -q "OPENDOT_UBOOT_UPDATES requires OPENDOT_OTA=1" "$WORK/image.out"' "build-image refuses loader updates with OPENDOT_OTA $ota"
done

mkdir -p "$WORK/access"
echo wifi > "$WORK/access/wpa_supplicant.conf"
echo key > "$WORK/access/authorized_keys"
for data in 0 1; do
	run_build_image env OPENDOT_WRITABLE_DATA="$data" OPENDOT_LOCAL_DIR="$WORK/access" "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
	status=$?
	expected_run all 0 0 0 0 0 0 0 0 0 "$data" | sed "s#^$WORK/out:/out\$#&\n-v\n$WORK/access:/local:ro#" > "$WORK/expected"
	run_logged > "$WORK/actual"
	check 'status_zero && cmp -s "$WORK/expected" "$WORK/actual"' "build-image passes OPENDOT_WRITABLE_DATA=$data"
done
for value in "" 2 yes 01; do
	run_build_image env OPENDOT_WRITABLE_DATA="$value" OPENDOT_LOCAL_DIR="$WORK/access" "$SHELL_UNDER_TEST" "$BUILD_IMAGE"
	status=$?
	check 'status_nonzero && [ ! -e "$WORK/docker.log" ] && grep -q "OPENDOT_WRITABLE_DATA must be 0 or 1" "$WORK/image.out"' "build-image refuses OPENDOT_WRITABLE_DATA='$value' before any docker call"
done
run_build_image env OPENDOT_WRITABLE_DATA=1 OPENDOT_LOCAL_DIR="$WORK/access" OPENDOT_STOCK_LOADER=1 "$SHELL_UNDER_TEST" "$BUILD_IMAGE"
status=$?
check 'status_nonzero && [ ! -e "$WORK/docker.log" ] && grep -q "OPENDOT_WRITABLE_DATA requires OpenDot U-Boot" "$WORK/image.out"' "build-image refuses writable data with the stock loader"
for file in wpa_supplicant.conf authorized_keys; do
	mv "$WORK/access/$file" "$WORK/access.keep"
	for state in missing empty; do
		[ "$state" = missing ] || : > "$WORK/access/$file"
		run_build_image env OPENDOT_WRITABLE_DATA=1 OPENDOT_LOCAL_DIR="$WORK/access" "$SHELL_UNDER_TEST" "$BUILD_IMAGE"
		status=$?
		check 'status_nonzero && [ ! -e "$WORK/docker.log" ] && grep -q "OPENDOT_WRITABLE_DATA needs $WORK/access/$file" "$WORK/image.out"' "build-image refuses writable data with $state $file"
	done
	mv "$WORK/access.keep" "$WORK/access/$file"
done

mkdir -p "$WORK/host/bin" "$WORK/staging/usr/lib/pkgconfig" "$WORK/gcc" "$WORK/target" "$WORK/opendot/buildroot" "$WORK/emptylocal"
echo "stub library" > "$WORK/staging/usr/lib/libasound.so"
echo "stub pkg-config" > "$WORK/staging/usr/lib/pkgconfig/alsa.pc"
for object in Scrt1.o crti.o crtn.o libgcc.a; do
	echo "stub $object" > "$WORK/gcc/$object"
done
printf '#!/bin/sh\nexit 0\n' > "$WORK/host/bin/aarch64-linux-ar"
cat > "$WORK/host/bin/aarch64-linux-gcc" <<'STUB'
#!/bin/sh
[ ! -e "@WORK@/gcc.fail" ] || exit 1
case $1 in
-print-sysroot)
	if [ -e "@WORK@/gcc.sysroot" ]; then
		cat "@WORK@/gcc.sysroot"
	else
		echo "@WORK@/staging"
	fi
	;;
-print-libgcc-file-name)
	echo "@WORK@/gcc/libgcc.a"
	;;
-print-file-name=*)
	name=${1#-print-file-name=}
	if [ -e "@WORK@/gcc/$name" ]; then
		echo "@WORK@/gcc/$name"
	else
		echo "$name"
	fi
	;;
esac
exit 0
STUB
sed -i "s#@WORK@#$WORK#g" "$WORK/host/bin/aarch64-linux-gcc"
chmod 755 "$WORK/host/bin/aarch64-linux-gcc" "$WORK/host/bin/aarch64-linux-ar"
printf 'BR2_TARGET_GENERIC_HOSTNAME="testhost"\n' > "$WORK/br2-config"

LICENSE_NAMES="Apache-2.0 BSD-2-Clause CC-BY-SA-4.0 GCC-exception-3.1 GPL-2.0-only GPL-3.0-or-later ISC LLVM-exception MIT NCSA OFL-1.1 Unicode-3.0"

mkdir -p "$WORK/opendot/tools" "$WORK/opendot/agent/licenses"
cat > "$WORK/opendot/tools/agent-notices.py" <<'STUB'
import os
import sys

work = "@WORK@"
prefix = {"observer": "/observer-gen", "improv": "/improv-gen", "datastore": "/datastore-gen", "ul9-ring": "/ul9-gen", "ul9-button": "/ul9-gen", "satellite": "/ul9-gen"}.get(sys.argv[1], "/gen")
with open(work + prefix + ".args", "w") as handle:
    handle.write("\n".join(sys.argv[1:]) + "\n")
with open(work + prefix + ".state", "w") as handle:
    handle.write("isolated=%d cwd=%s\n" % (sys.flags.isolated, os.getcwd()))
if os.path.exists(work + prefix + ".fail"):
    print("agent-notices stub failure", file=sys.stderr)
    sys.exit(1)
with open(sys.argv[2], "rb") as handle:
    lines = len(handle.read().splitlines())
if os.path.exists(work + prefix + ".empty"):
    text = ""
else:
    text = "stub notices profile %s, %d log lines\n" % (sys.argv[1], lines)
with open(sys.argv[3], "w") as handle:
    handle.write(text)
STUB
sed -i "s#@WORK@#$WORK#g" "$WORK/opendot/tools/agent-notices.py"
echo "musl stub copyright" > "$WORK/opendot/agent/licenses/musl-COPYRIGHT"
IMPROV_INIT_SRC=$WORK/opendot/buildroot/board/cannoli/S43opendot-improv
mkdir -p "$WORK/opendot/buildroot/board/cannoli"
printf '#!/bin/sh\necho improv init stub\n' > "$IMPROV_INIT_SRC"
chmod 755 "$IMPROV_INIT_SRC"
cp "$ROOT/buildroot/board/cannoli/check-dropbear.sh" "$WORK/opendot/buildroot/board/cannoli/"
mkdir -p "$WORK/sysroot/share/doc/rust/licenses"
echo "rust stub copyright" > "$WORK/sysroot/share/doc/rust/COPYRIGHT-library.html"
for name in $LICENSE_NAMES; do
	echo "licence $name" > "$WORK/sysroot/share/doc/rust/licenses/$name.txt"
done
echo "licence extra" > "$WORK/sysroot/share/doc/rust/licenses/EXTRA-LICENSE.txt"
echo "not a licence" > "$WORK/sysroot/share/doc/rust/licenses/README.md"

DATA_INIT_SRC=$WORK/opendot/buildroot/board/cannoli/writable-data/S42opendot-data
mkdir -p "$(dirname "$DATA_INIT_SRC")"
printf '#!/bin/sh\necho data init stub\n' > "$DATA_INIT_SRC"
chmod 755 "$DATA_INIT_SRC"

KEEP_TARGET=

prepare_target() {
	rm -f "$WORK/cargo.order" "$WORK/observer.env" "$WORK/observer.args" "$WORK/observer.cwd" \
		"$WORK/observer-gen.args" "$WORK/observer-gen.state" "$WORK/improv.env" "$WORK/improv.args" "$WORK/improv.cwd" \
		"$WORK/improv-gen.args" "$WORK/improv-gen.state" "$WORK/ul9.env" "$WORK/ul9.args" "$WORK/ul9.cwd" \
		"$WORK/ul9-gen.args" "$WORK/ul9-gen.state" "$WORK/datastore.env" "$WORK/datastore.args" "$WORK/datastore.cwd" \
		"$WORK/datastore-gen.args" "$WORK/datastore-gen.state"
	if [ -n "$KEEP_TARGET" ]; then
		rm -f "$WORK/cargo.env" "$WORK/cargo.args" "$WORK/cargo.cwd" "$WORK/gen.args" "$WORK/gen.state"
		return 0
	fi
	rm -rf "$WORK/target" "$WORK/cargo-build" "$WORK/cargo.env" "$WORK/cargo.args" "$WORK/cargo.cwd" \
		"$WORK/rustc.env" "$WORK/rustc.args" "$WORK/rustc.cwd" "$WORK/gen.args" "$WORK/gen.state"
	mkdir -p "$WORK/target/usr/bin" "$WORK/target/sbin" "$WORK/target/usr/sbin" "$WORK/target/etc/init.d" \
		"$WORK/target/etc/opendot" "$WORK/target/lib" "$WORK/target/usr/lib"
	for f in usr/bin/flock usr/bin/logger sbin/syslogd usr/sbin/opendot-agent-supervise etc/init.d/S60opendot-agent etc/init.d/S99opendot-boot etc/init.d/S01syslogd; do
		printf '#!/bin/sh\n' > "$WORK/target/$f"
		chmod 755 "$WORK/target/$f"
	done
	echo "(built with MAX_CHANNELS 32)" > "$WORK/target/usr/sbin/dropbear"
	echo "stub loader" > "$WORK/target/lib/ld-musl-aarch64.so.1"
	echo "stub libgcc_s" > "$WORK/target/lib/libgcc_s.so.1"
	echo "stub libasound" > "$WORK/target/usr/lib/libasound.so.2"
	echo stale-key > "$WORK/target/etc/opendot/api.key"
	echo stale-ca > "$WORK/target/etc/opendot/ha-ca.pem"
	echo stale-name > "$WORK/target/etc/opendot/name"
	echo stale-args > "$WORK/target/etc/opendot/satellite.args"
	echo keep > "$WORK/target/etc/opendot/keep.conf"
}

run_post_build() {
	prepare_target
	env -i HOME="$WORK/home" PATH="$WORK/bin:$PATH" TMPDIR="${TMPDIR:-/tmp}" \
		BR2_EXTERNAL_OPENDOT_PATH="$WORK/opendot/buildroot" BR2_CONFIG="$WORK/br2-config" \
		BUILD_DIR="$WORK/cargo-build" OPENDOT_LOCAL_DIR="$WORK/emptylocal" \
		CFLAGS="-bad" CC="/bad/cc" AR="/bad/ar" RUSTFLAGS="-bad" CARGO_BUILD_TARGET="bad" \
		"$@" > "$WORK/post.out" 2>&1
}

post_default() {
	run_post_build "$SHELL_UNDER_TEST" "$POST_BUILD" "$WORK/target"
}

post_with() {
	value=$1
	shift
	run_post_build OPENDOT_AGENT_HTTPS="$value" "$@" "$SHELL_UNDER_TEST" "$POST_BUILD" "$WORK/target"
}

env_has() {
	grep -q "^$1=" "$WORK/cargo.env"
}

env_value() {
	sed -n "s/^$1=//p" "$WORK/cargo.env"
}

base_args() {
	cat <<ARGS
build
--release
--locked
--target
aarch64-unknown-linux-musl
-p
opendot-agent
--message-format=json-render-diagnostics
ARGS
}

post_default
status=$?
check 'status_zero' "post-build without the variable succeeds without HOST_DIR and STAGING_DIR"
base_args > "$WORK/expected"
check 'cmp -s "$WORK/expected" "$WORK/cargo.args"' "default cargo command is unchanged and has no features"
check '! env_has CC_aarch64_unknown_linux_musl && ! env_has AR_aarch64_unknown_linux_musl && ! env_has CFLAGS_aarch64_unknown_linux_musl' "default passes no cross compiler variables"
check '! env_has CC && ! env_has AR && ! env_has CFLAGS && ! env_has CARGO_BUILD_TARGET && ! env_has OPENDOT_AGENT_HTTPS' "default environment stays clean under env -i"
check '[ "$(env_value RUSTFLAGS)" = "--remap-path-prefix=$WORK/opendot=/opendot --remap-path-prefix=$WORK/home/.cargo=/cargo" ]' "default RUSTFLAGS are the remap flags only"
check '[ "$(env_value CARGO_TARGET_DIR)" = "$WORK/cargo-build/opendot-agent" ] && [ "$(env_value SOURCE_DATE_EPOCH)" = 0 ]' "default cargo target directory and SOURCE_DATE_EPOCH are unchanged"
check '[ "$(cat "$WORK/cargo.cwd")" = "$WORK/opendot" ]' "default cargo runs in the repository"
check '[ -f "$WORK/target/usr/bin/opendot-agent" ] && [ ! -e "$WORK/target/etc/opendot/api.key" ] && [ ! -e "$WORK/target/etc/opendot/ha-ca.pem" ] && [ -f "$WORK/target/etc/opendot/keep.conf" ]' "default removes a stale api.key and ha-ca.pem and keeps other files"

post_with 0 HOST_DIR="$WORK/host" STAGING_DIR="$WORK/staging"
status=$?
check 'status_zero && cmp -s "$WORK/expected" "$WORK/cargo.args" && ! env_has CC_aarch64_unknown_linux_musl && ! env_has CFLAGS_aarch64_unknown_linux_musl' "explicit 0 equals the default even with a toolchain present"
check '[ ! -e "$WORK/target/etc/opendot/ha-ca.pem" ] && [ ! -e "$WORK/target/etc/opendot/api.key" ]' "explicit 0 removes a stale ha-ca.pem and api.key"

post_with 1 HOST_DIR="$WORK/host" STAGING_DIR="$WORK/staging"
status=$?
check 'status_zero' "post-build with 1 succeeds"
{ base_args; printf '%s\n' --features announce-https; } > "$WORK/expected"
check 'cmp -s "$WORK/expected" "$WORK/cargo.args"' "opt-in cargo command adds only --features announce-https"
check '[ "$(env_value CC_aarch64_unknown_linux_musl)" = "$WORK/host/bin/aarch64-linux-gcc" ]' "opt-in uses the Buildroot cross compiler for ring"
check '[ "$(env_value AR_aarch64_unknown_linux_musl)" = "$WORK/host/bin/aarch64-linux-ar" ]' "opt-in uses the Buildroot archiver for ring"
check '[ "$(env_value CFLAGS_aarch64_unknown_linux_musl)" = "--sysroot=$WORK/staging" ]' "opt-in points the C flags at the Buildroot sysroot"
check '! env_has CC && ! env_has AR && ! env_has CFLAGS && ! env_has CARGO_BUILD_TARGET && ! env_has OPENDOT_AGENT_HTTPS' "opt-in environment stays clean under env -i"
check '[ "$(env_value RUSTFLAGS)" = "--remap-path-prefix=$WORK/opendot=/opendot --remap-path-prefix=$WORK/home/.cargo=/cargo" ]' "opt-in RUSTFLAGS are the remap flags only"
check '[ -f "$WORK/target/usr/bin/opendot-agent" ] && [ ! -e "$WORK/target/etc/opendot/ha-ca.pem" ] && [ ! -e "$WORK/target/etc/opendot/api.key" ] && [ -f "$WORK/target/etc/opendot/keep.conf" ]' "opt-in removes a stale api.key and ha-ca.pem and keeps other files"

for value in "" 2 yes true " 1" 01 "1;0"; do
	post_with "$value" HOST_DIR="$WORK/host" STAGING_DIR="$WORK/staging"
	status=$?
	check 'status_nonzero && [ ! -e "$WORK/cargo.args" ] && grep -q "OPENDOT_AGENT_HTTPS must be 0 or 1" "$WORK/post.out"' "post-build refuses OPENDOT_AGENT_HTTPS='$value' before cargo"
done

post_with 1 STAGING_DIR="$WORK/staging"
status=$?
check 'status_nonzero && [ ! -e "$WORK/cargo.args" ] && grep -q "aarch64-linux-gcc is missing" "$WORK/post.out"' "opt-in without HOST_DIR stops before cargo"

rm "$WORK/host/bin/aarch64-linux-ar"
post_with 1 HOST_DIR="$WORK/host" STAGING_DIR="$WORK/staging"
status=$?
check 'status_nonzero && [ ! -e "$WORK/cargo.args" ] && grep -q "aarch64-linux-ar is missing" "$WORK/post.out"' "opt-in without the archiver stops before cargo"
printf '#!/bin/sh\nexit 0\n' > "$WORK/host/bin/aarch64-linux-ar"
chmod 755 "$WORK/host/bin/aarch64-linux-ar"

post_with 1 HOST_DIR="$WORK/host"
status=$?
check 'status_nonzero && [ ! -e "$WORK/cargo.args" ] && grep -q "STAGING_DIR is not set" "$WORK/post.out"' "opt-in without STAGING_DIR stops before cargo"

post_with 1 HOST_DIR="$WORK/host" STAGING_DIR=
status=$?
check 'status_nonzero && [ ! -e "$WORK/cargo.args" ]' "opt-in with an empty STAGING_DIR stops before cargo"

prepare_target
KEEP_TARGET=1
echo "an older Dropbear" > "$WORK/target/usr/sbin/dropbear"
post_default
status=$?
check 'status_nonzero && [ ! -e "$WORK/cargo.args" ] && grep -q "Run tools/build-image.sh dropbear-dirclean all" "$WORK/post.out"' "a Dropbear without the limit of channels stops before cargo"
KEEP_TARGET=

prepare_target
KEEP_TARGET=1
touch "$WORK/target/etc/init.d/S99z-later"
post_default
status=$?
check 'status_nonzero && grep -q "S99opendot-boot must run last" "$WORK/post.out"' "the completion marker cannot precede a later service"
rm "$WORK/target/etc/init.d/S99z-later" "$WORK/target/etc/init.d/S99opendot-boot"
post_default
status=$?
check 'status_nonzero && grep -q "S99opendot-boot is missing" "$WORK/post.out"' "the completion script is required"
KEEP_TARGET=

NOTICE_DIR=usr/share/licenses/opendot-agent

post_default
status=$?
base_args > "$WORK/expected"
check 'status_zero && cmp -s "$WORK/expected" "$WORK/cargo.args"' "notices: default run succeeds with the JSON message format"
check 'grep -qx "cargo stub diagnostic" "$WORK/post.out"' "notices: cargo stderr stays visible"
check 'grep -q "\"reason\":\"compiler-artifact\"" "$WORK/cargo-build/opendot-agent/cargo-messages.json" && ! grep -q "cargo stub diagnostic" "$WORK/cargo-build/opendot-agent/cargo-messages.json" && ! grep -q "compiler-artifact" "$WORK/post.out"' "notices: only cargo stdout goes to the log file"
check '[ "$(cat "$WORK/gen.args")" = "$(printf "0\n%s\n%s" "$WORK/cargo-build/opendot-agent/cargo-messages.json" "$WORK/cargo-build/opendot-agent/crates.txt")" ]' "notices: generator gets the profile, the log and the output"
check 'grep -qx "isolated=1 cwd=.*" "$WORK/gen.state"' "notices: generator runs under python3 -I"
check '[ "$(cat "$WORK/rustc.args")" = "$(printf "%s\n%s" --print sysroot)" ] && [ "$(cat "$WORK/rustc.cwd")" = "$WORK/opendot" ]' "notices: rustc prints the sysroot from the repository"
check '! grep -q "^CFLAGS=\|^CC=\|^CARGO_BUILD_TARGET=" "$WORK/rustc.env" && grep -q "^HOME=$WORK/home$" "$WORK/rustc.env"' "notices: rustc runs under env -i with the cargo environment"
check 'grep -qx "stub notices profile 0, 2 log lines" "$WORK/target/$NOTICE_DIR/crates.txt"' "notices: crates.txt is installed from the generator output"
check 'cmp -s "$WORK/opendot/agent/licenses/musl-COPYRIGHT" "$WORK/target/$NOTICE_DIR/musl-COPYRIGHT" && cmp -s "$WORK/sysroot/share/doc/rust/COPYRIGHT-library.html" "$WORK/target/$NOTICE_DIR/COPYRIGHT-library.html"' "notices: musl and Rust library copyright files are installed"
installed_texts_match() {
	for name in $LICENSE_NAMES EXTRA-LICENSE; do
		cmp -s "$WORK/sysroot/share/doc/rust/licenses/$name.txt" "$WORK/target/$NOTICE_DIR/licenses/$name.txt" || return 1
	done
}

notice_error() {
	grep -qF "$expect_missing" "$WORK/post.out"
}

check 'installed_texts_match && [ ! -e "$WORK/target/$NOTICE_DIR/licenses/README.md" ]' "notices: all twelve required licence texts and the extra *.txt are installed, README.md is not"
check '[ "$(find "$WORK/target/$NOTICE_DIR" -type f | wc -l)" -eq 16 ]' "notices: exactly sixteen files are installed"
check '[ -z "$(find "$WORK/target/$NOTICE_DIR" -type f ! -perm 0644 -print)" ] && [ "$(stat -c %a "$WORK/target/$NOTICE_DIR")" = 755 ] && [ "$(stat -c %a "$WORK/target/$NOTICE_DIR/licenses")" = 755 ]' "notices: files are 0644 and directories 0755"

post_with 1 HOST_DIR="$WORK/host" STAGING_DIR="$WORK/staging"
status=$?
check 'status_zero && grep -qx "stub notices profile 1, 2 log lines" "$WORK/target/$NOTICE_DIR/crates.txt" && [ "$(sed -n 1p "$WORK/gen.args")" = 1 ]' "notices: the HTTPS build generates profile 1"

prepare_target
mkdir -p "$WORK/target/$NOTICE_DIR/licenses" "$WORK/target/$NOTICE_DIR/keepdir"
echo old > "$WORK/target/$NOTICE_DIR/crates.txt"
echo old > "$WORK/target/$NOTICE_DIR/STALE-TOP"
echo old > "$WORK/target/$NOTICE_DIR/licenses/STALE-LICENSE.txt"
echo old > "$WORK/target/$NOTICE_DIR/licenses/Apache-2.0.txt"
ln -s /nonexistent "$WORK/target/$NOTICE_DIR/stale-link"
echo keep > "$WORK/target/$NOTICE_DIR/keepdir/file"
echo keep > "$WORK/target/usr/share/licenses/other-package"
KEEP_TARGET=1
post_default
status=$?
KEEP_TARGET=
check 'status_zero && [ ! -e "$WORK/target/$NOTICE_DIR/STALE-TOP" ] && [ ! -e "$WORK/target/$NOTICE_DIR/licenses/STALE-LICENSE.txt" ] && [ ! -L "$WORK/target/$NOTICE_DIR/stale-link" ]' "notices: stale files and links are replaced away"
check 'grep -qx "stub notices profile 0, 2 log lines" "$WORK/target/$NOTICE_DIR/crates.txt" && cmp -s "$WORK/sysroot/share/doc/rust/licenses/Apache-2.0.txt" "$WORK/target/$NOTICE_DIR/licenses/Apache-2.0.txt"' "notices: existing files are overwritten with the new content"
check '[ -f "$WORK/target/$NOTICE_DIR/keepdir/file" ] && [ -f "$WORK/target/usr/share/licenses/other-package" ]' "notices: nothing outside the regular files of the two directories is removed"

prepare_target
mkdir -p "$WORK/target/usr/share/licenses"
ln -s "$WORK/outside" "$WORK/target/$NOTICE_DIR"
mkdir -p "$WORK/outside"
echo keep > "$WORK/outside/file"
KEEP_TARGET=1
post_default
status=$?
KEEP_TARGET=
check 'status_nonzero && [ -f "$WORK/outside/file" ] && grep -q "is not a plain directory" "$WORK/post.out"' "notices: a symlinked notice directory stops the build and nothing behind it is touched"
rm -rf "$WORK/outside"

prepare_target
mkdir -p "$WORK/target/$NOTICE_DIR/crates.txt"
KEEP_TARGET=1
post_default
status=$?
KEEP_TARGET=
check 'status_nonzero && [ ! -e "$WORK/target/$NOTICE_DIR/crates.txt/crates.txt" ]' "notices: a directory cannot stand in for the generated text"

touch "$WORK/cargo.fail"
post_default
status=$?
check 'status_nonzero && grep -q "cargo stub diagnostic" "$WORK/post.out" && [ ! -e "$WORK/gen.args" ] && [ ! -e "$WORK/target/usr/bin/opendot-agent" ] && [ ! -e "$WORK/target/$NOTICE_DIR/crates.txt" ]' "notices: a failing cargo fails the build before the generator"
check 'grep -q "\"success\":false" "$WORK/cargo-build/opendot-agent/cargo-messages.json"' "notices: the log of a failed cargo build is preserved"
rm -f "$WORK/cargo.fail"

touch "$WORK/gen.fail"
post_default
status=$?
check 'status_nonzero && grep -q "agent-notices stub failure" "$WORK/post.out" && [ ! -e "$WORK/target/$NOTICE_DIR/crates.txt" ] && [ ! -e "$WORK/cargo-build/opendot-agent/crates.txt" ]' "notices: a failing generator fails the build and leaves no crates.txt"
rm -f "$WORK/gen.fail"

touch "$WORK/gen.empty"
post_default
status=$?
check 'status_nonzero && grep -q "crates.txt is missing or empty" "$WORK/post.out" && [ ! -e "$WORK/target/$NOTICE_DIR/crates.txt" ]' "notices: an empty generator output fails the build"
rm -f "$WORK/gen.empty"

touch "$WORK/rustc.fail"
post_default
status=$?
check 'status_nonzero && grep -q "rustc stub failure" "$WORK/post.out" && [ ! -e "$WORK/cargo.args" ]' "notices: a failing rustc stops before cargo"
rm -f "$WORK/rustc.fail"

touch "$WORK/rustc.empty"
post_default
status=$?
check 'status_nonzero && grep -q "gave no directory" "$WORK/post.out" && [ ! -e "$WORK/cargo.args" ]' "notices: an empty sysroot stops before cargo"
rm -f "$WORK/rustc.empty"

missing=COPYRIGHT-library.html
mv "$WORK/sysroot/share/doc/rust/$missing" "$WORK/missing.keep"
post_default
status=$?
expect_missing="$missing is missing or empty"
check 'status_nonzero && notice_error && [ ! -e "$WORK/target/$NOTICE_DIR/crates.txt" ]' "notices: a missing $missing fails the build before anything is installed"
mv "$WORK/missing.keep" "$WORK/sysroot/share/doc/rust/$missing"

mv "$WORK/sysroot/share/doc/rust/licenses" "$WORK/licenses.keep"
post_default
status=$?
check 'status_nonzero && grep -q "licenses is not a plain directory" "$WORK/post.out" && [ ! -e "$WORK/target/$NOTICE_DIR/crates.txt" ]' "notices: a missing licenses directory fails the build"
mv "$WORK/licenses.keep" "$WORK/sysroot/share/doc/rust/licenses"

for name in $LICENSE_NAMES; do
	mv "$WORK/sysroot/share/doc/rust/licenses/$name.txt" "$WORK/missing.keep"
	post_default
	status=$?
	expect_missing="licenses/$name.txt is missing or empty"
	check 'status_nonzero && notice_error && [ ! -e "$WORK/target/$NOTICE_DIR/crates.txt" ]' "notices: a missing $name.txt fails the build while the other texts remain"
	mv "$WORK/missing.keep" "$WORK/sysroot/share/doc/rust/licenses/$name.txt"
done

for name in MIT EXTRA-LICENSE; do
	: > "$WORK/sysroot/share/doc/rust/licenses/$name.txt"
	post_default
	status=$?
	expect_missing="licenses/$name.txt is missing or empty"
	check 'status_nonzero && notice_error && [ ! -e "$WORK/target/$NOTICE_DIR/crates.txt" ]' "notices: an empty $name.txt fails the build"
	echo "licence $name" > "$WORK/sysroot/share/doc/rust/licenses/$name.txt"
done

ln -s /nonexistent "$WORK/sysroot/share/doc/rust/licenses/DANGLING.txt"
post_default
status=$?
check 'status_nonzero && grep -q "DANGLING.txt is a symlink" "$WORK/post.out" && [ ! -e "$WORK/target/$NOTICE_DIR/crates.txt" ]' "notices: a dangling extra *.txt symlink fails the build"
rm "$WORK/sysroot/share/doc/rust/licenses/DANGLING.txt"

for name in Apache-2.0 EXTRA-LICENSE; do
	mv "$WORK/sysroot/share/doc/rust/licenses/$name.txt" "$WORK/license.keep"
	ln -s "$WORK/license.keep" "$WORK/sysroot/share/doc/rust/licenses/$name.txt"
	post_default
	status=$?
	expect_missing="licenses/$name.txt is a symlink"
	check 'status_nonzero && notice_error && [ ! -e "$WORK/target/$NOTICE_DIR/crates.txt" ]' "notices: a symlinked $name.txt fails the build"
	rm "$WORK/sysroot/share/doc/rust/licenses/$name.txt"
	mv "$WORK/license.keep" "$WORK/sysroot/share/doc/rust/licenses/$name.txt"
done

for input in "$WORK/sysroot/share/doc/rust/COPYRIGHT-library.html" "$WORK/opendot/agent/licenses/musl-COPYRIGHT"; do
	mv "$input" "$WORK/input.keep"
	ln -s "$WORK/input.keep" "$input"
	post_default
	status=$?
	expect_missing="$(basename "$input") is a symlink"
	check 'status_nonzero && notice_error && [ ! -e "$WORK/target/$NOTICE_DIR/crates.txt" ]' "notices: a symlinked $(basename "$input") fails the build"
	rm "$input"
	mv "$WORK/input.keep" "$input"
done

mv "$WORK/sysroot/share/doc/rust/licenses" "$WORK/licenses.keep"
ln -s "$WORK/licenses.keep" "$WORK/sysroot/share/doc/rust/licenses"
post_default
status=$?
check 'status_nonzero && grep -q "licenses is not a plain directory" "$WORK/post.out" && [ ! -e "$WORK/target/$NOTICE_DIR/crates.txt" ]' "notices: a symlinked licenses directory fails the build"
rm "$WORK/sysroot/share/doc/rust/licenses"
mv "$WORK/licenses.keep" "$WORK/sysroot/share/doc/rust/licenses"

for victim in usr/share usr/share/licenses; do
	prepare_target
	mkdir -p "$WORK/target/usr/share/licenses" "$WORK/outside"
	echo keep > "$WORK/outside/file"
	rm -rf "$WORK/target/$victim"
	ln -s "$WORK/outside" "$WORK/target/$victim"
	KEEP_TARGET=1
	post_default
	status=$?
	KEEP_TARGET=
	expect_missing="$WORK/target/$victim is not a plain directory"
	check 'status_nonzero && notice_error && [ "$(ls "$WORK/outside")" = file ] && [ ! -e "$WORK/outside/opendot-agent" ]' "notices: a symlinked $victim stops the build before anything is installed behind it"
	rm -rf "$WORK/outside"
done

prepare_target
mkdir -p "$WORK/target/$NOTICE_DIR/licenses" "$WORK/outside"
echo old > "$WORK/target/$NOTICE_DIR/STALE-TOP"
echo keep > "$WORK/outside/file"
rm -rf "$WORK/target/$NOTICE_DIR/licenses"
ln -s "$WORK/outside" "$WORK/target/$NOTICE_DIR/licenses"
KEEP_TARGET=1
post_default
status=$?
KEEP_TARGET=
check 'status_nonzero && grep -q "opendot-agent/licenses is not a plain directory" "$WORK/post.out" && [ "$(ls "$WORK/outside")" = file ] && [ -f "$WORK/target/$NOTICE_DIR/STALE-TOP" ] && [ ! -e "$WORK/target/$NOTICE_DIR/crates.txt" ]' "notices: a symlinked destination licenses directory stops the build before any stale cleanup"
rm -rf "$WORK/outside"

: > "$WORK/opendot/agent/licenses/musl-COPYRIGHT"
post_default
status=$?
check 'status_nonzero && grep -q "musl-COPYRIGHT is missing or empty" "$WORK/post.out" && [ ! -e "$WORK/target/$NOTICE_DIR/crates.txt" ]' "notices: an empty musl-COPYRIGHT fails the build"
rm "$WORK/opendot/agent/licenses/musl-COPYRIGHT"
post_default
status=$?
check 'status_nonzero && grep -q "musl-COPYRIGHT is missing or empty" "$WORK/post.out"' "notices: a missing musl-COPYRIGHT fails the build"
echo "musl stub copyright" > "$WORK/opendot/agent/licenses/musl-COPYRIGHT"

post_default
status=$?
check 'status_zero && [ -s "$WORK/target/$NOTICE_DIR/crates.txt" ]' "notices: the build passes again with the inputs restored"

OBSERVER_BIN=usr/bin/opendot-boot-observe
OBSERVER_TXT=$NOTICE_DIR/observer-crates.txt

post_observer() {
	run_post_build OPENDOT_BOOT_OBSERVER="$1" OPENDOT_AGENT_HTTPS="$2" HOST_DIR="$WORK/host" STAGING_DIR="$WORK/staging" \
		"$SHELL_UNDER_TEST" "$POST_BUILD" "$WORK/target"
}

observer_args() {
	cat <<ARGS
build
--release
--locked
--target
aarch64-unknown-linux-musl
--manifest-path
bootctl-ubi/Cargo.toml
--features
cannoli-read-only
--bin
opendot-boot-observe
--message-format=json-render-diagnostics
ARGS
}

observer_not_run() {
	[ "$(cat "$WORK/cargo.order")" = cargo ] && [ ! -e "$WORK/observer.args" ] && [ ! -e "$WORK/observer-gen.args" ]
}

observer_not_installed() {
	[ ! -e "$WORK/target/$OBSERVER_BIN" ] && [ ! -L "$WORK/target/$OBSERVER_BIN" ] && [ ! -e "$WORK/target/$OBSERVER_TXT" ]
}

observer_env() {
	sed -n "s/^$1=//p" "$WORK/observer.env"
}

post_default
status=$?
check 'status_zero && observer_not_run && observer_not_installed' "observer: the default neither builds nor installs it"

post_observer 0 0
status=$?
check 'status_zero && observer_not_run && observer_not_installed' "observer: explicit 0 neither builds nor installs it"

for seed in etc/opendot/boot.seed etc/opendot/observe.key run/observe.key; do
	prepare_target
	mkdir -p "$WORK/target/run"
	touch "$WORK/target/$seed"
	KEEP_TARGET=1
	post_observer 1 0
	status=$?
	check 'status_nonzero && grep -q "unexpected boot seed" "$WORK/post.out" && [ ! -e "$WORK/cargo.order" ]' "observer: rejects a seed at $seed"
	rm "$WORK/target/$seed"
	ln -s missing "$WORK/target/$seed"
	post_default
	status=$?
	check 'status_nonzero && grep -q "unexpected boot seed" "$WORK/post.out" && [ ! -e "$WORK/cargo.order" ]' "observer: default rejects a seed symlink at $seed"
	KEEP_TARGET=
done

for https in 0 1; do
	post_observer 1 "$https"
	status=$?
	check 'status_zero' "observer: post-build with the observer and HTTPS=$https succeeds"
	observer_args > "$WORK/expected"
	check 'cmp -s "$WORK/expected" "$WORK/observer.args"' "observer: HTTPS=$https uses the exact observer cargo command"
	{
		base_args
		[ "$https" = 0 ] || printf '%s\n' --features announce-https
	} > "$WORK/expected"
	check 'cmp -s "$WORK/expected" "$WORK/cargo.args"' "observer: HTTPS=$https leaves the agent cargo command unchanged"
	check '[ "$(cat "$WORK/cargo.order")" = "$(printf "observer\ncargo")" ]' "observer: HTTPS=$https builds the observer once, before the agent"
	check '[ "$(observer_env CARGO_TARGET_DIR)" = "$WORK/cargo-build/opendot-agent" ] && [ "$(env_value CARGO_TARGET_DIR)" = "$WORK/cargo-build/opendot-agent" ] && [ "$(cat "$WORK/observer.cwd")" = "$WORK/opendot" ]' "observer: HTTPS=$https shares the target directory and runs in the repository"
	check '[ "$(observer_env SOURCE_DATE_EPOCH)" = 0 ] && [ "$(observer_env RUSTFLAGS)" = "$(env_value RUSTFLAGS)" ] && ! grep -q "^CC=\|^AR=\|^CFLAGS=\|^CARGO_BUILD_TARGET=\|^OPENDOT_" "$WORK/observer.env" && ! env_has OPENDOT_BOOT_OBSERVER' "observer: HTTPS=$https keeps both cargo environments clean"
	check '[ "$(cat "$WORK/observer-gen.args")" = "$(printf "observer\n%s\n%s" "$WORK/cargo-build/opendot-agent/observer-cargo.json" "$WORK/cargo-build/opendot-agent/observer-crates.txt")" ] && grep -qx "isolated=1 cwd=.*" "$WORK/observer-gen.state"' "observer: HTTPS=$https generates its notices with the observer profile, log and output under python3 -I"
	check '[ "$(cat "$WORK/gen.args")" = "$(printf "%s\n%s\n%s" "$https" "$WORK/cargo-build/opendot-agent/cargo-messages.json" "$WORK/cargo-build/opendot-agent/crates.txt")" ]' "observer: HTTPS=$https keeps the agent profile, log and output"
	check 'grep -q "\"stub\":\"observer\"" "$WORK/cargo-build/opendot-agent/observer-cargo.json" && ! grep -q "\"stub\":\"observer\"" "$WORK/cargo-build/opendot-agent/cargo-messages.json" && ! grep -q "compiler-artifact" "$WORK/post.out"' "observer: HTTPS=$https keeps the two cargo logs apart"
	check '[ "$(cat "$WORK/target/$OBSERVER_BIN")" = opendot-boot-observe ] && [ "$(stat -c %a "$WORK/target/$OBSERVER_BIN")" = 755 ] && [ "$(cat "$WORK/target/usr/bin/opendot-agent")" = opendot-agent ]' "observer: HTTPS=$https installs both binaries"
	check 'grep -qx "stub notices profile observer, 3 log lines" "$WORK/target/$OBSERVER_TXT" && [ "$(stat -c %a "$WORK/target/$OBSERVER_TXT")" = 644 ] && grep -qx "stub notices profile $https, 2 log lines" "$WORK/target/$NOTICE_DIR/crates.txt"' "observer: HTTPS=$https installs both generated notices"
	check '[ "$(find "$WORK/target/$NOTICE_DIR" -type f | wc -l)" -eq 17 ]' "observer: HTTPS=$https adds exactly one notice file"
	check '[ "$(find "$WORK/target" -name "*observe*" | wc -l)" -eq 2 ] && ! grep -rq "boot-observe" "$WORK/target/etc" "$WORK/target/sbin" "$WORK/target/usr/sbin"' "observer: HTTPS=$https adds no startup"

	KEEP_TARGET=1
	post_observer 0 "$https"
	status=$?
	KEEP_TARGET=
	check 'status_zero && observer_not_run && observer_not_installed' "observer: HTTPS=$https reuse with 0 removes the installed binary and notices"
	check '[ -f "$WORK/target/usr/bin/opendot-agent" ] && [ "$(find "$WORK/target/$NOTICE_DIR" -type f | wc -l)" -eq 16 ]' "observer: HTTPS=$https reuse with 0 keeps the agent and its notices"
done

check '! grep -rq "opendot-boot-observe" "$ROOT"/buildroot/board/cannoli/rootfs*' "observer: no overlay file starts it"

for value in "" 2 yes true " 1" 01 "1;0"; do
	post_observer "$value" 0
	status=$?
	check 'status_nonzero && [ ! -e "$WORK/cargo.order" ] && grep -q "OPENDOT_BOOT_OBSERVER must be 0 or 1" "$WORK/post.out"' "post-build refuses OPENDOT_BOOT_OBSERVER='$value' before cargo"
done

cp "$WORK/br2-config" "$WORK/br2-config.keep"
echo "BR2_PACKAGE_OPENDOT_STAGE1_STOCK_LOADER=y" >> "$WORK/br2-config"
post_observer 1 0
status=$?
check 'status_nonzero && [ ! -e "$WORK/cargo.order" ] && observer_not_installed && grep -qi "stock.loader" "$WORK/post.out"' "observer: the stock loader configuration is refused before cargo"
post_observer 0 0
status=$?
check 'status_zero && observer_not_run' "observer: the stock loader configuration still builds without it"
cp "$WORK/br2-config.keep" "$WORK/br2-config"
echo "# BR2_PACKAGE_OPENDOT_STAGE1_STOCK_LOADER is not set" >> "$WORK/br2-config"
post_observer 1 0
status=$?
check 'status_zero && [ -f "$WORK/target/$OBSERVER_BIN" ]' "observer: a disabled stock loader option is accepted"
mv "$WORK/br2-config.keep" "$WORK/br2-config"

touch "$WORK/observer.fail"
post_observer 1 0
status=$?
check 'status_nonzero && [ "$(cat "$WORK/cargo.order")" = observer ] && [ ! -e "$WORK/observer-gen.args" ] && observer_not_installed' "observer: a failing observer cargo stops before the agent cargo and installs nothing"
rm -f "$WORK/observer.fail"

touch "$WORK/observer-gen.fail"
post_observer 1 0
status=$?
check 'status_nonzero && grep -q "agent-notices stub failure" "$WORK/post.out" && [ -e "$WORK/observer-gen.args" ] && observer_not_installed && [ ! -e "$WORK/target/$NOTICE_DIR/crates.txt" ]' "observer: a failing observer generator prevents the installation"
rm -f "$WORK/observer-gen.fail"

touch "$WORK/observer-gen.empty"
post_observer 1 0
status=$?
check 'status_nonzero && grep -q "observer-crates.txt is missing or empty" "$WORK/post.out" && observer_not_installed && [ ! -e "$WORK/target/$NOTICE_DIR/crates.txt" ]' "observer: an empty observer generator output prevents the installation"
rm -f "$WORK/observer-gen.empty"

post_observer 1 0
status=$?
check 'status_zero && [ -f "$WORK/target/$OBSERVER_BIN" ] && [ -s "$WORK/target/$OBSERVER_TXT" ]' "observer: the build passes again after the failures"

IMPROV_BIN=usr/bin/opendot-improv
IMPROV_INIT=etc/init.d/S43opendot-improv
IMPROV_TXT=$NOTICE_DIR/improv-crates.txt

post_improv() {
	improv=$1
	observer=$2
	https=$3
	shift 3
	run_post_build OPENDOT_IMPROV="$improv" OPENDOT_BOOT_OBSERVER="$observer" OPENDOT_AGENT_HTTPS="$https" "$@" \
		"$SHELL_UNDER_TEST" "$POST_BUILD" "$WORK/target"
}

post_improv_toolchain() {
	post_improv "$@" HOST_DIR="$WORK/host" STAGING_DIR="$WORK/staging"
}

improv_args() {
	cat <<ARGS
build
--release
--locked
--target
aarch64-unknown-linux-musl
--manifest-path
peripherals/Cargo.toml
--features
improv-store
--bin
opendot-improv
--message-format=json-render-diagnostics
ARGS
}

improv_not_run() {
	! grep -qx improv "$WORK/cargo.order" && [ ! -e "$WORK/improv.args" ] && [ ! -e "$WORK/improv-gen.args" ]
}

improv_not_installed() {
	for f in "$IMPROV_BIN" "$IMPROV_INIT" "$IMPROV_TXT"; do
		if [ -e "$WORK/target/$f" ] || [ -L "$WORK/target/$f" ]; then
			return 1
		fi
	done
}

improv_env() {
	sed -n "s/^$1=//p" "$WORK/improv.env"
}

expected_order() {
	[ "$1" = 0 ] || echo observer
	[ "$2" = 0 ] || echo improv
	echo cargo
}

notice_count() {
	find "$WORK/target/$NOTICE_DIR" -type f | wc -l
}

post_default
status=$?
check 'status_zero && improv_not_run && improv_not_installed' "improv: the default neither builds nor installs it"

post_improv 0 0 0
status=$?
check 'status_zero && improv_not_run && improv_not_installed && [ "$(cat "$WORK/cargo.order")" = cargo ]' "improv: explicit 0 neither builds nor installs it"

post_improv 0 0 0 HOST_DIR="$WORK/host" STAGING_DIR="$WORK/staging"
status=$?
check 'status_zero && improv_not_run && ! env_has CC_aarch64_unknown_linux_musl && ! env_has CFLAGS_aarch64_unknown_linux_musl' "improv: explicit 0 adds no cross compiler variables even with a toolchain present"

for observer in 0 1; do
	for https in 0 1; do
		label="observer=$observer HTTPS=$https"
		extra=$((observer + 16))
		post_improv_toolchain 1 "$observer" "$https"
		status=$?
		check 'status_zero' "improv: post-build with improv and $label succeeds"
		improv_args > "$WORK/expected"
		check 'cmp -s "$WORK/expected" "$WORK/improv.args"' "improv: $label uses the exact improv cargo command"
		{
			base_args
			[ "$https" = 0 ] || printf '%s\n' --features announce-https
		} > "$WORK/expected"
		check 'cmp -s "$WORK/expected" "$WORK/cargo.args"' "improv: $label leaves the agent cargo command unchanged"
		expected_order "$observer" 1 > "$WORK/expected"
		check '[ "$(cat "$WORK/cargo.order")" = "$(cat "$WORK/expected")" ]' "improv: $label builds the observer, then improv once, then the agent"
		if [ "$observer" = 1 ]; then
			observer_args > "$WORK/expected"
			check 'cmp -s "$WORK/expected" "$WORK/observer.args" && [ -f "$WORK/target/$OBSERVER_BIN" ] && [ -s "$WORK/target/$OBSERVER_TXT" ]' "improv: $label still builds and installs the observer"
		else
			check 'observer_not_installed && [ ! -e "$WORK/observer.args" ]' "improv: $label does not build the observer"
		fi
		check '[ "$(improv_env CC_aarch64_unknown_linux_musl)" = "$WORK/host/bin/aarch64-linux-gcc" ] && [ "$(improv_env AR_aarch64_unknown_linux_musl)" = "$WORK/host/bin/aarch64-linux-ar" ] && [ "$(improv_env CFLAGS_aarch64_unknown_linux_musl)" = "--sysroot=$WORK/staging" ]' "improv: $label uses the Buildroot cross compiler, archiver and sysroot"
		check '[ "$(improv_env CARGO_TARGET_DIR)" = "$WORK/cargo-build/opendot-agent" ] && [ "$(cat "$WORK/improv.cwd")" = "$WORK/opendot" ]' "improv: $label shares the target directory and runs in the repository"
		check '[ "$(improv_env SOURCE_DATE_EPOCH)" = 0 ] && [ "$(improv_env RUSTFLAGS)" = "$(env_value RUSTFLAGS)" ] && [ "$(improv_env HOME)" = "$WORK/home" ] && ! grep -q "^CC=\|^AR=\|^CFLAGS=\|^CARGO_BUILD_TARGET=\|^OPENDOT_\|^HOST_DIR=\|^STAGING_DIR=" "$WORK/improv.env" && ! env_has OPENDOT_IMPROV' "improv: $label keeps the improv cargo environment isolated"
		check '[ "$(cat "$WORK/improv-gen.args")" = "$(printf "improv\n%s\n%s" "$WORK/cargo-build/opendot-agent/improv-cargo.json" "$WORK/cargo-build/opendot-agent/improv-crates.txt")" ] && grep -qx "isolated=1 cwd=$WORK/opendot" "$WORK/improv-gen.state"' "improv: $label generates its notices with the improv profile, log and output under python3 -I"
		check '[ "$(cat "$WORK/gen.args")" = "$(printf "%s\n%s\n%s" "$https" "$WORK/cargo-build/opendot-agent/cargo-messages.json" "$WORK/cargo-build/opendot-agent/crates.txt")" ]' "improv: $label keeps the agent profile, log and output"
		check 'grep -q "\"stub\":\"improv\"" "$WORK/cargo-build/opendot-agent/improv-cargo.json" && ! grep -q "\"stub\":\"improv\"" "$WORK/cargo-build/opendot-agent/cargo-messages.json" && ! grep -qs "\"stub\":\"improv\"" "$WORK/cargo-build/opendot-agent/observer-cargo.json" && ! grep -q "compiler-artifact" "$WORK/post.out"' "improv: $label keeps the cargo logs apart"
		check '[ "$(cat "$WORK/target/$IMPROV_BIN")" = opendot-improv ] && [ "$(stat -c %a "$WORK/target/$IMPROV_BIN")" = 755 ] && [ "$(cat "$WORK/target/usr/bin/opendot-agent")" = opendot-agent ]' "improv: $label installs the improv binary next to the agent"
		check 'cmp -s "$IMPROV_INIT_SRC" "$WORK/target/$IMPROV_INIT" && [ "$(stat -c %a "$WORK/target/$IMPROV_INIT")" = 755 ] && [ ! -L "$WORK/target/$IMPROV_INIT" ]' "improv: $label installs S43opendot-improv from the board directory as 0755"
		check 'grep -qx "stub notices profile improv, 3 log lines" "$WORK/target/$IMPROV_TXT" && [ "$(stat -c %a "$WORK/target/$IMPROV_TXT")" = 644 ] && grep -qx "stub notices profile $https, 2 log lines" "$WORK/target/$NOTICE_DIR/crates.txt"' "improv: $label installs the improv and agent notices"
		check '[ "$(notice_count)" -eq $((extra + 1)) ]' "improv: $label adds exactly one notice file"
		check '[ "$(find "$WORK/target" -name "*improv*" | wc -l)" -eq 3 ]' "improv: $label adds exactly the binary, the start script and the notice"

		KEEP_TARGET=1
		post_improv_toolchain 0 "$observer" "$https"
		status=$?
		KEEP_TARGET=
		check 'status_zero && improv_not_run && improv_not_installed' "improv: $label reuse with 0 removes the binary, the start script and the notice"
		check '[ -f "$WORK/target/usr/bin/opendot-agent" ] && [ "$(notice_count)" -eq "$extra" ]' "improv: $label reuse with 0 keeps the agent and the other notices"
	done
done

KEEP_TARGET=1
post_improv_toolchain 1 1 0
first_status=$?
post_improv_toolchain 1 0 0
status=$?
KEEP_TARGET=
check '[ "$first_status" -eq 0 ] && status_zero && observer_not_installed && [ -f "$WORK/target/$IMPROV_BIN" ] && [ -f "$WORK/target/$IMPROV_INIT" ] && [ "$(notice_count)" -eq 17 ]' "improv: reuse dropping only the observer keeps improv and removes the observer"

prepare_target
mkdir -p "$WORK/target/$NOTICE_DIR"
echo stale > "$WORK/target/$IMPROV_BIN"
echo stale > "$WORK/target/$IMPROV_INIT"
chmod 755 "$WORK/target/$IMPROV_INIT"
echo stale > "$WORK/target/$IMPROV_TXT"
mkdir -p "$WORK/cargo-build/opendot-agent"
echo stale > "$WORK/cargo-build/opendot-agent/improv-cargo.json"
echo stale > "$WORK/cargo-build/opendot-agent/improv-crates.txt"
KEEP_TARGET=1
post_improv 0 0 0
status=$?
KEEP_TARGET=
check 'status_zero && improv_not_installed && [ ! -e "$WORK/cargo-build/opendot-agent/improv-cargo.json" ] && [ ! -e "$WORK/cargo-build/opendot-agent/improv-crates.txt" ]' "improv: a stale binary, start script, notice and build log are removed when disabled"

prepare_target
ln -s /nonexistent "$WORK/target/$IMPROV_BIN"
ln -s /nonexistent "$WORK/target/$IMPROV_INIT"
KEEP_TARGET=1
post_improv 0 0 0
status=$?
KEEP_TARGET=
check 'status_zero && improv_not_installed' "improv: stale symlinks are removed when disabled"

prepare_target
ln -s "$WORK/outside-bin" "$WORK/target/$IMPROV_BIN"
ln -s "$WORK/outside-init" "$WORK/target/$IMPROV_INIT"
KEEP_TARGET=1
post_improv_toolchain 1 0 0
status=$?
KEEP_TARGET=
check 'status_zero && [ ! -e "$WORK/outside-bin" ] && [ ! -e "$WORK/outside-init" ] && [ ! -L "$WORK/target/$IMPROV_BIN" ] && [ ! -L "$WORK/target/$IMPROV_INIT" ] && [ -f "$WORK/target/$IMPROV_BIN" ] && [ -f "$WORK/target/$IMPROV_INIT" ]' "improv: stale symlinks are replaced by regular files, nothing is written behind them"
rm -f "$WORK/outside-bin" "$WORK/outside-init"

check '[ -z "$(find "$ROOT"/buildroot/board/cannoli/rootfs* \( -name opendot-improv -o -name S43opendot-improv \) -print)" ] && ! grep -rq -- "--managed" "$ROOT"/buildroot/board/cannoli/rootfs*' "improv: no overlay file starts or ships it"

for value in "" 2 yes true " 1" 01 "1;0"; do
	post_improv_toolchain "$value" 0 0
	status=$?
	check 'status_nonzero && [ ! -e "$WORK/cargo.order" ] && improv_not_installed && grep -q "OPENDOT_IMPROV must be 0 or 1" "$WORK/post.out"' "post-build refuses OPENDOT_IMPROV='$value' before cargo"
done

post_improv 1 0 0 STAGING_DIR="$WORK/staging"
status=$?
check 'status_nonzero && [ ! -e "$WORK/cargo.order" ] && improv_not_installed && grep -q "aarch64-linux-gcc is missing" "$WORK/post.out"' "improv: without HOST_DIR it stops before cargo"

rm "$WORK/host/bin/aarch64-linux-ar"
post_improv_toolchain 1 0 0
status=$?
check 'status_nonzero && [ ! -e "$WORK/cargo.order" ] && improv_not_installed && grep -q "aarch64-linux-ar is missing" "$WORK/post.out"' "improv: without the archiver it stops before cargo"
printf '#!/bin/sh\nexit 0\n' > "$WORK/host/bin/aarch64-linux-ar"
chmod 755 "$WORK/host/bin/aarch64-linux-ar"

post_improv 1 0 0 HOST_DIR="$WORK/host"
status=$?
check 'status_nonzero && [ ! -e "$WORK/cargo.order" ] && improv_not_installed && grep -q "STAGING_DIR is not set" "$WORK/post.out"' "improv: without STAGING_DIR it stops before cargo"

post_improv 1 0 0 HOST_DIR="$WORK/host" STAGING_DIR=
status=$?
check 'status_nonzero && [ ! -e "$WORK/cargo.order" ] && improv_not_installed' "improv: with an empty STAGING_DIR it stops before cargo"

cp "$WORK/br2-config" "$WORK/br2-config.keep"
echo "BR2_PACKAGE_OPENDOT_STAGE1_STOCK_LOADER=y" >> "$WORK/br2-config"
for observer in 0 1; do
	post_improv_toolchain 1 "$observer" 0
	status=$?
	check 'status_nonzero && [ ! -e "$WORK/cargo.order" ] && improv_not_installed && observer_not_installed && grep -qi "stock.loader" "$WORK/post.out"' "improv: the stock loader configuration is refused before cargo with observer=$observer"
done
post_improv_toolchain 0 0 0
status=$?
check 'status_zero && improv_not_run && improv_not_installed' "improv: the stock loader configuration still builds without it"
cp "$WORK/br2-config.keep" "$WORK/br2-config"
echo "# BR2_PACKAGE_OPENDOT_STAGE1_STOCK_LOADER is not set" >> "$WORK/br2-config"
post_improv_toolchain 1 0 0
status=$?
check 'status_zero && [ -f "$WORK/target/$IMPROV_BIN" ] && [ -f "$WORK/target/$IMPROV_INIT" ]' "improv: a disabled stock loader option is accepted"
mv "$WORK/br2-config.keep" "$WORK/br2-config"

for observer in 0 1; do
	touch "$WORK/improv.fail"
	post_improv_toolchain 1 "$observer" 0
	status=$?
	expected_order "$observer" 1 | sed '$d' > "$WORK/expected"
	check 'status_nonzero && [ "$(cat "$WORK/cargo.order")" = "$(cat "$WORK/expected")" ] && [ ! -e "$WORK/improv-gen.args" ] && improv_not_installed && [ ! -e "$WORK/target/usr/bin/opendot-agent" ]' "improv: a failing improv cargo with observer=$observer stops before the agent cargo and installs nothing"
	check 'grep -q "\"success\":false" "$WORK/cargo-build/opendot-agent/improv-cargo.json" && grep -q "cargo stub diagnostic" "$WORK/post.out"' "improv: a failing improv cargo with observer=$observer keeps its log and stderr"
	rm -f "$WORK/improv.fail"
done

touch "$WORK/improv-gen.fail"
post_improv_toolchain 1 0 0
status=$?
check 'status_nonzero && grep -q "agent-notices stub failure" "$WORK/post.out" && [ -e "$WORK/improv-gen.args" ] && [ ! -e "$WORK/cargo.args" ] && improv_not_installed && [ ! -e "$WORK/target/$NOTICE_DIR/crates.txt" ]' "improv: a failing improv generator stops before the agent cargo and installs nothing"
rm -f "$WORK/improv-gen.fail"

touch "$WORK/improv-gen.empty"
post_improv_toolchain 1 0 0
status=$?
check 'status_nonzero && grep -q "improv-crates.txt is missing or empty" "$WORK/post.out" && improv_not_installed && [ ! -e "$WORK/target/$NOTICE_DIR/crates.txt" ]' "improv: an empty improv generator output prevents the installation"
rm -f "$WORK/improv-gen.empty"

mv "$IMPROV_INIT_SRC" "$WORK/improv-init.keep"
post_improv_toolchain 1 0 0
status=$?
check 'status_nonzero && grep -q "S43opendot-improv is missing or empty" "$WORK/post.out" && improv_not_installed && [ ! -e "$WORK/target/$NOTICE_DIR/crates.txt" ]' "improv: a missing S43opendot-improv source prevents the installation"
post_improv 0 0 0
status=$?
check 'status_zero && improv_not_installed' "improv: a missing S43opendot-improv source does not matter when disabled"
: > "$IMPROV_INIT_SRC"
post_improv_toolchain 1 0 0
status=$?
check 'status_nonzero && grep -q "S43opendot-improv is missing or empty" "$WORK/post.out" && improv_not_installed' "improv: an empty S43opendot-improv source prevents the installation"
rm "$IMPROV_INIT_SRC"
ln -s "$WORK/improv-init.keep" "$IMPROV_INIT_SRC"
post_improv_toolchain 1 0 0
status=$?
check 'status_nonzero && grep -q "S43opendot-improv is a symlink" "$WORK/post.out" && improv_not_installed' "improv: a symlinked S43opendot-improv source prevents the installation"
rm "$IMPROV_INIT_SRC"
mv "$WORK/improv-init.keep" "$IMPROV_INIT_SRC"

post_improv_toolchain 1 1 1
status=$?
check 'status_zero && [ -f "$WORK/target/$IMPROV_BIN" ] && [ -f "$WORK/target/$IMPROV_INIT" ] && [ -s "$WORK/target/$IMPROV_TXT" ] && [ -f "$WORK/target/$OBSERVER_BIN" ] && [ "$(notice_count)" -eq 18 ]' "improv: the build passes again after the failures with every option enabled"

UL9_BIN=usr/bin/opendot-agent-ul9
UL9_TXT=$NOTICE_DIR/ul9-ring-crates.txt
BUTTON_TXT=$NOTICE_DIR/ul9-button-crates.txt
SAT_BIN=usr/bin/opendot-agent-satellite
SAT_TXT=$NOTICE_DIR/satellite-crates.txt
SAT_MODEL=usr/share/opendot/wake-word/okay_nabu.tflite
SAT_NOTICE=$NOTICE_DIR/okay_nabu-NOTICE
SAT_LICENSE=$NOTICE_DIR/okay_nabu-LICENSE
SAT_PROVENANCE=$NOTICE_DIR/okay_nabu-PROVENANCE.json
LOCAL_MODEL=usr/share/opendot/wake-word/local.tflite
UL9_DIR=$WORK/cargo-build/opendot-agent-ul9
UL9_FLAGS="--remap-path-prefix=$WORK/opendot=/opendot --remap-path-prefix=$WORK/home/.cargo=/cargo --cfg opendot_ul9 -Ctarget-feature=-crt-static -Lnative=$WORK/staging/usr/lib -Lnative=$WORK/staging/lib -Lnative=$WORK/gcc -Clink-arg=$WORK/gcc/Scrt1.o -Clink-arg=$WORK/gcc/crti.o -Clink-arg=$WORK/gcc/crtn.o -Clink-arg=--sysroot=$WORK/staging -Clink-arg=--dynamic-linker=/lib/ld-musl-aarch64.so.1"
AGENT_FLAGS="--remap-path-prefix=$WORK/opendot=/opendot --remap-path-prefix=$WORK/home/.cargo=/cargo"

post_ul9() {
	ul9=$1
	improv=$2
	observer=$3
	https=$4
	shift 4
	run_post_build OPENDOT_UL9_RING="$ul9" OPENDOT_IMPROV="$improv" OPENDOT_BOOT_OBSERVER="$observer" OPENDOT_AGENT_HTTPS="$https" "$@" \
		"$SHELL_UNDER_TEST" "$POST_BUILD" "$WORK/target"
}

post_ul9_toolchain() {
	post_ul9 "$@" HOST_DIR="$WORK/host" STAGING_DIR="$WORK/staging"
}

ul9_args() {
	cat <<ARGS
build
--release
--locked
--target
aarch64-unknown-linux-musl
-p
opendot-agent
--bin
opendot-agent
--features
ul9-ring
--message-format=json-render-diagnostics
ARGS
}

ul9_order() {
	[ "$1" = 0 ] || echo observer
	[ "$2" = 0 ] || echo improv
	echo ul9
	echo cargo
}

ul9_not_run() {
	! grep -qx ul9 "$WORK/cargo.order" && [ ! -e "$WORK/ul9.args" ] && [ ! -e "$WORK/ul9-gen.args" ]
}

ul9_not_installed() {
	for item in "$UL9_BIN" "$UL9_TXT" "$BUTTON_TXT" "$SAT_BIN" "$SAT_TXT" "$SAT_MODEL" "$SAT_NOTICE" "$SAT_LICENSE" "$SAT_PROVENANCE" "$LOCAL_MODEL" "$NOTICE_DIR/local-LICENSE" "$NOTICE_DIR/local-NOTICE" "$NOTICE_DIR/local-PROVENANCE.json"; do
		if [ -e "$WORK/target/$item" ] || [ -L "$WORK/target/$item" ]; then
			return 1
		fi
	done
}

ul9_env() {
	sed -n "s/^$1=//p" "$WORK/ul9.env"
}

ul9_refused() {
	status_nonzero && [ ! -e "$WORK/cargo.order" ] && ul9_not_installed && grep -qF "$expect_missing" "$WORK/post.out"
}

post_default
status=$?
check 'status_zero && ul9_not_run && ul9_not_installed && [ "$(cat "$WORK/cargo.order")" = cargo ]' "ul9: the default neither builds nor installs it"

post_ul9 0 0 0 0
status=$?
check 'status_zero && ul9_not_run && ul9_not_installed && [ "$(cat "$WORK/cargo.order")" = cargo ]' "ul9: explicit 0 neither builds nor installs it"

post_ul9_toolchain 0 1 1 1
status=$?
check 'status_zero && ul9_not_run && ul9_not_installed && ! grep -q "opendot_ul9\|PKG_CONFIG" "$WORK/cargo.env" "$WORK/improv.env" "$WORK/observer.env"' "ul9: explicit 0 adds nothing to the other builds even with a toolchain present"

for observer in 0 1; do
	for improv in 0 1; do
		for https in 0 1; do
			label="observer=$observer improv=$improv HTTPS=$https"
			extra=$((observer + improv + 17))
			post_ul9_toolchain 1 "$improv" "$observer" "$https"
			status=$?
			check 'status_zero' "ul9: post-build with the ring and $label succeeds"
			ul9_args > "$WORK/expected"
			check 'cmp -s "$WORK/expected" "$WORK/ul9.args"' "ul9: $label uses the exact ul9 cargo command"
			{
				base_args
				[ "$https" = 0 ] || printf '%s\n' --features announce-https
			} > "$WORK/expected"
			check 'cmp -s "$WORK/expected" "$WORK/cargo.args"' "ul9: $label leaves the agent cargo command unchanged"
			ul9_order "$observer" "$improv" > "$WORK/expected"
			check '[ "$(cat "$WORK/cargo.order")" = "$(cat "$WORK/expected")" ]' "ul9: $label builds the ul9 agent once, after observer and improv and before the agent"
			check '[ "$(ul9_env CARGO_TARGET_DIR)" = "$UL9_DIR" ] && [ "$(env_value CARGO_TARGET_DIR)" = "$WORK/cargo-build/opendot-agent" ] && [ "$(cat "$WORK/ul9.cwd")" = "$WORK/opendot" ]' "ul9: $label uses a separate cargo target directory and runs in the repository"
			check '[ "$(ul9_env RUSTFLAGS)" = "$UL9_FLAGS" ]' "ul9: $label sets the ul9 cfg and the Buildroot linker flags"
			check '[ "$(env_value RUSTFLAGS)" = "$AGENT_FLAGS" ] && ! grep -q "opendot_ul9\|PKG_CONFIG" "$WORK/cargo.env"' "ul9: $label keeps the agent RUSTFLAGS and environment free of ul9 settings"
			check '[ "$(ul9_env CC_aarch64_unknown_linux_musl)" = "$WORK/host/bin/aarch64-linux-gcc" ] && [ "$(ul9_env AR_aarch64_unknown_linux_musl)" = "$WORK/host/bin/aarch64-linux-ar" ] && [ "$(ul9_env CFLAGS_aarch64_unknown_linux_musl)" = "--sysroot=$WORK/staging" ]' "ul9: $label uses the Buildroot cross compiler, archiver and sysroot"
			check '[ "$(ul9_env PKG_CONFIG_ALLOW_CROSS)" = 1 ] && [ "$(ul9_env PKG_CONFIG_SYSROOT_DIR)" = "$WORK/staging" ] && [ "$(ul9_env PKG_CONFIG_LIBDIR)" = "$WORK/staging/usr/lib/pkgconfig:$WORK/staging/usr/share/pkgconfig" ]' "ul9: $label points pkg-config at the Buildroot sysroot"
			check '[ "$(ul9_env SOURCE_DATE_EPOCH)" = 0 ] && [ "$(ul9_env HOME)" = "$WORK/home" ] && ! grep -q "^CC=\|^AR=\|^CFLAGS=\|^CARGO_BUILD_TARGET=\|^OPENDOT_\|^HOST_DIR=\|^STAGING_DIR=\|^BR2_\|^BUILD_DIR=" "$WORK/ul9.env"' "ul9: $label keeps the ul9 cargo environment clean"
			check '[ "$(cat "$WORK/ul9-gen.args")" = "$(printf "ul9-ring\n%s\n%s" "$UL9_DIR/ul9-ring-cargo.json" "$UL9_DIR/ul9-ring-crates.txt")" ] && grep -qx "isolated=1 cwd=$WORK/opendot" "$WORK/ul9-gen.state"' "ul9: $label generates its notices with the ul9-ring profile, its own log and output under python3 -I"
			check '[ "$(cat "$WORK/gen.args")" = "$(printf "%s\n%s\n%s" "$https" "$WORK/cargo-build/opendot-agent/cargo-messages.json" "$WORK/cargo-build/opendot-agent/crates.txt")" ]' "ul9: $label keeps the agent profile, log and output"
			check 'grep -q "\"stub\":\"ul9\"" "$UL9_DIR/ul9-ring-cargo.json" && ! grep -q "\"stub\":\"ul9\"" "$WORK/cargo-build/opendot-agent/cargo-messages.json" && ! grep -qs "\"stub\":\"ul9\"" "$WORK/cargo-build/opendot-agent/improv-cargo.json" "$WORK/cargo-build/opendot-agent/observer-cargo.json" && ! grep -q "compiler-artifact" "$WORK/post.out"' "ul9: $label keeps the cargo logs apart"
			check '[ "$(cat "$WORK/target/$UL9_BIN")" = opendot-agent-ul9 ] && [ "$(stat -c %a "$WORK/target/$UL9_BIN")" = 755 ] && [ ! -L "$WORK/target/$UL9_BIN" ] && [ "$(cat "$WORK/target/usr/bin/opendot-agent")" = opendot-agent ]' "ul9: $label installs a separate opendot-agent-ul9 as 0755 next to the unchanged agent"
			check 'grep -qx "stub notices profile ul9-ring, 3 log lines" "$WORK/target/$UL9_TXT" && [ "$(stat -c %a "$WORK/target/$UL9_TXT")" = 644 ] && [ ! -L "$WORK/target/$UL9_TXT" ] && grep -qx "stub notices profile $https, 2 log lines" "$WORK/target/$NOTICE_DIR/crates.txt"' "ul9: $label installs ul9-ring-crates.txt as 0644 next to the agent notices"
			check 'cmp -s "$WORK/opendot/agent/licenses/musl-COPYRIGHT" "$WORK/target/$NOTICE_DIR/musl-COPYRIGHT" && cmp -s "$WORK/sysroot/share/doc/rust/COPYRIGHT-library.html" "$WORK/target/$NOTICE_DIR/COPYRIGHT-library.html" && installed_texts_match' "ul9: $label keeps the Rust and musl notices"
			check '[ "$(notice_count)" -eq "$extra" ]' "ul9: $label adds exactly one notice file"
			check '[ "$(find "$WORK/target" -name "*ul9*" | wc -l)" -eq 2 ] && ! grep -rq "opendot-agent-ul9" "$WORK/target/etc" "$WORK/target/sbin" "$WORK/target/usr/sbin"' "ul9: $label adds exactly the binary and the notice and no startup"
			if [ "$improv" = 1 ]; then
				improv_args > "$WORK/expected"
				check 'cmp -s "$WORK/expected" "$WORK/improv.args" && [ -f "$WORK/target/$IMPROV_BIN" ] && [ -f "$WORK/target/$IMPROV_INIT" ] && [ -s "$WORK/target/$IMPROV_TXT" ] && grep -qx "improv" "$WORK/cargo.order"' "ul9: $label leaves the standalone improv build and install unchanged"
			else
				check 'improv_not_run && improv_not_installed' "ul9: $label does not build or install improv"
			fi
			if [ "$observer" = 1 ]; then
				observer_args > "$WORK/expected"
				check 'cmp -s "$WORK/expected" "$WORK/observer.args" && [ -f "$WORK/target/$OBSERVER_BIN" ] && [ -s "$WORK/target/$OBSERVER_TXT" ]' "ul9: $label leaves the observer build and install unchanged"
			else
				check 'observer_not_installed && [ ! -e "$WORK/observer.args" ]' "ul9: $label does not build or install the observer"
			fi

			KEEP_TARGET=1
			post_ul9_toolchain 0 "$improv" "$observer" "$https"
			status=$?
			KEEP_TARGET=
			check 'status_zero && ul9_not_run && ul9_not_installed && [ ! -e "$UL9_DIR/ul9-ring-cargo.json" ] && [ ! -e "$UL9_DIR/ul9-ring-crates.txt" ]' "ul9: $label reuse with 0 removes the binary, the notice and the build log and text"
			check '[ -f "$WORK/target/usr/bin/opendot-agent" ] && [ "$(notice_count)" -eq "$((extra - 1))" ]' "ul9: $label reuse with 0 keeps the agent and the other notices"
		done
	done
done

prepare_target
mkdir -p "$WORK/target/$NOTICE_DIR" "$UL9_DIR"
echo stale > "$WORK/target/$UL9_BIN"
echo stale > "$WORK/target/$UL9_TXT"
echo stale > "$UL9_DIR/ul9-ring-cargo.json"
echo stale > "$UL9_DIR/ul9-ring-crates.txt"
KEEP_TARGET=1
post_ul9 0 0 0 0
status=$?
KEEP_TARGET=
check 'status_zero && ul9_not_installed && [ ! -e "$UL9_DIR/ul9-ring-cargo.json" ] && [ ! -e "$UL9_DIR/ul9-ring-crates.txt" ]' "ul9: a stale binary, notice and build files are removed when disabled"

prepare_target
mkdir -p "$WORK/target/$NOTICE_DIR"
ln -s /nonexistent "$WORK/target/$UL9_BIN"
ln -s /nonexistent "$WORK/target/$UL9_TXT"
KEEP_TARGET=1
post_ul9 0 0 0 0
status=$?
KEEP_TARGET=
check 'status_zero && ul9_not_installed' "ul9: stale symlinks are removed when disabled"

prepare_target
mkdir -p "$WORK/target/$NOTICE_DIR"
ln -s "$WORK/outside-bin" "$WORK/target/$UL9_BIN"
ln -s "$WORK/outside-txt" "$WORK/target/$UL9_TXT"
KEEP_TARGET=1
post_ul9_toolchain 1 0 0 0
status=$?
KEEP_TARGET=
check 'status_zero && [ ! -e "$WORK/outside-bin" ] && [ ! -e "$WORK/outside-txt" ] && [ -f "$WORK/target/$UL9_BIN" ] && [ ! -L "$WORK/target/$UL9_BIN" ] && [ -f "$WORK/target/$UL9_TXT" ] && [ ! -L "$WORK/target/$UL9_TXT" ]' "ul9: stale symlinks are replaced by regular files, nothing is written behind them"
rm -f "$WORK/outside-bin" "$WORK/outside-txt"

check '[ -z "$(find "$ROOT"/buildroot/board/cannoli/rootfs* -name "*ul9*" -print)" ] && ! grep -rq "opendot-agent-ul9" "$ROOT"/buildroot/board/cannoli/rootfs* "$ROOT"/buildroot/board/cannoli/S*' "ul9: no overlay file or start script starts or ships it"

for value in "" 2 yes true " 1" 01 "1;0"; do
	post_ul9_toolchain "$value" 0 0 0
	status=$?
	expect_missing="OPENDOT_UL9_RING must be 0 or 1"
	check 'ul9_refused' "post-build refuses OPENDOT_UL9_RING='$value' before cargo"
done

cp "$WORK/br2-config" "$WORK/br2-config.keep"
echo "BR2_PACKAGE_OPENDOT_STAGE1_STOCK_LOADER=y" >> "$WORK/br2-config"
for observer in 0 1; do
	for improv in 0 1; do
		post_ul9_toolchain 1 "$improv" "$observer" 1
		status=$?
		expect_missing="requires OpenDot U-Boot"
		check 'ul9_refused && improv_not_installed && observer_not_installed' "ul9: the stock loader configuration is refused before cargo with observer=$observer improv=$improv"
	done
done
post_ul9_toolchain 1 0 0 0
status=$?
expect_missing="OPENDOT_UL9_RING requires OpenDot U-Boot"
check 'ul9_refused' "ul9: the stock loader refusal names the ul9 ring when it alone conflicts"
post_ul9_toolchain 0 0 0 0
status=$?
check 'status_zero && ul9_not_run && ul9_not_installed' "ul9: the stock loader configuration still builds without it"
cp "$WORK/br2-config.keep" "$WORK/br2-config"
echo "# BR2_PACKAGE_OPENDOT_STAGE1_STOCK_LOADER is not set" >> "$WORK/br2-config"
post_ul9_toolchain 1 0 0 0
status=$?
check 'status_zero && [ -f "$WORK/target/$UL9_BIN" ] && [ -f "$WORK/target/$UL9_TXT" ]' "ul9: a disabled stock loader option is accepted"
mv "$WORK/br2-config.keep" "$WORK/br2-config"

expect_missing="aarch64-linux-gcc is missing"
post_ul9 1 1 1 1 STAGING_DIR="$WORK/staging"
status=$?
check 'ul9_refused' "ul9: without HOST_DIR it stops before any cargo"

rm "$WORK/host/bin/aarch64-linux-ar"
expect_missing="aarch64-linux-ar is missing"
post_ul9_toolchain 1 1 1 1
status=$?
check 'ul9_refused' "ul9: without the archiver it stops before any cargo"
printf '#!/bin/sh\nexit 0\n' > "$WORK/host/bin/aarch64-linux-ar"
chmod 755 "$WORK/host/bin/aarch64-linux-ar"

chmod 644 "$WORK/host/bin/aarch64-linux-gcc"
expect_missing="aarch64-linux-gcc is missing"
post_ul9_toolchain 1 1 1 1
status=$?
check 'ul9_refused' "ul9: with a non-executable compiler it stops before any cargo"
chmod 755 "$WORK/host/bin/aarch64-linux-gcc"

expect_missing="STAGING_DIR is not set to a directory"
post_ul9 1 1 1 1 HOST_DIR="$WORK/host"
status=$?
check 'ul9_refused' "ul9: without STAGING_DIR it stops before any cargo"
post_ul9 1 1 1 1 HOST_DIR="$WORK/host" STAGING_DIR=
status=$?
check 'ul9_refused' "ul9: with an empty STAGING_DIR it stops before any cargo"
post_ul9 1 1 1 1 HOST_DIR="$WORK/host" STAGING_DIR="$WORK/no-staging"
status=$?
check 'ul9_refused' "ul9: with a missing STAGING_DIR directory it stops before any cargo"

touch "$WORK/gcc.fail"
expect_missing="print-sysroot failed"
post_ul9_toolchain 1 1 1 1
status=$?
check 'ul9_refused' "ul9: a failing cross compiler stops before any cargo"
rm -f "$WORK/gcc.fail"

mkdir -p "$WORK/other-sysroot"
echo "$WORK/other-sysroot" > "$WORK/gcc.sysroot"
expect_missing="is not STAGING_DIR"
post_ul9_toolchain 1 1 1 1
status=$?
check 'ul9_refused' "ul9: a compiler sysroot that is not STAGING_DIR stops before any cargo"
echo "$WORK/no-sysroot" > "$WORK/gcc.sysroot"
expect_missing="reports no sysroot directory"
post_ul9_toolchain 1 1 1 1
status=$?
check 'ul9_refused' "ul9: a compiler sysroot that is not a directory stops before any cargo"
: > "$WORK/gcc.sysroot"
post_ul9_toolchain 1 1 1 1
status=$?
check 'ul9_refused' "ul9: a compiler that reports no sysroot stops before any cargo"
rm -f "$WORK/gcc.sysroot"
rmdir "$WORK/other-sysroot"

ln -s "$WORK/staging" "$WORK/staging-link"
post_ul9 1 0 0 0 HOST_DIR="$WORK/host" STAGING_DIR="$WORK/staging-link"
status=$?
check 'status_zero && [ -f "$WORK/target/$UL9_BIN" ]' "ul9: a STAGING_DIR spelled through a symlink to the compiler sysroot is accepted"
rm "$WORK/staging-link"

mv "$WORK/gcc/libgcc.a" "$WORK/missing.keep"
expect_missing="libgcc $WORK/gcc/libgcc.a is missing"
post_ul9_toolchain 1 1 1 1
status=$?
check 'ul9_refused' "ul9: a missing libgcc stops before any cargo"
mv "$WORK/missing.keep" "$WORK/gcc/libgcc.a"

for crt in Scrt1.o crti.o crtn.o; do
	mv "$WORK/gcc/$crt" "$WORK/missing.keep"
	expect_missing="$crt is not provided by the cross toolchain"
	post_ul9_toolchain 1 1 1 1
	status=$?
	check 'ul9_refused' "ul9: a missing $crt stops before any cargo"
	mkdir "$WORK/gcc/$crt"
	expect_missing="$WORK/gcc/$crt is missing"
	post_ul9_toolchain 1 1 1 1
	status=$?
	check 'ul9_refused' "ul9: a $crt that is not a regular file stops before any cargo"
	rmdir "$WORK/gcc/$crt"
	mv "$WORK/missing.keep" "$WORK/gcc/$crt"
done

for victim in usr/lib/libasound.so usr/lib/pkgconfig/alsa.pc; do
	mv "$WORK/staging/$victim" "$WORK/missing.keep"
	expect_missing="$WORK/staging/$victim is missing"
	post_ul9_toolchain 1 1 1 1
	status=$?
	check 'ul9_refused' "ul9: a missing $(basename "$victim") in the sysroot stops before any cargo"
	mv "$WORK/missing.keep" "$WORK/staging/$victim"
done

for victim in lib/ld-musl-aarch64.so.1 usr/lib/libasound.so.2 lib/libgcc_s.so.1; do
	prepare_target
	rm "$WORK/target/$victim"
	KEEP_TARGET=1
	post_ul9_toolchain 1 1 1 1
	status=$?
	KEEP_TARGET=
	expect_missing="$(basename "$victim") is missing from the target"
	check 'ul9_refused' "ul9: a missing $(basename "$victim") in the target stops before any cargo"
done

prepare_target
rm "$WORK/target/lib/ld-musl-aarch64.so.1" "$WORK/target/lib/libgcc_s.so.1" "$WORK/target/usr/lib/libasound.so.2"
ln -s /nonexistent/libc.so "$WORK/target/lib/ld-musl-aarch64.so.1"
echo "stub libgcc_s" > "$WORK/target/usr/lib/libgcc_s.so.1"
echo "stub libasound" > "$WORK/target/lib/libasound.so.2"
KEEP_TARGET=1
post_ul9_toolchain 1 0 0 0
status=$?
KEEP_TARGET=
check 'status_zero && [ -f "$WORK/target/$UL9_BIN" ]' "ul9: a target loader symlink and libraries in either library directory are accepted"

prepare_target
echo stale > "$WORK/target/$UL9_BIN"
KEEP_TARGET=1
post_ul9 1 1 1 1 STAGING_DIR="$WORK/staging"
status=$?
KEEP_TARGET=
check 'status_nonzero && [ ! -e "$WORK/cargo.order" ] && [ ! -e "$WORK/target/$UL9_BIN" ] && [ ! -L "$WORK/target/$UL9_BIN" ]' "ul9: a stale binary is removed even when the validation fails"

touch "$WORK/ul9.fail"
post_ul9_toolchain 1 1 1 1
status=$?
printf 'observer\nimprov\nul9\n' > "$WORK/expected"
check 'status_nonzero && [ "$(cat "$WORK/cargo.order")" = "$(cat "$WORK/expected")" ] && [ ! -e "$WORK/ul9-gen.args" ] && [ ! -e "$WORK/cargo.args" ] && ul9_not_installed && [ ! -e "$WORK/target/usr/bin/opendot-agent" ]' "ul9: a failing ul9 cargo stops before the notices and the agent cargo and installs nothing"
check 'grep -q "\"success\":false" "$UL9_DIR/ul9-ring-cargo.json" && grep -q "cargo stub diagnostic" "$WORK/post.out" && [ ! -e "$UL9_DIR/ul9-ring-crates.txt" ]' "ul9: a failing ul9 cargo keeps its log and stderr and leaves no notice text"
rm -f "$WORK/ul9.fail"

touch "$WORK/ul9-gen.fail"
post_ul9_toolchain 1 0 0 0
status=$?
check 'status_nonzero && grep -q "agent-notices stub failure" "$WORK/post.out" && [ -e "$WORK/ul9-gen.args" ] && [ ! -e "$WORK/cargo.args" ] && ul9_not_installed && [ ! -e "$WORK/target/$NOTICE_DIR/crates.txt" ] && [ ! -e "$UL9_DIR/ul9-ring-crates.txt" ]' "ul9: a failing ul9 generator stops before the agent cargo and installs nothing"
rm -f "$WORK/ul9-gen.fail"

touch "$WORK/ul9-gen.empty"
post_ul9_toolchain 1 0 0 0
status=$?
check 'status_nonzero && grep -q "ul9-ring-crates.txt is missing or empty" "$WORK/post.out" && ul9_not_installed && [ ! -e "$WORK/target/$NOTICE_DIR/crates.txt" ]' "ul9: an empty ul9 generator output prevents the installation"
rm -f "$WORK/ul9-gen.empty"

touch "$WORK/ul9.nobinary"
post_ul9_toolchain 1 0 0 0
status=$?
check 'status_nonzero && grep -q "is missing, empty or a symlink" "$WORK/post.out" && ul9_not_installed' "ul9: a missing ul9 binary prevents the installation"
rm -f "$WORK/ul9.nobinary"

touch "$WORK/cargo.fail"
post_ul9_toolchain 1 0 0 0
status=$?
check 'status_nonzero && [ "$(cat "$WORK/cargo.order")" = "$(printf "ul9\ncargo")" ] && ul9_not_installed && [ ! -e "$WORK/target/usr/bin/opendot-agent" ]' "ul9: a failing agent cargo after a good ul9 build installs nothing"
rm -f "$WORK/cargo.fail"

post_ul9_toolchain 1 1 1 1
status=$?
check 'status_zero && [ -f "$WORK/target/$UL9_BIN" ] && [ -s "$WORK/target/$UL9_TXT" ] && [ -f "$WORK/target/$IMPROV_BIN" ] && [ -f "$WORK/target/$IMPROV_INIT" ] && [ -f "$WORK/target/$OBSERVER_BIN" ] && [ "$(notice_count)" -eq 19 ]' "ul9: the build passes again after the failures with every option enabled"

post_button() {
	button=$1
	ring=$2
	improv=$3
	observer=$4
	https=$5
	shift 5
	run_post_build OPENDOT_UL9_BUTTON="$button" OPENDOT_UL9_RING="$ring" OPENDOT_IMPROV="$improv" OPENDOT_BOOT_OBSERVER="$observer" OPENDOT_AGENT_HTTPS="$https" "$@" \
		"$SHELL_UNDER_TEST" "$POST_BUILD" "$WORK/target"
}

post_button_toolchain() {
	post_button "$@" HOST_DIR="$WORK/host" STAGING_DIR="$WORK/staging"
}

button_args() {
	ul9_args | sed 's/^ul9-ring$/ul9-button/'
}

post_button 0 0 0 0 0
status=$?
check 'status_zero && ul9_not_run && ul9_not_installed && [ "$(cat "$WORK/cargo.order")" = cargo ]' "button: explicit 0 neither builds nor installs it"

post_button_toolchain 0 0 1 1 1
status=$?
check 'status_zero && ul9_not_run && ul9_not_installed && ! grep -q "opendot_ul9\|PKG_CONFIG" "$WORK/cargo.env" "$WORK/improv.env" "$WORK/observer.env"' "button: explicit 0 adds nothing to the other builds even with a toolchain present"

for observer in 0 1; do
	for improv in 0 1; do
		for https in 0 1; do
			label="observer=$observer improv=$improv HTTPS=$https"
			extra=$((observer + improv + 17))
			post_button_toolchain 1 0 "$improv" "$observer" "$https"
			status=$?
			check 'status_zero' "button: post-build with the button option and $label succeeds"
			button_args > "$WORK/expected"
			check 'cmp -s "$WORK/expected" "$WORK/ul9.args" && ! grep -qx ul9-ring "$WORK/ul9.args" && ! grep -qx ul9-improv "$WORK/ul9.args" && ! grep -qx ul9-input "$WORK/ul9.args"' "button: $label uses the exact ul9 cargo command with ul9-button alone"
			{
				base_args
				[ "$https" = 0 ] || printf '%s\n' --features announce-https
			} > "$WORK/expected"
			check 'cmp -s "$WORK/expected" "$WORK/cargo.args"' "button: $label leaves the agent cargo command unchanged"
			ul9_order "$observer" "$improv" > "$WORK/expected"
			check '[ "$(cat "$WORK/cargo.order")" = "$(cat "$WORK/expected")" ]' "button: $label builds the ul9 agent once, after observer and improv and before the agent"
			check '[ "$(ul9_env CARGO_TARGET_DIR)" = "$UL9_DIR" ] && [ "$(env_value CARGO_TARGET_DIR)" = "$WORK/cargo-build/opendot-agent" ] && [ "$(cat "$WORK/ul9.cwd")" = "$WORK/opendot" ] && [ "$(ul9_env RUSTFLAGS)" = "$UL9_FLAGS" ]' "button: $label uses the ring build's target directory, repository directory, cfg and linker flags"
			check '[ "$(env_value RUSTFLAGS)" = "$AGENT_FLAGS" ] && ! grep -q "opendot_ul9\|PKG_CONFIG" "$WORK/cargo.env"' "button: $label keeps the agent RUSTFLAGS and environment free of ul9 settings"
			check '[ "$(ul9_env CC_aarch64_unknown_linux_musl)" = "$WORK/host/bin/aarch64-linux-gcc" ] && [ "$(ul9_env AR_aarch64_unknown_linux_musl)" = "$WORK/host/bin/aarch64-linux-ar" ] && [ "$(ul9_env CFLAGS_aarch64_unknown_linux_musl)" = "--sysroot=$WORK/staging" ] && [ "$(ul9_env PKG_CONFIG_SYSROOT_DIR)" = "$WORK/staging" ]' "button: $label uses the Buildroot cross compiler, archiver and sysroot"
			check '[ "$(cat "$WORK/ul9-gen.args")" = "$(printf "ul9-button\n%s\n%s" "$UL9_DIR/ul9-button-cargo.json" "$UL9_DIR/ul9-button-crates.txt")" ] && grep -qx "isolated=1 cwd=$WORK/opendot" "$WORK/ul9-gen.state"' "button: $label generates its notices with the ul9-button profile, its own log and output under python3 -I"
			check 'grep -q "\"stub\":\"ul9\"" "$UL9_DIR/ul9-button-cargo.json" && [ ! -e "$UL9_DIR/ul9-ring-cargo.json" ] && [ ! -e "$UL9_DIR/ul9-ring-crates.txt" ] && ! grep -q "\"stub\":\"ul9\"" "$WORK/cargo-build/opendot-agent/cargo-messages.json"' "button: $label keeps its cargo log apart and leaves no ring file"
			check '[ "$(cat "$WORK/target/$UL9_BIN")" = opendot-agent-ul9 ] && [ "$(stat -c %a "$WORK/target/$UL9_BIN")" = 755 ] && [ ! -L "$WORK/target/$UL9_BIN" ] && [ "$(cat "$WORK/target/usr/bin/opendot-agent")" = opendot-agent ]' "button: $label installs opendot-agent-ul9 at the ring's path as 0755 next to the unchanged agent"
			check 'grep -qx "stub notices profile ul9-button, 3 log lines" "$WORK/target/$BUTTON_TXT" && [ "$(stat -c %a "$WORK/target/$BUTTON_TXT")" = 644 ] && [ ! -L "$WORK/target/$BUTTON_TXT" ] && [ ! -e "$WORK/target/$UL9_TXT" ]' "button: $label installs ul9-button-crates.txt as 0644 and no ring notice"
			check '[ "$(notice_count)" -eq "$extra" ]' "button: $label adds exactly one notice file"
			check '[ "$(find "$WORK/target" -name "*ul9*" | wc -l)" -eq 2 ] && ! grep -rq "opendot-agent-ul9" "$WORK/target/etc" "$WORK/target/sbin" "$WORK/target/usr/sbin"' "button: $label adds exactly the binary and the notice and no startup"

			KEEP_TARGET=1
			post_button_toolchain 0 0 "$improv" "$observer" "$https"
			status=$?
			KEEP_TARGET=
			check 'status_zero && ul9_not_run && ul9_not_installed && [ ! -e "$UL9_DIR/ul9-button-cargo.json" ] && [ ! -e "$UL9_DIR/ul9-button-crates.txt" ]' "button: $label reuse with 0 removes the binary, the notice and the build log and text"
		done
	done
done

prepare_target
mkdir -p "$WORK/target/$NOTICE_DIR" "$UL9_DIR"
echo stale > "$WORK/target/$UL9_BIN"
echo stale > "$WORK/target/$UL9_TXT"
echo stale > "$UL9_DIR/ul9-ring-cargo.json"
echo stale > "$UL9_DIR/ul9-ring-crates.txt"
KEEP_TARGET=1
post_button_toolchain 1 0 0 0 0
status=$?
KEEP_TARGET=
check 'status_zero && [ ! -e "$UL9_DIR/ul9-ring-cargo.json" ] && [ ! -e "$UL9_DIR/ul9-ring-crates.txt" ] && [ ! -e "$WORK/target/$UL9_TXT" ] && [ -f "$WORK/target/$BUTTON_TXT" ] && [ "$(cat "$WORK/target/$UL9_BIN")" = opendot-agent-ul9 ]' "button: stale ring files are removed when the button profile is built"

prepare_target
mkdir -p "$WORK/target/$NOTICE_DIR" "$UL9_DIR"
echo stale > "$WORK/target/$UL9_BIN"
echo stale > "$WORK/target/$BUTTON_TXT"
echo stale > "$UL9_DIR/ul9-button-cargo.json"
echo stale > "$UL9_DIR/ul9-button-crates.txt"
KEEP_TARGET=1
post_ul9_toolchain 1 0 0 0
status=$?
KEEP_TARGET=
check 'status_zero && [ ! -e "$UL9_DIR/ul9-button-cargo.json" ] && [ ! -e "$UL9_DIR/ul9-button-crates.txt" ] && [ ! -e "$WORK/target/$BUTTON_TXT" ] && [ -f "$WORK/target/$UL9_TXT" ] && [ "$(cat "$WORK/target/$UL9_BIN")" = opendot-agent-ul9 ]' "button: stale button files are removed when the ring profile is built"

for value in "" 2 yes true " 1" 01 "1;0"; do
	post_button_toolchain "$value" 0 0 0 0
	status=$?
	expect_missing="OPENDOT_UL9_BUTTON must be 0 or 1"
	check 'ul9_refused' "button: post-build refuses OPENDOT_UL9_BUTTON='$value' before cargo"
done

for observer in 0 1; do
	for improv in 0 1; do
		for https in 0 1; do
			post_button_toolchain 1 1 "$improv" "$observer" "$https"
			status=$?
			expect_missing="OPENDOT_UL9_BUTTON is incompatible with OPENDOT_UL9_RING=1"
			check 'ul9_refused && improv_not_installed && observer_not_installed' "button: the button option together with the ring option is refused before cargo with observer=$observer improv=$improv HTTPS=$https"
		done
	done
done

cp "$WORK/br2-config" "$WORK/br2-config.keep"
echo "BR2_PACKAGE_OPENDOT_STAGE1_STOCK_LOADER=y" >> "$WORK/br2-config"
for observer in 0 1; do
	for improv in 0 1; do
		post_button_toolchain 1 0 "$improv" "$observer" 1
		status=$?
		expect_missing="requires OpenDot U-Boot"
		check 'ul9_refused && improv_not_installed && observer_not_installed' "button: the stock loader configuration is refused before cargo with observer=$observer improv=$improv"
	done
done
post_button_toolchain 1 0 0 0 0
status=$?
expect_missing="OPENDOT_UL9_BUTTON requires OpenDot U-Boot"
check 'ul9_refused' "button: the stock loader refusal names the button option when it alone conflicts"
post_button_toolchain 0 0 0 0 0
status=$?
check 'status_zero && ul9_not_run && ul9_not_installed' "button: the stock loader configuration still builds without it"
cp "$WORK/br2-config.keep" "$WORK/br2-config"
echo "# BR2_PACKAGE_OPENDOT_STAGE1_STOCK_LOADER is not set" >> "$WORK/br2-config"
post_button_toolchain 1 0 0 0 0
status=$?
check 'status_zero && [ -f "$WORK/target/$UL9_BIN" ] && [ -f "$WORK/target/$BUTTON_TXT" ]' "button: a disabled stock loader option is accepted"
mv "$WORK/br2-config.keep" "$WORK/br2-config"

expect_missing="aarch64-linux-gcc is missing; OPENDOT_UL9_BUTTON needs it"
post_button 1 0 1 1 1 STAGING_DIR="$WORK/staging"
status=$?
check 'ul9_refused' "button: without HOST_DIR it stops before any cargo and names the button option"

expect_missing="STAGING_DIR is not set to a directory; OPENDOT_UL9_BUTTON needs it"
post_button 1 0 1 1 1 HOST_DIR="$WORK/host"
status=$?
check 'ul9_refused' "button: without STAGING_DIR it stops before any cargo and names the button option"

mkdir -p "$WORK/other-sysroot"
echo "$WORK/other-sysroot" > "$WORK/gcc.sysroot"
expect_missing="is not STAGING_DIR"
post_button_toolchain 1 0 1 1 1
status=$?
check 'ul9_refused' "button: a compiler sysroot that is not STAGING_DIR stops before any cargo"
rm -f "$WORK/gcc.sysroot"
rmdir "$WORK/other-sysroot"

mv "$WORK/gcc/Scrt1.o" "$WORK/missing.keep"
expect_missing="Scrt1.o is not provided by the cross toolchain"
post_button_toolchain 1 0 1 1 1
status=$?
check 'ul9_refused' "button: a missing Scrt1.o stops before any cargo"
mv "$WORK/missing.keep" "$WORK/gcc/Scrt1.o"

mv "$WORK/staging/usr/lib/libasound.so" "$WORK/missing.keep"
expect_missing="$WORK/staging/usr/lib/libasound.so is missing"
post_button_toolchain 1 0 1 1 1
status=$?
check 'ul9_refused' "button: a missing libasound.so in the sysroot stops before any cargo"
mv "$WORK/missing.keep" "$WORK/staging/usr/lib/libasound.so"

for victim in lib/ld-musl-aarch64.so.1 usr/lib/libasound.so.2 lib/libgcc_s.so.1; do
	prepare_target
	rm "$WORK/target/$victim"
	KEEP_TARGET=1
	post_button_toolchain 1 0 1 1 1
	status=$?
	KEEP_TARGET=
	expect_missing="$(basename "$victim") is missing from the target"
	check 'ul9_refused' "button: a missing $(basename "$victim") in the target stops before any cargo"
done

touch "$WORK/ul9.fail"
post_button_toolchain 1 0 1 1 1
status=$?
printf 'observer\nimprov\nul9\n' > "$WORK/expected"
check 'status_nonzero && [ "$(cat "$WORK/cargo.order")" = "$(cat "$WORK/expected")" ] && [ ! -e "$WORK/ul9-gen.args" ] && [ ! -e "$WORK/cargo.args" ] && ul9_not_installed && [ ! -e "$WORK/target/usr/bin/opendot-agent" ]' "button: a failing ul9 cargo stops before the notices and the agent cargo and installs nothing"
check 'grep -q "\"success\":false" "$UL9_DIR/ul9-button-cargo.json" && grep -q "cargo stub diagnostic" "$WORK/post.out" && [ ! -e "$UL9_DIR/ul9-button-crates.txt" ]' "button: a failing ul9 cargo keeps its log and stderr and leaves no notice text"
rm -f "$WORK/ul9.fail"

touch "$WORK/ul9-gen.fail"
post_button_toolchain 1 0 0 0 0
status=$?
check 'status_nonzero && grep -q "agent-notices stub failure" "$WORK/post.out" && [ -e "$WORK/ul9-gen.args" ] && [ ! -e "$WORK/cargo.args" ] && ul9_not_installed && [ ! -e "$WORK/target/$NOTICE_DIR/crates.txt" ]' "button: a failing ul9 generator stops before the agent cargo and installs nothing"
rm -f "$WORK/ul9-gen.fail"

touch "$WORK/ul9-gen.empty"
post_button_toolchain 1 0 0 0 0
status=$?
check 'status_nonzero && grep -q "ul9-button-crates.txt is missing or empty" "$WORK/post.out" && ul9_not_installed && [ ! -e "$WORK/target/$NOTICE_DIR/crates.txt" ]' "button: an empty ul9 generator output prevents the installation"
rm -f "$WORK/ul9-gen.empty"

touch "$WORK/ul9.nobinary"
post_button_toolchain 1 0 0 0 0
status=$?
check 'status_nonzero && grep -q "is missing, empty or a symlink" "$WORK/post.out" && ul9_not_installed' "button: a missing ul9 binary prevents the installation"
rm -f "$WORK/ul9.nobinary"

post_button_toolchain 1 0 1 1 1
status=$?
check 'status_zero && [ -f "$WORK/target/$UL9_BIN" ] && [ -s "$WORK/target/$BUTTON_TXT" ] && [ -f "$WORK/target/$IMPROV_BIN" ] && [ -f "$WORK/target/$IMPROV_INIT" ] && [ -f "$WORK/target/$OBSERVER_BIN" ] && [ "$(notice_count)" -eq 19 ]' "button: the build passes again after the failures with every option enabled"

cat > "$WORK/opendot/tools/wake-word-models.sh" <<'STUB'
#!/bin/sh
set -eu
echo "$*" >> "@WORK@/wake.calls"
[ ! -e "@WORK@/wake.fail" ] || { echo "wake stub failure" >&2; exit 1; }
name=okay_nabu
case "$1" in
--okay-nabu) ;;
--local)
	name=local
	shift
	mkdir -p "$2"
	[ -e "@WORK@/wake.nopin" ] || printf 'sha256=%064d\nname=okay_nabu_open\nphrase=Okay Nabu\ncutoff=230\n' 7 > "$2/PIN"
	;;
*) exit 2 ;;
esac
mkdir -p "$2"
[ -e "@WORK@/wake.nomodel" ] || echo "model bytes" > "$2/$name.tflite"
[ -e "@WORK@/wake.nolicense" ] || echo "licence bytes" > "$2/LICENSE"
[ -e "@WORK@/wake.nonotice" ] || echo "notice bytes" > "$2/NOTICE"
[ -e "@WORK@/wake.noprovenance" ] || echo "provenance bytes" > "$2/PROVENANCE.json"
STUB
sed -i "s#@WORK@#$WORK#g" "$WORK/opendot/tools/wake-word-models.sh"
mkdir -p "$WORK/opendot/tools/micprobe/kernel"
printf 'CONFIG_GPIO_AMZNCPLD_MUTE_DIAG=y\n' > "$WORK/opendot/tools/micprobe/kernel/mute-diag.fragment"
FRAGMENT=$WORK/opendot/tools/micprobe/kernel/mute-diag.fragment

post_satellite() {
	satellite=$1
	shift
	run_post_build OPENDOT_SATELLITE="$satellite" "$@" "$SHELL_UNDER_TEST" "$POST_BUILD" "$WORK/target"
}

post_satellite_toolchain() {
	post_satellite "$@" HOST_DIR="$WORK/host" STAGING_DIR="$WORK/staging"
}

satellite_config() {
	cp "$WORK/br2-config" "$WORK/br2-config.keep"
	printf 'BR2_LINUX_KERNEL_CONFIG_FRAGMENT_FILES="/other/a.fragment %s"\n' "$FRAGMENT" >> "$WORK/br2-config"
}

satellite_config_restore() {
	mv "$WORK/br2-config.keep" "$WORK/br2-config"
}

satellite_args() {
	ul9_args | sed 's/^ul9-ring$/satellite-ring,announce-https,speaker-output/'
}

rm -f "$WORK/wake.calls"
post_satellite_toolchain 0
status=$?
check 'status_zero && ul9_not_run && ul9_not_installed && [ ! -e "$WORK/wake.calls" ] && [ ! -d "$WORK/target/usr/share/opendot" ]' "satellite: explicit 0 builds and installs nothing"
check '[ ! -e "$WORK/target/etc/opendot/name" ] && [ ! -e "$WORK/target/etc/opendot/satellite.args" ] && [ ! -e "$WORK/target/etc/opendot/api.key" ] && [ -f "$WORK/target/etc/opendot/keep.conf" ]' "satellite: stray name and options files are removed from the target like the key"

satellite_config
post_satellite_toolchain 1
status=$?
check 'status_zero' "satellite: post-build with the option succeeds"
satellite_args > "$WORK/expected"
check 'cmp -s "$WORK/expected" "$WORK/ul9.args"' "satellite: it uses the ul9 cargo command with the features satellite, announce-https and speaker-output"
check '[ "$(ul9_env RUSTFLAGS)" = "$UL9_FLAGS" ]' "satellite: it builds with the ul9 cfg and links dynamically like the ul9 profiles"
check '[ "$(ul9_env CARGO_TARGET_DIR)" = "$UL9_DIR" ]' "satellite: it builds in the ul9 build directory"
check '[ "$(cat "$WORK/ul9-gen.args")" = "$(printf "satellite\n%s\n%s" "$UL9_DIR/satellite-cargo.json" "$UL9_DIR/satellite-crates.txt")" ]' "satellite: the notices generator gets the profile satellite and its own log and text"
check '[ "$(cat "$WORK/target/$SAT_BIN")" = opendot-agent-satellite ] && [ "$(stat -c %a "$WORK/target/$SAT_BIN")" = 755 ] && [ ! -L "$WORK/target/$SAT_BIN" ]' "satellite: it installs opendot-agent-satellite as 0755"
check '[ "$(cat "$WORK/target/usr/bin/opendot-agent")" = opendot-agent ] && [ ! -e "$WORK/target/$UL9_BIN" ]' "satellite: the default agent stays and no ul9 binary is installed"
check 'grep -qx "stub notices profile satellite, 3 log lines" "$WORK/target/$SAT_TXT" && [ "$(stat -c %a "$WORK/target/$SAT_TXT")" = 644 ] && [ ! -e "$WORK/target/$UL9_TXT" ] && [ ! -e "$WORK/target/$BUTTON_TXT" ]' "satellite: it installs satellite-crates.txt as 0644"
check '[ "$(cat "$WORK/wake.calls")" = "--okay-nabu $WORK/cargo-build/opendot-satellite/wake-word" ]' "satellite: the model is fetched once, only okay_nabu, into the build directory"
check '[ "$(cat "$WORK/target/$SAT_MODEL")" = "model bytes" ] && [ "$(stat -c %a "$WORK/target/$SAT_MODEL")" = 644 ] && [ ! -L "$WORK/target/$SAT_MODEL" ]' "satellite: the model is installed as 0644"
check '[ "$(cat "$WORK/target/$SAT_LICENSE")" = "licence bytes" ] && [ "$(stat -c %a "$WORK/target/$SAT_LICENSE")" = 644 ]' "satellite: the model licence is installed with the notices"
check '[ "$(cat "$WORK/target/$SAT_NOTICE")" = "notice bytes" ] && [ "$(stat -c %a "$WORK/target/$SAT_NOTICE")" = 644 ]' "satellite: the upstream notice is installed unmodified"
check '[ "$(cat "$WORK/target/$SAT_PROVENANCE")" = "provenance bytes" ] && [ "$(stat -c %a "$WORK/target/$SAT_PROVENANCE")" = 644 ]' "satellite: the provenance is installed beside the notice"
check '! grep -q OPENDOT_WAKE_WORD_PIN "$WORK/ul9.env"' "satellite: the stock model adds no pin to the build"
check '[ ! -e "$WORK/target/etc/opendot/name" ] && [ ! -e "$WORK/target/etc/opendot/satellite.args" ] && [ ! -e "$WORK/target/etc/opendot/api.key" ] && [ -f "$WORK/target/etc/opendot/keep.conf" ]' "satellite: stray name and options files are removed from the target like the key"
check '[ "$(find "$WORK/target/usr/share/opendot" -type f | wc -l)" -eq 1 ]' "satellite: the model is the only file under usr/share/opendot"

KEEP_TARGET=1
post_satellite_toolchain 0
status=$?
KEEP_TARGET=
check 'status_zero && ul9_not_run && ul9_not_installed && [ ! -e "$UL9_DIR/satellite-cargo.json" ] && [ ! -e "$UL9_DIR/satellite-crates.txt" ] && [ ! -d "$WORK/target/usr/share/opendot" ]' "satellite: reuse with 0 removes the binary, the model, the notices and the build log and text"
check '[ -f "$WORK/target/usr/bin/opendot-agent" ]' "satellite: reuse with 0 keeps the agent"

prepare_target
mkdir -p "$WORK/target/usr/share/opendot/wake-word"
echo stale > "$WORK/target/$SAT_MODEL"
echo stale > "$WORK/target/$SAT_BIN"
KEEP_TARGET=1
post_satellite 0
status=$?
KEEP_TARGET=
check 'status_zero && ul9_not_installed && [ ! -d "$WORK/target/usr/share/opendot" ]' "satellite: a stale binary and model are removed when disabled"
satellite_config_restore

post_satellite_toolchain 1 OPENDOT_UL9_RING=1
status=$?
expect_missing="OPENDOT_SATELLITE is incompatible with OPENDOT_UL9_RING=1 and OPENDOT_UL9_BUTTON=1"
check 'ul9_refused' "satellite: the ring is refused together with it before cargo"
post_satellite_toolchain 1 OPENDOT_UL9_BUTTON=1
status=$?
check 'ul9_refused' "satellite: the button is refused together with it before cargo"
for value in "" 2 yes 01 "1 "; do
	post_satellite_toolchain "$value"
	status=$?
	expect_missing="OPENDOT_SATELLITE must be 0 or 1"
	check 'ul9_refused' "satellite: post-build refuses OPENDOT_SATELLITE='$value' before cargo"
done

post_satellite_toolchain 1
status=$?
expect_missing="mute diagnostics"
check 'ul9_refused' "satellite: without the fragment in the Buildroot configuration it stops before cargo"
cp "$WORK/br2-config" "$WORK/br2-config.keep"
printf 'BR2_LINUX_KERNEL_CONFIG_FRAGMENT_FILES="/other/a.fragment"\n' >> "$WORK/br2-config"
post_satellite_toolchain 1
status=$?
check 'ul9_refused' "satellite: a configuration with another fragment only is refused"
mv "$WORK/br2-config.keep" "$WORK/br2-config"
cp "$WORK/br2-config" "$WORK/br2-config.keep"
printf 'BR2_LINUX_KERNEL_CONFIG_FRAGMENT_FILES="%s.old"\n' "$FRAGMENT" >> "$WORK/br2-config"
post_satellite_toolchain 1
status=$?
check 'ul9_refused' "satellite: a fragment path that only starts like the right one is refused"
mv "$WORK/br2-config.keep" "$WORK/br2-config"
cp "$WORK/br2-config" "$WORK/br2-config.keep"
for list in "/other/a.fragment $FRAGMENT /other/b.fragment /other/c.fragment" "$FRAGMENT /other/b.fragment" "$FRAGMENT"; do
	cp "$WORK/br2-config.keep" "$WORK/br2-config"
	printf 'BR2_LINUX_KERNEL_CONFIG_FRAGMENT_FILES="%s"\n' "$list" >> "$WORK/br2-config"
	post_satellite_toolchain 1
	status=$?
	check 'status_zero' "satellite: the fragment is accepted as a whole entry of '$list'"
done
for wrong in "${FRAGMENT%/*}/xmute-diag.fragment" "$FRAGMENT.bak" "x$FRAGMENT"; do
	for list in "$wrong /other/b.fragment" "/other/a.fragment $wrong /other/b.fragment" "/other/a.fragment $wrong"; do
		cp "$WORK/br2-config.keep" "$WORK/br2-config"
		printf 'BR2_LINUX_KERNEL_CONFIG_FRAGMENT_FILES="%s"\n' "$list" >> "$WORK/br2-config"
		post_satellite_toolchain 1
		status=$?
		check 'ul9_refused' "satellite: a similar fragment name is refused in '$list'"
	done
done
mv "$WORK/br2-config.keep" "$WORK/br2-config"
satellite_config
echo "BR2_PACKAGE_OPENDOT_STAGE1_STOCK_LOADER=y" >> "$WORK/br2-config"
post_satellite_toolchain 1
status=$?
expect_missing="requires OpenDot U-Boot"
check 'ul9_refused' "satellite: the stock loader configuration is refused before cargo"
satellite_config_restore

satellite_config
for marker in fail nomodel nolicense nonotice noprovenance; do
	: > "$WORK/wake.$marker"
	post_satellite_toolchain 1
	status=$?
	check 'status_nonzero && [ ! -e "$WORK/target/$SAT_MODEL" ] && [ ! -e "$WORK/target/$SAT_NOTICE" ]' "satellite: the build stops without installing the model when the fetch is $marker"
	rm -f "${WORK:?}/wake.${marker:?}"
done
post_satellite_toolchain 1
status=$?
check 'status_zero && [ -f "$WORK/target/$SAT_MODEL" ]' "satellite: the build passes again after the model failures"
post_satellite_toolchain 1 OPENDOT_IMPROV=1 OPENDOT_BOOT_OBSERVER=1 OPENDOT_AGENT_HTTPS=1
status=$?
check 'status_zero && [ -f "$WORK/target/$SAT_BIN" ] && [ -f "$WORK/target/$SAT_MODEL" ] && [ -f "$WORK/target/$IMPROV_BIN" ] && [ -f "$WORK/target/$OBSERVER_BIN" ]' "satellite: it builds together with Improv, the observer and HTTPS"

: > "$WORK/wake.calls"
post_satellite_toolchain 1 OPENDOT_WAKE_WORD=local
status=$?
check 'status_zero && [ "$(cat "$WORK/target/$LOCAL_MODEL")" = "model bytes" ] && [ "$(stat -c %a "$WORK/target/$LOCAL_MODEL")" = 644 ] && [ ! -e "$WORK/target/$SAT_MODEL" ] && [ ! -e "$WORK/target/$SAT_NOTICE" ]' "satellite: a local model replaces the stock one"
check 'grep -q "^--local $WORK/emptylocal/wake-word-local $WORK/cargo-build/opendot-satellite/wake-word-local$" "$WORK/wake.calls" && [ "$(wc -l < "$WORK/wake.calls")" -eq 1 ]' "satellite: a local model comes only from the local directory"
check '[ "$(cat "$WORK/target/$NOTICE_DIR/local-NOTICE")" = "notice bytes" ] && [ "$(cat "$WORK/target/$NOTICE_DIR/local-LICENSE")" = "licence bytes" ] && [ "$(cat "$WORK/target/$NOTICE_DIR/local-PROVENANCE.json")" = "provenance bytes" ]' "satellite: a local model brings its own notices"
check '[ "$(ul9_env OPENDOT_WAKE_WORD_PIN_SHA256)" = "$(printf %064d 7)" ] && [ "$(ul9_env OPENDOT_WAKE_WORD_PIN_NAME)" = okay_nabu_open ] && [ "$(ul9_env OPENDOT_WAKE_WORD_PIN_PHRASE)" = "Okay Nabu" ] && [ "$(ul9_env OPENDOT_WAKE_WORD_PIN_CUTOFF)" = 230 ]' "satellite: the agent is built with the pin of the local model"
check '! grep -q OPENDOT_WAKE_WORD_PIN "$WORK/cargo.env"' "satellite: the default agent gets no pin"
KEEP_TARGET=1
post_satellite_toolchain 1
status=$?
KEEP_TARGET=
check 'status_zero && [ -f "$WORK/target/$SAT_MODEL" ] && [ ! -e "$WORK/target/$LOCAL_MODEL" ] && [ ! -e "$WORK/target/$NOTICE_DIR/local-NOTICE" ]' "satellite: going back to the stock model removes the local one"
for marker in fail nomodel nolicense nonotice noprovenance nopin; do
	: > "$WORK/wake.$marker"
	post_satellite_toolchain 1 OPENDOT_WAKE_WORD=local
	status=$?
	check 'status_nonzero && [ ! -e "$WORK/target/$LOCAL_MODEL" ] && [ ! -e "$WORK/target/$SAT_MODEL" ]' "satellite: a local model that is $marker stops the build and nothing falls back to the stock one"
	rm -f "${WORK:?}/wake.${marker:?}"
done
post_satellite_toolchain 0 OPENDOT_WAKE_WORD=local
status=$?
expect_missing="OPENDOT_WAKE_WORD=local needs OPENDOT_SATELLITE=1"
check 'ul9_refused' "satellite: a local model without the satellite is refused"
for value in "" 1 okay_nabu "local "; do
	post_satellite_toolchain 1 OPENDOT_WAKE_WORD="$value"
	status=$?
	expect_missing="OPENDOT_WAKE_WORD must be stock or local"
	check 'ul9_refused' "satellite: post-build refuses OPENDOT_WAKE_WORD='$value' before cargo"
done

STOP_PIN=b5a18c4ad681a89950dfade31011e1631bdcb333e93c84519a1a63ff4f071146
STOP_MODEL=usr/share/opendot/stop-word/stop.tflite
STOP_PROVENANCE=$NOTICE_DIR/stop-PROVENANCE.json
mkdir -p "$WORK/with-stop/stop-word" "$WORK/stop-bin"
echo "stop model bytes" > "$WORK/with-stop/stop-word/stop.tflite"
echo "stop provenance bytes" > "$WORK/with-stop/stop-word/stop-PROVENANCE.json"
cat > "$WORK/stop-bin/sha256sum" <<'STUB'
#!/bin/sh
[ $# -eq 0 ] || exec @REAL@ "$@"
cat > "@WORK@/sha.in"
if [ "$(head -c 64 "@WORK@/sha.in")" = "stop model bytes" ]; then
	echo "@PIN@  -"
else
	exec @REAL@ < "@WORK@/sha.in"
fi
STUB
sed -i "s#@REAL@#$(command -v sha256sum)#g; s#@WORK@#$WORK#g; s#@PIN@#$STOP_PIN#g" "$WORK/stop-bin/sha256sum"
chmod 755 "$WORK/stop-bin/sha256sum"

post_stop() {
	stop=$1
	shift
	post_satellite_toolchain 1 OPENDOT_LOCAL_STOP="$stop" OPENDOT_LOCAL_DIR="$WORK/with-stop" PATH="$WORK/stop-bin:$WORK/bin:$PATH" "$@"
}

stop_absent() {
	[ ! -e "$WORK/target/$STOP_MODEL" ] && [ ! -e "$WORK/target/$STOP_PROVENANCE" ]
}

post_satellite_toolchain 1 OPENDOT_LOCAL_DIR="$WORK/with-stop"
status=$?
check 'status_zero && stop_absent' "local stop: the default installs no stop model"
post_stop 0
status=$?
check 'status_zero && stop_absent' "local stop: explicit 0 installs no stop model"
post_stop 1
status=$?
check 'status_zero && [ "$(cat "$WORK/target/$STOP_MODEL")" = "stop model bytes" ] && [ "$(stat -c %a "$WORK/target/$STOP_MODEL")" = 644 ] && [ "$(stat -c %a "$WORK/target/$STOP_PROVENANCE")" = 644 ] && [ -f "$WORK/target/$SAT_MODEL" ]' "local stop: 1 installs the model and its provenance beside the wake word model"
check '[ ! -e "$WORK/target/etc/opendot/satellite.args" ]' "local stop: the image adds no satellite option"
KEEP_TARGET=1
post_stop 0
status=$?
KEEP_TARGET=
check 'status_zero && stop_absent && [ ! -d "$WORK/target/usr/share/opendot/stop-word" ]' "local stop: going back to 0 removes the model"
post_satellite_toolchain 1 OPENDOT_LOCAL_STOP=1 OPENDOT_LOCAL_DIR="$WORK/with-stop"
status=$?
expect_missing="does not have the pinned SHA-256"
check 'ul9_refused' "local stop: a model with another hash stops the build before cargo"
post_stop 1 OPENDOT_LOCAL_DIR="$WORK/emptylocal"
status=$?
expect_missing="is missing, empty or a symlink"
check 'ul9_refused' "local stop: a missing model stops the build before cargo"
mv "$WORK/with-stop/stop-word/stop.tflite" "$WORK/with-stop/stop-word/real"
ln -s real "$WORK/with-stop/stop-word/stop.tflite"
post_stop 1
status=$?
check 'ul9_refused' "local stop: a model that is a link stops the build"
mv "$WORK/with-stop/stop-word/real" "$WORK/with-stop/stop-word/stop.tflite"
post_satellite_toolchain 0 OPENDOT_LOCAL_STOP=1 OPENDOT_LOCAL_DIR="$WORK/with-stop"
status=$?
expect_missing="OPENDOT_LOCAL_STOP=1 needs OPENDOT_SATELLITE=1"
check 'ul9_refused' "local stop: it is refused without the satellite"
for value in "" 2 yes "1 "; do
	post_stop "$value"
	status=$?
	expect_missing="OPENDOT_LOCAL_STOP must be 0 or 1"
	check 'ul9_refused' "local stop: post-build refuses OPENDOT_LOCAL_STOP='$value' before cargo"
done
satellite_config_restore

for value in "" 1 okay_nabu "local "; do
	run_build_image env OPENDOT_SATELLITE=1 OPENDOT_WAKE_WORD="$value" "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
	status=$?
	check 'status_nonzero && [ ! -e "$WORK/docker.log" ] && grep -q "OPENDOT_WAKE_WORD must be stock or local" "$WORK/image.out"' "build-image refuses OPENDOT_WAKE_WORD='$value' before any docker call"
done
run_build_image env OPENDOT_WAKE_WORD=local "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
status=$?
check 'status_nonzero && [ ! -e "$WORK/docker.log" ] && grep -q "OPENDOT_WAKE_WORD=local needs OPENDOT_SATELLITE=1" "$WORK/image.out"' "build-image refuses a local model without the satellite"
run_build_image env OPENDOT_SATELLITE=1 OPENDOT_WAKE_WORD=local "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
status=$?
check 'status_nonzero && [ ! -e "$WORK/docker.log" ] && grep -q "needs a trained model in $WORK/none/wake-word-local" "$WORK/image.out"' "build-image refuses a local model that is not there"
mkdir -p "$WORK/with-local/wake-word-local"
echo '{}' > "$WORK/with-local/wake-word-local/provenance.json"
run_build_image env OPENDOT_SATELLITE=1 OPENDOT_WAKE_WORD=local OPENDOT_LOCAL_DIR="$WORK/with-local" "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
status=$?
check 'status_zero && run_logged | grep -qx OPENDOT_WAKE_WORD=local && run_logged | grep -qx "$WORK/with-local:/local:ro"' "build-image passes OPENDOT_WAKE_WORD=local with the read-only local directory"

for value in "" 2 yes; do
	run_build_image env OPENDOT_SATELLITE=1 OPENDOT_LOCAL_STOP="$value" "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
	status=$?
	check 'status_nonzero && [ ! -e "$WORK/docker.log" ] && grep -q "OPENDOT_LOCAL_STOP must be 0 or 1" "$WORK/image.out"' "build-image refuses OPENDOT_LOCAL_STOP='$value' before any docker call"
done
run_build_image env OPENDOT_LOCAL_STOP=1 OPENDOT_LOCAL_DIR="$WORK/with-stop" "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
status=$?
check 'status_nonzero && [ ! -e "$WORK/docker.log" ] && grep -q "OPENDOT_LOCAL_STOP=1 needs OPENDOT_SATELLITE=1" "$WORK/image.out"' "build-image refuses the local stop without the satellite"
run_build_image env OPENDOT_SATELLITE=1 OPENDOT_LOCAL_STOP=1 "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
status=$?
check 'status_nonzero && [ ! -e "$WORK/docker.log" ] && grep -q "tools/wake-word-models.sh --stop $WORK/none/stop-word" "$WORK/image.out"' "build-image refuses a stop model that is not there"
run_build_image env OPENDOT_SATELLITE=1 OPENDOT_LOCAL_STOP=1 OPENDOT_LOCAL_DIR="$WORK/with-stop" "$SHELL_UNDER_TEST" "$BUILD_IMAGE" all
status=$?
check 'status_zero && run_logged | grep -qx OPENDOT_LOCAL_STOP=1 && run_logged | grep -qx "$WORK/with-stop:/local:ro"' "build-image passes OPENDOT_LOCAL_STOP=1 with the read-only local directory"

mkdir "$WORK/wake-stub"
cat > "$WORK/wake-stub/curl" <<'STUB'
#!/bin/sh
for arg in "$@"; do
	url=$arg
done
echo "$url" >> "@WORK@/curl.urls"
out=
while [ $# -gt 0 ]; do
	[ "$1" != -o ] || out=$2
	shift
done
echo junk > "$out"
STUB
printf '#!/bin/sh\ncase "$*" in *--status*) exit 1 ;; esac\nexit 0\n' > "$WORK/wake-stub/sha256sum"
sed -i "s#@WORK@#$WORK#g" "$WORK/wake-stub/curl"
chmod 755 "$WORK/wake-stub/curl" "$WORK/wake-stub/sha256sum"
REAL_WAKE=$ROOT/tools/wake-word-models.sh
rm -f "$WORK/curl.urls"
PATH=$WORK/wake-stub:$PATH "$SHELL_UNDER_TEST" "$REAL_WAKE" --okay-nabu "$WORK/wake-out" > "$WORK/wake.log" 2>&1
status=$?
check 'status_zero && [ "$(sed "s#.*/##" "$WORK/curl.urls" | tr "\n" " ")" = "LICENSE NOTICE okay_nabu.tflite " ]' "wake-word-models: --okay-nabu fetches only the licence, the notice and okay_nabu"
check '! grep -v "^https://raw.githubusercontent.com/esphome/micro-wake-word-models/40ff33f57f8fc6ad71a75ef085abbf742495b225/" "$WORK/curl.urls"' "wake-word-models: every file comes from the pinned commit"
cat > "$WORK/provenance.py" <<'PYTHON'
import json
import sys

data = json.load(open(sys.argv[1]))
corpus = data["training_corpus"]
assert data["kind"] == "stock"
assert [model["name"] for model in data["models"]] == sys.argv[2:]
for model in data["models"]:
    assert model["license"] == "Apache-2.0" and model["url"].startswith("https://") and len(model["sha256"]) == 64
assert corpus["documented_non_commercial"] is True
assert {"name": "WHAM!", "license": "CC-BY-NC-4.0", "documented_non_commercial": True} in corpus["corpora"]
PYTHON
check 'python3 -I "$WORK/provenance.py" "$WORK/wake-out/PROVENANCE.json" okay_nabu' "wake-word-models: the provenance names the model, its source, licence and hash and the WHAM! terms"
check 'grep -q "WHAM! (CC BY-NC 4.0)" "$WORK/wake.log"' "wake-word-models: it says on stderr that WHAM! is among the training data"
rm -f "$WORK/curl.urls"
rm -rf "$WORK/wake-out"
PATH=$WORK/wake-stub:$PATH "$SHELL_UNDER_TEST" "$REAL_WAKE" "$WORK/wake-out" > /dev/null 2>&1
status=$?
check 'status_zero && [ "$(sed "s#.*/##" "$WORK/curl.urls" | tr "\n" " ")" = "LICENSE NOTICE okay_nabu.tflite hey_jarvis.tflite hey_mycroft.tflite " ]' "wake-word-models: without the option it still fetches all models"
check 'python3 -I "$WORK/provenance.py" "$WORK/wake-out/PROVENANCE.json" okay_nabu hey_jarvis hey_mycroft' "wake-word-models: the provenance lists all three models"
rm -rf "$WORK/wake-out"
PATH=$WORK/wake-stub:$PATH "$SHELL_UNDER_TEST" "$REAL_WAKE" > /dev/null 2>&1
status=$?
check 'status_nonzero' "wake-word-models: it needs a directory"
mkdir "$WORK/wake-bad"
cat > "$WORK/wake-bad/curl" <<'STUB'
#!/bin/sh
while [ $# -gt 0 ]; do
	[ "$1" != -o ] || out=$2
	shift
done
echo junk > "$out"
STUB
chmod 755 "$WORK/wake-bad/curl"
PATH=$WORK/wake-bad:$PATH "$SHELL_UNDER_TEST" "$REAL_WAKE" --okay-nabu "$WORK/wake-out2" > /dev/null 2>&1
status=$?
check 'status_nonzero' "wake-word-models: a download that does not match its hash fails"
check '[ -z "$(ls -A "$WORK/wake-out2")" ]' "wake-word-models: a refused download leaves nothing behind"
mkdir "$WORK/wake-out3"
echo target > "$WORK/wake-target"
ln -s "$WORK/wake-target" "$WORK/wake-out3/NOTICE"
PATH=$WORK/wake-stub:$PATH "$SHELL_UNDER_TEST" "$REAL_WAKE" --okay-nabu "$WORK/wake-out3" > /dev/null 2>&1
status=$?
check 'status_zero && [ ! -L "$WORK/wake-out3/NOTICE" ] && [ "$(cat "$WORK/wake-target")" = target ]' "wake-word-models: a planted link is replaced and never written through"
for arguments in "--local" "--local x" "--other x" "--okay-nabu" "a b"; do
	# shellcheck disable=SC2086
	"$SHELL_UNDER_TEST" "$REAL_WAKE" $arguments > "$WORK/wake.log" 2>&1
	status=$?
	check '[ "$status" -eq 2 ] && grep -q Usage "$WORK/wake.log"' "wake-word-models: it refuses the arguments '$arguments'"
done

rm -f "$WORK/curl.urls"
mkdir "$WORK/stop-out"
for file in stop.tflite.part stop.json.part stop-PROVENANCE.json.part; do
	ln -s "$WORK/wake-target" "$WORK/stop-out/$file"
done
PATH=$WORK/wake-stub:$PATH "$SHELL_UNDER_TEST" "$REAL_WAKE" --stop "$WORK/stop-out" > "$WORK/wake.log" 2>&1
status=$?
check 'status_zero && [ "$(cat "$WORK/curl.urls" | tr "\n" " ")" = "https://github.com/OHF-Voice/micro-wake-word/releases/download/stop/stop.tflite https://github.com/OHF-Voice/micro-wake-word/releases/download/stop/stop.json " ]' "wake-word-models: --stop fetches only the stop model and its manifest from the release"
check 'python3 -I -c "import json, sys; d = json.load(open(sys.argv[1])); assert d[\"kind\"] == \"stop\" and d[\"license\"] == \"Apache-2.0\" and d[\"sha256\"] == sys.argv[2]" "$WORK/stop-out/stop-PROVENANCE.json" "$STOP_PIN"' "wake-word-models: --stop writes the provenance with the pinned hash"
check '[ "$(cat "$WORK/wake-target")" = target ] && [ -z "$(find "$WORK/stop-out" -name ".wake-word-models.*")" ]' "wake-word-models: --stop writes through no planted partial file and leaves no scratch directory"
check 'grep -Fq "\"sha256\": \"$STOP_PIN\"" "$WORK/stop-out/stop-PROVENANCE.json" && grep -Fq "stop.json\", \"sha256\": \"bd13aeb1b83852649dc4fb6135cb160ff68716d14612b06f6a405342c57447aa\"" "$WORK/stop-out/stop-PROVENANCE.json"' "wake-word-models: the provenance has the two lines that the image check reads"
check '[ ! -e "$WORK/stop-out/PROVENANCE.json" ] && grep -q "non-commercial" "$WORK/wake.log"' "wake-word-models: --stop leaves the wake word provenance alone and names the training data terms"
PATH=$WORK/wake-bad:$PATH "$SHELL_UNDER_TEST" "$REAL_WAKE" --stop "$WORK/stop-bad" > /dev/null 2>&1
status=$?
check 'status_nonzero && [ -z "$(ls -A "$WORK/stop-bad")" ]' "wake-word-models: a stop model with another hash is refused and leaves nothing"
for arguments in "--stop" "--stop -x" "--stop a b"; do
	# shellcheck disable=SC2086
	"$SHELL_UNDER_TEST" "$REAL_WAKE" $arguments > "$WORK/wake.log" 2>&1
	status=$?
	check '[ "$status" -eq 2 ] && grep -q Usage "$WORK/wake.log"' "wake-word-models: it refuses the arguments '$arguments'"
done

DATA_FILES="usr/bin/opendot-data-save etc/init.d/S42opendot-data etc/opendot/writable-data $NOTICE_DIR/datastore-crates.txt"

post_data() {
	value=$1
	shift
	run_post_build OPENDOT_WRITABLE_DATA="$value" HOST_DIR="$WORK/host" STAGING_DIR="$WORK/staging" OPENDOT_LOCAL_DIR="$WORK/access" "$@" \
		"$SHELL_UNDER_TEST" "$POST_BUILD" "$WORK/target"
}

data_not_installed() {
	for f in $DATA_FILES; do
		[ ! -e "$WORK/target/$f" ] && [ ! -L "$WORK/target/$f" ] || return 1
	done
}

data_installed() {
	for f in $DATA_FILES; do
		mode=755
		case "$f" in etc/opendot/* | *.txt) mode=644 ;; esac
		[ ! -L "$WORK/target/$f" ] && [ -s "$WORK/target/$f" ] && [ "$(stat -c %a "$WORK/target/$f")" = "$mode" ] || return 1
	done
	cmp -s "$DATA_INIT_SRC" "$WORK/target/etc/init.d/S42opendot-data" && [ "$(cat "$WORK/target/usr/bin/opendot-data-save")" = opendot-data-save ]
}

post_default
status=$?
check 'status_zero && [ ! -e "$WORK/datastore.args" ] && data_not_installed' "data: without the variable nothing is built or installed"
post_data 0
status=$?
plain_notices=$(notice_count)
check 'status_zero && [ ! -e "$WORK/datastore.args" ] && data_not_installed' "data: with 0 nothing is built or installed"

post_data 1
status=$?
printf 'datastore\ncargo\n' > "$WORK/expected"
check 'status_zero && cmp -s "$WORK/expected" "$WORK/cargo.order" && data_installed && [ "$(notice_count)" -eq $((plain_notices + 1)) ]' "data: 1 builds the helper before the agent and installs the four files"
check 'grep -qx datastore/Cargo.toml "$WORK/datastore.args" && grep -qx -- --locked "$WORK/datastore.args" && [ "$(head -1 "$WORK/datastore-gen.args")" = datastore ] && grep -qx "stub notices profile datastore, 3 log lines" "$WORK/target/$NOTICE_DIR/datastore-crates.txt"' "data: the helper is built locked and has its own notices"
check '[ -s "$WORK/target/etc/wpa_supplicant/wpa_supplicant.conf" ] && [ -s "$WORK/target/root/.ssh/authorized_keys" ]' "data: the image carries its own access files"
KEEP_TARGET=1
post_data 0
status=$?
KEEP_TARGET=
check 'status_zero && [ ! -e "$WORK/datastore.args" ] && data_not_installed && [ ! -e "$WORK/cargo-build/opendot-agent/datastore-cargo.json" ] && [ ! -e "$WORK/cargo-build/opendot-agent/datastore-crates.txt" ]' "data: a reused target with 0 loses all of it"

for value in "" 2 yes 01; do
	post_data "$value"
	status=$?
	check 'status_nonzero && [ ! -e "$WORK/cargo.order" ] && data_not_installed && grep -q "OPENDOT_WRITABLE_DATA must be 0 or 1" "$WORK/post.out"' "data: post-build refuses OPENDOT_WRITABLE_DATA='$value' before cargo"
done
for file in wpa_supplicant.conf authorized_keys; do
	mv "$WORK/access/$file" "$WORK/access.keep"
	post_data 1
	status=$?
	check 'status_nonzero && [ ! -e "$WORK/cargo.order" ] && data_not_installed && grep -q "OPENDOT_WRITABLE_DATA needs $WORK/access/$file" "$WORK/post.out"' "data: post-build refuses 1 without $file before cargo"
	mv "$WORK/access.keep" "$WORK/access/$file"
done
cp "$WORK/br2-config" "$WORK/br2-config.data"
echo BR2_PACKAGE_OPENDOT_STAGE1_STOCK_LOADER=y >> "$WORK/br2-config"
post_data 1
status=$?
check 'status_nonzero && [ ! -e "$WORK/cargo.order" ] && data_not_installed && grep -qi "stock.loader" "$WORK/post.out"' "data: the stock loader configuration is refused before cargo"
mv "$WORK/br2-config.data" "$WORK/br2-config"
for what in datastore datastore-gen; do
	touch "$WORK/$what.fail"
	post_data 1
	status=$?
	check 'status_nonzero && data_not_installed' "data: a failing $what installs nothing"
	rm -f "$WORK/$what.fail"
done
mv "$DATA_INIT_SRC" "$DATA_INIT_SRC.keep"
post_data 1
status=$?
check 'status_nonzero && data_not_installed && grep -q "S42opendot-data is missing or empty" "$WORK/post.out"' "data: a missing start script prevents the installation"
mv "$DATA_INIT_SRC.keep" "$DATA_INIT_SRC"

echo "$checks checks, $failures failures"
[ "$failures" -eq 0 ]
