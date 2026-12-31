import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import tempfile


def valid(script, parts):
    text = Path(script).read_text()
    blocks = re.split(r"(?m)(?=^[ \t]*if[ \t]+part[ \t])", text)
    seen = set()
    for block in blocks[1:]:
        header = re.fullmatch(r"if part ([1-9][0-9]*); then", block.split("\n", 1)[0])
        if not header or header[1] in seen:
            return False
        seen.add(header[1])
    return set(parts) <= seen and all(
        subprocess.run(["sh", "-n"], input=block, text=True).returncode == 0 for block in blocks
    )


def run(script, parts, out):
    workers = []
    interrupted = waiting = complete = False

    def stop(signum, frame):
        nonlocal interrupted
        interrupted = True
        if waiting:
            raise SystemExit(1)

    signals = (signal.SIGHUP, signal.SIGINT, signal.SIGTERM)
    for sig in signals:
        signal.signal(sig, stop)
    try:
        for part in parts:
            work = out / part
            work.mkdir()
            with (out / f"{part}.log").open("wb") as log:
                workers.append(subprocess.Popen(
                    ["sh", script, "--run-part", part, out / f"{part}.sum"],
                    env=dict(os.environ, TMPDIR=str(work)),
                    stdout=log,
                    stderr=subprocess.STDOUT,
                    start_new_session=True,
                ))
        waiting = True
        if interrupted:
            raise SystemExit(1)
        for worker in workers:
            os.waitid(os.P_PID, worker.pid, os.WEXITED | os.WNOWAIT)
        complete = True
    finally:
        waiting = False
        for worker in workers:
            if not complete:
                try:
                    os.killpg(worker.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                except PermissionError:
                    if not os.waitid(os.P_PID, worker.pid, os.WEXITED | os.WNOHANG | os.WNOWAIT):
                        raise
        for worker in workers:
            worker.wait()
    for sig in signals:
        signal.signal(sig, signal.SIG_DFL)
    if interrupted:
        raise SystemExit(1)
    return [worker.returncode for worker in workers]


def main(script, parts):
    if not valid(script, parts):
        print("FAIL invalid, nested or repeated part", file=sys.stderr)
        return 1
    shell = os.environ["SHELL_UNDER_TEST"]
    cases = tests = fails = 0
    broken = []
    with tempfile.TemporaryDirectory(prefix="wifi-recover-parts.") as directory:
        out = Path(directory)
        codes = run(script, parts, out)
        for part, code in zip(parts, codes):
            print(f"== part {part} ==")
            print((out / f"{part}.log").read_text(errors="replace"), end="")
            summary = ""
            try:
                summary = (out / f"{part}.sum").read_text().strip()
                count, checks, failed, end = summary.split()
                count, checks, failed = int(count), int(checks), int(failed)
                if end != "end" or count < 1 or not 0 <= failed <= checks or code != int(failed > 0):
                    raise ValueError
            except (OSError, ValueError):
                status = code if code >= 0 else 128 - code
                print(f"FAIL part {part} did not finish: exit {status}, sum '{summary}'")
                broken.append(part)
                continue
            cases += count
            tests += checks
            fails += failed
    unfinished = ", unfinished parts: " + " ".join(broken) if broken else ""
    label = f", part {parts[0]}" if len(parts) == 1 else ""
    print(f"{tests} checks in {cases} cases, {fails} failed{unfinished} ({shell}{label})")
    return int(not parts or fails > 0 or bool(broken))


if __name__ == "__main__":
    sys.exit(main(sys.argv[1], sys.argv[2:]))
