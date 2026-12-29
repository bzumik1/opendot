import argparse
import array
import asyncio
import concurrent.futures
import importlib.util
import math
import pathlib
import sys
import tempfile
import wave

from aiohttp import web


def load(name):
    key = name.replace("-", "_")
    if key not in sys.modules:
        spec = importlib.util.spec_from_file_location(key, pathlib.Path(__file__).with_name(f"{name}.py"))
        sys.modules[key] = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(sys.modules[key])
    return sys.modules[key]


timers = load("ha-core-timers-check")
core, stall = timers.core, timers.stall
check, say, until = core.check, core.say, core.until

RATE = 16000
WORDS = 6
ATTEMPTS = 2
HEARD = "stop word: heard"
SILENCED = "timers: 1 dismissed by the Stop word"
MUSIC_SECONDS = 90
SPEECH_SECONDS = 30
NOTES = (262, 330, 392, 523, 440, 349, 294, 494)
PASSES = 3


class Bench(timers.Bench):
    def __init__(self, hass, binary, port, key_file, directory, model, speech):
        super().__init__(hass, binary, port, key_file, directory, None)
        self.model = model
        self.speech = speech
        self.option = True
        self.word = 0
        self.missed = 0

    def start(self):
        self.capture = timers.audio.Capture(self.directory / f"capture-{len(self.agents)}")
        core.Agent.source = "simulated-satellite"
        core.Agent.options = (
            "--output", "simulated",
            "--announce-source", timers.PROXY,
            "--announce-capture", str(self.capture.path),
            "--timers", str(self.state_file),
            *(("--local-stop", self.model) if self.option else ()),
            *(part for path, _ in self.speech for part in ("--simulated-speech", str(path))),
        )
        self.agent = core.Agent(self.binary, self.port, self.key_file)
        self.agents.append(self.agent)
        return self.agent

    async def console(self, line, expected):
        mark = self.agent.mark()
        self.agent.process.send(line)
        await self.agent.wait_for(mark, expected)

    async def speak(self, number):
        mark = self.agent.mark()
        self.agent.process.send(f"say {number}")
        await self.agent.wait_for(mark, "input: speaking from frame")
        return self.speech[number - 1][1]

    async def said(self, expected, message):
        mark = self.agent.mark()
        for attempt in range(ATTEMPTS):
            self.word = self.word % WORDS + 1
            seconds = await self.speak(self.word)
            try:
                async with asyncio.timeout(seconds + 2):
                    while not self.agent.since(mark, expected):
                        await asyncio.sleep(0.02)
            except TimeoutError:
                self.missed += 1
                say(f"note: {message}: the word was not acted on, attempt {attempt + 1}")
                await asyncio.sleep(1)
                continue
            check(True, f"{message}: {self.agent.since(mark, expected)[0]}")
            return
        check(False, f"{message}: '{expected}' within {ATTEMPTS} attempts, the agent has {self.agent.since(mark, HEARD)}")

    async def ignored(self, numbers, message):
        mark = self.agent.mark()
        for number in numbers:
            await asyncio.sleep(await self.speak(number) + 1)
        acted = [line for line in self.agent.lines[mark:] if "dismissed" in line or line.endswith(", stopped")]
        check(not acted, f"{message}: nothing is silenced or stopped {acted}")

    async def rings(self, message):
        mark = self.agent.mark()
        await self.create(2)
        await self.settle((0, 0, 1), f"{message}: a timer rings", 20)
        await self.heard(mark, f"{message}: the melody", PASSES, 30)
        return mark

    async def falls_silent(self, message):
        await self.settle((0, 0, 0), message)
        await self.quiet()
        await self.silence(message)


def words(recordings):
    found = sorted((recordings / "clean").glob("*.stop.pcm"))
    voices = {}
    for path in found:
        voices.setdefault(path.name.split(".")[0], []).append(path)
    picked = [paths[index] for index in range(WORDS) for paths in voices.values() if index < len(paths)][:WORDS]
    check(len(picked) == WORDS, f"{WORDS} recordings of the word")
    return picked


def speech(recordings, target):
    data = bytearray()
    for path in sorted((recordings / "libri").glob("*.pcm")):
        data += path.read_bytes()
        if len(data) >= SPEECH_SECONDS * RATE * 2:
            break
    check(len(data) >= SPEECH_SECONDS * RATE * 2, f"{SPEECH_SECONDS} s of speech without the word")
    target.write_bytes(data[: SPEECH_SECONDS * RATE * 2])
    return target


def music(path):
    samples = array.array("h")
    for index in range(MUSIC_SECONDS * RATE):
        note = NOTES[index // (RATE // 2) % len(NOTES)]
        samples.append(int(8000 * math.sin(2 * math.pi * note * index / RATE)))
    with wave.open(str(path), "wb") as file:
        file.setnchannels(1)
        file.setsampwidth(2)
        file.setframerate(RATE)
        file.writeframes(samples.tobytes())


async def serve(path):
    app = web.Application()
    app.router.add_get("/music.wav", lambda _: web.FileResponse(path))
    runner = web.AppRunner(app, access_log=None)
    await runner.setup()
    await web.TCPSite(runner, "127.0.0.1", 0).start()
    [(_, port), *_] = runner.addresses
    return runner, f"http://127.0.0.1:{port}/music.wav"


async def set_up(bench, proxy, key, wrong_key):
    hass = bench.hass
    await core.add_speech(hass)
    agent = bench.start()
    await agent.wait_for(0, "serving")
    await core.add_device(hass, proxy.port, key, wrong_key)
    await agent.wait_for(0, "voice: client subscribed")
    for domain in ("media_player", "timer_list", "assist_satellite"):
        await until(lambda: hass.states.async_entity_ids(domain), f"the {domain} entity appears")
    [bench.player] = hass.states.async_entity_ids("media_player")
    [bench.timer_list] = hass.states.async_entity_ids("timer_list")
    [bench.satellite] = hass.states.async_entity_ids("assist_satellite")
    await hass.services.async_call(
        "media_player", "volume_set", {"entity_id": bench.player, "volume_level": 1.0}, blocking=True
    )


async def is_satellite(bench, state, message):
    await until(lambda: bench.hass.states.get(bench.satellite).state == state, f"{message}: the satellite is {state}", 90)


async def connected(bench, proxy, message):
    mark = bench.agent.mark()
    proxy.accepting = True
    await bench.agent.wait_for(mark, "voice: client subscribed", 90)
    await is_satellite(bench, "idle", message)


async def over_the_melody(bench):
    say("-- the word over the melody")
    await bench.rings("connected")
    await bench.said(SILENCED, "connected")
    await bench.falls_silent("after the word")


async def without_a_client(bench, proxy):
    say("-- the word without a connection")
    await bench.create(8)
    await bench.settle((1, 0, 0), "started")
    mark = bench.agent.mark()
    proxy.accepting = False
    proxy.cut()
    await bench.agent.wait_for(mark, "voice: client gone")
    await is_satellite(bench, "unavailable", "cut")
    await bench.settle((0, 0, 1), "it rings without Home Assistant", 20)
    await bench.heard(mark, "without Home Assistant", PASSES, 30)
    await bench.said(SILENCED, "without Home Assistant")
    await bench.falls_silent("after the word")
    await connected(bench, proxy, "the connection is back")


async def after_a_restart(bench, proxy):
    say("-- the word after a restart, without a connection")
    await bench.create(15)
    await bench.settle((1, 0, 0), "started")
    await asyncio.sleep(1)
    proxy.accepting = False
    await bench.agent.kill()
    await is_satellite(bench, "unavailable", "killed")
    agent = bench.start()
    await agent.wait_for(0, "timers: restored 1 running", 20)
    await bench.settle((0, 0, 1), "it rings", 30)
    await bench.heard(0, "after the restart", PASSES, 30)
    await bench.said(SILENCED, "after the restart")
    check(not agent.since(0, "voice: client subscribed"), "Home Assistant had no part in it")
    await bench.falls_silent("after the word")
    await connected(bench, proxy, "back again")


async def muted(bench):
    say("-- the mute refuses the word")
    await bench.rings("before the mute")
    await bench.console("press 0", "input: pressed at frame")
    await asyncio.sleep(1)
    heard = bench.agent.mark()
    await bench.ignored((1, 2), "muted")
    check(not bench.agent.since(heard, HEARD), "muted: the detector hears nothing")
    await bench.settle((0, 0, 1), "muted: the timer still rings")
    mark = bench.agent.mark()
    await bench.console("release", "input: released at frame")
    await bench.heard(mark, "unmuted", PASSES, 30)
    await bench.said(SILENCED, "unmuted")
    await bench.falls_silent("after the word")


async def other_speech(bench):
    say("-- speech without the word")
    await bench.rings("before the speech")
    await bench.ignored((WORDS + 1,), "a ringing timer")
    await bench.settle((0, 0, 1), "the timer still rings")
    await bench.console("dismiss", "timers: 1 dismissed by a command")
    await bench.falls_silent("dismissed")


async def media(bench, url):
    say("-- music")
    mark = bench.agent.mark()
    await bench.hass.services.async_call(
        "media_player", "play_media",
        {"entity_id": bench.player, "media_content_id": url, "media_content_type": "music"},
        blocking=True,
    )
    await bench.agent.wait_for(mark, "media: first block", 30)
    await asyncio.sleep(3)
    size = bench.capture.size
    await bench.ignored((WORDS + 1,), "music and speech without the word")
    check(bench.capture.size > size and not bench.agent.since(mark, "media: ended"), "the music keeps playing")
    stopped = bench.agent.mark()
    await bench.said(", stopped", "over the music")
    await bench.quiet()
    await bench.silence("after the word over the music")
    check(bench.agent.since(stopped, HEARD), "the word ended the music")


async def without_the_option(bench, proxy):
    say("-- without the option")
    await bench.agent.kill()
    await is_satellite(bench, "unavailable", "killed")
    bench.option = False
    bench.start()
    await connected(bench, proxy, "without --local-stop")
    mark = await bench.rings("without --local-stop")
    await bench.ignored((1, 2, 3), "without --local-stop")
    await bench.settle((0, 0, 1), "the timer still rings")
    check(not bench.agent.since(0, "stop word"), "there is no second detector")
    await bench.console("dismiss", "timers: 1 dismissed by a command")
    await bench.falls_silent("dismissed")


def scenario(model, recordings):
    async def run(hass, binary, key_file, key, wrong_key):
        directory = pathlib.Path(key_file).parent
        port = core.free_port()
        proxy = stall.Proxy(port)
        clips = [(path, path.stat().st_size / 2 / RATE) for path in words(recordings)]
        clips.append((speech(recordings, directory / "speech.pcm"), SPEECH_SECONDS))
        music(directory / "music.wav")
        source, url = await serve(directory / "music.wav")
        bench = Bench(hass, binary, port, key_file, directory, model, clips)
        try:
            await set_up(bench, proxy, key, wrong_key)
            await over_the_melody(bench)
            await without_a_client(bench, proxy)
            await after_a_restart(bench, proxy)
            await muted(bench)
            await other_speech(bench)
            await media(bench, url)
            await without_the_option(bench, proxy)
        finally:
            for agent in bench.agents:
                await agent.kill()
            await source.cleanup()
        say(f"note: {bench.missed} spoken words needed another attempt")
        log = "".join(core.Agent.log)
        check(key not in log and wrong_key not in log, "no key in the agent's log")

    return run


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    parser.add_argument("model")
    parser.add_argument("recordings", type=pathlib.Path)
    arguments = parser.parse_args()
    core.run(arguments.agent, scenario(arguments.model, arguments.recordings))
