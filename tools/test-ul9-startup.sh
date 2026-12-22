#!/bin/sh
set -eu
export LC_ALL=C

if [ "$#" != 3 ]; then
	echo "usage: $0 BUILDROOT_HOST_DIR ENABLED_SQUASHFS DISABLED_SQUASHFS" >&2
	exit 2
fi
host=$(cd "$1" && pwd -P)
enabled=$(realpath -e "$2")
disabled=$(realpath -e "$3")
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
image=images/system-cannoli-base.sqfs
root=$work/root
build=$work/build
log=$work/check.log
mkdir -p "$build/images"
ln -s "$host" "$build/host"

check() {
	if sh tools/check-observer-image.sh --ul9-startup-only "$build" > "$log" 2>&1; then
		status=0
	else
		status=$?
	fi
	if [ "$1" = clean ]; then
		[ "$status" = 0 ] && return
	elif [ "$status" = 1 ] &&
		grep -Fxq 'check-observer-image: unexpected UL9 startup in system image' "$log" &&
		! grep -Fq 'ul9-startup-test-marker' "$log"; then
		return
	fi
	echo "test-ul9-startup: unexpected result for $1 (exit $status)" >&2
	exit 1
}

extract() {
	rm -rf "$root"
	ln -s "$1" "$build/$image"
	check clean
	rm "$build/$image"
	if ! "$host/bin/unsquashfs" -no-progress -no-xattrs -d "$root" "$1" \
		etc sbin usr/sbin usr/bin/opendot-agent > "$work/extract.log" 2>&1; then
		cat "$work/extract.log" >&2
		exit 1
	fi
}

directory() {
	if [ -L "$root/$1" ]; then
		rm "$root/$1"
	fi
	mkdir -p "$root/$1"
}

pack() {
	"$host/bin/mksquashfs" "$root" "$build/$image" \
		-noappend -all-root -no-xattrs -processors 1 -no-progress > "$work/pack.log" 2>&1 || {
		cat "$work/pack.log" >&2
		exit 1
	}
}

launcher() {
	rm -f "$root/$1"
	printf '#!/bin/sh\nexec %s ul9-startup-test-marker\n' "$2" > "$root/$1"
	chmod +x "$root/$1"
	pack
	check "$1"
	rm "$root/$1"
}

extract "$enabled"
directory etc
directory etc/profile.d
directory sbin
directory usr
directory usr/sbin
launcher etc/inittab '/usr/bin/opendot-agent serve-ul9'
launcher etc/profile.d/ul9-test.sh '/usr/bin/opendot-agent-ul9'
launcher sbin/ul9-test '/usr/bin/opendot-agent-ul9'
launcher usr/sbin/ul9-test '/usr/bin/opendot-agent serve-ul9'
ln -s /usr/bin/opendot-agent-ul9 "$root/usr/sbin/ul9-test"
pack
check symlink-launcher

rm "$build/$image"
extract "$disabled"
directory etc
directory usr
launcher etc/profile '/usr/bin/opendot-agent serve-ul9'
rm -rf "${root:?}/sbin" "${root:?}/usr/sbin"
pack
check clean
mkdir "$root/usr/sbin"
ln -s usr/sbin "$root/sbin"
printf 'exec opendot-agent-ul9 ul9-startup-test-marker\n' > "$work/host-launcher"
ln -s "$work/host-launcher" "$root/etc/host-link"
ln -s /bin/busybox "$root/usr/sbin/ul9-test-busybox"
printf '\177ELF\000serve-ul9\000opendot-agent-ul9\000' > "$root/usr/sbin/ul9-test-binary"
pack
check clean
launcher usr/sbin/ul9-test '/usr/bin/opendot-agent-ul9'
echo "UL9 startup isolation passed for both packaged images and mutation cases"
