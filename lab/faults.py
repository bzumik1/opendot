import pathlib, subprocess, sys

A = "agent/src/announce.rs"
V = "agent/src/voice.rs"
dismiss = """        if self.dismiss(Dismissal::WakeWord) {
            return Err(Refused::Dismissed);
        }
"""
claim = """            if !self.claim_speech(generation) {
                return Err(Refused::Outdated);
            }
        }
"""
faults = {
    "waiting accepts drained of any job": [(A, "self.drained == Some(job.id)", "job.id > 0 && self.drained.is_some()")],
    "hearing ignores running workers": [(A, "\n            && self.shared.workers.load(Ordering::SeqCst) == 0;\n        (waiting || quiet)", ";\n        (waiting || quiet)")],
    "hearing ignores plain media": [(A, "\n            && !state.deck.sounding\n            && self.shared.workers", "\n            && self.shared.workers")],
    "claim does not cancel the job": [(A, "            self.shared.take(&mut state, |_| true, Outcome::Interrupted);\n        }\n        claimed", "        }\n        claimed")],
    "claim drops the job without cancelling it": [(A, "self.shared.take(&mut state, |_| true, Outcome::Interrupted);\n        }\n        claimed", "state.current = None;\n            state.speaking = false;\n            self.shared.publish(&state);\n        }\n        claimed")],
    "claim ignores the generation": [(A, "let claimed = state.next_id == generation && state.waiting();", "let claimed = state.waiting();")],
    "claim ignores waiting": [(A, "let claimed = state.next_id == generation && state.waiting();", "let claimed = state.next_id == generation;")],
    "dismiss after the claim": [(V, dismiss, ""), (V, claim, claim + dismiss)],
}
command = ["cargo", "test", "--locked", "-p", "opendot-agent", "--all-features", "answers::waiting"]
T = "agent/src/timers.rs"
M = "agent/src/main.rs"
wide = command[:-1] + ["--", "--include-ignored", "alarm", "answers::waiting", "a_live_command", "timers::tests", "speech_does_not"]
rules = {
    "rule of 5255dcc0": [
        (T, "now >= self.held + ALARM_WAIT || now >= self.due + INSIST || quiet >= SILENCE_LIMIT", "let _ = quiet;\n        now >= self.due + ALARM_WAIT"),
        (T, "Some(melody.held + ALARM_WAIT),", "Some(melody.since + ALARM_WAIT),"),
    ],
    "silent messages move H": [(T, "Speech::Silent(_) => false,", "Speech::Silent(_) => true,")],
    "responding moves H": [(V, "inner.reserved() || matches!(inner.phase, Phase::AwaitingEnd { .. })\n", "inner.reserved() || inner.responding || matches!(inner.phase, Phase::AwaitingEnd { .. })\n")],
    "1 no try at the end of the 5 s": [(T, "silent.map(|left| now + left),", "silent.map(|_| now),")],
    "1 speech may sound after the deadline": [(A, "if state.overdue(Instant::now()) {", "if false {")],
    "1 a late deadline is taken": [(A, "if revision > state.armed.0 {", "if revision > 0 {")],
    "1 close keeps the deadline": [(T, "self.arm(armed);\n        self.hush(hushed);\n    }\n\n    pub fn wait_closed", "let _ = armed;\n        self.hush(hushed);\n    }\n\n    pub fn wait_closed")],
    "2 the wiring passes occupied": [(M, "commands.commanding()", "commands.occupied()")],
    "2 the melody waits for occupied": [(T, "Sound::Finished(_) => &self.command,", "Sound::Finished(_) => &self.busy,")],
    "3 no worker of its own": [(A, "let slots = MAX_WORKERS + usize::from(alarm);", "let slots = MAX_WORKERS;")],
    "4 the refusal does not decide": [(T, "Speech::Sounding | Speech::Input => true,", "Speech::Sounding | Speech::Input => (self.command)(),")],
}
runs = [("none", [], command), ("none, all alarm tests", [], wide)]
runs += [(name, changes, command) for name, changes in faults.items()]
runs += [(name, changes, wide) for name, changes in rules.items()]
bad = 0
for number, (name, changes, command) in enumerate(runs):
    for path, old, new in changes:
        text = pathlib.Path(path).read_text()
        assert text.count(old) == 1, (name, old)
        pathlib.Path(path).write_text(text.replace(old, new))
    done = subprocess.run(command, capture_output=True, text=True, timeout=900)
    failed = sorted({line.split()[1] for line in done.stdout.splitlines() if line.startswith("test ") and line.endswith("FAILED")})
    cases = sorted({line.split("'")[1] for line in done.stdout.splitlines() + done.stderr.splitlines() if line.startswith("thread '") and "panicked" in line})
    summary = [line for line in done.stdout.splitlines() if line.startswith("test result")][:1]
    print(f"FAULT {number} {name}: exit {done.returncode} {summary} caught by {failed} panicked in {cases}", flush=True)
    if not summary:
        print(done.stderr[-3000:])
    if name != "claim does not cancel the job" and (name.startswith("none") != (done.returncode == 0) or (not name.startswith("none") and not failed)):
        bad = 1
    subprocess.run(["git", "checkout", "-q", "stage", "--", "agent"], check=True)
sys.exit(bad)
