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
    "4 the deadline stays": [(A, "            state.armed.1 = None;\n", "")],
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
