#!/bin/sh
set -u

ROOT=$(cd "$(dirname "$0")/.." && pwd)
BUILD_IMAGE=$ROOT/tools/build-image.sh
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
pwd > "@WORK@/cargo.cwd"
env > "@WORK@/cargo.env"
printf '%s\n' "$@" > "@WORK@/cargo.args"
mkdir -p "$CARGO_TARGET_DIR/aarch64-unknown-linux-musl/release"
echo agent > "$CARGO_TARGET_DIR/aarch64-unknown-linux-musl/release/opendot-agent"
STUB
sed -i "s#@WORK@#$WORK#g" "$WORK/bin/cargo"
chmod 755 "$WORK/bin/docker" "$WORK/bin/cargo"
export FAKE_DIR=$WORK

run_build_image() {
	rm -f "$WORK/docker.log"
	env -u OPENDOT_AGENT_HTTPS PATH="$WORK/bin:$PATH" OPENDOT_OUT="$WORK/out" OPENDOT_LOCAL_DIR="$WORK/none" \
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
STOCK_LOADER=0
-e
OPENDOT_AGENT_HTTPS=$2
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
check 'cmp -s "$WORK/expected" "$WORK/actual"' "build-image without the variable passes OPENDOT_AGENT_HTTPS=0 and nothing else new"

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

mkdir -p "$WORK/host/bin" "$WORK/staging" "$WORK/target" "$WORK/opendot/buildroot" "$WORK/emptylocal"
for tool in aarch64-linux-gcc aarch64-linux-ar; do
	printf '#!/bin/sh\nexit 0\n' > "$WORK/host/bin/$tool"
	chmod 755 "$WORK/host/bin/$tool"
done
printf 'BR2_TARGET_GENERIC_HOSTNAME="testhost"\n' > "$WORK/br2-config"

prepare_target() {
	rm -rf "$WORK/target" "$WORK/cargo-build" "$WORK/cargo.env" "$WORK/cargo.args" "$WORK/cargo.cwd"
	mkdir -p "$WORK/target/usr/bin" "$WORK/target/sbin" "$WORK/target/usr/sbin" "$WORK/target/etc/init.d" \
		"$WORK/target/etc/opendot" "$WORK/target/lib" "$WORK/target/usr/lib"
	for f in usr/bin/flock usr/bin/logger sbin/syslogd usr/sbin/opendot-agent-supervise etc/init.d/S60opendot-agent etc/init.d/S01syslogd; do
		printf '#!/bin/sh\n' > "$WORK/target/$f"
		chmod 755 "$WORK/target/$f"
	done
	echo stale-key > "$WORK/target/etc/opendot/api.key"
	echo stale-ca > "$WORK/target/etc/opendot/ha-ca.pem"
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

echo "$checks checks, $failures failures"
[ "$failures" -eq 0 ]
