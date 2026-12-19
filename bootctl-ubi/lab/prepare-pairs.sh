#!/bin/sh
set -eu
repo=$(cd "$(dirname "$0")/../.." && pwd)
run=$(realpath "${1:?usage: prepare-pairs.sh HANDOVER_RUN_DIR}")
commit=6ef409b9388881c6f9f66afea46abd4d9406fa00
image=${LAB_QEMU_IMAGE:-sha256:90330e94263f7f3ff9f2ebbf8d4df58430cc487bdd18fb0305890ec03692e43e}
out=$repo/out/ubi-lab/pairs
for origin in old new export-two; do
	[ "$(sed -n 's/^commit //p' "$run/$origin/ORIGIN")" = "$commit" ]
done
[ "$(git -C "$run/src-export-two" rev-parse HEAD)" = "$commit" ]
[ -z "$(git -C "$run/src-export-two" status --porcelain)" ]
rm -rf "$out"
mkdir -p "$out/builds"
nice -n 19 docker run --rm -i --pull=never --network=none --read-only \
	--cap-drop ALL --security-opt no-new-privileges --cpus 1 --memory 512m --user 0 \
	--tmpfs /tmp:size=64m -v "$run:/run-dir:ro" -v "$out:/out" \
	--entrypoint nice "$image" -n 19 sh -eu <<'CHECK'
export PYTHONDONTWRITEBYTECODE=1
for part in old new export-two; do
	(cd "/run-dir/$part" && sha256sum -c --quiet SHA256SUMS)
done
cmp /run-dir/export-two/old-new/a.itb /run-dir/export-two/new-old/b.itb
cmp /run-dir/export-two/old-new/b.itb /run-dir/export-two/new-old/a.itb
echo "opendot-ota-approved 1" > /out/approved
for build in old:a new:b; do
	pair=/run-dir/${build%:*}
	fit=/run-dir/export-two/old-new/${build#*:}.itb
	system=$pair/system-cannoli-base.sqfs
	system_bytes=$(stat -c %s "$system")
	system_sha=$(sha256sum "$system" | cut -d' ' -f1)
	grep -qx "bytes $system_bytes" "$pair/system-cannoli-base.manifest"
	grep -qx "sha256 $system_sha" "$pair/system-cannoli-base.manifest"
	fit_bytes=$(stat -c %s "$fit")
	fit_sha=$(sha256sum "$fit" | cut -d' ' -f1)
	dumpimage -T flat_dt -p 0 -o /tmp/kernel "$fit" > /dev/null
	cmp /tmp/kernel "$pair/cannoli-612-Image"
	python3 /run-dir/src-export-two/tools/check-system-binding.py /tmp/kernel "$system" >&2
	cp "$system" "/out/builds/$system_sha.sqfs"
	cp "$fit" "/out/builds/$fit_sha.itb"
	echo "build ${build%:*} $fit_bytes $fit_sha $system_bytes $system_sha" >> /out/approved
done
! cmp -s /run-dir/old/system-cannoli-base.sqfs /run-dir/new/system-cannoli-base.sqfs
chmod -R a+rX /out
CHECK
cat "$out/approved"
echo "not checked: the RSA signatures of the two FITs, their public key was not kept"
