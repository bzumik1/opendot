#!/bin/sh
set -eu
only=0
if [ "${1:-}" = --okay-nabu ]; then
    only=1
    shift
fi
[ $# -eq 1 ] || { echo "Usage: $0 [--okay-nabu] DIRECTORY" >&2; exit 2; }
commit=40ff33f57f8fc6ad71a75ef085abbf742495b225
from=https://raw.githubusercontent.com/esphome/micro-wake-word-models/$commit
mkdir -p "$1"
cd "$1"
fetch() {
    if ! echo "$2  $3" | sha256sum -c --status 2>/dev/null; then
        curl -fsSL --proto =https --max-time 60 --max-filesize 1048576 -o "$3" "$from/$1"
        echo "$2  $3" | sha256sum -c
    fi
}
fetch LICENSE c71d239df91726fc519c6eb72d318ec65820627232b2f796219e87dcf35d0ab4 LICENSE
fetch models/v2/okay_nabu.tflite 0689abe1912a95a3318a0d8cb2e67bad0cbcfe3e24dd6e050c75debddfb6f891 okay_nabu.tflite
[ "$only" = 0 ] || exit 0
fetch models/v2/hey_jarvis.tflite 21a7976add39ee24ec96c63d96b7aaa18e24d1d9824b963e451da8feb4b78b77 hey_jarvis.tflite
fetch models/v2/hey_mycroft.tflite c2a9b6ed51182db72e014781d5a4ece1929dc232a40b5b4be384f0295f0e1571 hey_mycroft.tflite
