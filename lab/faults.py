import pathlib, subprocess, sys

A = "agent/src/announce.rs"
T = "agent/src/timers.rs"
H = "agent/src/http_source.rs"
P = "agent/src/pcm.rs"
D = "agent/src/dl2.rs"
L = "agent/src/alsa.rs"
S = "agent/src/speaker.rs"
C = "agent/src/ceiling.rs"


def silent(path, call):
    return [(path, f"    fn started(&mut self) -> bool {{\n        {call}\n    }}", "    fn started(&mut self) -> bool {\n        true\n    }")]


faults = {
    "1 counted on acceptance": [(A, "pending: matches!(sound, Sound::Finished(_)),", "pending: false,")],
    "1 told at once": [(A, "if silent && sink.started() {", "if silent {")],
    "1 whole blocks before the start": [(A, "let size = if silent { CHIME_PIECE } else { CHIME_BLOCK };", "let size = CHIME_BLOCK;")],
    "1 the PCM has always started": [(L, "self.phase == Phase::Running && matches!(self.pcm.state(), State::Running | State::Draining)", "true")],
    "1 Box forgets": silent(P, "(**self).started()"),
    "1 Attenuated forgets": [(P, "        self.sink.started()\n    }", "        true\n    }")],
    "1 Dl2 forgets": silent(D, "self.sink.started()"),
    "1 Reported forgets": silent(L, "self.sink.started()"),
    "1 Ceiling forgets": silent(C, "self.sink.started()"),
    "1 Capture forgets": silent(A, "self.sink.started()"),
    "1 Speaker forgets": [(S, "self.stream\n            .as_mut()\n            .is_some_and(|stream| stream.sink.started())", "true")],
    "2 no protection": [(A, "from.is_some_and(|from| now >= from)", "from.is_some_and(|_| false)")],
    "2 not protected from the start": [(A, "let from = if insist || overdue {", "let from = if false {")],
    "2 only the 2 s": [(A, "(pass.held + ALARM_WAIT).min(pass.due + INSIST)", "pass.held + ALARM_WAIT")],
    "2 only the 30 s": [(A, "(pass.held + ALARM_WAIT).min(pass.due + INSIST)", "pass.due + INSIST")],
    "3 the replaced melody counts": [(A, "Outcome::Replaced => Heard::Replaced,", "Outcome::Replaced => Heard::Ended,")],
    "4 the deadline stays": [(A, "                state.armed.1 = None;\n", "")],
    "5 an early result is lost": [(T, "let early = self.early.take_if(|early| early.0 == started.id);", "let early = None::<(u64, Heard)>;")],
    "5 an old result is taken": [(T, "Some(((awaited, length), melody)) if awaited == id =>", "Some(((_, length), melody)) =>")],
    "5 a failed melody spins": [(A, "_ => Heard::Ended,", "_ => Heard::Replaced,")],
    "5 the microphone does not move H": [(T, "                self.held = now;\n                self.next = now;", "                self.next = now;")],
    "6 the write may take the connect limit": [(H, "stream.set_write_timeout(Some(READ_SLICE))", "stream.set_write_timeout(Some(limits.connect))")],
    "6 the write ignores the cancel": [(H, "if cancel.load(Ordering::SeqCst) || Instant::now() >= deadline {\n            return Err(ErrorKind::TimedOut.into());", "let _ = cancel;\n        if Instant::now() >= deadline {\n            return Err(ErrorKind::TimedOut.into());")],
    "6 two steps for a worker": [(A, """        self.shared
            .workers
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |workers| {
                (workers < slots).then_some(workers + 1)
            })
            .map_err(|_| "busy with earlier announcements")?;
""", """        if self.shared.workers.fetch_add(1, Ordering::SeqCst) >= slots {
            thread::yield_now();
            self.shared.workers.fetch_sub(1, Ordering::SeqCst);
            return Err("busy with earlier announcements".into());
        }
""")],
    "T1 replacing tells nothing": [(A, "lost = Shared::lose(state, previous.id, &Outcome::Replaced);", "")],
    "T1 taking tells nothing": [(A, "let lost = Self::lose(state, job.id, &why);", "let lost = None;")],
    "T1 an interruption is not told": [(A, "let lost = self.shared.take(&mut state, |_| true, Outcome::Interrupted);\n        drop(state);\n        self.shared.tell(lost);", "let _ = self.shared.take(&mut state, |_| true, Outcome::Interrupted);\n        drop(state);")],
    "T1 a message does not tell": [(A, "        self.shared.tell(lost);\n        Ok((worker, job))", "        let _ = lost;\n        Ok((worker, job))")],
    "T2 audible at the first block": [(A, "        state.drained = None;\n        state.next_id += 1;", "        state.drained = None;\n        state.audible = Some((id, Instant::now()));\n        state.next_id += 1;")],
    "T2 no deadline at the start of the output": [(A, "        if state.overdue(Instant::now()) {\n            let lost = self.take(&mut state, |_| true, Outcome::Replaced);\n            drop(state);\n            self.tell(lost);\n            return;\n        }\n        state.audible", "        state.audible")],
    "T2 a short clip never counts": [(A, "        let written = rest();\n        if silent {\n            shared.playing(self.job.id);\n        }\n", "        let written = rest();\n")],
    "T2 the output is not asked": [(A, "if silent && sink.started() {\n                    silent = false;\n                    shared.playing", "if silent {\n                    silent = false;\n                    shared.playing")],
    "T2 whole blocks before the start": [(A, "let size = if silent { piece } else { block.len() };", "let size = block.len();")],
    "T3 only due passes are published": [(T, "let pass = self.melody.map(|melody| Pass {", "let pass = self.melody.filter(|melody| melody.since <= Instant::now()).map(|melody| Pass {")],
    "T3 silence counts before the due time": [(T, "(quiet >= SILENCE_LIMIT && now >= self.due)", "quiet >= SILENCE_LIMIT")],
    "T4 any pass is cleared": [(A, "if state.armed.0 == revision {", "if revision < u64::MAX {")],
    "T6 later speech is never outranked": [(A, "id == job.id && !self.outranked(began)", "id == job.id")],
    "T6 decided at the current time": [(A, "pass.due <= began && pass.overdue(quiet, began)", "began <= Instant::now() && pass.due <= Instant::now() && pass.overdue(quiet, Instant::now())")],
    "T6 due is enough": [(A, "pass.due <= began && pass.overdue(quiet, began)", "pass.due <= began && quiet <= Duration::MAX")],
    "T6 silence measured until now": [(A, ".map_or(Duration::ZERO, |since| began.duration_since(since));", ".map_or(Duration::ZERO, |since| since.elapsed());")],
    "T6 due when the thread woke": [(T, "since: ended.max(self.opened),", "since: now,")],
    "T6 due before the unmute": [(T, "since: ended.max(self.opened),", "since: ended,")],
    "T6 a late tick": [(T, "Clock::Running(deadline) => deadline,\n                Clock::Paused(_) => now,", "Clock::Running(_) | Clock::Paused(_) => now,")],
    "T6 a passed local end is ignored": [(T, "Some(Clock::Running(deadline)) => deadline.min(now),", "Some(Clock::Running(_)) => now,")],
    "T6 a local end that is still ahead": [(T, "Some(Clock::Running(deadline)) => deadline.min(now),", "Some(Clock::Running(deadline)) => deadline,")],
}
command = ["cargo", "test", "--locked", "-p", "opendot-agent", "--features", "announce-https,speaker-output"]
dry = "--dry" in sys.argv
bad = 0
for number, (name, changes) in enumerate([("none", [])] + list(faults.items())):
    texts = {}
    for path, old, new in changes:
        text = texts.get(path) or pathlib.Path(path).read_text()
        if text.count(old) < 1:
            print(f"STALE {name}: {old[:60]!r}")
            bad = 1
        texts[path] = text.replace(old, new, 1)
    if dry:
        continue
    for path, text in texts.items():
        pathlib.Path(path).write_text(text)
    done = subprocess.run(command, capture_output=True, text=True, timeout=1200)
    out = done.stdout.splitlines() + done.stderr.splitlines()
    failed = sorted({line.split()[1] for line in out if line.startswith("test ") and line.endswith("FAILED")})
    cases = sorted({line.split("'")[1] for line in out if line.startswith("thread '") and "panicked" in line})
    summary = [line for line in out if line.startswith("test result")][:1]
    print(f"FAULT {number} {name}: exit {done.returncode} {summary} panicked in {cases} other {[f for f in failed if 'that_wait' not in f]}", flush=True)
    if not summary:
        print(done.stderr[-3000:])
    if (name == "none") != (done.returncode == 0):
        bad = 1
        print(f"UNEXPECTED {number} {name}")
    subprocess.run(["git", "checkout", "-q", "stage", "--", "agent"], check=True)
sys.exit(bad)
