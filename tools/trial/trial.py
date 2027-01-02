import os
import re
import subprocess
import sys

PLAIN, PATCHED = "./plain-agent", "target/debug/opendot-agent"
MODEL = "local/wake-word/okay_nabu.tflite"
ASKED = "ok: the run is aborted, the client got no audio"
UNASKED = "ok: without a request the signalling ended the run at once"
REPEAT = 3
cause = sys.argv[1]
wrong = []


def play(chip, agent, mode):
    command = [sys.executable, "-I", "tools/trial/case.py", cause, agent, MODEL, "--repeat", "0", "--chip", chip, "--only", "dark"]
    done = subprocess.run(command, env={**os.environ, "OPENDOT_TRIAL": mode}, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    print(f"=== {cause}, {chip}, {mode or 'plain'}\n{done.stdout}=== exit {done.returncode}", flush=True)
    return done.returncode, done.stdout


def expect(right, text):
    verdict = f"{'as expected' if right else 'UNEXPECTED'}: {cause}, {text}"
    print(f"### {verdict}", flush=True)
    if not right:
        wrong.append(verdict)


for chip in ("lp5036", "is31fl3246"):
    plain = [play(chip, PLAIN, "") for _ in range(REPEAT)]
    asked = sum(ASKED in text for _, text in plain)
    expect(all(code == 0 for code, _ in plain), f"{chip}, the unchanged agent passes {REPEAT} times")
    expect(asked >= 1, f"{chip}, its request was sent before the run ended in {asked} of {REPEAT}")
    code, text = play(chip, PATCHED, "late")
    expect(code == 0 and UNASKED in text and ASKED not in text, f"{chip}, the ring fails before the request, the check passes")
    code, text = play(chip, PATCHED, "silent")
    expect(
        code != 0 and UNASKED in text and "FAIL: the client got no request and no audio" in text,
        f"{chip}, a request after the reported end that the log hides, the check fails",
    )
    code, text = play(chip, PATCHED, "said")
    end = re.search(r"run (\d+) idle, the signalling failed, 0 frames sent", text)
    late = end and re.search(rf"voice: run {end[1]} requested\n", text[end.end() :])
    expect(
        bool(code != 0 and late and "in abandoned" in text and "TimeoutError" in text and ASKED not in text),
        f"{chip}, a request after the reported end that the log shows, the check fails",
    )
if wrong:
    raise SystemExit("\n".join(["TRIAL FAILED", *wrong]))
print("TRIAL PASSED")
