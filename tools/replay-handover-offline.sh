#!/bin/sh
set -eu

usage() {
	echo "usage: $0 kernel SEED REGISTRY WORK [CPU]" >&2
	echo "       $0 export CACHE WORK [CPU]" >&2
	echo "       $0 identity check|write WORK [CPU]" >&2
	echo "SEED is a finished OPENDOT_OUT of tools/build-image.sh, REGISTRY a cargo registry directory with the crates of Cargo.lock; both are copied." >&2
	echo "CACHE is the local input cache of docs/fit-signatures.md, section 6.1. WORK is a directory outside the repository." >&2
	echo "kernel makes WORK/pair from the commit checked out here, export makes WORK/export from that pair," >&2
	echo "identity compares both with the fixture of bootctl/tests/handover.rs or writes it, and needs busybox and bwrap. None uses the network." >&2
	exit 2
}

fail() {
	echo "replay-handover-offline: $*" >&2
	exit 1
}

BUILD_IMAGE=sha256:89cbb89d7417d06f09f660f7138d2f2ec12fd0d05d3287f7fd7640bb6b0124ec
FIT_IMAGE=sha256:03a8af9bcbe26a4166b0777768bc81da1ab9b64d069d4abee28f33c1788837e2

repo=$(cd "$(dirname "$0")/.." && pwd)
stage=${1:-}
case $stage:$# in
kernel:4 | kernel:5) seed=$2 registry=$3 work=$4 cpu=${5:-0} image=$BUILD_IMAGE ;;
export:3 | export:4) cache=$2 work=$3 cpu=${4:-0} image=$FIT_IMAGE ;;
identity:3 | identity:4) mode=$2 work=$3 cpu=${4:-0} image=$BUILD_IMAGE ;;
*) usage ;;
esac
[ "$stage" = identity ] || [ -z "$(git -C "$repo" status --porcelain)" ] || fail "the checkout has uncommitted changes, and only the commit would be built"
[ "$(docker image inspect -f '{{.Id}}' "$image" 2>/dev/null)" = "$image" ] || fail "the container $image is not loaded"
mkdir -p "$work"
work=$(cd "$work" && pwd)
case $work/ in
"$repo"/*) fail "WORK must be outside the repository" ;;
esac
commit=$(git -C "$repo" rev-parse HEAD)
container=opendot-handover-$stage-$$
mkdir -p "$work/log"

sha() {
	sha256sum <"$1" | cut -d' ' -f1
}

sources() {
	git clone -q --no-hardlinks --no-checkout "$repo" "$1"
	git -C "$1" checkout -q --detach "$commit"
}

run_kernel() {
	for d in src-kernel out pair cargo shim; do
		[ ! -e "$work/$d" ] || fail "$work/$d exists, remove it first"
	done
	[ -d "$seed/build/build" ] && [ -d "$seed/dl" ] || fail "$seed is not a finished build"
	[ -d "$registry/cache" ] || fail "$registry is not a cargo registry"
	sources "$work/src-kernel"
	nice -n 19 ionice -c3 taskset -c "$cpu" cp -a "$seed" "$work/out"
	mkdir "$work/cargo" "$work/shim"
	nice -n 19 ionice -c3 taskset -c "$cpu" cp -a "$registry" "$work/cargo/registry"
	printf '[net]\noffline = true\n' >"$work/cargo/config.toml"
	cat >"$work/shim/docker" <<INNER
#!/bin/sh
set -eu
case \$1 in
build) exec cat >/dev/null ;;
run) shift ;;
*) exit 1 ;;
esac
n=\$#
while [ "\$n" -gt 0 ]; do
	a=\$1
	shift
	n=\$((n - 1))
	if [ "\$a" = opendot-buildroot ]; then
		set -- "\$@" --pull=never --network=none --name $container -e CARGO_BUILD_JOBS=1 \\
			-v "$work/cargo/registry:/usr/local/cargo/registry" -v "$work/cargo/config.toml:/usr/local/cargo/config.toml:ro" \\
			$image nice -n 19 ionice -c3 taskset -c $cpu
	else
		set -- "\$@" "\$a"
	fi
done
exec "$(command -v docker)" run "\$@"
INNER
	chmod +x "$work/shim/docker"
	(
		cd "$work/src-kernel"
		PATH=$work/shim:$PATH OPENDOT_JOBS=1 OPENDOT_LOCAL_DIR=/nonexistent OPENDOT_STOCK_LOADER=0 OPENDOT_OUT=$work/out \
			tools/build-image.sh opendot-stage1-dirclean linux-dirclean all
	) >"$work/log/kernel.log" 2>&1 || fail "the build failed: $(tail -5 "$work/log/kernel.log")"
	grep -q 'Compiling opendot-agent ' "$work/log/kernel.log" || fail "the agent was not built from this commit"
	linux=$(ls -d "$work"/out/build/build/linux-6.*)
	mkdir "$work/pair"
	for f in cannoli-612-Image mt8519-amazon-cannoli-ro.dtb mt8519-amazon-cannoli-ram.dtb system-cannoli-base.sqfs system-cannoli-base.manifest; do
		cp "$work/out/build/images/$f" "$work/pair/"
	done
	cp "$linux/System.map" "$work/pair/"
	cp "$linux/.config" "$work/pair/kernel.config"
	cp "$linux/usr/initramfs_inc_data" "$work/pair/initramfs.cpio.zst"
	cp "$work/out/build/target/usr/bin/opendot-agent" "$work/pair/"
	(cd "$work/pair" && sha256sum -c --quiet "$work/out/build/images/SHA256SUMS") || fail "the pair is not what post-image.sh listed"
	docker run --rm --pull=never --network=none --name "$container" -v "$work/src-kernel:/src:ro" -v "$work/pair:/pair:ro" -v "$work/out/build/host:/out/build/host:ro" \
		"$image" nice -n 19 ionice -c3 taskset -c "$cpu" sh -euc '
		PATH=/out/build/host/bin:$PATH
		stage1=/src/buildroot/board/cannoli/stage1
		sh $stage1/check-binding.sh /pair/cannoli-612-Image /pair/System.map /pair/initramfs.cpio.zst /pair/system-cannoli-base.sqfs uboot
		address() { echo $((0x$(awk -v n="$1" "\$3 == n { print substr(\$1, 9) }" /pair/System.map))); }
		start=$(($(address __initramfs_start) - $(address _text)))
		size=$(($(address __initramfs_size) - $(address _text)))
		size=$(od -An -t u8 -j "$size" -N 8 /pair/cannoli-612-Image | tr -d " ")
		mkdir /tmp/root
		cd /tmp/root
		tail -c +$((start + 1)) /pair/cannoli-612-Image | head -c "$size" | zstd -q -d -c | cpio -id --quiet --no-preserve-owner init etc/opendot/system.manifest
		cmp init $stage1/init
		cmp etc/opendot/system.manifest /pair/system-cannoli-base.manifest
		echo "init of the Image at $start, $size B compressed, $(sha256sum <init | cut -c1-64), is stage1/init of the commit"
	' >"$work/log/pair.log" 2>&1 || fail "the pair is not of this commit: $(cat "$work/log/pair.log")"
	{
		echo "commit $commit"
		echo "container $image"
		echo "seed-image $(sha "$seed/build/images/cannoli-612-Image")"
		echo "seed-system $(sha "$seed/build/images/system-cannoli-base.sqfs")"
		cat "$work/log/pair.log"
	} >"$work/pair/ORIGIN"
	(cd "$work/pair" && sha256sum ./[!S]* ./System.map >SHA256SUMS)
	cat "$work/pair/ORIGIN" "$work/pair/SHA256SUMS"
}

run_export() {
	for d in src-export out-export export; do
		[ ! -e "$work/$d" ] || fail "$work/$d exists, remove it first"
	done
	built=$(sed -n 's/^commit //p' "$work/pair/ORIGIN")
	git -C "$repo" diff --quiet "$built" "$commit" -- . ':!docs' ':!.github' ':!bootctl/tests' ':!tools/build-identity.sh' ':!tools/export-handover.sh' \
		':!tools/load-slot-sandbox.sh' ':!tools/replay-handover-offline.sh' ':!tools/test-load-slot.sh' ||
		fail "$work/pair is of commit $built, and the sources of the image have changed since"
	echo "pair of commit $built, export by commit $commit"
	(cd "$work/pair" && sha256sum -c --quiet SHA256SUMS) || fail "$work/pair does not match its SHA256SUMS"
	cache=$(cd "$cache" && pwd)
	(cd "$cache" && sha256sum -c --quiet SHA256SUMS) || fail "$cache does not match its SHA256SUMS"
	sources "$work/src-export"
	mkdir "$work/out-export" "$work/export"
	cp -R "$cache/sources" "$work/out-export/sources"
	chmod -R u+w "$work/out-export/sources"
	cat >"$work/run-export.sh" <<'INNER'
set -eu
umask 077
mkdir /private/tmp
export HOME=/tmp TMPDIR=/private/tmp OPENDOT_JOBS=1 PYTHONPATH=/cache/env/pylibfdt PYTHONDONTWRITEBYTECODE=1
git config --global --add safe.directory '*'
cd /work/src-export
echo "network interfaces: $(echo /sys/class/net/*)"
echo "keys on: $(stat -f -c %T /private)"
tools/fit-key.sh new /private/key opendot-test --temporary >/work/log/key.log 2>&1
crt=/private/key/opendot-test.crt
out=/work/out-export
OPENDOT_FIT_PUBKEY=$crt OPENDOT_FIT_PUBKEY_SHA256=$(tools/fit-key.sh fingerprint $crt) \
	tools/build-bootloader.sh $out >/work/log/bootloader.log 2>&1 || { tail -5 /work/log/bootloader.log; exit 1; }
tools/export-handover.sh $out /private/key opendot-test /work/pair /cache/linux/packaging /work/export/new
if [ -n "${LOAD_SLOT_TEST:-}" ]; then
	tools/test-load-slot.sh $out /private/key opendot-test >/work/log/load-slot.log 2>&1 || { grep -A8 '^not ok' /work/log/load-slot.log; exit 1; }
	tail -1 /work/log/load-slot.log
fi
[ -z "$(find /work -name 'opendot-test*.key')" ] && ! grep -rqE 'BEGIN (RSA |ENCRYPTED )?PRIVATE KEY' /work/export /work/log || { echo "a private key was left outside the tmpfs"; exit 1; }
echo "left in TMPDIR: $(find /private/tmp -mindepth 1 | wc -l)"
INNER
	docker run --rm --pull=never --network=none --name "$container" --ulimit core=1 \
		--tmpfs /private:rw,exec,nosuid,nodev,mode=0700,size=512m -e LOAD_SLOT_TEST="${LOAD_SLOT_TEST:-}" \
		-v "$work:/work" -v "$work/src-export:/work/src-export:ro" -v "$work/pair:/work/pair:ro" -v "$cache:/cache:ro" \
		"$image" nice -n 19 ionice -c3 taskset -c "$cpu" sh /work/run-export.sh >"$work/log/export.log" 2>&1 ||
		fail "the export failed: $(tail -8 "$work/log/export.log")"
	mv "$work/export/new"/* "$work/export/"
	rmdir "$work/export/new"
	(cd "$work/export" && sha256sum -c --quiet SHA256SUMS)
	cat "$work/log/export.log"
}

run_identity() {
	(cd "$work/pair" && sha256sum -c --quiet SHA256SUMS) || fail "$work/pair does not match its SHA256SUMS"
	(cd "$work/export" && sha256sum -c --quiet SHA256SUMS) || fail "$work/export does not match its SHA256SUMS"
	rm -rf "$work/hosttools"
	mkdir "$work/hosttools"
	docker run --rm --pull=never --network=none --name "$container" "$image" cat /usr/bin/cpio >"$work/hosttools/cpio"
	chmod +x "$work/hosttools/cpio"
	for f in zstd fdtget; do
		ln -s "$work/out/build/host/bin/$f" "$work/hosttools/$f"
	done
	PATH=$work/hosttools:$PATH PAIR=$work/pair EXPORT=$work/export nice -n 19 ionice -c3 taskset -c "$cpu" sh "$repo/tools/build-identity.sh" "$mode"
}

trap 'docker rm -f "$container" >/dev/null 2>&1 || true' EXIT
trap 'exit 130' INT
trap 'exit 143' HUP TERM
"run_$stage"
