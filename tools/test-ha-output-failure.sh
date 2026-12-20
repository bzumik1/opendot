#!/bin/sh
set -eu
umask 077
unset CDPATH
root=$(cd -- "$(dirname "$0")/.." && pwd)
scratch=$(mktemp -d /tmp/opendot-output.XXXXXXXX)
trap 'rm -rf "$scratch"' EXIT
trap 'exit 130' INT TERM
git -C "$root" archive --output="$scratch/source.tar" HEAD
mkdir "$scratch/source"
cd "$scratch/source"
tar -xf "$scratch/source.tar"
python3 -I - <<'PY'
from pathlib import Path
p = Path("agent/src/announce.rs")
s = p.read_text()
a = s.index("pub struct SoftwareSink {")
b = s.index("pub struct Capture<", a)
body = s[a:b]
for old, new in [
    ("    lead: Duration,", "    failed: bool,\n    lead: Duration,"),
    ("            lead,", "            failed: false,\n            lead,"),
    ("    fn discard(&mut self) {", "    fn healthy(&self) -> bool { !self.failed }\n\n    fn discard(&mut self) {\n        self.failed = true;"),
]:
    assert body.count(old) == 1
    body = body.replace(old, new)
p.write_text(s[:a] + body + s[b:])
PY

export CARGO_TARGET_DIR="$scratch/target"
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C target-feature=+crt-static"
cargo build --frozen --target x86_64-unknown-linux-gnu --release -p opendot-agent --all-features
chmod -R a+rX tools
chmod a+rx "$CARGO_TARGET_DIR/x86_64-unknown-linux-gnu/release/opendot-agent"
sh tools/ha-core-check.sh "$CARGO_TARGET_DIR/x86_64-unknown-linux-gnu/release/opendot-agent" output-failure
