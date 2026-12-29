import pathlib, sys

def edit(path, old, new):
    text = pathlib.Path(path).read_text()
    assert text.count(old) == 1, (path, old)
    pathlib.Path(path).write_text(text.replace(old, new))

source = pathlib.Path("lab/next.rs").read_text()
if sys.argv[1] == "base":
    line = "            command: Box::new(move || commanded.load(Ordering::SeqCst)),\n"
    assert line in source
    source = source.replace(line, "").replace("        let commanded = Arc::clone(&command);\n", "")
    source = source.replace("LIMITS", "Limits::default()").replace("for live in LIVE", "for live in [false]")
else:
    source = source.replace("LIMITS", "Limits::speech()").replace("for live in LIVE", "for live in [true, false]")
pathlib.Path("agent/src/announce/lab_next.rs").write_text(source)
edit("agent/src/announce.rs", "#[cfg(test)]\npub(crate) mod tests {", "#[cfg(test)]\n#[path = \"announce/lab_next.rs\"]\nmod lab_next;\n\n#[cfg(test)]\npub(crate) mod tests {")
