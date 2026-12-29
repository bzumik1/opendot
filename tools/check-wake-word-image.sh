#!/bin/sh
set -eu
export LC_ALL=C
fail() {
    echo "check-wake-word-image: $*" >&2
    exit 1
}
if [ $# -ne 2 ]; then
    echo "Usage: $0 ROOT none|stock|local" >&2
    exit 2
fi
root=$1
models=usr/share/opendot/wake-word
notices=usr/share/licenses/opendot-agent
agent=usr/bin/opendot-agent-satellite
files() {
    echo "$models/$1.tflite $notices/$1-LICENSE $notices/$1-NOTICE $notices/$1-PROVENANCE.json"
}
absent() {
    for f in "$@"; do
        if [ -e "$root/$f" ] || [ -L "$root/$f" ]; then fail "unexpected $f"; fi
    done
}
digest() {
    sha256sum < "$root/$1" | cut -d' ' -f1
}
stop=usr/share/opendot/stop-word/stop.tflite
stop_provenance=$notices/stop-PROVENANCE.json
if [ -e "$root/$stop" ] || [ -L "$root/$stop" ]; then
    [ "$2" != none ] || fail "unexpected $stop"
    for f in "$stop" "$stop_provenance"; do
        [ ! -L "$root/$f" ] && [ -f "$root/$f" ] && [ -s "$root/$f" ] &&
            [ "$(stat -c %a "$root/$f")" = 644 ] || fail "wrong type, size or mode for $f"
    done
    stop_sha=b5a18c4ad681a89950dfade31011e1631bdcb333e93c84519a1a63ff4f071146
    stop_manifest_sha=bd13aeb1b83852649dc4fb6135cb160ff68716d14612b06f6a405342c57447aa
    for line in "\"sha256\": \"$stop_sha\"" "stop.json\", \"sha256\": \"$stop_manifest_sha\""; do
        grep -Fq "$line" "$root/$stop_provenance" || fail "the provenance does not name the pinned stop model and manifest"
    done
    [ "$(digest "$stop")" = "$stop_sha" ] || fail "wrong stop model"
else
    absent "$stop_provenance"
fi
case "$2" in
none)
    # shellcheck disable=SC2046
    absent $(files okay_nabu) $(files local) "$models"
    exit 0
    ;;
stock)
    name=okay_nabu
    other=local
    ;;
local)
    name=local
    other=okay_nabu
    ;;
*) fail "the second argument must be none, stock or local" ;;
esac
# shellcheck disable=SC2046
absent $(files "$other")
for f in $(files "$name"); do
    [ ! -L "$root/$f" ] && [ -f "$root/$f" ] && [ -s "$root/$f" ] &&
        [ "$(stat -c %a "$root/$f")" = 644 ] || fail "wrong type, size or mode for $f"
done
[ "$(find "$root/usr/share/opendot" ! -type d ! -path "$root/$stop" | wc -l | tr -d ' ')" = 1 ] || fail "unexpected files under usr/share/opendot"
model=$(digest "$models/$name.tflite")
provenance=$root/$notices/$name-PROVENANCE.json
grep -Fq "\"sha256\": \"$model\"" "$provenance" || fail "the provenance does not name the installed model"
grep -Fq "\"kind\": \"$2\"" "$provenance" || fail "the provenance is not of the kind $2"
if [ "$2" = stock ]; then
    [ "$model" = 0689abe1912a95a3318a0d8cb2e67bad0cbcfe3e24dd6e050c75debddfb6f891 ] || fail "wrong wake word model"
    [ "$(digest "$notices/$name-LICENSE")" = c71d239df91726fc519c6eb72d318ec65820627232b2f796219e87dcf35d0ab4 ] || fail "wrong wake word model licence"
    [ "$(digest "$notices/$name-NOTICE")" = bf6c416d88749af557faecbaf874861c6a808c5d45f4c28a2e25f9f613ce91ad ] || fail "wrong wake word model notice"
    for text in github.com/esphome/micro-wake-word-models 40ff33f57f8fc6ad71a75ef085abbf742495b225 'Open Home Foundation' '"license": "Apache-2.0"' '"modified": false' 'WHAM!' CC-BY-NC-4.0; do
        grep -Fq "$text" "$provenance" || fail "the provenance lacks $text"
    done
else
    if grep -Fq '"non_commercial": true' "$provenance"; then fail "the local model names a non-commercial corpus"; fi
    grep -Fq '"non_commercial": false' "$provenance" || fail "the provenance does not state the corpus terms"
fi
[ -f "$root/$agent" ] || fail "missing $agent"
grep -aFq "$model" "$root/$agent" || fail "the satellite agent does not accept the installed model"
