import asyncio
import contextlib
import importlib.util
import io
import pathlib
import re
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time

spec = importlib.util.spec_from_file_location("check_run", pathlib.Path(__file__).with_name("check_run.py"))
check_run = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check_run)

LINES = 3000
MARKER = 0xEE
FILLER = 2000
AGENT = "import os, sys, time\n"
READY = "open(sys.argv[1], 'w').close()\n"
SECRET = "http://media.invalid/answer.wav?token=not-for-any-log"
STAY = "time.sleep(60)\n"
FAILING_PROXY = """
import runpy
import socket

original, calls = socket.socket.{method}, []


def failing(*arguments):
    calls.append(arguments)
    number = len(calls)
    result = original(*arguments)
    if number == {call}:
        raise {error}
    return result


socket.socket.{method} = failing
runpy.run_path({script!r}, run_name="__main__")
"""


class SlowSink(io.RawIOBase):
    def __init__(self):
        self.data = bytearray()

    def writable(self):
        return True

    def write(self, data):
        self.data += bytes(data)
        for size in range(64, 8400, 64):
            bytes([MARKER]) * size
        time.sleep(0.0005)
        return len(data)


def text(writer, number):
    digits, filler = (("ABCDEFGHIJ", "Z"), ("abcdefghij", "z"))[writer]
    return "".join(digits[int(digit)] for digit in f"{number:05d}") + filler * (number % 90)


def written_by_two_threads(write):
    sink = SlowSink()
    interval, stdout = sys.getswitchinterval(), sys.stdout
    sys.setswitchinterval(1e-5)
    sys.stdout = io.TextIOWrapper(io.BufferedWriter(sink), encoding="utf-8")
    try:
        threads = [
            threading.Thread(target=lambda writer=writer: [write(text(writer, i)) for i in range(LINES)]) for writer in range(2)
        ]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()
        sys.stdout.flush()
    finally:
        sys.stdout = stdout
        sys.setswitchinterval(interval)
    return bytes(sink.data)


def damage(data):
    lines = data.split(b"\n")
    whole = [[text(writer, i).encode() for i in range(LINES)] for writer in range(2)]
    lost = sum(len(set(expected) - set(lines)) for expected in whole)
    ordered = all([line for line in lines if line in set(expected)] == expected for expected in whole)
    return lost, data.count(MARKER), ordered and len(lines) == 2 * LINES + 1 and lines[-1] == b""


def output():
    good = b"".join(text(writer, i).encode() + b"\n" for i in range(LINES) for writer in range(2))
    check_run.check(damage(good) == (0, 0, True), "the comparison accepts whole lines of two threads")
    for name, bad in (
        ("a tail of foreign bytes", good + bytes([MARKER]) * 37),
        ("a lost line", good[good.index(b"\n") + 1 :]),
        ("a line twice", good + text(1, LINES - 1).encode() + b"\n"),
        ("two mixed lines", good.replace(b"\n", b"", 1).replace(b"\n", b"\n\n", 1)),
    ):
        check_run.check(damage(bad) != (0, 0, True), f"the comparison rejects {name}")
    lost, foreign, _ = damage(written_by_two_threads(print))
    check_run.say(f"note: plain print on Python {sys.version.split()[0]}: {lost} lines damaged, {foreign} bytes of freed memory")
    for _ in range(3):
        check_run.check(damage(written_by_two_threads(check_run.say)) == (0, 0, True), "two threads, every line whole, once and in order")


async def agent(code, on_line=lambda line: None, ready=True):
    with tempfile.TemporaryDirectory(prefix="opendot-check-run-") as directory:
        flag = pathlib.Path(directory, "ready")
        process = check_run.Process([sys.executable, "-I", "-c", AGENT + code, str(flag)], on_line)
        async with asyncio.timeout(30):
            while ready and not flag.exists():
                await asyncio.sleep(0.005)
            while not ready and process.process.poll() is None:
                await asyncio.sleep(0.005)
        return process


async def clean():
    (await agent("print('serving', file=sys.stderr)\n" + READY + STAY)).stop()


async def last_words():
    heard = []

    def slow(line):
        time.sleep(0.001)
        heard.append(line)

    process = await agent(
        f"for i in range({FILLER}): os.write(2, b'line %d\\n' % i)\nos.write(2, b'the last words\\n')\n" + READY + STAY, slow
    )
    check_run.check(len(heard) < FILLER, "the agent is killed with its log still unread")
    process.stop()
    check_run.check(len(heard) == FILLER + 1 and heard[-1] == "the last words\n", "the log is complete when stop returns")


async def late_panic():
    (await agent(f"os.write(2, b'line\\n' * {FILLER} + b\"thread 'main' panicked at x.rs:1:1:\\n\")\n" + READY + STAY)).stop()


async def early_exit():
    (await agent("sys.exit(3)\n", ready=False)).stop()


async def bad_log():
    (await agent("os.write(2, b'\\xee\\x00\\xee\\n')\n" + READY + STAY)).stop()


async def bad_listener():
    (await agent("os.write(2, b'line\\n')\n" + READY + STAY, lambda line: 1 / 0)).stop()


GRACEFUL = "import signal\nsignal.signal(signal.SIGTERM, lambda *_: (os.write(2, b'bye\\n'), os._exit(7)))\n"


async def asked_to_end():
    heard = []
    process = await agent(GRACEFUL + READY + STAY, heard.append)
    code, elapsed = process.end([signal.SIGTERM], 10)
    check_run.check(code == 7 and elapsed < 10 and heard == ["bye\n"], "end returns the status and the whole log")
    process.stop()


async def does_not_end():
    process = await agent("import signal\nsignal.signal(signal.SIGTERM, signal.SIG_IGN)\n" + READY + STAY)
    code, elapsed = process.end([signal.SIGTERM] * 2, 0.5, 0.1)
    check_run.check(code is None and 0.5 <= elapsed < 10, "end kills an agent that stays and says so")
    process.stop()


async def end_after_a_crash():
    (await agent("sys.exit(3)\n", ready=False)).end([signal.SIGTERM], 10)


async def lost_task():
    async def fail():
        raise ValueError("synthetic")

    asyncio.create_task(fail())
    await asyncio.sleep(0.01)


async def secret_in_a_log():
    (await agent(f"os.write(2, b'fetching {SECRET} now\\n')\n" + READY + STAY)).stop()


async def secret_in_a_thread():
    def fail(line):
        raise ValueError(f"cannot open '{SECRET}'")

    (await agent("os.write(2, b'line\\n')\n" + READY + STAY, fail)).stop()


async def secret_in_a_task():
    async def fail():
        raise ValueError(f"cannot open {SECRET}")

    asyncio.create_task(fail())
    await asyncio.sleep(0.01)


async def secret_in_a_check():
    check_run.check(False, f"nothing at {SECRET}")


async def secret_in_an_error():
    raise ValueError(f"cannot open {SECRET}")


def echo(server):
    with contextlib.suppress(ConnectionError), server.accept()[0] as end:
        while data := end.recv(64):
            end.sendall(data)


@contextlib.contextmanager
def connection(script=check_run.PROXY):
    with socket.create_server(("127.0.0.1", 0)) as server:
        threading.Thread(target=echo, args=(server,), daemon=True).start()
        proxy = check_run.Proxy(server.getsockname()[1], script)
        with socket.create_connection(("127.0.0.1", proxy.port), 10) as client:
            client.sendall(b"one")
            check_run.check(client.recv(64) == b"one", "the proxy carries data both ways")
            yield proxy, client


@contextlib.contextmanager
def changed_proxy(code):
    with tempfile.TemporaryDirectory(prefix="opendot-check-run-") as directory:
        script = pathlib.Path(directory, "proxy.py")
        script.write_text(code)
        yield script


def failing_proxy(**fault):
    return changed_proxy(FAILING_PROXY.format(script=str(check_run.PROXY), **fault))


async def wait_for_end(proxy):
    with contextlib.suppress(subprocess.TimeoutExpired):
        await asyncio.to_thread(proxy.process.wait, 20)


async def fail_at_the_next_connection(proxy):
    socket.create_connection(("127.0.0.1", proxy.port), 10).close()
    await wait_for_end(proxy)


def refused_sleep(seconds):
    raise RuntimeError("Home Assistant refuses to sleep in its main thread")


async def proxy_ends():
    with connection() as (proxy, _):
        check_run.check(proxy.accepted == 1, "the proxy answers")
    time.sleep = refused_sleep


async def proxy_accept_fails():
    with failing_proxy(method="accept", call=2, error='OSError("synthetic")') as script, connection(script) as (proxy, _):
        await fail_at_the_next_connection(proxy)


async def proxy_pump_fails():
    with failing_proxy(method="sendall", call=3, error='ValueError("synthetic")') as script:
        with connection(script) as (proxy, client):
            client.sendall(b"two")
            await wait_for_end(proxy)


async def question_to_a_dead_proxy():
    with failing_proxy(method="accept", call=2, error='OSError("synthetic")') as script, connection(script) as (proxy, _):
        await fail_at_the_next_connection(proxy)
        proxy.cut()


async def proxy_leaves():
    with changed_proxy("input()\nprint(1, flush=True)\n") as script:
        await wait_for_end(check_run.Proxy(0, script))


async def proxy_stays():
    check_run.EOF_SECONDS = 0.5
    with changed_proxy("import time\ninput()\nprint(1, flush=True)\ntime.sleep(60)\n") as script:
        check_run.Proxy(0, script)


async def failed_check():
    await agent(READY + STAY)
    check_run.check(False, "the first reason")


async def failed_check_after_a_crash():
    process = await agent("sys.exit(3)\n", ready=False)
    try:
        check_run.check(False, "the first reason")
    finally:
        process.stop()


SCENARIOS = {
    clean: None,
    last_words: None,
    late_panic: "FAIL: 1 late faults, the first: the agent panicked",
    early_exit: "FAIL: 1 late faults, the first: the agent ended by itself with status 3",
    asked_to_end: None,
    does_not_end: None,
    end_after_a_crash: "FAIL: 1 late faults, the first: the agent ended by itself with status 3",
    bad_log: "FAIL: 1 late faults, the first: the agent's log holds bytes that are not text",
    bad_listener: "FAIL: 1 late faults, the first: a thread failed with ZeroDivisionError",
    lost_task: "FAIL: 1 late faults, the first: asyncio: Task exception was never retrieved",
    secret_in_a_log: None,
    secret_in_a_thread: "FAIL: 1 late faults, the first: a thread failed with ValueError",
    secret_in_a_task: "FAIL: 1 late faults, the first: asyncio: Task exception was never retrieved",
    secret_in_a_check: "FAIL: nothing at <URL>",
    secret_in_an_error: "ValueError: cannot open <URL>",
    proxy_ends: None,
    proxy_accept_fails: "FAIL: 1 late faults, the first: the loopback proxy ended by itself with status 1",
    proxy_pump_fails: "FAIL: 1 late faults, the first: the loopback proxy ended by itself with status 1",
    question_to_a_dead_proxy: "FAIL: the loopback proxy ended at 'cut'",
    proxy_leaves: "FAIL: 1 late faults, the first: the loopback proxy ended by itself with status 0",
    proxy_stays: "FAIL: 1 late faults, the first: the loopback proxy did not end",
    failed_check: "FAIL: the first reason",
    failed_check_after_a_crash: "FAIL: the first reason",
}


def ending(scenario, reason):
    name = scenario.__name__
    result = subprocess.run([sys.executable, "-I", __file__, name], capture_output=True, timeout=60)
    out, err = result.stdout.decode(), result.stderr.decode()
    check_run.check(all(line.isprintable() for line in out.splitlines()), f"{name}: the output is text")
    if name.startswith("secret"):
        check_run.check("<URL>" in out + err and not re.search("token|invalid", out + err), f"{name}: no URL in any output")
    if reason is None:
        check_run.check(result.returncode == 0 and out.endswith("\nPASS\n") and not err, f"{name}: PASS is the last line")
    else:
        check_run.check(result.returncode == 1 and err.endswith(f"{reason}\n"), f"{name}: {reason}")
        check_run.check("PASS" not in out, f"{name}: no PASS")


async def main():
    output()
    for scenario, reason in SCENARIOS.items():
        ending(scenario, reason)


if __name__ == "__main__":
    names = {scenario.__name__: scenario for scenario in SCENARIOS}
    check_run.run(names[sys.argv[1]] if len(sys.argv) > 1 else main)
