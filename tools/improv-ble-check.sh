#!/bin/sh
set -eu
repo=$(cd "$(dirname "$0")/.." && pwd)
self=$repo/tools/improv-ble-check.sh
check=$repo/tools/improv-ble-check
out=$repo/target/improv-ble-check
image=opendot-improv-ble-check
alpine=alpine:3.22@sha256:49340b346798875b5592e5d420241f2f9cfba5f47e62ebb1446a1b34734e898f
shellcheck_image=koalaman/shellcheck:stable@sha256:bb596a0d169b85ddd81d8b6d3a2ff6d5baf5fca10b97f575ebc647c3dff62b3d
target=aarch64-unknown-linux-musl
hook=$repo/buildroot/board/cannoli/rootfs-overlay/usr/share/udhcpc/default.script.d/90-opendot-improv
init=buildroot/package/opendot-improv-ble/S43opendot-improv-ble

mkdir -p "$out"
cd "$repo"

crate_set() {
	cargo tree --locked "$@" -e normal,build --target "$target" --prefix none |
		sed -e 's/ (\*)$//' | grep -v ' (/' | sort -u
}

stage_rust() {
	cargo fmt -p improv-ble --check
	cargo clippy --locked -p improv-ble --all-targets -- -D warnings
	cargo test --locked -p improv-ble > "$out/rust-test.txt" 2>&1 || {
		tail -n 60 "$out/rust-test.txt"
		exit 1
	}
	grep '^test result' "$out/rust-test.txt" | awk '
		{ p += $4; f += $6; i += $8 }
		END { printf "tests: %d passed, %d failed, %d ignored\n", p, f, i }'
	crate_set -p improv-ble > "$out/crates-improv-ble.txt"
	crate_set -p opendot-peripherals --features improv-store > "$out/crates-peripherals.txt"
	test -s "$out/crates-improv-ble.txt"
	diff -u "$out/crates-peripherals.txt" "$out/crates-improv-ble.txt"
	echo "dependency sets equal: $(wc -l < "$out/crates-improv-ble.txt") crates.io crates"
}

stage_lab() {
	test -f "$hook"
	cargo test --locked -p improv-ble --test wifi_lab --no-run --message-format=json > "$out/lab-build.json"
	exe=$(python3 -I -c 'import json,sys
exe, = [r["executable"] for r in map(json.loads, sys.stdin) if r.get("executable") and r["profile"]["test"] and r["target"]["name"] == "wifi_lab"]
print(exe)' < "$out/lab-build.json")
	IMPROV_BLE_DIR=$repo/improv-ble IMPROV_BLE_LAB=1 IMPROV_BLE_HOOK=$hook \
		unshare -Urnm sh "$check/lab-ns.sh" "$exe"
}

stage_shell() {
	set -- tools/improv-ble-check.sh tools/improv-ble-check/init-test.sh \
		tools/improv-ble-check/lab-ns.sh tools/improv-ble-check/arm64.sh "$init"
	docker run --rm --network none -v "$repo:/mnt:ro" -w /mnt "$shellcheck_image" \
		-s sh "$@"
	echo "shellcheck clean: $# files"
	docker run --rm --network none -v "$repo:/mnt:ro" -w /mnt "$alpine" sh -euc '
		busybox | sed -n 1p
		for f in "$@"; do busybox ash -n "$f"; done' sh "$@"
	rustc --edition 2021 -C opt-level=1 -C target-feature=+crt-static -o "$out/stub" "$check/stub.rs"
	file "$out/stub" | grep -q 'statically linked\|static-pie linked'
	docker run --rm --network none --cap-drop ALL --security-opt no-new-privileges \
		--tmpfs /t:exec,mode=0755 -v "$repo:/repo:ro" -v "$out/stub:/stub:ro" \
		"$alpine" sh -eu /repo/tools/improv-ble-check/init-test.sh
}

stage_arm64() {
	docker build -q -t "$image" - < "$check/Containerfile" > /dev/null
	user=$(id -u):$(id -g)
	if docker info --format '{{json .SecurityOptions}}' | grep -q rootless; then user=0:0; fi
	mkdir -p "$out/cargo-home" "$out/home" "$out/target" "$out/arm64"
	docker run --rm --user "$user" --cap-drop ALL --security-opt no-new-privileges \
		-v "$repo:/opendot:ro" -v "$out:/out" "$image" sh /opendot/tools/improv-ble-check/arm64.sh fetch
	docker run --rm --user "$user" --network none --cap-drop ALL --security-opt no-new-privileges \
		-v "$repo:/opendot:ro" -v "$out:/out" "$image" sh /opendot/tools/improv-ble-check/arm64.sh run
}

if [ "${1:-}" = --run ]; then
	case "$2" in
	rust) stage_rust ;;
	lab) stage_lab ;;
	shell) stage_shell ;;
	arm64) stage_arm64 ;;
	*) exit 2 ;;
	esac
	exit 0
fi

[ "$#" -gt 0 ] || set -- rust lab shell arm64
heavy=0
for s in "$@"; do
	case "$s" in
	rust | lab | arm64) heavy=1 ;;
	shell) ;;
	*) echo "improv-ble-check: unknown stage $s" >&2; exit 2 ;;
	esac
done

if [ "$heavy" = 1 ] && [ "${IMPROV_BLE_CHECK_LOCKED:-}" != 1 ]; then
	IMPROV_BLE_CHECK_LOCKED=1 exec flock "${OPENDOT_HEAVY_LOCK:-$out/lock}" sh "$self" "$@"
fi

status=0
for s in "$@"; do
	echo "== $s"
	if sh "$self" --run "$s" > "$out/$s.log" 2>&1; then
		tail -n 3 "$out/$s.log"
		echo "PASS $s"
	else
		tail -n 40 "$out/$s.log"
		echo "FAIL $s (log $out/$s.log)"
		status=1
	fi
done
exit "$status"
