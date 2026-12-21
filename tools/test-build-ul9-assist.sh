#!/bin/bash
set -euo pipefail
umask 077
builder=$(realpath "$(dirname "$0")/build-ul9-assist.py")
image=${1:?absolute reviewed SquashFS required}
ih=9fea62eded5f366f6bebe09b13c93e36a4840e6d8714597287616cecc5b21582
ah=bf904c06278674e3589ccf86afd83e6263017a337e980eda5e3133f9272788d9
[[ ${TMPDIR:?} = /* ]] || exit 2
dir=$(mktemp -d "${TMPDIR:?}/assist-test.XXXXXXXX")
trap 'rm -rf -- "$dir"' EXIT
cd "$dir"
reject() {
    if "$builder" "$@" >/dev/null 2>&1; then
        echo "Unexpected acceptance" >&2
        exit 1
    fi
}
for name in first second; do
    "$builder" "$image" "$ih" "$ah" "$PWD/$name" > "$name.sha"
    (
        cd "$name"
        test "$(stat -c %a .)" = 700
        test "$(find . -mindepth 1 | wc -l)" = 2
        for file in ul9-assist opendot-agent-ul9; do
            test "$(stat -c '%a %h %F' "$file")" = "700 1 regular file"
        done
        sha256sum --check --quiet "../$name.sha"
        test "$(sha256sum opendot-agent-ul9)" = "$ah  opendot-agent-ul9"
    )
done
cmp first.sha second.sha
reject "$image" "$ih" "$ah" "$PWD/first"
mkdir empty
reject "$image" "$ih" "$ah" "$PWD/empty"
test -z "$(ls -A empty)"
ln -s missing dangling
reject "$image" "$ih" "$ah" "$PWD/dangling"
test -L dangling && test ! -e missing || exit 1
ln -s first link
reject "$image" "$ih" "$ah" "$PWD/link/out"
test ! -e first/out
ln -s "$image" alias
out=$PWD/out
reject "$PWD/alias" "$ih" "$ah" "$out"
reject "$image" "$ih" "$out"
reject "$image" invalid "$ah" "$out"
reject "$image" "$ah" "$ah" "$out"
reject "$image" "$ih" "$ih" "$out"
printf 'hsqs' > wrong
reject "$PWD/wrong" "$ih" "$ah" "$out"
reject "$PWD/wrong" "$(sha256sum wrong | cut -d' ' -f1)" "$ah" "$out"
CROSS_CC=false reject "$image" "$ih" "$ah" "$out"
test ! -e "$out"
python3 -B - "$builder" <<'PY'
from pathlib import Path
import runpy
import subprocess
import sys

verify = runpy.run_path(sys.argv[1])["verify"]
agent = Path("first/opendot-agent-ul9").read_bytes()
for token in (b"--action-once-fd3", b"--button-only", b"libasound.so.2",
              b"/lib/ld-musl-aarch64.so.1", b"\x7fELF"):
    bad = Path("bad")
    bad.write_bytes(agent.replace(token, b"x" * len(token)))
    try:
        verify(bad, True)
    except (ValueError, subprocess.CalledProcessError):
        continue
    raise SystemExit("Accepted altered agent")
PY
(cd first && sha256sum --check --quiet ../first.sha)
cat first.sha
