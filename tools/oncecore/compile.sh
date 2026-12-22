# shellcheck shell=bash
set -euo pipefail
[[ $PWD != *[,:]* && $(stat -c %a .) == 700 && $PWD == /*/oncecore.???????? && $(pwd -P) == "$PWD" && $TMPDIR == "$PWD" ]]
out=$PWD/fixture
cd build
[[ $(pwd -P) == "$TMPDIR/build" ]]
export LIBRARY_PATH=$out RUSTFLAGS="--cfg opendot_ul9"
ln -s "$(cc -print-file-name=libasound.so.2)" "$out/libasound.so"
sed -i 's/^#define REQUEST_MS 700$/#define REQUEST_MS 60000/;s/^#define ACTIVE_MS 800$/#define ACTIVE_MS 150000/;s/^#define GRANT_MS 200$/#define GRANT_MS 2000/' tools/ul9-assist.c
sed -i 's/alarm(12)/alarm(225)/; /int ready =/a\    bad |= !ready || strstr(strstr(diag, "Speak now.") + 10, "Speak now.") != NULL;' tools/ul9-e2e.c
sed -i '/    writes_of(events, writes);/a\    if (!strcmp(argv[1], "occupied")) return rc != 11 || child != 1 || fk.writes || *writes || posted || strstr(diag, "Speak now.");' tools/ul9-e2e.c
for name in 'REQUEST_MS 60000' 'ACTIVE_MS 150000' 'GRANT_MS 2000'; do
    [[ $(grep -Fxc "#define $name" tools/ul9-assist.c) == 2 ]]
done
grep -Fq 'if (!strcmp(argv[1], "occupied"))' tools/ul9-e2e.c
grep -Fq 'bad |= !ready' tools/ul9-e2e.c
cc -static -O2 tools/ul9-e2e.c -o "$out/check"
sed -i '/^    pub(in crate::live_voice) fn e2e(/,/^    }$/c\    include!("../../../tools/oncecore/drive.rs");' agent/src/live_voice/demand.rs
echo 'include!("../../../../../tools/oncecore/tap.rs");' >>agent/src/live_voice/demand/tests/period.rs
cat >>agent/Cargo.toml <<'TARGET'

[[test]]
name = "assist-e2e"
path = "src/main.rs"
harness = false
required-features = ["ul9-button"]
TARGET
cargo rustc --offline --locked -j1 -p opendot-agent --features ul9-button --profile test --test assist-e2e -- \
    -C link-arg=-Wl,--dynamic-linker=/fixture/ld-linux-x86-64.so.2 -C link-arg=-Wl,-rpath,/fixture
set -- target/debug/deps/assist_e2e-*
for file do
    if [[ -x $file ]]; then install -m700 "$file" "$out/agent"; fi
done
rm "$out/libasound.so"
for lib in ld-linux-x86-64.so.2 libc.so.6 libgcc_s.so.1 libasound.so.2 libm.so.6; do
    cp -L "/lib/x86_64-linux-gnu/$lib" "$out/"
done
readelf -l "$out/agent" | grep '/fixture/ld-linux' >/dev/null
