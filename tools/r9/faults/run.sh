#!/bin/bash
set -uo pipefail
D=agent/src/announce/deck.rs J=agent/src/announce/rejoin.rs
T=announce::deck::tests::rejoin
F="--features announce-https,speaker-output"
once() { perl -0pi -e 'my $n = s/$ENV{A}/$ENV{B}/; END { exit($n == 1 ? 0 : 9) }' "$1" || { echo "fault not placed"; exit 1; }; }
try() {
  cargo test --locked -q -p opendot-agent $F --bin opendot-agent --no-run > build.log 2>&1 || { echo "$1: BUILD FAILED"; tail -20 build.log; git checkout -q -- $D $J; return; }
  for t in a_long_file_that_becomes_slow_on_the_way_goes_on_from_there a_silent_source_is_not_given_up_while_its_sound_lasts a_file_plays_on_from_a_full_queue_while_a_silent_source_is_asked_again; do
    out=$(cargo test --locked -p opendot-agent $F --bin opendot-agent -- --exact $T::$t 2>&1)
    echo "$1 | $t | $(grep -oE 'test result: [A-Za-z]+\. [0-9]+ passed; [0-9]+ failed' <<< "$out" | tail -1)"
    grep -A3 "^thread.*panicked" <<< "$out" | sed 's/^/    /'
  done
  git checkout -q -- $D $J
}
try "no fault"
cp tools/r9/faults/old-deck.rs.txt $D
try "deck.rs of 3d705c35"
A='let patience = limits\.stall \+ self\.spare\(format, heard\);' B='let patience = limits.stall;' once $D
try "no longer limit"
A='waiting\.min\(room\)' B='waiting' once $D
perl -pi -e 's/let room = /let _room = /' $D
try "longer limit without the free room"
A='\s*Skipped::Live\(far\) if [^\n]*' B='' once $J
try "a long slow file begins again"
git diff --quiet -- agent && echo "sources clean"
for turn in $(seq 1 20); do
  loops=(); for n in $(seq $(nproc)); do (while :; do :; done) & loops+=($!); done
  out=$(cargo test --locked -p opendot-agent $F --bin opendot-agent -- $T::a_long_file $T::a_silent_source $T::a_file_plays_on 2>&1)
  kill "${loops[@]}"
  echo "loaded turn $turn | $(grep -E '^test result' <<< "$out" | tail -1)"; grep -A3 "^thread.*panicked" <<< "$out"
done 2>/dev/null
