import pathlib
import shutil
import sys

root = pathlib.Path(sys.argv[1])
shutil.copy(pathlib.Path(__file__).with_name("lab_sink.rs"), root / "agent/src/lab_sink.rs")
path = root / "agent/src/main.rs"
text = path.read_text()
for old, new in (
    ("#[cfg(not(test))]\n#[macro_use]\nmod log;\n", "#[macro_use]\nmod log;\nmod lab_sink;\n"),
    ("    let sink = announce::SoftwareSink::default();\n    let sink: announce::Device = match capture {",
     "    let _ = (route, dl2);\n    let dl2 = true;\n    let sink = lab_sink::speaker(&output)?;\n    let sink: announce::Device = match capture {"),
    ("    let sink: announce::Device = if route == OutputRoute::SoftwareSpeaker {\n        Box::new(ceiling::Ceiling::new(sink))\n    } else {\n        sink\n    };\n    let private", "    let private"),
):
    assert text.count(old) == 1, (text.count(old), old)
    text = text.replace(old, new)
path.write_text(text)
deck = root / "agent/src/announce/deck.rs"
text = deck.read_text()
for name in ("BLOCKS_AHEAD)", ):
    if f"mpsc::sync_channel({name}" in text:
        text = text.replace(f"mpsc::sync_channel({name}", "mpsc::sync_channel(crate::lab_sink::number(\"LAB_BLOCKS\", BLOCKS_AHEAD as u64) as usize)")
        deck.write_text(text)
