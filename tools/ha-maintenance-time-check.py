import argparse
import asyncio
import base64
import contextlib
import importlib.util
import logging
import os
import pathlib
import re
import signal
import tempfile
import time

api_spec = importlib.util.spec_from_file_location("ha_api_check", pathlib.Path(__file__).with_name("ha-api-check.py"))
api = importlib.util.module_from_spec(api_spec)
api_spec.loader.exec_module(api)
check = api.check_run.check
say = api.check_run.say

TEST = "api::tests::maintenance_time_from_home_assistant"
KEY_VARIABLE = "OPENDOT_LAB_TIME_KEY"
PORT = re.compile(r"LAB time port=(\d{1,5})")
EPOCH = re.compile(r"LAB time epoch=(\d{1,12})")
RESULT = re.compile(r"test result: ok\. 1 passed; 0 failed; 0 ignored; 0 measured; \d+ filtered out\b.*")
TOTAL_SECONDS = 60
STEP_SECONDS = 20
CLEANUP_SECONDS = 5
TOLERANCE_SECONDS = 1
LINE_LIMIT = 1 << 20
SHOWN_LINES = 40


class AgentTest:
    def __init__(self, process):
        self.process = process
        self.lines = []
        self.changed = asyncio.Event()
        self.ended = False
        self.reader = asyncio.create_task(self.drain())

    @classmethod
    async def start(cls, command, key_file):
        process = await asyncio.create_subprocess_exec(
            *command,
            stdin=asyncio.subprocess.DEVNULL,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.STDOUT,
            env={**os.environ, KEY_VARIABLE: key_file},
            start_new_session=True,
            limit=LINE_LIMIT,
        )
        return cls(process)

    async def drain(self):
        try:
            while raw := await self.process.stdout.readline():
                self.lines.append(raw.decode(errors="replace").rstrip())
                self.changed.set()
        finally:
            self.ended = True
            self.changed.set()

    def found(self, pattern):
        return [int(match[1]) for line in self.lines if (match := pattern.search(line))]

    async def wait_for(self, pattern, what):
        async with step(what):
            while True:
                self.changed.clear()
                if values := self.found(pattern):
                    return values[0]
                if self.ended:
                    raise SystemExit(f"FAIL: the agent test ended before {what}")
                await self.changed.wait()

    async def finish(self):
        async with step("the end of the agent test"):
            await self.reader
            return await self.process.wait()

    async def stop(self):
        if self.process.returncode is None:
            with contextlib.suppress(ProcessLookupError):
                os.killpg(self.process.pid, signal.SIGKILL)
        with contextlib.suppress(TimeoutError):
            await asyncio.wait_for(self.process.wait(), CLEANUP_SECONDS)
        self.reader.cancel()
        await asyncio.gather(self.reader, return_exceptions=True)


class ClientErrors(logging.Handler):
    def __init__(self):
        super().__init__(logging.ERROR)
        self.count = 0

    def emit(self, record):
        self.count += 1


@contextlib.asynccontextmanager
async def step(what):
    try:
        async with asyncio.timeout(STEP_SECONDS):
            yield
    except TimeoutError:
        raise SystemExit(f"FAIL: timed out waiting for {what}") from None


async def exchange(test, port, key):
    stopped = asyncio.get_running_loop().create_future()

    async def on_stop(expected):
        if not stopped.done():
            stopped.set_result(expected)

    errors = ClientErrors()
    client_log = logging.getLogger("aioesphomeapi")
    client_log.addHandler(errors)
    client = api.make_client(port, key)
    started = time.time()
    try:
        async with step("the encrypted connection"):
            await client.connect(on_stop=on_stop, login=True)
        check(True, "encrypted loopback connection")
        client.subscribe_states(lambda state: None)
        epoch = await test.wait_for(EPOCH, "the time from Home Assistant")
        finished = time.time()
        check(
            int(started) - TOLERANCE_SECONDS <= epoch <= finished + TOLERANCE_SECONDS,
            "the agent received the current UTC time",
        )
        check(not stopped.done(), "the connection stays open after the time")
        async with step("the disconnect"):
            await client.disconnect()
            check(await stopped and not errors.count, "clean disconnect")
    finally:
        client_log.removeHandler(errors)
        with contextlib.suppress(Exception):
            await asyncio.wait_for(client.disconnect(force=True), CLEANUP_SECONDS)


async def verify(command, directory):
    key = base64.b64encode(os.urandom(32)).decode()
    key_file = api.write_key_file(directory, "api.key", api.MAC, key)
    test = await AgentTest.start(command, key_file)
    try:
        port = await test.wait_for(PORT, "the port of the agent test")
        check(0 < port < 65536, "the agent test listens")
        await exchange(test, port, key)
        code = await test.finish()
        check(code == 0, f"the agent test exits with status {code}")
        check(test.lines.count("running 1 test") == 1, "exactly one test ran")
        results = [line for line in test.lines if line.startswith("test result:")]
        check(len(results) == 1 and RESULT.fullmatch(results[0]), "exactly one test passed")
        check(len(test.found(PORT)) == len(test.found(EPOCH)) == 1, "one port and one time reported")
        check(not any(key in line for line in test.lines), "the key is not printed")
    except BaseException:
        for line in test.lines[-SHOWN_LINES:]:
            text = line.replace(key, "<KEY>").replace(directory, "<DIRECTORY>")
            say(f"  agent test: {text if text.isprintable() else ascii(text)}")
        raise
    finally:
        await test.stop()


async def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=pathlib.Path)
    parser.add_argument("--runner")
    args = parser.parse_args()
    if not args.binary.is_file():
        parser.error("the agent test executable is not a file")
    command = [
        *([args.runner] if args.runner else []),
        str(args.binary.resolve()),
        "--exact",
        TEST,
        "--ignored",
        "--nocapture",
        "--test-threads=1",
    ]
    loop = asyncio.get_running_loop()
    for number in (signal.SIGTERM, signal.SIGHUP):
        loop.add_signal_handler(number, asyncio.current_task().cancel)
    with tempfile.TemporaryDirectory(prefix="opendot-time-") as directory:
        try:
            async with asyncio.timeout(TOTAL_SECONDS):
                await verify(command, directory)
        except TimeoutError:
            raise SystemExit(f"FAIL: not finished within {TOTAL_SECONDS} s") from None
        except asyncio.CancelledError:
            raise SystemExit("FAIL: interrupted") from None


if __name__ == "__main__":
    api.check_run.run(main)
