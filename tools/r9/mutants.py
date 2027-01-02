import pathlib
import re
import subprocess
import sys

D, R, W = "agent/src/announce/deck.rs", "agent/src/announce/rejoin.rs", "agent/src/wav.rs"
STALL = "if !(self.cut || refusal == Refusal::Stalled) || self.place.replace(place) == Some(place) {"
S, H, A, L, C, N = "agent/src/speaker.rs", "agent/src/http_source.rs", "agent/src/alsa.rs", "agent/src/dl2.rs", "agent/src/pcm.rs", "agent/src/announce.rs"
SETS = {
    "fill-silence": {
        "never-fills": [(S, "            .is_some_and(|stream| stream.sink.runs_out(LOW_FRAMES, resumed))", "            .is_some_and(|stream| false && stream.sink.runs_out(LOW_FRAMES, resumed))")],
        "fills-too-late": [(S, "const LOW_FRAMES: u64 = 2_880;", "const LOW_FRAMES: u64 = 96;")],
        "fills-too-early": [(S, "const LOW_FRAMES: u64 = 2_880;", "const LOW_FRAMES: u64 = 7_600;")],
        "pieces-of-a-second": [(S, "const FILL_FRAMES: u64 = 1_920;", "const FILL_FRAMES: u64 = 96_000;")],
        "silence-without-a-fade": [(S, "let left = EDGE_FRAMES.saturating_sub(frame + 1);", "let left = EDGE_FRAMES.saturating_sub(frame + 1) * 0;")],
        "fade-starts-again": [(S, "        self.faded += FILL_FRAMES;\n", "        self.faded = 0;\n")],
        "sound-comes-back-hard": [(S, "            self.rising = Some(0);", "            self.rising = Some(EDGE_FRAMES - 1);")],
        "gap-counts-at-the-first-sample": [(S, "                if self.rising.is_none() {\n", "                if done == 1 {\n")],
        "no-limit-for-silence": [(S, "if self.silence.balance >= QUIET_FRAMES {", "if self.silence.balance == u64::MAX {")],
        "limit-of-two-seconds": [(S, "const QUIET_FRAMES: u64 = 20 * 96_000;", "const QUIET_FRAMES: u64 = 2 * 96_000;")],
        "sound-does-not-count-against-silence": [(S, "            self.balance = self.balance.saturating_sub(1);\n", "")],
        "one-sample-clears-the-silence": [(S, "            self.balance = self.balance.saturating_sub(1);\n", "            self.balance = 0;\n")],
        "fills-after-the-switch-off": [(S, "        if self.latched {\n            return false;\n        }\n        let resumed", "        let resumed")],
        "silence-goes-around-the-voicing": [(S, "        let pcm = self.silence.piece();\n        self.shaped(pcm, cancel)", "        let pcm = self.silence.piece();\n        self.stream.as_mut().unwrap().sink.write(&pcm, cancel)")],
        "long-end-after-silence": [(S, "if stream.sink.holds_less(silent) {", "if false && stream.sink.holds_less(silent) {")],
        "always-a-short-end": [(S, "if stream.sink.holds_less(silent) {", "if stream.sink.holds_less(silent.max(7_681)) {")],
        "a-line-for-every-gap": [(S, "const GAP_LINES: u32 = 8;", "const GAP_LINES: u32 = 8_000;")],
        "no-total": [(S, "        if total > 0 {\n", "        if total > u64::MAX - 1 {\n")],
        "no-silence-after-a-restart": [(A, "State::Prepared => resumed,", "State::Prepared => false && resumed,")],
        "silence-before-the-start": [(A, "State::Prepared => resumed,", "State::Prepared => resumed | true,")],
        "an-underrun-stays": [(A, "                State::Xrun => true,\n", "                State::Xrun => false,\n")],
        "stall-limit-starts-again": [(H, "let began = *self.waiting.get_or_insert_with(Instant::now);", "let began = *self.waiting.insert(Instant::now());")],
        "stall-limit-never-starts-again": [(H, "                    self.waiting = None;\n", "")],
        "silent-between-chunks-is-not-told": [(H, "                    self.wire.ready()?;\n", "")],
        "told-inside-a-chunk-line": [(H, "if self.start == self.end && self.fill(false)? == 0 {", "if self.start == self.end && self.fill(self.tells)? == 0 {")],
        "part-of-a-frame-is-lost": [(W, "                        self.carry = std::mem::take(&mut self.filled);\n", "")],
        "media-does-not-fill": [(D, "if open && silent && !sink.keep(cancel) {", "if open && silent && false && !sink.keep(cancel) {")],
        "media-goes-on-after-the-limit": [(D, "if open && silent && !sink.keep(cancel) {", "if open && silent && !sink.keep(cancel) && !sink.healthy() {")],
        "answers-do-not-fill": [(N, "                        if !sink.keep(cancel) {", "                        if false && !sink.keep(cancel) {")],
        "answers-go-on-after-the-limit": [(N, "                        if !sink.keep(cancel) {", "                        if !sink.keep(cancel) && !sink.healthy() {")],
        "resampler-does-not-pass-it-on": [(L, "        self.sink.keep(cancel)\n", "        let _ = cancel;\n        true\n")],
        "box-does-not-pass-it-on": [(C, "        (**self).keep(cancel)\n", "        let _ = cancel;\n        true\n")],
    },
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
            done = subprocess.run([*TEST, "--", *(["announce::", "wav::"] if chosen != "fill-silence" else ["silence", "speaker", "wav::", "http_source", "alsa", "dl2", "silent"])], capture_output=True, text=True, timeout=150)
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
