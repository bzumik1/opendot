import asyncio
import contextlib
import gc
import json
import logging
import pathlib
import re
import signal
import subprocess
import sys
import threading
import time
import traceback

OUTPUT = threading.Lock()
EOF_SECONDS = 10
PROXY = pathlib.Path(__file__).with_name("ha-loopback-proxy.py")
URL = re.compile(r"[A-Za-z][A-Za-z0-9+.-]*://[^\s'\"]+")
faults = []
running = []


def without_urls(text):
    return URL.sub("<URL>", text)


def say(*parts, sep=" "):
    line = without_urls(sep.join(map(str, parts))) + "\n"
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


class Flow:
    def __init__(self, proxy):
        self.proxy = proxy

    def set(self):
        self.proxy.ask("flow")

    def clear(self):
        self.proxy.ask("pause")


class Proxy:
    def __init__(self, target, script=PROXY):
        self.process = subprocess.Popen(
            [sys.executable, str(script), str(target)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True
        )
        running.append(self)
        self.port = self.ask("port")
        self.flowing = Flow(self)

    def ask(self, command):
        answer = ""
        with contextlib.suppress(OSError):
            self.process.stdin.write(f"{command}\n")
            self.process.stdin.flush()
            answer = self.process.stdout.readline()
        if not answer:
            raise SystemExit(f"FAIL: the loopback proxy ended at '{command}'")
        return json.loads(answer)

    def accept(self, accepting):
        self.ask("accept" if accepting else "refuse")

    accepting = property(fset=accept)

    @property
    def accepted(self):
        return self.ask("accepted")

    def cut(self):
        self.ask("cut")

    def stop(self):
        running.remove(self)
        early = self.process.poll()
        with contextlib.suppress(OSError):
            self.process.stdin.close()
        limit = threading.Timer(EOF_SECONDS, self.process.kill)
        limit.start()
        code = self.process.wait()
        limit.cancel()
        if early is None and code == -signal.SIGKILL:
            fault("the loopback proxy did not end")
        elif early is not None or code:
            fault(f"the loopback proxy ended by itself with status {code}")
        self.process.stdout.close()


class Plain(logging.Formatter):
    def format(self, record):
        return without_urls(super().format(record))


class LoopErrors(logging.Handler):
    def emit(self, record):
        fault(f"asyncio: {record.getMessage().splitlines()[0]}")


def failed(kind, error, trace):
    sys.stderr.write(without_urls("".join(traceback.format_exception(kind, error, trace))))
    sys.stderr.flush()


def thread_failed(arguments):
    failed(*arguments[:3])
    fault(f"a thread failed with {arguments.exc_type.__name__}")


threading.excepthook = thread_failed
sys.excepthook = failed


@contextlib.contextmanager
def plain_exit():
    try:
        yield
    except SystemExit as error:
        if isinstance(error.code, str):
            error.code = without_urls(error.code)
            error.args = (error.code,)
        raise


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

    console = logging.StreamHandler()
    console.setFormatter(Plain("%(message)s"))
    logging.basicConfig(handlers=[console])
    logging.getLogger("asyncio").addHandler(LoopErrors(logging.ERROR))
    with plain_exit():
        asyncio.run(guarded())
    finish("PASS")
