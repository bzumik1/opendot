import pathlib

def edit(old, new):
    path = pathlib.Path("agent/src/announce.rs")
    text = path.read_text()
    assert text.count(old) == 1, old
    path.write_text(text.replace(old, new))

pathlib.Path("agent/src/announce/lab_window.rs").write_text(pathlib.Path("lab/window.rs").read_text())
edit("#[cfg(test)]\npub(crate) mod tests {", "#[cfg(test)]\n#[path = \"announce/lab_window.rs\"]\nmod lab_window;\n\n#[cfg(test)]\npub(crate) mod tests {")
edit("                let shared = &worker.0;\n                let report = task.run(shared);", "                let shared = &worker.0;\n                #[cfg(test)]\n                if task.sound.is_some() {\n                    lab_window::mark(\"thread\");\n                }\n                let report = task.run(shared);")
edit("        let report = self.run_locked(shared, &mut sink, report);", "        #[cfg(test)]\n        if self.sound.is_some() {\n            lab_window::mark(\"locked\");\n        }\n        let report = self.run_locked(shared, &mut sink, report);")
edit("        let pcm = chime::pcm(sound);\n        if self.job.cancelled() {", "        let pcm = chime::pcm(sound);\n        #[cfg(test)]\n        lab_window::mark(\"pcm\");\n        if self.job.cancelled() {")
