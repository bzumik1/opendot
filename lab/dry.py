import pathlib
import sys

side, root = sys.argv[1], pathlib.Path(sys.argv[2])
code = pathlib.Path(__file__).with_name("dry.rs").read_text()
if side == "base":
    code = code.replace("        command: Box::new(|| false),\n", "")
    code = code.replace("once(LIMITS, after)", "once(Limits::default, after)")
else:
    code = code.replace("once(LIMITS, after)", "once(Limits::speech, after)")
(root / "agent/src/announce/lab_dry.rs").write_text(code)
with (root / "agent/src/announce.rs").open("a") as file:
    file.write('\n#[cfg(test)]\n#[path = "announce/lab_dry.rs"]\nmod lab_dry;\n')
