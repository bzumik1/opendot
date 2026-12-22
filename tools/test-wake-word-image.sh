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
