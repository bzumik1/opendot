#!/bin/sh
set -eu

if [ $# -lt 7 ] || [ ! -d "$2" ] || [ ! -d "$3/linux/packaging" ]; then
	echo "usage: $0 HANDOVER_REPO UBOOT_TOOLS_DIR FIT_INPUT_CACHE KEY_DIR KEY_NAME NEW_PACKAGE_DIR VERSION=DIR [VERSION=DIR...]" >&2
	echo "DIR is a build directory of tools/build-image.sh (out/build/images) or a signed version directory of an earlier package." >&2
	echo "A build directory without ORIGIN needs OPENDOT_BUILD_COMMIT, the 40 hex digits of the commit it was built from." >&2
	echo "PASS_FILE names the passphrase file of an encrypted key; without it the terminal is asked. SOURCE_DATE_EPOCH overrides the FIT timestamp." >&2
	exit 2
fi
repo=$(dirname "$(dirname "$(realpath "$0")")")
. "$repo/tools/handover-tools.sh"
cache=$(realpath "$3")
keydir=$4
name=$5
cpu=${OPENDOT_CPU:-0}
image=cannoli-612-Image
dtb=mt8519-amazon-cannoli-ro.dtb
system="system-cannoli-base.sqfs"
manifest="system-cannoli-base.manifest"

in_git() {
	d=$1
	while :; do
		[ ! -e "$d/.git" ] || return 0
		[ "$d" != / ] || return 1
		d=$(dirname "$d")
	done
}

plain() {
	case $1 in
	*,* | *[!A-Za-z0-9._/+@:=-]*) fail "$1 has a character that is not allowed in a path here" ;;
	esac
}

case $name in
'' | *[!A-Za-z0-9_-]*) fail "KEY_NAME must match [A-Za-z0-9_-]+" ;;
esac
[ -d "$keydir" ] && [ ! -L "$keydir" ] || fail "$keydir is not a directory"
keydir=$(realpath "$keydir")
plain "$keydir"
in_git "$keydir" && fail "$keydir is in a git work tree"
for file in "$name.key" "$name.crt"; do
	[ -f "$keydir/$file" ] && [ ! -L "$keydir/$file" ] || fail "$keydir/$file is not a file"
done
case $(stat -c %a "$keydir/$name.key") in
400 | 600) ;;
*) fail "the key is open to others, its mode must be 400 or 600" ;;
esac
pass=
ask=no
if [ -n "${PASS_FILE:-}" ]; then
	[ -f "$PASS_FILE" ] && [ ! -L "$PASS_FILE" ] || fail "PASS_FILE is not a file"
	pass=$(realpath "$PASS_FILE")
	plain "$pass"
	in_git "$pass" && fail "PASS_FILE is in a git work tree"
elif grep -q 'ENCRYPTED' "$keydir/$name.key"; then
	(: </dev/tty) 2>/dev/null ||
		fail "the key is encrypted and PASS_FILE is not set; there is no terminal to ask for the passphrase"
	ask=yes
fi
case ${SOURCE_DATE_EPOCH-0} in
'' | *[!0-9]*) fail "SOURCE_DATE_EPOCH is not a whole number" ;;
esac

[ ! -e "$6" ] && [ ! -L "$6" ] || fail "$6 exists"
parent=$(realpath "$(dirname "$6")")
[ -d "$parent" ] || fail "$parent is not a directory"
plain "$parent"
in_git "$parent" && fail "$6 would be in a git work tree"
out=$parent/$(basename "$6")
case $(basename "$6") in
'' | . | .. | .* | *[!A-Za-z0-9._-]*) fail "the name of the output is not plain" ;;
esac
repository=$1
uboot=$(realpath "$2")
plain "$cache"

work=
stage=
terminal=
cleanup() {
	[ -z "$terminal" ] || stty "$terminal" </dev/tty
	[ -z "$work" ] || rm -rf "$work"
	[ -z "$stage" ] || rm -rf "$stage"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' HUP TERM
work=$(mktemp -d)
mkdir "$work/origin"
: >"$work/plan"

shift 6
versions=
for arg in "$@"; do
	case $arg in
	*=*) ;;
	*) fail "$arg is not VERSION=DIR" ;;
	esac
	version=${arg%%=*}
	dir=${arg#*=}
	case $version in
	'' | [!A-Za-z0-9]* | *[!A-Za-z0-9._-]*) fail "bad version name '$version'" ;;
	esac
	[ ${#version} -le 64 ] || fail "bad version name '$version'"
	case " $versions " in
	*" $version "*) fail "the version $version is given twice" ;;
	esac
	versions="$versions $version"
	[ -d "$dir" ] && [ ! -L "$dir" ] || fail "$dir is not a directory"
	dir=$(realpath "$dir")
	plain "$dir"
	if [ -e "$dir/cannoli-612.itb" ]; then
		kind=signed
		for file in ORIGIN "$image" cannoli-612.itb "$dtb" "$manifest" "$system"; do
			[ -f "$dir/$file" ] && [ ! -L "$dir/$file" ] || fail "$dir/$file is not a file"
		done
		[ "$(find "$dir" -mindepth 1 -maxdepth 1 | wc -l)" = 6 ] || fail "$dir holds other files than a signed version"
		epoch=-
	else
		kind=build
		for file in "$image" "$dtb" "$manifest" "$system" SHA256SUMS; do
			[ -f "$dir/$file" ] && [ ! -L "$dir/$file" ] || fail "$dir/$file is not a file"
		done
		commit=${OPENDOT_BUILD_COMMIT:-}
		if [ -e "$dir/ORIGIN" ] || [ -L "$dir/ORIGIN" ]; then
			[ -f "$dir/ORIGIN" ] && [ ! -L "$dir/ORIGIN" ] || fail "$dir/ORIGIN is not a file"
			[ "$(grep -c '^commit ' "$dir/ORIGIN")" = 1 ] || fail "$dir/ORIGIN has not exactly one commit line"
			found=$(sed -n 's/^commit //p' "$dir/ORIGIN")
			hex40 "$found" || fail "$dir/ORIGIN has a commit that is not 40 lower-case hex digits"
			[ -z "$commit" ] || [ "$commit" = "$found" ] || fail "OPENDOT_BUILD_COMMIT is not the commit of $dir/ORIGIN"
			cp "$dir/ORIGIN" "$work/origin/$version"
			commit=$found
		else
			[ -n "$commit" ] || fail "$dir has no ORIGIN and OPENDOT_BUILD_COMMIT is not set"
			hex40 "$commit" || fail "OPENDOT_BUILD_COMMIT is not 40 lower-case hex digits"
			echo "commit $commit" >"$work/origin/$version"
		fi
		epoch=${SOURCE_DATE_EPOCH:-}
		if [ -z "$epoch" ]; then
			epoch=$(git -C "$repository" show -s --format=%ct "$commit^{commit}" 2>/dev/null) || epoch=1767225600
		fi
	fi
	echo "$version $kind $epoch" >>"$work/plan"
	set -- "$@" --mount "type=bind,src=$dir,dst=/in/$version,readonly"
	shift
done

handover_tools "$repository" "$uboot" "$work"
(cd "$cache" && grep -E '^[0-9a-f]{64}  (\./)?linux/packaging/' SHA256SUMS | sha256sum -c --quiet -) ||
	fail "the packaging does not match the SHA256SUMS of the cache"
stage=$(mktemp -d "$parent/.make.XXXXXX")

set -- "$@" --mount "type=bind,src=$keydir/$name.key,dst=/keydir/$name.key,readonly" \
	--mount "type=bind,src=$keydir/$name.crt,dst=/keydir/$name.crt,readonly"
[ -z "$pass" ] || set -- "$@" --mount "type=bind,src=$pass,dst=/passphrase,readonly" --env PASS_FILE=/passphrase

cat >"$work/make" <<'MAKE'
IFS= read -r secret || secret=
umask 077
PATH=/handover/uboot:$PATH
image=cannoli-612-Image
dtb=mt8519-amazon-cannoli-ro.dtb
ram_dtb=mt8519-amazon-cannoli-ram.dtb
system="system-cannoli-base.sqfs"
manifest="system-cannoli-base.manifest"
mkdir /private/tmp
[ "$(stat -f -c %T /private)" = tmpfs ]

while read -r version kind epoch; do
	python3 -I /handover/check-system-binding.py "/in/$version/$image" "/in/$version/$system" >&2 || {
		echo "$version does not hold a kernel for a slot with its system" >&2
		exit 1
	}
done </handover/plan
echo "fingerprint $(/handover/tools/fit-key.sh fingerprint "/keydir/$NAME.crt")"
while read -r version kind epoch; do
	in=/in/$version
	mkdir "/out/$version"
	if [ "$kind" = signed ]; then
		/handover/tools/check-cannoli-fit.sh --signed "$NAME" "$in/cannoli-612.itb" "$in/$image" "$in/$dtb" "$in/$system" \
			</dev/null >&2 || {
			echo "the FIT of $version is not one of $NAME with the kernel and the device tree next to it" >&2
			exit 1
		}
		printf 'format 1\nslot-policy uboot\nbytes %s\nsha256 %s\n' "$(stat -c %s "$in/$system")" \
			"$(sha256sum <"$in/$system" | cut -d' ' -f1)" | cmp -s - "$in/$manifest" || {
			echo "$version has another manifest" >&2
			exit 1
		}
		for file in ORIGIN "$image" cannoli-612.itb "$dtb" "$manifest" "$system"; do
			cp "$in/$file" "/out/$version/"
		done
		continue
	fi
	printf '%s\n' "$image" "$dtb" "$manifest" "$system" | LC_ALL=C sort >/private/want
	sed 's/^[0-9a-f]\{64\} [ *]//' "$in/SHA256SUMS" | grep -vxF "$ram_dtb" | LC_ALL=C sort >/private/have
	cmp -s /private/want /private/have || {
		echo "$in/SHA256SUMS does not list the four files of a build and at most its RAM device tree" >&2
		exit 1
	}
	(cd "$in" && sha256sum -c --quiet SHA256SUMS) >&2
	mkdir /private/fit
	cp "$in/$image" "$in/$dtb" /private/fit/
	SOURCE_DATE_EPOCH=$epoch sh /packaging/tools/build-fit.sh /private/fit >&2
	mv /private/fit/cannoli-612-unsigned.itb /private/unsigned.itb
	rm -r /private/fit
	for file in "$image" "$dtb" "$manifest" "$system"; do
		cp "$in/$file" "/out/$version/"
	done
	cp "/handover/origin/$version" "/out/$version/ORIGIN"
	set -- /handover/tools/sign-fit.sh --profile cannoli-612 --image "$in/$image" --dtb "$in/$dtb" --system "$in/$system" \
		/handover/uboot /keydir "$NAME" /private/unsigned.itb "/out/$version/cannoli-612.itb"
	if [ -n "$secret" ]; then
		printf '%s\n' "$secret" | PASS_FILE=/dev/stdin "$@" >&2
	else
		"$@" </dev/null >&2
	fi
	rm /private/unsigned.itb
done </handover/plan
(cd /out && find . -type f ! -name SHA256SUMS | LC_ALL=C sort | xargs sha256sum >/private/sums && cp /private/sums SHA256SUMS)
if grep -rlE 'PRIVATE KEY' /out; then
	echo "a private key was written to the output" >&2
	exit 1
fi
MAKE

unset secret
secret=
if [ "$ask" = yes ]; then
	terminal=$(stty -g </dev/tty)
	stty -echo </dev/tty
	printf 'passphrase of %s.key: ' "$name" >/dev/tty
	IFS= read -r secret </dev/tty || secret=
	stty "$terminal" </dev/tty
	terminal=
	echo >/dev/tty
	[ -n "$secret" ] || fail "no passphrase was typed"
fi

printf '%s\n' "$secret" | docker run --rm -i --init --pull=never --network none --read-only \
	--cap-drop ALL --security-opt no-new-privileges --ulimit core=1 \
	--tmpfs /private:rw,exec,nosuid,nodev,mode=0700,size=256m \
	--mount "type=bind,src=$work,dst=/handover,readonly" \
	--mount "type=bind,src=$cache/linux/packaging,dst=/packaging,readonly" \
	--mount "type=bind,src=$stage,dst=/out" \
	"$@" \
	--env "NAME=$name" --env PYTHONDONTWRITEBYTECODE=1 --env HOME=/private --env TMPDIR=/private/tmp \
	--entrypoint nice "$FIT_IMAGE" -n 19 taskset -c "$cpu" sh -eu /handover/make >"$work/report" || fail "nothing was made"

chmod -R u+rwX,go+rX "$stage"
sync "$stage"/* "$stage"
mv -nT "$stage" "$out"
[ ! -d "$stage" ] || fail "$out appeared meanwhile"
stage=
sync "$parent"
sed -n 's/^fingerprint /certificate modulus SHA-256 /p' "$work/report"
(cd "$out" && for version in $versions; do
	sed -n "s/^commit /$version commit /p" "$version/ORIGIN"
	sha256sum "$version/cannoli-612.itb" "$version/$system"
done)
