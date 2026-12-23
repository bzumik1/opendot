#!/bin/sh
set -eu

usage() {
	echo "usage: $0 approver DIR" >&2
	echo "       $0 device DIR" >&2
	echo "       $0 bundle DEVICE_DIR APPROVER_PUB ENROL_DIR OUT_TAR" >&2
	echo "approver writes approver.pem (mode 0600, for tools/approve-package.sh) and approver.pub in DIR." >&2
	echo "device writes device.seed (mode 0600) and device.pub in DIR." >&2
	echo "bundle writes a tar of opendot/ (0700) and opendot/ota/ for the userdata volume; ENROL_DIR holds controller.pub, install.pub and control.pub." >&2
	echo "DIR and OUT_TAR must lie outside any git work tree; nothing is overwritten." >&2
	exit 2
}

fail() {
	echo "ota-keys: $*" >&2
	exit 1
}

OPENSSL=${OPENSSL:-openssl}
PREFIX=AAAAC3NzaC1lZDI1NTE5AAAAI

outside_git() {
	p=$1
	while [ ! -d "$p" ]; do
		p=$(dirname "$p")
	done
	p=$(cd "$p" && pwd -P)
	while :; do
		[ ! -e "$p/.git" ] || return 1
		if [ -f "$p/HEAD" ] && [ -d "$p/objects" ] && [ -d "$p/refs" ]; then
			return 1
		fi
		[ "$p" != / ] || return 0
		p=$(dirname "$p")
	done
}

new_dir() {
	[ ! -L "$1" ] || fail "$1 is a symbolic link"
	outside_git "$1" || fail "$1 is inside a git work tree"
	mkdir -p "$1"
	chmod 0700 "$1"
}

absent() {
	for f in "$@"; do
		[ ! -e "$f" ] && [ ! -L "$f" ] || fail "$f exists, not overwriting"
	done
}

plain() {
	[ -f "$1" ] && [ ! -L "$1" ] || fail "$1 is not a regular file"
}

hex_file() {
	plain "$1"
	[ "$(wc -c < "$1")" = 65 ] && grep -Eqx '[0-9a-f]{64}' "$1" || fail "$1 is not 64 lower-case hex digits and a newline"
}

ssh_file() {
	plain "$1"
	[ "$(wc -c < "$1")" = 81 ] && grep -Eqx "ssh-ed25519 ${PREFIX}[A-Za-z0-9+/]{43}" "$1" || fail "$1 is not one ssh-ed25519 line of 81 bytes"
}

raw_public() {
	"$OPENSSL" pkey -in "$1" -pubout -outform DER | tail -c 32 | od -An -v -tx1 | tr -d ' \n'
}

seed_public() {
	{
		printf '\060\056\002\001\000\060\005\006\003\053\145\160\004\042\004\040'
		cat "$1"
	} | "$OPENSSL" pkey -inform DER -pubout -outform DER | tail -c 32 | od -An -v -tx1 | tr -d ' \n'
}

approver() {
	[ $# -eq 1 ] || usage
	new_dir "$1"
	dir=$(cd "$1" && pwd -P)
	absent "$dir/approver.pem" "$dir/approver.pub"
	"$OPENSSL" genpkey -algorithm ed25519 -out "$dir/approver.pem"
	chmod 0600 "$dir/approver.pem"
	raw_public "$dir/approver.pem" > "$dir/approver.pub"
	echo >> "$dir/approver.pub"
	chmod 0644 "$dir/approver.pub"
	hex_file "$dir/approver.pub"
	echo "$dir/approver.pem (private, keep it offline)"
	echo "$dir/approver.pub"
	echo "approver public key $(cat "$dir/approver.pub")"
}

device() {
	[ $# -eq 1 ] || usage
	new_dir "$1"
	dir=$(cd "$1" && pwd -P)
	absent "$dir/device.seed" "$dir/device.pub"
	head -c 32 /dev/urandom > "$dir/device.seed"
	chmod 0600 "$dir/device.seed"
	[ "$(wc -c < "$dir/device.seed")" = 32 ] || fail "the random source gave fewer than 32 bytes"
	seed_public "$dir/device.seed" > "$dir/device.pub"
	echo >> "$dir/device.pub"
	chmod 0644 "$dir/device.pub"
	hex_file "$dir/device.pub"
	echo "$dir/device.seed (private)"
	echo "$dir/device.pub"
	echo "device public key $(cat "$dir/device.pub")"
}

bundle() {
	[ $# -eq 4 ] || usage
	dev=$1
	approver_pub=$2
	enrol=$3
	out=$4
	[ -d "$dev" ] && [ ! -L "$dev" ] || fail "$dev is not a directory"
	[ -d "$enrol" ] && [ ! -L "$enrol" ] || fail "$enrol is not a directory"
	plain "$dev/device.seed"
	[ "$(wc -c < "$dev/device.seed")" = 32 ] || fail "device.seed is not 32 bytes"
	hex_file "$approver_pub"
	hex_file "$enrol/controller.pub"
	ssh_file "$enrol/install.pub"
	ssh_file "$enrol/control.pub"
	cmp -s "$approver_pub" "$enrol/controller.pub" && fail "the approver key and the controller key are the same"
	[ "$(cut -d' ' -f2 "$enrol/install.pub")" != "$(cut -d' ' -f2 "$enrol/control.pub")" ] || fail "install.pub and control.pub are the same key"
	if [ -f "$dev/device.pub" ] && [ "$(cat "$dev/device.pub")" != "$(seed_public "$dev/device.seed")" ]; then
		fail "device.pub does not belong to device.seed"
	fi
	outdir=$(dirname "$out")
	outside_git "$out" || fail "$out is inside a git work tree"
	[ -d "$outdir" ] || fail "$outdir is not a directory"
	absent "$out"
	out=$(cd "$outdir" && pwd -P)/$(basename "$out")
	work=$(mktemp -d)
	trap 'rm -rf "$work"' EXIT
	stage=$work/stage
	mkdir -p "$stage/opendot/ota"
	cp "$dev/device.seed" "$stage/opendot/ota/device.seed"
	cp "$approver_pub" "$stage/opendot/ota/approver.pub"
	cp "$enrol/controller.pub" "$stage/opendot/ota/controller.pub"
	cp "$enrol/install.pub" "$stage/opendot/ota/install.pub"
	cp "$enrol/control.pub" "$stage/opendot/ota/control.pub"
	chmod 0700 "$stage/opendot" "$stage/opendot/ota"
	chmod 0600 "$stage/opendot/ota"/*
	tar --format=ustar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner --no-recursion \
		-cf "$work/ota.tar" -C "$stage" opendot opendot/ota \
		opendot/ota/approver.pub opendot/ota/control.pub opendot/ota/controller.pub \
		opendot/ota/device.seed opendot/ota/install.pub
	[ "$(tar -tf "$work/ota.tar" | wc -l)" = 7 ] || fail "the tar has the wrong number of entries"
	mv -n "$work/ota.tar" "$out"
	[ ! -e "$work/ota.tar" ] || fail "$out appeared meanwhile, not overwriting"
	echo "$out"
	echo "sha256 $(sha256sum < "$out" | cut -d' ' -f1)"
	echo "approver public key $(cat "$approver_pub")"
	echo "controller public key $(cat "$enrol/controller.pub")"
}

[ $# -ge 1 ] || usage
umask 077
cmd=$1
shift
case $cmd in
approver) approver "$@" ;;
device) device "$@" ;;
bundle) bundle "$@" ;;
*) usage ;;
esac
