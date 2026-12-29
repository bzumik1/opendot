#!/bin/sh
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
CHECK=$ROOT/tools/check-wake-word-image.sh
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
checks=0
failures=0
MODELS=usr/share/opendot/wake-word
NOTICES=usr/share/licenses/opendot-agent
check() {
    checks=$((checks + 1))
    if eval "$1"; then
        echo "ok   $2"
    else
        failures=$((failures + 1))
        echo "FAIL $2"
        cat "$WORK/out"
    fi
}
image() {
    root=$WORK/root$checks
    mkdir -p "$root/$MODELS" "$root/$NOTICES" "$root/usr/bin"
    printf 'synthetic %s\n' "$1" > "$root/$MODELS/$1.tflite"
    sha=$(sha256sum < "$root/$MODELS/$1.tflite" | cut -d' ' -f1)
    echo licence > "$root/$NOTICES/$1-LICENSE"
    echo notice > "$root/$NOTICES/$1-NOTICE"
    printf '{\n"kind": "%s",\n"sha256": "%s",\n"non_commercial": %s\n}\n' "$2" "$sha" "$3" > "$root/$NOTICES/$1-PROVENANCE.json"
    printf 'agent\0%s\0' "$sha" > "$root/usr/bin/opendot-agent-satellite"
    chmod 644 "$root/$MODELS/$1.tflite" "$root/$NOTICES"/*
}
run() {
    sh "$CHECK" "$root" "$1" > "$WORK/out" 2>&1
}
refused() {
    ! run "$1" && grep -Fq "$2" "$WORK/out"
}
image local local false
check 'run local' "a complete local model passes"
check 'refused stock "unexpected $MODELS/local.tflite"' "a local model does not pass as the stock one"
check 'refused none "unexpected $MODELS/local.tflite"' "an image without the satellite holds no model"
image local local true
check 'refused local "names a non-commercial corpus"' "a local model with a non-commercial corpus is refused"
image local stock false
check 'refused local "not of the kind local"' "the provenance kind must match"
image local local false
printf 'agent\n' > "$root/usr/bin/opendot-agent-satellite"
check 'refused local "does not accept the installed model"' "the agent must carry the hash of the model"
image local local false
echo changed > "$root/$MODELS/local.tflite"
check 'refused local "does not name the installed model"' "a changed model is refused"
image local local false
echo more > "$root/$MODELS/extra.tflite"
check 'refused local "unexpected files"' "a second model is refused"
image local local false
chmod 600 "$root/$NOTICES/local-NOTICE"
check 'refused local "wrong type, size or mode for $NOTICES/local-NOTICE"' "a notice with another mode is refused"
image local local false
: > "$root/$NOTICES/local-NOTICE"
check 'refused local "wrong type, size or mode for $NOTICES/local-NOTICE"' "an empty notice is refused"
image local local false
ln -sf local-LICENSE "$root/$NOTICES/local-NOTICE"
check 'refused local "wrong type, size or mode for $NOTICES/local-NOTICE"' "a notice that is a link is refused"
image okay_nabu stock true
check 'refused stock "wrong wake word model"' "a model that is not the pinned stock one is refused"
image okay_nabu stock true
echo local > "$root/$NOTICES/local-PROVENANCE.json"
check 'refused stock "unexpected $NOTICES/local-PROVENANCE.json"' "stock and local files do not mix"
root=$WORK/empty
mkdir -p "$root/usr"
check 'run none' "an image without a model passes as none"
check 'refused stock "wrong type, size or mode"' "a missing stock model is refused"
check 'refused other "must be none, stock or local"' "another kind is refused"
STOP=usr/share/opendot/stop-word/stop.tflite
STOP_SHA=b5a18c4ad681a89950dfade31011e1631bdcb333e93c84519a1a63ff4f071146
STOP_MANIFEST_SHA=bd13aeb1b83852649dc4fb6135cb160ff68716d14612b06f6a405342c57447aa
stop_provenance() {
    printf '{\n"sha256": "%s",\n"manifest": {"url": "x/stop.json", "sha256": "%s"}\n}\n' "$1" "$2" > "$root/$NOTICES/stop-PROVENANCE.json"
}
stop_image() {
    image okay_nabu stock true
    mkdir -p "$root/${STOP%/*}"
    echo synthetic > "$root/$STOP"
    stop_provenance "$STOP_SHA" "$STOP_MANIFEST_SHA"
    chmod 644 "$root/$STOP" "$root/$NOTICES/stop-PROVENANCE.json"
}
stop_image
check 'refused stock "wrong stop model"' "a stop model that is not the pinned one is refused"
check 'refused none "unexpected $STOP"' "an image without the satellite holds no stop model"
stop_provenance "$STOP_MANIFEST_SHA" "$STOP_MANIFEST_SHA"
check 'refused stock "does not name the pinned stop model and manifest"' "a stop provenance with another model hash is refused"
stop_provenance "$STOP_SHA" "$STOP_SHA"
check 'refused stock "does not name the pinned stop model and manifest"' "a stop provenance with another manifest hash is refused"
rm "$root/$NOTICES/stop-PROVENANCE.json"
check 'refused stock "wrong type, size or mode for $NOTICES/stop-PROVENANCE.json"' "a stop model without its provenance is refused"
stop_image
chmod 600 "$root/$STOP"
check 'refused stock "wrong type, size or mode for $STOP"' "a stop model with another mode is refused"
stop_image
rm "$root/$STOP"
check 'refused stock "unexpected $NOTICES/stop-PROVENANCE.json"' "a stop provenance without the model is refused"
if [ -s "${OPENDOT_TEST_STOP_MODEL:-}" ]; then
    image local local false
    mkdir -p "$root/${STOP%/*}"
    cp "$OPENDOT_TEST_STOP_MODEL" "$root/$STOP"
    stop_provenance "$STOP_SHA" "$STOP_MANIFEST_SHA"
    chmod 644 "$root/$STOP" "$root/$NOTICES/stop-PROVENANCE.json"
    check 'run local' "the pinned stop model passes beside the wake word model"
fi
mkdir "$WORK/repo"
git -C "$WORK/repo" init -q
echo text > "$WORK/repo/readme"
check 'python3 -I "$ROOT/tools/check-model-files.py" "$WORK/repo" > "$WORK/out" 2>&1' "a repository without weights passes"
printf 'xxxxTFL3xxxxxxxx' > "$WORK/repo/innocent"
check '! python3 -I "$ROOT/tools/check-model-files.py" "$WORK/repo" > "$WORK/out" 2>&1 && grep -q "innocent is a TensorFlow Lite model" "$WORK/out"' "a renamed model is found"
printf 'x' > "$WORK/repo/innocent"
printf 'x' > "$WORK/repo/a.WAV"
check '! python3 -I "$ROOT/tools/check-model-files.py" "$WORK/repo" > "$WORK/out" 2>&1 && grep -q "a.WAV has the suffix" "$WORK/out"' "audio is found by its suffix"
echo "$checks checks, $failures failures"
[ "$failures" -eq 0 ]
