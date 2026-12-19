import asyncio
import contextlib
import gc
import logging
import signal
import subprocess
import sys
import threading
import time

OUTPUT = threading.Lock()
EOF_SECONDS = 10
faults = []
running = []


def say(*parts, sep=" "):
    line = sep.join(map(str, parts)) + "\n"
    with OUTPUT:
        sys.stdout.write(line)
        sys.stdout.flush()


def check(condition, message):
    if not condition:
        raise SystemExit(f"FAIL: {message}")
    say(f"ok: {message}")


def fault(message):
    faults.append(message)
    say(f"LATE FAULT: {message}")


class Process:
    def __init__(self, command, on_line, stdin=None):
        self.on_line = on_line
        self.stopping = threading.Lock()
        self.stopped = False
        self.process = subprocess.Popen(command, stdin=stdin, stderr=subprocess.PIPE)
        self.reader = threading.Thread(target=self.drain, daemon=True)
        running.append(self)
        self.reader.start()

    def send(self, line):
        self.process.stdin.write(f"{line}\n".encode())
        self.process.stdin.flush()

    def drain(self):
        for raw in self.process.stderr:
            try:
                line = raw.decode()
            except UnicodeDecodeError:
                line = ""
            text = line.rstrip()
            if not line or not text.isprintable():
                line = f"<{len(raw)} bytes that are not text>\n"
                text = line.rstrip()
                fault("the agent's log holds bytes that are not text")
            say(f"  agent: {text}" if line.endswith("\n") else f"  agent: {text} <cut off>")
            if "panicked at" in text:
                fault("the agent panicked")
            self.on_line(line)

    def stop(self):
        with self.stopping:
            if self.stopped:
                return
            early = self.process.poll()
            self.process.kill()
            code = self.process.wait()
            self.close()
            if early is not None or code != -signal.SIGKILL:
                fault(f"the agent ended by itself with status {code}")

    def end(self, numbers, seconds, pause=0):
        with self.stopping:
            if self.stopped:
                raise RuntimeError("the agent was stopped before")
            if self.process.poll() is not None:
                fault(f"the agent ended by itself with status {self.process.returncode}")
            started = time.monotonic()
            for index, number in enumerate(numbers):
                if index:
                    time.sleep(pause)
                self.process.send_signal(number)
            try:
                code = self.process.wait(max(0, started + seconds - time.monotonic()))
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait()
                code = None
            elapsed = time.monotonic() - started
            self.close()
            return code, elapsed

    def close(self):
        self.stopped = True
        self.reader.join(EOF_SECONDS)
        if self.reader.is_alive():
            fault("the agent's log is still open after the agent ended")
        else:
            self.process.stderr.close()
        if self.process.stdin:
            with contextlib.suppress(OSError):
                self.process.stdin.close()
        running.remove(self)


class LoopErrors(logging.Handler):
    def emit(self, record):
        fault(f"asyncio: {record.getMessage().splitlines()[0]}")


def thread_failed(arguments):
    threading.__excepthook__(arguments)
    fault(f"a thread failed with {arguments.exc_type.__name__}")


threading.excepthook = thread_failed


def stop_all():
    for process in list(running):
        process.stop()


def finish(message):
    gc.collect()
    if faults:
        raise SystemExit(f"FAIL: {len(faults)} late faults, the first: {faults[0]}")
    say(message)


def run(main):
    async def guarded():
        try:
            await main()
        finally:
            stop_all()

    logging.basicConfig(format="%(message)s")
    logging.getLogger("asyncio").addHandler(LoopErrors(logging.ERROR))
    asyncio.run(guarded())
    finish("PASS")
