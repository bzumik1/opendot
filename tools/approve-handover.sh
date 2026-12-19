#!/bin/sh
set -eu

image=sha256:90330e94263f7f3ff9f2ebbf8d4df58430cc487bdd18fb0305890ec03692e43e

if [ $# -ne 2 ] || [ ! -d "$1/export" ] || [ ! -d "$1/pair" ] || [ -e "$2" ]; then
	echo "usage: $0 HANDOVER_RUN_DIR NEW_OUTPUT_DIR" >&2
	exit 2
fi
run=$(realpath "$1")
commit=$(sed -n 's/^commit //p' "$run/export/ORIGIN")
if [ "$(sed -n 's/^commit //p' "$run/pair/ORIGIN")" != "$commit" ] ||
	[ "$(git -C "$run/src-export" rev-parse HEAD)" != "$commit" ] ||
	[ -n "$(git -C "$run/src-export" status --porcelain)" ]; then
	echo "the export, the pair and the source are not of one clean commit" >&2
	exit 1
fi
if [ "$(docker image inspect --format '{{.Id}}' "$image")" != "$image" ]; then
	echo "the image with dumpimage and zstd is not here under its verified ID" >&2
	exit 1
fi
mkdir -m 700 "$2"
out=$(realpath "$2")

nice -n 19 docker run --rm -i --pull=never --network none --read-only \
	--cap-drop ALL --security-opt no-new-privileges --cpus 1 \
	--tmpfs /tmp:size=64m \
	--mount "type=bind,src=$run,dst=/run-dir,readonly" \
	--mount "type=bind,src=$out,dst=/out" \
	--entrypoint sh "$image" -eu <<'CHECK'
export PYTHONDONTWRITEBYTECODE=1
(cd /run-dir/pair && sha256sum -c --quiet SHA256SUMS)
(cd /run-dir/export && sha256sum -c --quiet SHA256SUMS)
system=/run-dir/pair/system-cannoli-base.sqfs
kernel=/run-dir/pair/cannoli-612-Image
system_bytes=$(stat -c %s "$system")
system_sha=$(sha256sum "$system" | cut -d' ' -f1)
grep -qx "bytes $system_bytes" /run-dir/pair/system-cannoli-base.manifest
grep -qx "sha256 $system_sha" /run-dir/pair/system-cannoli-base.manifest
[ "$system_bytes" -le 131088384 ]
mkdir /out/builds
cp "$system" "/out/builds/$system_sha.sqfs"
echo "opendot-ota-approved 1" >/out/approved
for build in a:1.0 b:1.1; do
	fit=/run-dir/export/${build%:*}.itb
	bytes=$(stat -c %s "$fit")
	sha=$(sha256sum "$fit" | cut -d' ' -f1)
	[ "$bytes" -le 12697600 ]
	dumpimage -T flat_dt -p 0 -o /tmp/kernel "$fit" >/dev/null
	cmp /tmp/kernel "$kernel"
	python3 /run-dir/src-export/tools/check-system-binding.py /tmp/kernel "$system" >&2
	cp "$fit" "/out/builds/$sha.itb"
	echo "build ${build#*:} $bytes $sha $system_bytes $system_sha" >>/out/approved
done
(cd /out/builds && for file in *; do
	echo "${file%.*}  $file" | sha256sum -c --quiet -
done)
CHECK
cat "$out/approved"
echo "not checked here: the RSA signatures of the FITs, their public key was not kept" >&2
