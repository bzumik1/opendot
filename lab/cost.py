import pathlib
import sys

root = pathlib.Path(sys.argv[1])
(root / "agent/src/announce/lab_cost.rs").write_text(pathlib.Path(__file__).with_name("cost.rs").read_text())
with (root / "agent/src/announce.rs").open("a") as file:
    file.write('\n#[cfg(test)]\n#[path = "announce/lab_cost.rs"]\nmod lab_cost;\n')
