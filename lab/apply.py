import pathlib
import sys

side = sys.argv[1]


def swap(path, old, new):
    file = pathlib.Path(path)
    text = file.read_text()
    assert text.count(old) == 1, (path, old)
    file.write_text(text.replace(old, new))


tests = "agent/src/voice/tests/answers/waiting.rs"
swap(tests, "struct Speakers {\n", "struct Speakers {\n    born: Born,\n")
swap(
    tests,
    "struct Stepped(",
    "struct Born(String);\n\nimpl Default for Born {\n    fn default() -> Self {\n        Born(thread::current().name().unwrap_or_default().to_string())\n    }\n}\n\nstruct Stepped(",
)
swap(tests, '"the output did not get there");', '"the output did not get there, born in {}", self.born.0);')
if side == "fix":
    swap(
        tests,
        "    rig.speakers.wait(|heard| heard.writes == 1);\n    rig.deaf();\n}\n",
        "    rig.speakers.wait(|heard| heard.writes == 1);\n    rig.deaf();\n    rig.player.interrupt();\n    rig.speakers.change(|heard| heard.hold_write = None);\n    wait_quiet(&rig.player);\n}\n",
    )
if side == "mutant":
    swap(
        "agent/src/announce.rs",
        "                .is_some_and(|job| self.drained == Some(job.id))\n",
        "                .is_some()\n",
    )
