#!/bin/sh
set -eu

if [ $# -ne 6 ] || [ ! -d "$2" ] || [ ! -d "$3/linux/packaging" ] || [ ! -d "$4" ] || [ ! -d "$5" ] || [ -e "$6" ]; then
	echo "usage: $0 HANDOVER_REPO UBOOT_TOOLS_DIR FIT_INPUT_CACHE PAIR_1.0 PAIR_1.1 NEW_OUTPUT_DIR" >&2
	exit 2
fi
repo=$(dirname "$(dirname "$(realpath "$0")")")
. "$repo/tools/handover-tools.sh"
cache=$(realpath "$3")
first=$(realpath "$4")
second=$(realpath "$5")
cpu=${OPENDOT_CPU:-0}

mkdir -m 700 "$6"
out=$(realpath "$6")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
trap 'exit 130' INT
trap 'exit 143' HUP TERM
handover_tools "$1" "$2" "$work"
(cd "$cache" && grep -E '^[0-9a-f]{64}  (\./)?linux/packaging/' SHA256SUMS | sha256sum -c --quiet -) ||
	fail "the packaging does not match the SHA256SUMS of the cache"

docker run --rm -i --init --pull=never --network none --read-only \
	--cap-drop ALL --security-opt no-new-privileges --ulimit core=1 \
	--tmpfs /private:rw,exec,nosuid,nodev,mode=0700,size=256m \
	--mount "type=bind,src=$work,dst=/handover,readonly" \
	--mount "type=bind,src=$cache/linux/packaging,dst=/packaging,readonly" \
	--mount "type=bind,src=$first,dst=/pairs/1.0,readonly" \
	--mount "type=bind,src=$second,dst=/pairs/1.1,readonly" \
	--mount "type=bind,src=$out,dst=/out" \
	--env "COMMIT=$TOOLS_COMMIT" --env PYTHONDONTWRITEBYTECODE=1 --env HOME=/private --env TMPDIR=/private/tmp \
	--entrypoint nice "$FIT_IMAGE" -n 19 taskset -c "$cpu" sh -eu <<'MAKE'
umask 077
PATH=/handover/uboot:$PATH
name=opendot-ota-test
image=cannoli-612-Image
dtb=mt8519-amazon-cannoli-ro.dtb
system=system-cannoli-base.sqfs
mkdir /private/tmp
[ "$(stat -f -c %T /private)" = tmpfs ]
for key in own foreign; do
	/handover/tools/fit-key.sh new "/private/$key" "$name" --temporary >/private/log 2>&1
done

build() {
	mkdir /private/fit
	cp "/pairs/$1/$image" "/pairs/$1/$dtb" /private/fit/
	SOURCE_DATE_EPOCH=$2 sh /packaging/tools/build-fit.sh /private/fit >&2
	mv /private/fit/cannoli-612-unsigned.itb /private/unsigned.itb
	rm -r /private/fit
}

sign() {
	/handover/tools/sign-fit.sh --profile cannoli-612 --image "/pairs/$1/$image" --dtb "/pairs/$1/$dtb" \
		--system "/pairs/$1/$system" /handover/uboot "/private/$2" "$name" /private/unsigned.itb "$3" >&2
}

mkdir /out/trust /out/package /out/refused
for version in 1.0 1.1; do
	(cd "/pairs/$version" && sha256sum -c --quiet SHA256SUMS)
	grep -qx "commit $COMMIT" "/pairs/$version/ORIGIN"
	mkdir "/out/package/$version"
	for file in ORIGIN "$image" "$dtb" "$system" system-cannoli-base.manifest; do
		cp "/pairs/$version/$file" "/out/package/$version/"
	done
	build "$version" 1767225600
	sign "$version" own "/out/package/$version/cannoli-612.itb"
done
cp /private/unsigned.itb /out/refused/unsigned.itb
sign 1.1 foreign /out/refused/foreign.itb
build 1.1 1767225601
sign 1.1 own /out/refused/mispaired.itb
(cd /out/package && find . -type f ! -name SHA256SUMS | LC_ALL=C sort | xargs sha256sum >/private/sums && cp /private/sums SHA256SUMS)
cp "/private/own/$name.crt" /out/trust/
mkdir /out/refused/foreign-key
cp "/private/foreign/$name.crt" /out/refused/foreign-key/
/handover/tools/fit-key.sh fingerprint "/out/trust/$name.crt" >"/out/trust/$name.sha256"
if grep -rlE 'PRIVATE KEY' /out || [ -n "$(find /out -name '*.key')" ]; then
	echo "a private key was left outside the tmpfs" >&2
	exit 1
fi
MAKE
chmod -R u+rwX,go+rX "$out"
echo "certificate modulus SHA-256 $(cat "$out/trust/opendot-ota-test.sha256")"
(cd "$out" && sha256sum package/*/cannoli-612.itb package/*/*.sqfs refused/*.itb)
