import pathlib, sys

def edit(path, old, new):
    text = pathlib.Path(path).read_text()
    assert text.count(old) == 1, (path, old)
    pathlib.Path(path).write_text(text.replace(old, new))

source = pathlib.Path("lab/lab_tests.rs").read_text()
if sys.argv[1] == "base":
    line = "            command: Box::new(move || command.load(Ordering::SeqCst)),\n"
    assert line in source
    source = source.replace(line, "").replace("for live in [true, false]", "for live in [false]")
    source = source.replace("        let command = Arc::clone(&commanded);\n", "")
pathlib.Path("agent/src/announce/lab_tests.rs").write_text(source)
edit("agent/src/announce.rs", "#[cfg(test)]\npub(crate) mod tests {", "#[cfg(test)]\n#[path = \"announce/lab_tests.rs\"]\nmod lab_tests;\n\n#[cfg(test)]\npub(crate) mod tests {")
