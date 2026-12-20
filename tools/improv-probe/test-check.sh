#!/bin/sh
set -eu
dir=$(dirname "$0")
log=${1:?}
mode=${2:?}
case $mode in
plain) other=btvirt ;;
btvirt) other=plain ;;
*) exit 1 ;;
esac
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
file=$work/log
count=0
sh "$dir/check.sh" "$log" "$mode"
reject() {
    if cmp -s "$log" "$file"; then
        echo "mutation changed nothing: $1" >&2
        exit 1
    fi
    if sh "$dir/check.sh" "$file" "$mode" >/dev/null 2>&1; then
        echo "accepted altered report: $1" >&2
        exit 1
    fi
    count=$((count + 1))
}
cp "$log" "$file"
if sh "$dir/check.sh" "$file" "$other" >/dev/null 2>&1; then
    echo "accepted wrong mode: $other" >&2
    exit 1
fi
count=$((count + 1))
if sh "$dir/check.sh" "$work/missing" "$mode" >/dev/null 2>&1 || sh "$dir/check.sh" "$work" "$mode" >/dev/null 2>&1; then
    echo "accepted unreadable log" >&2
    exit 1
fi
count=$((count + 1))
: >"$file"
reject empty
lines=$(grep -nE '^(IMPROV|reboot:)' "$log" | cut -d: -f1)
prev=
for n in $lines; do
    sed "${n}d" "$log" >"$file"
    reject "missing line $n"
    sed "${n}p" "$log" >"$file"
    reject "duplicate line $n"
    { cat "$log"; sed -n "${n}p" "$log"; } >"$file"
    reject "appended duplicate of line $n"
    sed "${n}s/.\$//" "$log" >"$file"
    reject "truncated line $n"
    sed "${n}s/^/x /" "$log" >"$file"
    reject "prefixed line $n"
    if [ -n "$prev" ]; then
        awk -v a="$prev" -v b="$n" '
            NR == FNR { if (FNR == a) first = $0; if (FNR == b) second = $0; next }
            FNR == a { print second; next }
            FNR == b { print first; next }
            { print }
        ' "$log" "$log" >"$file"
        reject "reordered lines $prev and $n"
    fi
    prev=$n
done
for n in $(grep -nE '^IMPROV' "$log" | cut -d: -f1); do
    sed "${n}s/=[0-9]/=7/" "$log" >"$file"
    reject "changed first value on line $n"
done
if [ "$mode" = btvirt ]; then
    for change in \
        GATT:services=3:services=2 GATT:characteristics=5:characteristics=4 GATT:read=1:read=0 \
        GATT:subscribed=3:subscribed=2 GATT:refused=1:refused=0 GATT:authorized=1:authorized=0 \
        GATT:provisioning=1:provisioning=0 GATT:persisted=1:persisted=0 GATT:result=1:result=0 \
        GATT:closed=1:closed=0 GATT:restored=1:restored=0 GATT:leaked=0:leaked=1 \
        WIFI:trial=1:trial=0 WIFI:lease=1:lease=0 WIFI:withheld=1:withheld=0 WIFI:published=2:published=1 \
        WIFI:previous=1:previous=0 WIFI:markers=0:markers=1 WIFI:deconfig=1:deconfig=0 \
        WIFI:iface=0:iface=1 WIFI:readonly=1:readonly=0
    do
        section=${change%%:*}
        rest=${change#*:}
        old=${rest%%:*}
        new=${rest#*:}
        sed "/^IMPROV-$section /s/ $old/ $new/" "$log" >"$file"
        reject "$section field $old"
    done
fi
for marker in \
    'IMPROV-FAIL x' 'Kernel panic - not syncing: x' 'BUG: x' 'WARNING: x' \
    "thread 'main' panicked at src/main.rs:1:1:" 'IMPROV-EXTRA x=1' 'IMPROV-PASS' 'reboot: Power down'
do
    { echo "$marker"; cat "$log"; } >"$file"
    reject "leading marker $marker"
    awk -v m="$marker" '{ print } NR == 1 { print m }' "$log" >"$file"
    reject "inserted marker $marker"
    awk -v m="$marker" 'NR == 1 { print m $0; next } { print }' "$log" >"$file"
    reject "inline marker $marker"
    { cat "$log"; echo "$marker"; } >"$file"
    reject "trailing marker $marker"
done
echo "Rejected $count altered IMPROV reports"
