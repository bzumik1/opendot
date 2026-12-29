#!/bin/sh
set -eu
usage() {
    echo "Usage: $0 [--okay-nabu] DIRECTORY" >&2
    echo "       $0 --local BUNDLE DIRECTORY" >&2
    echo "       $0 --stop DIRECTORY" >&2
    echo "       $0 --stop-provenance" >&2
    exit 2
}
scratch=
private() {
    scratch=$(mktemp -d ./.wake-word-models.XXXXXX)
    trap 'rm -rf "$scratch"' EXIT
    trap 'exit 1' HUP INT TERM
}
fetch_url() {
    if [ ! -L "$3" ] && echo "$2  $3" | sha256sum -c --status 2>/dev/null; then
        return
    fi
    rm -f "$3"
    curl -fsSL --retry 3 --proto =https --proto-redir =https --max-time 60 --max-filesize "$4" -o "$scratch/$3" "$1"
    if [ "$(wc -c < "$scratch/$3")" -gt "$4" ] || ! echo "$2  $scratch/$3" | sha256sum -c > /dev/null; then
        echo "$0: $3 does not have the pinned SHA-256 $2" >&2
        exit 1
    fi
    mv "$scratch/$3" "$3"
}
release=https://github.com/OHF-Voice/micro-wake-word/releases/download/stop
stop_sha=b5a18c4ad681a89950dfade31011e1631bdcb333e93c84519a1a63ff4f071146
stop_manifest_sha=bd13aeb1b83852649dc4fb6135cb160ff68716d14612b06f6a405342c57447aa
stop_provenance() {
    cat <<JSON
{
  "schema": 1,
  "kind": "stop",
  "source": "https://github.com/OHF-Voice/micro-wake-word/releases/tag/stop",
  "author": "Kevin Ahrendt",
  "file": "stop.tflite",
  "url": "$release/stop.tflite",
  "sha256": "$stop_sha",
  "manifest": {"url": "$release/stop.json", "sha256": "$stop_manifest_sha"},
  "license": "Apache-2.0",
  "license_basis": "The licence of the repository at the tag. The release carries no licence file of its own.",
  "modified": false,
  "training_data": "Google Speech Commands (CC BY 4.0) and synthetic speech. The negative sets that microWakeWord documents include non-commercial ones."
}
JSON
}
stop_model() {
    mkdir -p "$1"
    cd "$1"
    private
    rm -f stop-PROVENANCE.json
    fetch_url "$release/stop.tflite" "$stop_sha" stop.tflite 65536
    fetch_url "$release/stop.json" "$stop_manifest_sha" stop.json 4096
    stop_provenance > "$scratch/stop-PROVENANCE.json"
    mv "$scratch/stop-PROVENANCE.json" stop-PROVENANCE.json
    echo "wake-word-models: the stop model is Apache-2.0; the negative sets that its publisher documents include non-commercial ones. See stop-PROVENANCE.json." >&2
}
only=0
case "${1:-}" in
--local)
    [ $# -eq 3 ] || usage
    here=$(cd "$(dirname "$0")" && pwd)
    exec python3 -I "$here/wake-word-train/run.py" install "$2" "$3"
    ;;
--stop)
    [ $# -eq 2 ] || usage
    case "$2" in
    "" | -*) usage ;;
    esac
    stop_model "$2"
    exit 0
    ;;
--stop-provenance)
    [ $# -eq 1 ] || usage
    stop_provenance
    exit 0
    ;;
--okay-nabu)
    only=1
    shift
    ;;
esac
[ $# -eq 1 ] || usage
case "$1" in
"" | -*) usage ;;
esac
commit=40ff33f57f8fc6ad71a75ef085abbf742495b225
from=https://raw.githubusercontent.com/esphome/micro-wake-word-models/$commit
license_sha=c71d239df91726fc519c6eb72d318ec65820627232b2f796219e87dcf35d0ab4
notice_sha=bf6c416d88749af557faecbaf874861c6a808c5d45f4c28a2e25f9f613ce91ad
okay_nabu_sha=0689abe1912a95a3318a0d8cb2e67bad0cbcfe3e24dd6e050c75debddfb6f891
hey_jarvis_sha=21a7976add39ee24ec96c63d96b7aaa18e24d1d9824b963e451da8feb4b78b77
hey_mycroft_sha=c2a9b6ed51182db72e014781d5a4ece1929dc232a40b5b4be384f0295f0e1571
mkdir -p "$1"
cd "$1"
private
rm -f PROVENANCE.json
fetch() {
    fetch_url "$from/$1" "$2" "$3" 1048576
}
entry() {
    cat <<JSON
    {
      "name": "$1",
      "phrase": "$2",
      "file": "$1.tflite",
      "url": "$from/models/v2/$1.tflite",
      "sha256": "$3",
      "license": "Apache-2.0",
      "copyright": "2024-2026 Open Home Foundation",
      "modified": false
    }${4:-}
JSON
}
provenance() {
    cat <<JSON
{
  "schema": 1,
  "kind": "stock",
  "source": "https://github.com/esphome/micro-wake-word-models",
  "commit": "$commit",
  "license_file": {"url": "$from/LICENSE", "sha256": "$license_sha"},
  "notice_file": {"url": "$from/NOTICE", "sha256": "$notice_sha"},
  "models": [
JSON
    if [ "$only" = 1 ]; then
        entry okay_nabu "Okay Nabu" "$okay_nabu_sha"
    else
        entry okay_nabu "Okay Nabu" "$okay_nabu_sha" ,
        entry hey_jarvis "Hey Jarvis" "$hey_jarvis_sha" ,
        entry hey_mycroft "Hey Mycroft" "$hey_mycroft_sha"
    fi
    cat <<JSON
  ],
  "training_corpus": {
    "documented_non_commercial": true,
    "statement": "The publisher releases the weights under Apache-2.0. The training data the publisher documents includes WHAM!, which is licensed CC BY-NC 4.0 (non-commercial). Whether that term reaches the weights is not settled law, and OpenDot takes no position on it.",
    "basis": "The model repository does not list the corpora of each model. This list is what the publisher documents for its trainer and its precomputed negative features, a data set that is itself marked CC BY-NC 4.0.",
    "notebook": "The public training notebook says that models trained with its data should be considered as appropriate for non-commercial personal use only. That is about the data of the notebook. It does not mention the released weights.",
    "evidence": ["https://github.com/OHF-Voice/micro-wake-word", "https://github.com/OHF-Voice/micro-wake-word/blob/4665173cd35f1cff9a61e06fc427f124766c488e/notebooks/basic_training_notebook.ipynb", "https://huggingface.co/datasets/kahrendt/microwakeword"],
    "corpora": [
      {"name": "WHAM!", "license": "CC-BY-NC-4.0", "documented_non_commercial": true},
      {"name": "FSD50K", "license": "per clip: CC0-1.0, CC-BY-3.0, CC-BY-NC-3.0, CC Sampling+ 1.0", "documented_non_commercial": true},
      {"name": "FMA-medium", "license": "per track, several Creative Commons licences", "documented_non_commercial": true},
      {"name": "CHiME-6", "license": "CC-BY-SA-4.0", "documented_non_commercial": false},
      {"name": "DiPCo", "license": "CDLA-Permissive-1.0", "documented_non_commercial": false},
      {"name": "LibriSpeech", "license": "CC-BY-4.0", "documented_non_commercial": false},
      {"name": "VOiCES", "license": "CC-BY-4.0", "documented_non_commercial": false},
      {"name": "speech synthesized with Piper", "license": "depends on the voice; the public training notebook uses en_US-libritts_r-medium, which was tuned from the voice lessac (research licence)", "documented_non_commercial": null},
      {"name": "AudioSet", "license": "none for the sound, only the labels are licensed", "source": "the public training notebook", "documented_non_commercial": null},
      {"name": "MIT IR Survey", "license": "none stated", "source": "the public training notebook", "documented_non_commercial": null}
    ],
    "alternative": "tools/wake-word-models.sh --local BUNDLE DIRECTORY installs a model trained with tools/wake-word-train; see docs/wake-word-training.md"
  }
}
JSON
}
fetch LICENSE "$license_sha" LICENSE
fetch NOTICE "$notice_sha" NOTICE
fetch models/v2/okay_nabu.tflite "$okay_nabu_sha" okay_nabu.tflite
if [ "$only" = 0 ]; then
    fetch models/v2/hey_jarvis.tflite "$hey_jarvis_sha" hey_jarvis.tflite
    fetch models/v2/hey_mycroft.tflite "$hey_mycroft_sha" hey_mycroft.tflite
fi
provenance > "$scratch/PROVENANCE.json"
mv "$scratch/PROVENANCE.json" PROVENANCE.json
echo "wake-word-models: the stock models are Apache-2.0; the training data their publisher documents includes WHAM! (CC BY-NC 4.0). See PROVENANCE.json. docs/wake-word-training.md is about training a model without it; the shipped recipe does not reach its limits yet." >&2
