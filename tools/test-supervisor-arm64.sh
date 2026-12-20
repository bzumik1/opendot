#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cargo test --locked -p opendot-bootctl --test supervisor --no-run --message-format=json-render-diagnostics >"$work/build.json"
binary=$(jq -ser '[.[] | select(.target.name? == "supervisor") | .executable | strings] | if length == 1 then .[0] else error("expected one supervisor test") end' "$work/build.json")
cat >"$work/cc" <<'WRAPPER'
#!/bin/sh
set -eu
out=
for arg do
    if [ "$out" = -o ]; then
        out=$arg
        break
    fi
    if [ "$arg" = -o ]; then out=-o; fi
done
test -n "$out" && test "$out" != -o || exit 2
aarch64-linux-gnu-gcc -static "$@"
mv "$out" "$out.arm64"
printf '%s\n' '#!/bin/sh' 'exec qemu-aarch64 "$0.arm64" "$@"' >"$out"
chmod 755 "$out"
WRAPPER
chmod +x "$work/cc"
CC="$work/cc" "$binary" --test-threads=1 \
    refused_reboot a_router_outage a_restored_network a_committed_boot_that_stays_offline \
    the_last_moment_before_the_deadline a_confirmation_seen_at_the_deadline \
    only_an_empty_single_link reports_go_only_to_a_tmpfs the_marker_cannot_arrive \
    a_confirmed_trial_is_committed a_committed_boot_reports_health >"$work/tests.log" 2>&1 || {
    cat "$work/tests.log" >&2
    exit 1
}
cat "$work/tests.log"
grep -q '^test result: ok. 11 passed; 0 failed;' "$work/tests.log"
