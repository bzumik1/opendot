import pathlib

def edit(path, old, new):
    text = pathlib.Path(path).read_text()
    assert text.count(old) == 1, (path, old)
    pathlib.Path(path).write_text(text.replace(old, new))

tests = "agent/src/announce/alarm_tests.rs"
edit(tests, "    starts: Mutex<Vec<Instant>>,\n", "    starts: Mutex<Vec<Instant>>,\n    stalled: AtomicBool,\n")
edit(tests, "            *self.0.speech.lock().unwrap() = Some(Instant::now());\n        }\n", "            *self.0.speech.lock().unwrap() = Some(Instant::now());\n        }\n        while self.0.stalled.load(Ordering::SeqCst) {\n            thread::sleep(Duration::from_millis(1));\n        }\n")
pathlib.Path(tests).open("a").write("\n" + pathlib.Path("lab/old-tests.rs").read_text())
pathlib.Path("agent/src/voice/tests/answers/waiting.rs").open("a").write("\n" + pathlib.Path("lab/old-wired.rs").read_text())
