#!/bin/sh
set -eu

usage() {
	echo "usage: test-security-fuzz.sh [--libfuzzer | --asan]" >&2
	exit 2
}

LIBFUZZER=
ASAN=
case "${1:-}" in
'') ;;
--libfuzzer) LIBFUZZER=1 ;;
--asan) ASAN=1 ;;
*) usage ;;
esac
[ "$#" -le 1 ] || usage

ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT/security-fuzz"

if [ -n "$ASAN" ]; then
	exec "$ROOT/tools/security-fuzz-campaign.sh" --asan --replay
fi

if [ -n "$LIBFUZZER" ]; then
	(
		cd fuzz
		cargo fmt --check
		cargo clippy --locked --all-targets -- -D warnings
	)
	exec "$ROOT/tools/security-fuzz-campaign.sh" --replay
fi

cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
