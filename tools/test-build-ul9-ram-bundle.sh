#!/bin/bash
set -euo pipefail
umask 077
here=$(realpath "$(dirname "$0")")
builder=$here/build-ul9-ram-bundle.py
doc=$here/../docs/ul9-ram-bundle.md
image=${1:?absolute system image required}
agent=${2:?absolute satellite agent required}
root=${3:?absolute Buildroot output directory required}
unsq=${4:-$root/build/host/bin/unsquashfs}
ih=${SYSTEM_SHA256:-9fea62eded5f366f6bebe09b13c93e36a4840e6d8714597287616cecc5b21582}
ch=${COMPILER_SHA256:-571428222d937db3140b014c638beba3da4956accd22fb10a7a335fc4309e45d}
ah=$(sha256sum "$agent" | cut -d' ' -f1)
[[ ${TMPDIR:?} = /* ]] || exit 2
dir=$(mktemp -d "${TMPDIR:?}/ram-bundle-test.XXXXXXXX")
trap 'rm -rf -- "$dir"' EXIT
cd "$dir"
build() {
    local sha=$1 agent_path=$2 compiler=$3 out=$4
    "$builder" --system-image "$image" --system-sha256 "$sha" --agent "$agent_path" \
        --agent-sha256 "${AGENT_PIN:-$ah}" --build-root "$root" --compiler-sha256 "$compiler" \
        --unsquashfs "$unsq" "$out"
}
reject() {
    local want=$1
    shift
    if "$builder" "$@" >/dev/null 2>err.txt; then
        echo "Unexpected acceptance: $want" >&2
        exit 1
    fi
    grep -q -- "$want" err.txt || { echo "Wrong refusal for $want:" >&2; cat err.txt >&2; exit 1; }
}
for name in first second; do
    build "$ih" "$agent" "$ch" "$PWD/$name" > "$name.sha"
    (
        cd "$name"
        test "$(stat -c %a .)" = 700
        test "$(find . -mindepth 1 | wc -l)" = 6
        for file in ul9-session ul9-mute-trace opendot-agent-satellite; do
            test "$(stat -c '%a %h %F' "$file")" = "700 1 regular file"
        done
        for file in opendot-ul9-ram.tar SHA256SUMS PROCEDURE.md; do
            test "$(stat -c '%a %h %F' "$file")" = "600 1 regular file"
        done
        sha256sum --check --quiet SHA256SUMS
        test "$(sha256sum opendot-agent-satellite)" = "$ah  opendot-agent-satellite"
    )
done
cmp first.sha second.sha
for file in first/*; do cmp "$file" "second/$(basename "$file")"; done
test "$(TZ=UTC tar -tvf first/opendot-ul9-ram.tar --numeric-owner | wc -l)" = 4
TZ=UTC tar -tvf first/opendot-ul9-ram.tar --numeric-owner | awk '{print $2, $4}' | grep -v '^0/0 1970-01-01$' && exit 1
mkdir unpacked
tar -xf first/opendot-ul9-ram.tar -C unpacked
(cd unpacked && sha256sum --check --quiet binaries.sha256)
for file in ul9-session ul9-mute-trace opendot-agent-satellite; do cmp "unpacked/$file" "first/$file"; done
test "$(tar -tf first/opendot-ul9-ram.tar)" = "$(tar -tf first/opendot-ul9-ram.tar | LC_ALL=C sort)"
if grep -rEa -- '-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----|^[0-9A-Fa-f]{2}(:[0-9A-Fa-f]{2}){5} [A-Za-z0-9+/]{43}=$' first/PROCEDURE.md first/SHA256SUMS unpacked/binaries.sha256; then exit 1; fi
if grep -Ea '\b[0-9]{1,3}(\.[0-9]{1,3}){3}\b|\b[0-9A-Fa-f]{2}(:[0-9A-Fa-f]{2}){5}\b' first/PROCEDURE.md | grep -v '0\.0\.0\.0:6054' ; then exit 1; fi
python3 -B - first/PROCEDURE.md "$doc" <<'PY'
import re
import sys

def parse(path, procedure):
    text = open(path).read()
    if procedure:
        text = re.sub(r"\b[0-9a-f]{64}\b", "<H>", text)
    else:
        text = re.sub(r"<[a-z-]*sha256>", "<H>", text)
    headings = re.findall(r"^## .*$", text, re.M)
    lines = []
    fenced = False
    for line in text.splitlines():
        if line.startswith("```"):
            fenced = not fenced
        elif fenced:
            lines.append(line)
    return headings, lines

ph, pl = parse(sys.argv[1], True)
dh, dl = parse(sys.argv[2], False)
steps = [h for h in ph if re.match(r"## [0-8]\. ", h)]
assert len(steps) == 9, steps
assert [h for h in dh if re.match(r"## [0-8]\. ", h)] == steps, "step headings differ"
missing = [line for line in pl if line not in dl]
assert not missing, missing
PY
mkdir empty
reject "expected fresh canonical output" --system-image "$image" --system-sha256 "$ih" --agent "$agent" --agent-sha256 "$ah" --build-root "$root" --compiler-sha256 "$ch" --unsquashfs "$unsq" "$PWD/first"
reject "expected fresh canonical output" --system-image "$image" --system-sha256 "$ih" --agent "$agent" --agent-sha256 "$ah" --build-root "$root" --compiler-sha256 "$ch" --unsquashfs "$unsq" "$PWD/empty"
test -z "$(ls -A empty)"
ln -s missing dangling
reject "expected fresh canonical output" --system-image "$image" --system-sha256 "$ih" --agent "$agent" --agent-sha256 "$ah" --build-root "$root" --compiler-sha256 "$ch" --unsquashfs "$unsq" "$PWD/dangling"
test ! -e missing
out=$PWD/out
common=(--build-root "$root" --compiler-sha256 "$ch" --unsquashfs "$unsq")
reject "system image digest mismatch" --system-image "$image" --system-sha256 "$ah" --agent "$agent" --agent-sha256 "$ah" "${common[@]}" "$out"
reject "agent digest mismatch" --system-image "$image" --system-sha256 "$ih" --agent "$agent" --agent-sha256 "$ih" "${common[@]}" "$out"
reject "compiler digest mismatch" --system-image "$image" --system-sha256 "$ih" --agent "$agent" --agent-sha256 "$ah" --build-root "$root" --compiler-sha256 "$ih" --unsquashfs "$unsq" "$out"
reject "expected 64 lowercase hex" --system-image "$image" --system-sha256 invalid --agent "$agent" --agent-sha256 "$ah" "${common[@]}" "$out"
ln -s "$agent" alias
reject "expected canonical regular agent" --system-image "$image" --system-sha256 "$ih" --agent "$PWD/alias" --agent-sha256 "$ah" "${common[@]}" "$out"
variant() {
    local name=$1 token=$2 want=$3
    cp "$agent" "$name"
    if [[ $token = append:* ]]; then
        printf '\n%s\n' "${token#append:}" >> "$name"
    else
        python3 -B - "$name" "$token" <<'PY'
import sys
path, token = sys.argv[1], sys.argv[2].encode()
data = open(path, "rb").read()
assert token in data
open(path, "wb").write(data.replace(token, b"x" * len(token)))
PY
    fi
    reject "$want" --system-image "$image" --system-sha256 "$ih" --agent "$PWD/$name" \
        --agent-sha256 "$(sha256sum "$name" | cut -d' ' -f1)" "${common[@]}" "$out"
}
variant simulated append:simulated-satellite "simulation or lab build"
variant lab append:--weekly-lab "simulation or lab build"
variant simulatedvoice 'append:--voice synthetic|simulated-ul9' "simulation or lab build"
variant privatekey 'append:-----BEGIN OPENSSH PRIVATE KEY-----' "key-like content in agent"
variant apikey 'append:AA:BB:CC:DD:EE:FF AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=' "key-like content in agent"
variant nogate "unverified microphone mute switch" "not the satellite build"
variant nokey "--encryption-key-file" "not the satellite build"
plain=$root/build/target/usr/bin/opendot-agent
if [[ -f $plain ]]; then
    reject "not the satellite build" --system-image "$image" --system-sha256 "$ih" --agent "$plain" \
        --agent-sha256 "$(sha256sum "$plain" | cut -d' ' -f1)" "${common[@]}" "$out"
else
    echo "skipped: no default agent at $plain"
fi
test ! -e "$out"
python3 -B - "$builder" first <<'PY'
from pathlib import Path
import runpy
import subprocess
import sys

verify = runpy.run_path(sys.argv[1])["verify_elf"]
first = Path(sys.argv[2])
cases = [
    ("ul9-mute-trace", b"libasound.so.2"),
    ("ul9-mute-trace", b"/lib/ld-musl-aarch64.so.1"),
    ("ul9-mute-trace", b"\x7fELF"),
    ("opendot-agent-satellite", b"libgcc_s.so.1"),
    ("opendot-agent-satellite", b"/lib/ld-musl-aarch64.so.1"),
    ("ul9-session", b"\x7fELF"),
]
for name, token in cases:
    original = (first / name).read_bytes()
    assert token in original, (name, token)
    bad = Path("bad-" + name)
    bad.write_bytes(original.replace(token, b"x" * len(token), 1))
    try:
        verify(bad, name)
    except (ValueError, subprocess.CalledProcessError):
        continue
    raise SystemExit(f"Accepted altered {name} {token!r}")
for name in ("ul9-session", "ul9-mute-trace", "opendot-agent-satellite"):
    good = Path("good-" + name)
    good.write_bytes((first / name).read_bytes())
    verify(good, name)
PY
cp -a first tampered
chmod u+w tampered/ul9-session
printf 'x' | dd of=tampered/ul9-session bs=1 seek=100 conv=notrunc status=none
if (cd tampered && sha256sum --check --quiet SHA256SUMS) >/dev/null 2>&1; then
    echo "Accepted tampered binary" >&2
    exit 1
fi
cp -a unpacked unpacked-bad
chmod u+w unpacked-bad/ul9-mute-trace
printf 'x' | dd of=unpacked-bad/ul9-mute-trace bs=1 seek=100 conv=notrunc status=none
if (cd unpacked-bad && sha256sum --check --quiet binaries.sha256) >/dev/null 2>&1; then
    echo "Accepted tampered unpacked binary" >&2
    exit 1
fi
if [[ -n ${QEMU_AARCH64:-} ]]; then
    libs=$PWD/libs
    mkdir -p "$libs/lib"
    for member in lib/libc.so lib/libgcc_s.so.1; do
        "$unsq" -processors 1 -cat "$image" "$member" > "$libs/$member"
    done
    "$unsq" -processors 1 -cat "$image" usr/lib/libasound.so.2.0.0 > "$libs/lib/libasound.so.2"
    ln -s libc.so "$libs/lib/ld-musl-aarch64.so.1"
    set +e
    "$QEMU_AARCH64" first/ul9-session 2> q1.txt
    test $? = 2
    "$QEMU_AARCH64" first/ul9-session extra 2> q1b.txt
    test $? = 2
    "$QEMU_AARCH64" -L "$libs" first/ul9-mute-trace x 2> q2.txt
    test $? = 2
    "$QEMU_AARCH64" -L "$libs" first/opendot-agent-satellite --help > q3.txt 2>&1
    test $? = 0
    set -e
    grep -q 'usage: ul9-session check | trial' q1.txt
    grep -q 'usage: ul9-mute-trace' q2.txt
    grep -q 'opendot-agent serve' q3.txt
else
    echo "skipped: set QEMU_AARCH64 to a qemu-aarch64 binary to run the usage paths"
fi
cat first.sha
