import argparse
import asyncio
import base64
import fcntl
import importlib.util
import os
import pathlib
import shutil
import signal
import subprocess
import tempfile
import time
from importlib.metadata import version

spec = importlib.util.spec_from_file_location("ha_voice_check", pathlib.Path(__file__).with_name("ha-voice-check.py"))
voice = importlib.util.module_from_spec(spec)
spec.loader.exec_module(voice)
api, check_run, check, say = voice.api, voice.check_run, voice.check, voice.say

TERM, INT = signal.SIGTERM, signal.SIGINT
SERVICE_SECONDS = 5
PROMPT = 1.5
STUCK = 3.5
NAMES = {TERM: "SIGTERM", INT: "SIGINT"}


class Bench:
    def __init__(self, binary, port, key, key_file):
        self.binary, self.port, self.key, self.key_file = binary, port, key, key_file

    async def agent(self, source="synthetic"):
        agent = voice.Agent(self.binary, self.port, self.key_file, source)
        await agent.wait_for("commands on stdin" if source else "serving")
        return agent

    async def session(self):
        agent = await self.agent()
        client = await voice.connect(self.port, self.key)
        assist = voice.Assist(client)
        await client.device_info()
        await agent.command("mute off")
        return agent, client, assist

    def muffled(self):
        agent = subprocess.Popen(
            [*self.binary, "serve", "--listen", f"127.0.0.1:{self.port}", "--mac", api.MAC,
             "--encryption-key-file", self.key_file, "--voice", "synthetic"],
            stdin=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        for line in agent.stderr:
            if b"commands on stdin" in line:
                return agent
        raise SystemExit(f"FAIL: the agent ended with status {agent.wait()}")


def ended(label, result, limit, log=None):
    code, elapsed = result
    check(code == 0, f"{label}: the agent ends with status 0 ({code})")
    check(elapsed < limit, f"{label}: it takes {elapsed:.2f} s, less than {limit} s")
    if log is not None:
        check(log.count("stopped\n") == 1 and sum("stopping on " in line for line in log) <= 1, f"{label}: it stops once")


async def aborted(assist, label):
    try:
        await asyncio.wait_for(assist.ended.wait(), 10)
    except TimeoutError:
        raise SystemExit(f"FAIL: {label}: the client gets no abort") from None
    check(assist.stops == [True], f"{label}: the client is told to abort, once")


async def end(agent, *numbers):
    return await asyncio.to_thread(agent.process.end, numbers, SERVICE_SECONDS, 0.05)


async def without_voice(bench):
    for number in (TERM, INT):
        agent = await bench.agent(source=None)
        client = await voice.connect(bench.port, bench.key)
        mark = len(api.AGENT_LOG)
        result = await end(agent, number)
        ended(f"voice off, {NAMES[number]}", result, PROMPT, api.AGENT_LOG[mark:])
        await client.disconnect(force=True)


async def without_client(bench):
    for numbers in ((TERM,), (INT,), (TERM, TERM, INT)):
        agent = await bench.agent()
        mark = len(api.AGENT_LOG)
        result = await end(agent, *numbers)
        ended(f"no client, {', '.join(NAMES[n] for n in numbers)}", result, PROMPT, api.AGENT_LOG[mark:])


async def middle(bench):
    for number in (TERM, INT):
        label = f"middle, {NAMES[number]}"
        agent, client, assist = await bench.session()
        mark = len(api.AGENT_LOG)
        await agent.command("start 900")
        await assist.received(10)
        ending = asyncio.create_task(end(agent, number, TERM))
        await aborted(assist, label)
        assist.event("VOICE_ASSISTANT_RUN_END")
        result = await ending
        count = len(assist.frames)
        check(b"".join(assist.frames) == voice.synthetic(count), f"{label}: the {count} frames before it are whole")
        ended(label, result, PROMPT, api.AGENT_LOG[mark:])
        await client.disconnect(force=True)


async def not_reading(bench):
    label = "client that does not read"
    agent, client, assist = await bench.session()
    mark = len(api.AGENT_LOG)
    await agent.command("start 900")
    await assist.received(10)
    taken = len(assist.frames)
    time.sleep(0.5)
    result = agent.process.end((TERM, TERM), SERVICE_SECONDS, 0.1)
    check(len(assist.frames) == taken, f"{label}: it read nothing until the agent ended")
    await aborted(assist, label)
    count = len(assist.frames)
    check(count > taken, f"{label}: before it come the {count - taken} frames sent since")
    check(b"".join(assist.frames) == voice.synthetic(count), f"{label}: all {count} frames are whole")
    log = api.AGENT_LOG[mark:]
    check(any("the stop reached the client's host, no answer" in line for line in log), f"{label}: the agent says so")
    ended(label, result, STUCK, log)
    await client.disconnect(force=True)


async def log_fails(bench, label, spoil):
    agent = bench.muffled()
    try:
        client = await voice.connect(bench.port, bench.key)
        assist = voice.Assist(client)
        await client.device_info()
        agent.stdin.write(b"mute off\nstart 900\n")
        agent.stdin.flush()
        await assist.received(5)
        await spoil(agent)
        count = len(assist.frames)
        try:
            await assist.received(count + 20)
        except TimeoutError:
            raise SystemExit(f"FAIL: {label}: the run stands still, agent status {agent.poll()}") from None
        check(True, f"{label}: the run goes on")
        started = time.monotonic()
        agent.send_signal(TERM)
        await aborted(assist, label)
        assist.event("VOICE_ASSISTANT_RUN_END")
        try:
            code = await asyncio.to_thread(agent.wait, SERVICE_SECONDS)
        except subprocess.TimeoutExpired:
            code = None
        ended(label, (code, time.monotonic() - started), PROMPT)
        await client.disconnect(force=True)
    finally:
        agent.kill()
        agent.wait()
        agent.stdin.close()
        agent.stderr.close()


async def full_log(bench):
    async def fill(agent):
        fcntl.fcntl(agent.stderr, fcntl.F_SETPIPE_SZ, 4096)
        for _ in range(500):
            agent.stdin.write(b"status\n")
        await asyncio.to_thread(agent.stdin.flush)

    await log_fails(bench, "log that nobody reads", fill)


async def closed_log(bench):
    async def close(agent):
        agent.stderr.close()
        agent.stdin.write(b"status\n")
        agent.stdin.flush()

    await log_fails(bench, "closed log", close)


SCENARIOS = {
    "without-voice": without_voice,
    "without-client": without_client,
    "middle": middle,
    "not-reading": not_reading,
    "full-log": full_log,
    "closed-log": closed_log,
}


async def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary")
    parser.add_argument("--port", type=int, default=16055)
    parser.add_argument("--runner")
    parser.add_argument("--only", action="append", choices=SCENARIOS)
    args = parser.parse_args()
    say(f"aioesphomeapi {version('aioesphomeapi')}")
    directory = tempfile.mkdtemp(prefix="opendot-stop-")
    try:
        key = base64.b64encode(os.urandom(32)).decode()
        key_file = api.write_key_file(directory, "api.key", api.MAC, key)
        bench = Bench([args.runner, args.binary] if args.runner else [args.binary], args.port, key, key_file)
        for name in args.only or SCENARIOS:
            await SCENARIOS[name](bench)
        check(key not in "".join(api.AGENT_LOG), "the key is not in the agent log")
    finally:
        shutil.rmtree(directory)


if __name__ == "__main__":
    check_run.run(main)
