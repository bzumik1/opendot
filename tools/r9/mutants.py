import pathlib
import re
import subprocess
import sys

D, R, W = "agent/src/announce/deck.rs", "agent/src/announce/rejoin.rs", "agent/src/wav.rs"
STALL = "if !(self.cut || refusal == Refusal::Stalled) || self.place.replace(place) == Some(place) {"
SETS = {
    "read-ahead": {
        "one-block-again": [(D, "const BLOCKS_AHEAD: usize = 320;", "const BLOCKS_AHEAD: usize = 1;")],
        "a-shorter-queue": [(D, "const BLOCKS_AHEAD: usize = 320;", "const BLOCKS_AHEAD: usize = 256;")],
        "twice-the-queue": [(D, "const BLOCKS_AHEAD: usize = 320;", "const BLOCKS_AHEAD: usize = 640;")],
        "no-limit": [(D, "const BLOCKS_AHEAD: usize = 320;", "const BLOCKS_AHEAD: usize = 1 << 16;")],
        "blocks-of-any-size": [(D, "decoder.next_part(BLOCK_BYTES - block.len())", "decoder.next_part(BLOCK_BYTES)")],
        "asks-before-the-last-sound": [(D, "                && self.all_heard()\n", "")],
        "does-not-wait-for-the-answer": [(D, "self.sender.send(Event::Heard(sender)).is_ok() && heard.recv().is_ok()", "self.sender.send(Event::Heard(sender)).is_ok() && heard.try_recv().is_ok_and(|()| true) | true")],
        "looks-at-the-queue-too-early": [(D, "                && self.all_heard()\n                && self.shared.lock().deck.alone()\n", "                && self.shared.lock().deck.alone()\n                && self.all_heard()\n")],
        "never-says-heard": [(D, "                let _ = sender.send(());\n", "                drop(sender);\n")],
        "waits-for-ever": [(D, "                let _ = sender.send(());\n", "                std::mem::forget(sender);\n")],
        "part-ignores-the-limit": [(W, "let capacity = longest - longest % frame;", "let capacity = BLOCK_BYTES - BLOCK_BYTES % frame;")],
        "part-splits-a-frame": [(W, "let capacity = longest - longest % frame;", "let capacity = longest;")],
        "block-is-a-short-part": [(W, "        self.next_part(BLOCK_BYTES)\n", "        self.next_part(2)\n")],
        "queue-survives-the-stop": [(D, "        self.events = None;\n        if let Some(thread)", "        if let Some(thread)")],
    },
    "proxy-pause": {
        "no-rest": [(D, "                returns.rested(heard);\n", "")],
        "always-a-rest": [(D, "if offered.elapsed() >= self.desk.pace.rested {", "if offered.elapsed() >= Duration::ZERO {")],
        "rest-of-an-hour": [(D, "            rested: Duration::from_secs(30),\n", "            rested: Duration::from_secs(3600),\n")],
        "rest-before-the-block": [(D, "            let offered = Instant::now();\n            if !block.is_empty() && self.sender.send(Event::Block(block)).is_err() {\n                return Ok(());\n            }\n", "            if !block.is_empty() && self.sender.send(Event::Block(block)).is_err() {\n                return Ok(());\n            }\n            let offered = Instant::now();\n")],
        "only-io": [(R, "matches!(refusal, Refusal::Io | Refusal::BadResponse)", "matches!(refusal, Refusal::Io)")],
        "only-bad-response": [(R, "matches!(refusal, Refusal::Io | Refusal::BadResponse)", "matches!(refusal, Refusal::BadResponse)")],
        "any-refusal": [(R, "let cut = matches!(refusal, Refusal::Io | Refusal::BadResponse);", "let cut = true;")],
        "rest-stays": [(R, "self.rested.take();", "self.rested;")],
        "any-time-after": [(R, "rested.is_some_and(|rest| heard - rest <= bytes_in(format, STEADY))", "rested.is_some()")],
        "half-the-time-after": [(R, "rested.is_some_and(|rest| heard - rest <= bytes_in(format, STEADY))", "rested.is_some_and(|rest| heard - rest <= bytes_in(format, STEADY) / 2)")],
        "early-end-is-asked-on": [(R, "refusal == Refusal::Cancelled || cut && self.cut", "refusal == Refusal::Cancelled")],
        "silence-then-cut-ends": [(R, "refusal == Refusal::Cancelled || cut && self.cut", "refusal == Refusal::Cancelled || cut")],
        "cut-is-remembered-too-long": [(R, "        self.cut = cut && rested", "        self.cut = self.cut || cut && rested")],
        "every-cut": [(R, STALL, "if !(cut || refusal == Refusal::Stalled) || self.place.replace(place) == Some(place) {")],
        "stall-needs-a-rest": [(R, STALL, "if !self.cut || self.place.replace(place) == Some(place) {")],
        "cut-without-the-place": [(R, "            Some((before, since)) if before == heard => {", "            Some((before, since)) if before == heard && !self.cut => {")],
    },
}
TEST = ["cargo", "test", "--locked", "-p", "opendot-agent", "--features", "announce-https,speaker-output", "--bin", "opendot-agent"]
chosen, part, parts = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
plan = {"none": []} | {name: change for index, (name, change) in enumerate(SETS[chosen].items()) if index % parts == part}
failed = False
for name, changes in plan.items():
    kept = {path: pathlib.Path(path).read_text() for path, _, _ in changes}
    for path, old, new in changes:
        text = pathlib.Path(path).read_text()
        assert text.count(old) == 1, (name, text.count(old), old)
        pathlib.Path(path).write_text(text.replace(old, new))
    built = subprocess.run([*TEST, "--no-run"], capture_output=True, text=True)
    if built.returncode:
        failed = True
        print(built.stderr[-3000:], f"BAD  {name}: does not compile", flush=True)
    else:
        try:
            done = subprocess.run([*TEST, "--", "announce::", "wav::"], capture_output=True, text=True, timeout=150)
            out, code = done.stdout, done.returncode
        except subprocess.TimeoutExpired as error:
            out, code = (error.stdout or b"").decode(), "timeout"
        bad = sorted(set(re.findall(r"^test (\S+) \.\.\. FAILED", out, re.M)))
        good = (code == 0) == (name == "none")
        failed |= not good
        print(f"{'ok  ' if good else 'BAD '} {name}: exit {code}, {len(bad)} failed", *bad[:6], sep="\n      ", flush=True)
        if name == "none" and not good:
            print(out[-3000:])
    for path, text in kept.items():
        pathlib.Path(path).write_text(text)
raise SystemExit(failed)
