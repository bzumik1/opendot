#!/bin/sh
set -u

ROOT=$(cd "$(dirname "$0")/.." && pwd)
CC_ARM=${CC_AARCH64:-aarch64-linux-gnu-gcc}
CC_HOST=${CC:-gcc}
WORK=$(mktemp -d "${TMPDIR:-/tmp}/opendot-check-image-test.XXXXXX")
failures=0
checks=0

trap 'rm -rf "$WORK"' EXIT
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

mkdir -p "$WORK/src" "$WORK/build/host/bin" "$WORK/build/images"
cat > "$WORK/build/host/bin/unsquashfs" <<'STUB'
#!/bin/sh
case $1 in
-ls)
	echo squashfs-root
	(cd "$2" && find . -mindepth 1 | sed 's#^\./#squashfs-root/#' | sort)
	;;
-lls)
	echo "drwxr-xr-x root/root 0 2026-01-01 00:00 squashfs-root"
	(cd "$2" && find . -mindepth 1 -printf '%M root/root %s 2026-01-01 00:00 squashfs-root/%P\n' | sed 's#squashfs-root/\./#squashfs-root/#')
	;;
-no-progress)
	shift 3
	dest=$1
	image=$2
	shift 2
	mkdir -p "$dest"
	for p; do
		[ ! -e "$image/$p" ] || (cd "$image" && cp -a --parents "$p" "$dest")
	done
	;;
esac
STUB
chmod 755 "$WORK/build/host/bin/unsquashfs"

build_bin() {
	printf 'int main(void){return 0;}\nconst char *s = "%s";\n' "$2" > "$WORK/src/$1.c"
	"$3" ${4-} -o "$WORK/src/$1" "$WORK/src/$1.c" 2> /dev/null
}

good_strings=amazon,cannoli
build_bin installer "$good_strings" "$CC_ARM" -static || { echo "no aarch64 cross compiler" >&2; exit 1; }
build_bin control "$good_strings" "$CC_ARM" -static
build_bin restart "x" "$CC_ARM" -static
build_bin lab "$good_strings /proc/synthnand" "$CC_ARM" -static
build_bin dummy "$good_strings dummy-virt" "$CC_ARM" -static
build_bin nocannoli "x" "$CC_ARM" -static
build_bin dynamic "$good_strings" "$CC_ARM"
build_bin host "$good_strings" "$CC_HOST" -static

img=$WORK/build/images/system-cannoli-base.sqfs
out=$WORK/build/build/opendot-ota/aarch64-unknown-linux-musl/release

fresh() {
	rm -rf "$img" "$WORK/build/build"
	mkdir -p "$img/usr/bin" "$img/usr/sbin" "$img/etc/init.d" "$img/usr/share/licenses/opendot-agent" "$out"
	echo agent > "$img/usr/bin/opendot-agent"
	printf '#!/bin/sh\n' > "$img/etc/init.d/S99opendot-boot"
	chmod 755 "$img/etc/init.d/S99opendot-boot"
}

ota() {
	cp "$WORK/src/installer" "$img/usr/bin/opendot-ubi-install"
	cp "$WORK/src/control" "$img/usr/bin/opendot-ota-control"
	cp "$WORK/src/restart" "$img/usr/sbin/opendot-ota-restart"
	cp "$ROOT/buildroot/board/cannoli/S45opendot-ota" "$img/etc/init.d/S45opendot-ota"
	chmod 755 "$img/usr/bin/opendot-ubi-install" "$img/usr/bin/opendot-ota-control" "$img/usr/sbin/opendot-ota-restart" "$img/etc/init.d/S45opendot-ota"
	printf 'OpenDot OTA third-party notices, profile ota\n' > "$img/usr/share/licenses/opendot-agent/ota-crates.txt"
	sync_build
}

sync_build() {
	cp "$img/usr/bin/opendot-ubi-install" "$out/opendot-ubi-install" 2> /dev/null || true
	cp "$img/usr/bin/opendot-ota-control" "$out/opendot-ota-control" 2> /dev/null || true
	cp "$img/usr/sbin/opendot-ota-restart" "$out/opendot-ota-restart" 2> /dev/null || true
	cp "$img/usr/share/licenses/opendot-agent/ota-crates.txt" "$WORK/build/build/opendot-ota/crates.txt" 2> /dev/null || true
}

run() {
	(cd "$ROOT" && sh tools/check-observer-image.sh "$WORK/build" "$@") > "$WORK/log" 2>&1
	last=$?
	return "$last"
}

refuses() {
	run "$@"
	[ "$last" = 1 ]
}

fresh
check 'run 0' "default image, two arguments, passes"
check 'run 0 0 0 0' "default image, OTA 0 given, passes"
check 'run 0 0 0 2; [ "$last" = 2 ]' "an invalid OTA argument is a usage error"
check 'run 0 0 0 0 0' "default image, satellite 0 given, passes"
check 'run 0 0 0 0 2; [ "$last" = 2 ]' "an invalid satellite argument is a usage error"
check 'refuses 0 0 0 0 1' "satellite 1 refuses the default image"
check 'run 0 0 0 0 0 0; [ "$last" = 2 ]' "a seventh argument is a usage error"

for f in usr/bin/opendot-ota-control usr/sbin/opendot-ota-restart usr/bin/opendot-ubi-install etc/init.d/S45opendot-ota; do
	fresh
	echo x > "$img/$f"
	chmod 755 "$img/$f"
	check 'refuses 0 0 0 0' "OTA 0 refuses $f"
	check 'refuses 0' "OTA default refuses $f"
done
fresh
mkdir -p "$img/opt"
echo x > "$img/opt/opendot-ubi-install"
check 'refuses 0 0 0 0 && grep -q "lab installer" "$WORK/log"' "OTA 0 refuses an installer anywhere"

for f in etc/opendot/ota.seed etc/opendot/approver.pub etc/opendot/controller.pub run/opendot/approved; do
	for ota in 0 1; do
		fresh
		[ "$ota" = 0 ] || ota
		mkdir -p "$img/${f%/*}"
		echo x > "$img/$f"
		check 'refuses 0 0 0 "$ota" && grep -q "key material" "$WORK/log"' "OTA $ota refuses $f"
	done
done

fresh
ota
check 'run 0 0 0 1' "OTA 1 with the three binaries and the script passes"
check 'run 0 0 0 0; [ "$last" = 1 ]' "the same image is refused with OTA 0"

for f in usr/bin/opendot-ubi-install usr/bin/opendot-ota-control usr/sbin/opendot-ota-restart etc/init.d/S45opendot-ota usr/share/licenses/opendot-agent/ota-crates.txt; do
	fresh
	ota
	rm "$img/$f"
	check 'refuses 0 0 0 1' "OTA 1 refuses a missing $f"
done
for f in usr/bin/opendot-ubi-install usr/bin/opendot-ota-control usr/sbin/opendot-ota-restart etc/init.d/S45opendot-ota; do
	fresh
	ota
	chmod 644 "$img/$f"
	check 'refuses 0 0 0 1 && grep -q "mode 0755" "$WORK/log"' "OTA 1 refuses mode 0644 for $f"
	fresh
	ota
	chmod 4755 "$img/$f"
	check 'refuses 0 0 0 1' "OTA 1 refuses a setuid $f"
	fresh
	ota
	mv "$img/$f" "$WORK/moved"
	ln -s /bin/sh "$img/$f"
	check 'refuses 0 0 0 1' "OTA 1 refuses a symlink for $f"
	fresh
	ota
	: > "$img/$f"
	chmod 755 "$img/$f"
	check 'refuses 0 0 0 1' "OTA 1 refuses an empty $f"
done

for bin in usr/bin/opendot-ubi-install usr/bin/opendot-ota-control usr/sbin/opendot-ota-restart; do
	for variant in lab dummy dynamic host; do
		fresh
		ota
		cp "$WORK/src/$variant" "$img/$bin"
		chmod 755 "$img/$bin"
		sync_build
		check 'refuses 0 0 0 1' "OTA 1 refuses a $variant build as $bin"
	done
	fresh
	ota
	printf 'changed' >> "$img/$bin"
	check 'refuses 0 0 0 1 && grep -q "differs from the build output" "$WORK/log"' "OTA 1 refuses $bin that differs from the build output"
done
for bin in usr/bin/opendot-ubi-install usr/bin/opendot-ota-control; do
	fresh
	ota
	cp "$WORK/src/nocannoli" "$img/$bin"
	chmod 755 "$img/$bin"
	sync_build
	check 'refuses 0 0 0 1 && grep -q "amazon,cannoli" "$WORK/log"' "OTA 1 refuses $bin without amazon,cannoli"
done
fresh
ota
echo changed >> "$img/etc/init.d/S45opendot-ota"
check 'refuses 0 0 0 1 && grep -q "differs from the source" "$WORK/log"' "OTA 1 refuses a changed S45opendot-ota"
fresh
ota
echo "wrong" > "$img/usr/share/licenses/opendot-agent/ota-crates.txt"
sync_build
check 'refuses 0 0 0 1' "OTA 1 refuses wrong notices"

for f in usr/sbin/opendot-ubi-install opt/opendot-ota-control usr/bin/opendot-boot-reach usr/sbin/opendot-boot-reach; do
	fresh
	ota
	mkdir -p "$img/${f%/*}"
	cp "$WORK/src/installer" "$img/$f"
	chmod 755 "$img/$f"
	check 'refuses 0 0 0 1' "OTA 1 refuses an extra $f"
done

echo "$checks checks, $failures failures"
[ "$failures" = 0 ]
