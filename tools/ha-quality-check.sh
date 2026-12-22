#!/bin/sh
set -eu

image="ghcr.io/home-assistant/home-assistant:2026.12.2@sha256:03c0f60f78b6957be16883a996aca11ba3b8bb9cdde4110e6f926a85cdcb2c6d"
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
uid=$(id -u)
if docker info --format '{{json .SecurityOptions}}' | grep -q rootless; then uid=0; fi
deps=${HA_TEST_DEPS:-$root/out/ha-test-deps}

boxed() {
	docker run --rm --init --user "$uid" --cap-drop ALL --security-opt no-new-privileges --read-only \
		--tmpfs /tmp:size=512m -e HOME=/tmp -e PYTHONDONTWRITEBYTECODE=1 "$@"
}

install() {
	mkdir -p "$(dirname "$deps")"
	mkdir "$deps"
	boxed -e UV_EXCLUDE_NEWER="3 days" -e UV_EXTRA_INDEX_URL= \
		-v "$deps:/deps" -v "$root/tests/requirements.txt:/requirements.txt:ro" \
		--entrypoint uv "$image" \
		pip install --target /deps --no-deps --only-binary :all: --link-mode copy -r /requirements.txt
}

check() {
	[ -d "$deps" ] || { echo "run $0 install first" >&2; exit 1; }
	boxed --pull never --network none -e PYTHONPATH=/deps -e MYPYPATH=/usr/src/homeassistant \
		-e COVERAGE_FILE=/tmp/coverage -v "$deps:/deps:ro" -v "$root:/repo:ro" -w /repo \
		--entrypoint sh "$image" -euc '
			python3 -c "import homeassistant as h; assert h.__file__.startswith(\"/usr/src/homeassistant/\"), h.__file__"
			/deps/bin/ruff --version
			/deps/bin/ruff check --no-cache
			/deps/bin/ruff format --no-cache --check
			python3 -m mypy --cache-dir /tmp/mypy
			python3 -m pytest --cov --cov-report term-missing "$@"
		' sh "$@"
}

case "${1-}" in
	install) install ;;
	check) shift; check "$@" ;;
	*) echo "usage: $0 install | check [pytest arguments]" >&2; exit 2 ;;
esac
