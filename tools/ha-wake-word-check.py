import argparse
import asyncio
import base64
import importlib.util
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
from importlib.metadata import version

spec = importlib.util.spec_from_file_location("ha_voice_input_check", pathlib.Path(__file__).with_name("ha-voice-input-check.py"))
chain = importlib.util.module_from_spec(spec)
spec.loader.exec_module(chain)
voice, api, check, LOG = chain.voice, chain.api, chain.check, chain.LOG

PHRASE = "Okay Nabu"
RATE = 16000
WARM = 1.6
QUIET = 2.5
SPOKEN = {
    "word": "okay nabu",
    "sentences": "Turn on the light in the kitchen. What is the weather going to be like tomorrow? Okay, so now we have to decide.",
    "other": "hey jarvis",
}


def record(directory, voice_name):
    recordings = {}
    for name, text in SPOKEN.items():
        wav, pcm = directory / f"{name}.wav", directory / f"{name}.pcm"
        subprocess.run(["flite", "-voice", voice_name, "-o", wav, "-t", text], check=True)
        trim = ["silence", "1", "0.01", "0.5%", "reverse", "silence", "1", "0.01", "0.5%", "reverse"]
        subprocess.run(["sox", "-R", wav, "-r", str(RATE), "-c", "1", "-b", "16", "-t", "raw", pcm, "gain", "-n", "-6", *trim], check=True)
        recordings[name] = pcm.read_bytes()
    tone = ["synth", "3", "sine", "440", "synth", "3", "sine", "amod", "4", "gain", "-n", "-6"]
    subprocess.run(["sox", "-R", "-n", "-r", str(RATE), "-c", "1", "-b", "16", "-t", "raw", directory / "tone.pcm", *tone], check=True)
    recordings["tone"] = (directory / "tone.pcm").read_bytes()
    recordings["twice"] = recordings["word"] + bytes(RATE) + recordings["word"]
    paths = []
    for name, data in recordings.items():
        path = directory / f"{name}.pcm"
        path.write_bytes(data)
        paths += ["--simulated-speech", str(path)]
    return paths, {name: (i + 1, len(data) / 2 / RATE) for i, (name, data) in enumerate(recordings.items())}


class Bench:
    def __init__(self, agent, port, key, recordings):
        self.agent = agent
        self.port = port
        self.key = key
        self.recordings = recordings
        self.assist = None

    async def connect(self):
        self.assist = voice.Assist(await voice.connect(self.port, self.key))
        await self.assist.client.device_info()

    async def runs(self):
        return int((await self.agent.command("status")).split("run ")[1].split()[0])

    async def ready(self):
        await chain.until_open(self.agent)
        await asyncio.sleep(WARM)
        self.assist.reset()

    async def say(self, name):
        number, seconds = self.recordings[name]
        since = len(LOG)
        await self.agent.command(f"say {number}")
        first, last = await self.agent.logged(r"input: speaking from frame (\d+) to frame (\d+)", since)
        return first, last, seconds

    async def nothing(self, before, message):
        await asyncio.sleep(QUIET)
        check(await self.runs() == before and self.assist.request is None, message)

    async def activation(self, microphones=None, name="word"):
        await self.ready()
        before, since = await self.runs(), len(LOG)
        first, _, _ = await self.say(name)
        last = first + self.recordings["word"][1] * chain.RATE
        await asyncio.wait_for(self.assist.started.wait(), 15)
        [started] = await self.agent.logged(r"input: started at frame (\d+)", since)
        _, flags, _, phrase = self.assist.request
        check(phrase == PHRASE, f"the run names the wake word {phrase!r}")
        check(flags == 1, "the run starts at speech recognition, not at a wake word stage")
        delay = chain.milliseconds(started - last)
        check(0 < delay < 1500, f"the run starts {delay:.0f} ms after the end of the word")
        await self.assist.received(12)
        check(await self.runs() == before + 1, "one new run")
        if microphones:
            _, newest = microphones.locate(self.assist.frames[:12], started)
            check(newest[0] - chain.TAPS + 1 >= started, "the run holds nothing captured before the detection")
        return before + 1

    async def finish(self):
        self.assist.event("VOICE_ASSISTANT_STT_VAD_END")
        self.assist.finish()
        await self.agent.idle()
        self.assist.reset()

    async def works(self, microphones=None):
        run = await self.activation(microphones)
        await self.finish()
        await self.nothing(run, "no second run from the same word")


async def off(binary, port, key, key_file, paths, recordings):
    print("-- off by default")
    LOG.clear()
    agent = chain.Agent(binary, port, key_file, "simulated-ul9:stepped", *paths)
    try:
        await agent.wait_for("commands on stdin")
        bench = Bench(agent, port, key, recordings)
        await bench.connect()
        await bench.ready()
        check("wake: off\n" in LOG, "the agent says that it does not listen")
        await bench.say("word")
        await bench.nothing(0, "the spoken wake word starts nothing")
        await bench.assist.client.disconnect()
    finally:
        agent.stop()


async def unverified(binary, port, key, key_file, options, recordings):
    print("-- an unknown mute state")
    LOG.clear()
    agent = chain.Agent(binary, port, key_file, "simulated-ul9:unverified:stepped", *options)
    try:
        await agent.wait_for("commands on stdin")
        bench = Bench(agent, port, key, recordings)
        await bench.connect()
        await asyncio.sleep(WARM)
        await bench.say("word")
        await bench.nothing(0, "the spoken wake word starts nothing")
        await bench.assist.client.disconnect()
    finally:
        agent.stop()


async def interrupted(bench, command, after):
    print(f"-- {command or 'lost client'} in the middle of the word")
    await bench.ready()
    before, since = await bench.runs(), len(LOG)
    _, _, seconds = await bench.say("word")
    await asyncio.sleep(seconds * after)
    if command:
        await bench.agent.command(command)
        await bench.agent.logged(r"input: closed at frame (\d+)", since)
    else:
        await bench.assist.client.disconnect(force=True)
        await bench.agent.logged(r"voice: client (gone)", since)
        await bench.connect()
    if command == "press 0":
        await asyncio.sleep(seconds)
        await bench.agent.command("release")
    await bench.nothing(before, "half a word, or the old history, starts nothing")


async def listening(binary, port, key, key_file, options, recordings):
    LOG.clear()
    microphones = chain.Microphones()
    agent = chain.Agent(binary, port, key_file, "simulated-ul9:stepped", *options)
    try:
        await agent.wait_for("wake: ")
        check(f'wake: on, "{PHRASE}"\n' in LOG, "the agent names the word it listens for")
        bench = Bench(agent, port, key, recordings)

        print("-- the word before any client")
        await chain.until_open(agent)
        await asyncio.sleep(WARM)
        _, _, seconds = await bench.say("word")
        await asyncio.sleep(seconds)
        await bench.connect()
        await bench.nothing(0, "a client that comes after the word gets no run")

        print("-- the word")
        await bench.works(microphones)
        await bench.works()

        for name in ("sentences", "other", "tone"):
            print(f"-- {name}")
            await bench.ready()
            before = await bench.runs()
            _, _, seconds = await bench.say(name)
            await asyncio.sleep(seconds)
            await bench.nothing(before, "nothing starts")

        print("-- the word while muted")
        await bench.ready()
        before, since = await bench.runs(), len(LOG)
        await agent.command("press 0")
        await agent.logged(r"input: closed at frame (\d+), (muted)", since)
        _, _, seconds = await bench.say("word")
        await asyncio.sleep(seconds)
        await agent.command("release")
        await bench.nothing(before, "a word spoken while muted starts nothing, not even after the release")
        await bench.works()

        for command in ("press 0", "xrun", "gap", "clock", "events", "unplug", None):
            await interrupted(bench, command, 0.5)
        await interrupted(bench, "xrun", 1)
        await bench.works()

        print("-- the word again while its run is active")
        run = await bench.activation(name="twice")
        await asyncio.sleep(bench.recordings["twice"][1])
        check(await bench.runs() == run, "the second word starts nothing during the run")
        await bench.finish()
        await bench.nothing(run, "and nothing after it")

        print("-- the word during an explicit run")
        await bench.ready()
        before = await bench.runs()
        await agent.command("start 900")
        await bench.assist.received(5)
        check(bench.assist.request[3] is None or bench.assist.request[3] == "", "an explicit run names no wake word")
        _, _, seconds = await bench.say("word")
        await asyncio.sleep(seconds + 0.5)
        await bench.finish()
        await bench.nothing(before + 1, "the word starts nothing after the run")
        await bench.works()

        print("-- the console closes")
        await bench.ready()
        await bench.say("word")
        agent.process.stdin.close()
        await agent.wait_for("console closed")
        await asyncio.sleep(QUIET)
        check(bench.assist.request is None, "a word in progress starts nothing")
        await bench.assist.client.disconnect()
    finally:
        agent.stop()
    check(key not in "".join(LOG), "the key is not in the agent log")


async def real_time(binary, port, key, key_file, options, recordings):
    print("-- the clock of the host")
    LOG.clear()
    agent = chain.Agent(binary, port, key_file, "simulated-ul9", *options)
    try:
        await agent.wait_for("commands on stdin")
        bench = Bench(agent, port, key, recordings)
        await bench.connect()
        await bench.works(chain.Microphones())
        await interrupted(bench, "stall", 0.5)
        await bench.works()
        await bench.assist.client.disconnect()
    finally:
        agent.stop()


async def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary")
    parser.add_argument("model", type=pathlib.Path)
    parser.add_argument("--port", type=int, default=16056)
    parser.add_argument("--runner")
    parser.add_argument("--flite-voice", default="slt")
    args = parser.parse_args()
    binary = [args.runner, args.binary] if args.runner else [args.binary]
    print(f"aioesphomeapi {version('aioesphomeapi')}")
    directory = pathlib.Path(tempfile.mkdtemp(prefix="opendot-wake-word-"))
    key = base64.b64encode(os.urandom(32)).decode()
    key_file = api.write_key_file(str(directory), "api.key", api.MAC, key)
    try:
        paths, recordings = record(directory, args.flite_voice)
        source = ["--encryption-key-file", key_file, "--voice", "simulated-ul9"]
        model = ["--wake-word", str(args.model)]
        wrong = directory / "wrong.tflite"
        wrong.write_bytes(args.model.read_bytes()[:-1] + b"?")
        voice.refused_start(binary, [*source, "--wake-word", str(wrong)], "not one of the pinned ones", "a changed model is refused")
        voice.refused_start(binary, [*source, "--wake-word", "/dev/zero"], "not a regular file", "a device is not a model")
        voice.refused_start(binary, [*source, "--simulated-speech", "/dev/zero"], "not a regular file", "a device is not a recording")
        voice.refused_start(binary, ["--encryption-key-file", key_file, "--voice", "synthetic", *model], "need --voice simulated-ul9", "the synthetic source takes no wake word")
        voice.refused_start(binary, model, "need --voice", "a wake word needs a voice source")
        await off(binary, args.port, key, key_file, paths, recordings)
        await unverified(binary, args.port, key, key_file, [*paths, *model], recordings)
        await listening(binary, args.port, key, key_file, [*paths, *model], recordings)
        await real_time(binary, args.port, key, key_file, [*paths, *model], recordings)
    finally:
        shutil.rmtree(directory)
    print("PASS")


if __name__ == "__main__":
    sys.exit(asyncio.run(main()))
