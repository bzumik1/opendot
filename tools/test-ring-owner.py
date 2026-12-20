import argparse
import base64
import fcntl
import os
import re
import signal
import subprocess
import tempfile
import threading
import time

MAC = "02:00:00:00:00:01"
CHIPS = ("lp5036", "is31fl3246")
SHM = "/dev/shm"
SERVING = "serving the ESPHome native API"
INPUT_OPEN = "panel: input open"
VERIFIED = "panel: signalling verified"
LIT = re.compile(r"^panel: lit,")
DISCONNECTED = re.compile(r"ring owner: disconnected, attempts=(\d+), dark=(\d+)/12, writes=(\d+)")

checks = 0


def check(condition, message):
    global checks
    if not condition:
        raise SystemExit(f"FAIL: {message}")
    checks += 1
    print(f"ok: {message}", flush=True)


def write_key(directory):
    key = base64.b64encode(os.urandom(32)).decode()
    path = os.path.join(directory, "key")
    descriptor = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(descriptor, "w") as handle:
        handle.write(f"{MAC} {key}\n")
    return path


class Agent:
    def __init__(self, binary, chip, history, key):
        self.history = history
        self.lines = []
        self.guard = threading.Lock()
        self.eof = threading.Event()
        self.process = subprocess.Popen(
            [
                binary, "serve",
                "--listen", "127.0.0.1:0",
                "--mac", MAC,
                "--encryption-key-file", key,
                "--voice", "synthetic",
                "--peripherals", f"simulated-{chip}:20:set-is-muted",
                "--ring-history", history,
            ],
            stdin=subprocess.PIPE,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=True,
            bufsize=1,
        )
        self.reader = threading.Thread(target=self._read, daemon=True)
        self.reader.start()

    def _read(self):
        for line in self.process.stderr:
            with self.guard:
                self.lines.append(line.rstrip("\n"))
        self.eof.set()

    def snapshot(self):
        with self.guard:
            return list(self.lines)

    def mark(self):
        with self.guard:
            return len(self.lines)

    def send(self, command):
        self.process.stdin.write(command + "\n")
        self.process.stdin.flush()

    def wait_for(self, text, timeout, start=0):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            lines = self.snapshot()
            for index in range(start, len(lines)):
                if text in lines[index]:
                    return index
            time.sleep(0.01)
        raise SystemExit(f"FAIL: timeout waiting for '{text}'")

    def wait_regex(self, pattern, timeout, start=0):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            lines = self.snapshot()
            for index in range(start, len(lines)):
                if pattern.search(lines[index]):
                    return index
            time.sleep(0.01)
        raise SystemExit(f"FAIL: timeout waiting for {pattern.pattern}")

    def disconnected_seen(self):
        return any(DISCONNECTED.search(line) for line in self.snapshot())

    def disconnected(self):
        for line in self.snapshot():
            found = DISCONNECTED.search(line)
            if found:
                return int(found[1]), int(found[2]), int(found[3])
        return None

    def stop(self):
        if self.process.poll() is None:
            try:
                os.kill(self.process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        try:
            self.process.stdin.close()
        except OSError:
            pass
        self.eof.wait(15)
        self.process.wait()


def light(agent, transient):
    start = agent.mark()
    agent.send("mute off")
    agent.send("panel switch 0")
    agent.wait_for(VERIFIED, 30, start)
    start = agent.mark()
    agent.send("panel tap volume-up")
    if transient:
        agent.send("panel fail 5 3")
    agent.send("panel status")
    agent.wait_regex(LIT, 10, start)


def flock_blocked(descriptor):
    try:
        fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        return True
    fcntl.flock(descriptor, fcntl.LOCK_UN)
    return False


def kill_and_check_lock(agent, retries, label, stop):
    descriptor = os.open(agent.history, os.O_RDONLY)
    try:
        check(flock_blocked(descriptor), f"{label}: the ring-history directory is locked while the agent runs")
        agent.process.send_signal(stop)
        expected = -stop if stop == signal.SIGKILL else 0
        check(agent.process.wait(timeout=10) == expected, f"{label}: expected exit status {expected}")
        if retries:
            check(not agent.disconnected_seen() and flock_blocked(descriptor),
                  f"{label}: the owner retains the lock after the agent has exited")
        check(agent.eof.wait(15), f"{label}: the agent's stderr ends after the ring owner exits")
        released = False
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            if not flock_blocked(descriptor):
                released = True
                break
            time.sleep(0.01)
        check(released, f"{label}: the ring-history lock is released after stderr end of file")
    finally:
        os.close(descriptor)


def expect_release(agent, label, attempts, expected):
    result = agent.disconnected()
    check(result is not None, f"{label}: the ring owner logs its release on disconnection")
    seen, dark, writes = result
    check(seen == attempts, f"{label}: the ring owner releases after {attempts} attempt(s), saw {seen}")
    check(dark == 12, f"{label}: all twelve modules end dark, saw {dark}")
    check(writes == expected, f"{label}: the ring owner writes to restore the modules, saw {writes}")


def exercise(binary, chip, transient, stop):
    with tempfile.TemporaryDirectory(prefix="opendot-ring-", dir=SHM) as history:
        key = write_key(history)
        label = f"{chip} {stop.name} transient={transient}"
        agent = Agent(binary, chip, history, key)
        try:
            agent.wait_for(SERVING, 30)
            agent.wait_for(INPUT_OPEN, 15)
            light(agent, transient)
            kill_and_check_lock(agent, transient, label, stop)
            writes = 24 if chip == "lp5036" else 12 + int(transient)
            expect_release(agent, label, 4 if transient else 1, writes)
        finally:
            agent.stop()
        fresh = Agent(binary, chip, history, key)
        try:
            fresh.wait_for(SERVING, 30)
            fresh.wait_for(INPUT_OPEN, 15)
            check(True, f"{label}: a fresh agent starts on the same ring-history directory")
        finally:
            fresh.stop()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    arguments = parser.parse_args()
    if not os.path.isdir(SHM):
        raise SystemExit(f"FAIL: {SHM} is not available for the ring history")
    for chip in CHIPS:
        exercise(arguments.agent, chip, False, signal.SIGKILL)
        exercise(arguments.agent, chip, True, signal.SIGKILL)
        exercise(arguments.agent, chip, True, signal.SIGTERM)
    print(f"PASS: {checks} checks", flush=True)


if __name__ == "__main__":
    main()
