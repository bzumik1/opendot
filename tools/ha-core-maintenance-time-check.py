import argparse
import asyncio
import contextlib
import importlib.util
import logging
import os
import pathlib
import signal
import threading
import time

from homeassistant.config_entries import ConfigEntryState


def load(name):
    path = pathlib.Path(__file__).with_name(f"{name}.py")
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


core = load("ha-core-check")
maintenance = load("ha-maintenance-time-check")
check = core.check
say = core.say

TOTAL_SECONDS = 90
HARD_SECONDS = 150
SHOWN_LINES = 40
HIDDEN = "<KEY>"

running = []


def hide(text, secrets):
    for secret in secrets:
        text = text.replace(secret, HIDDEN)
    return text


class SecretWatch(logging.Handler):
    def __init__(self, secrets):
        super().__init__()
        self.secrets = secrets
        self.leaked = False
        self.unchecked = False

    def emit(self, record):
        try:
            text = self.format(record)
            if any(secret in text for secret in self.secrets):
                self.leaked = True
        except Exception:
            self.unchecked = True


def explain(test, secrets):
    for line in test.lines[-SHOWN_LINES:]:
        line = hide(line, secrets)
        say(f"  agent test: {line if line.isprintable() else ascii(line)}")


def abort():
    try:
        for test in running:
            if test.process.returncode is None:
                with contextlib.suppress(OSError):
                    os.killpg(test.process.pid, signal.SIGKILL)
        os.write(1, f"FAIL: not finished within {HARD_SECONDS} s\n".encode())
    finally:
        os._exit(1)


def bound_run():
    timer = threading.Timer(HARD_SECONDS, abort)
    timer.daemon = True
    timer.start()


async def exchange(hass, test, key, wrong_key):
    port = await test.wait_for(maintenance.PORT, "the port of the agent test")
    check(0 < port < 65536, "the agent test listens")
    started = time.time()
    entry = await core.add_device(hass, port, key, wrong_key)
    epoch = await test.wait_for(maintenance.EPOCH, "the time from Home Assistant")
    finished = time.time()
    tolerance = maintenance.TOLERANCE_SECONDS
    check(
        int(started) - tolerance <= epoch <= finished + tolerance,
        "the agent received the current UTC time from the Home Assistant subscription",
    )
    say(f"  projected time {epoch - started:+.1f} s from the start of the flow, which took {finished - started:.1f} s")
    check(entry.state is ConfigEntryState.LOADED, "the entry stays loaded after the time")
    await hass.config_entries.async_unload(entry.entry_id)
    check(entry.state is ConfigEntryState.NOT_LOADED, "Home Assistant unloads the entry")


async def verify(hass, test, key, wrong_key, watch):
    secrets = (key, wrong_key)
    try:
        async with asyncio.timeout(TOTAL_SECONDS):
            await exchange(hass, test, key, wrong_key)
            code = await test.finish()
    except TimeoutError:
        raise SystemExit(f"FAIL: not finished within {TOTAL_SECONDS} s") from None
    check(code == 0, f"the agent test exits with status {code}")
    check(test.lines.count("running 1 test") == 1, "exactly one test ran")
    results = [line for line in test.lines if line.startswith("test result:")]
    check(len(results) == 1 and maintenance.RESULT.fullmatch(results[0]), "exactly one test passed")
    check(len(test.found(maintenance.PORT)) == len(test.found(maintenance.EPOCH)) == 1, "one port and one time reported")
    check(not any(secret in line for secret in secrets for line in test.lines), "no key in the output of the agent test")
    check(not watch.unchecked, "every Home Assistant log record could be inspected")
    check(not watch.leaked, "no key in the Home Assistant log")


async def scenario(hass, binary, key_file, key, wrong_key):
    secrets = (key, wrong_key)
    watch = SecretWatch(secrets)
    logging.getLogger().addHandler(watch)
    test = None
    try:
        command = [binary, "--exact", maintenance.TEST, "--ignored", "--nocapture", "--test-threads=1"]
        test = await maintenance.AgentTest.start(command, str(key_file))
        running.append(test)
        await verify(hass, test, key, wrong_key, watch)
    except BaseException as error:
        if test:
            with contextlib.suppress(Exception):
                explain(test, secrets)
        if isinstance(error, Exception):
            raise SystemExit(hide(f"FAIL: {type(error).__name__}: {error}", secrets)) from None
        raise
    finally:
        logging.getLogger().removeHandler(watch)
        if test:
            await test.stop()
            running.remove(test)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=pathlib.Path)
    arguments = parser.parse_args()
    if not arguments.binary.is_file():
        parser.error("the agent test executable is not a file")
    bound_run()
    core.run(str(arguments.binary.resolve()), scenario)
