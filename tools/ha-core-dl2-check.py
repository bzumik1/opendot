import argparse
import asyncio
import functools
import importlib.util
import pathlib
import re
import sys
import tempfile

from homeassistant.helpers import entity_registry


def load(name):
    key = name.replace("-", "_")
    if key not in sys.modules:
        spec = importlib.util.spec_from_file_location(key, pathlib.Path(__file__).with_name(f"{name}.py"))
        sys.modules[key] = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(sys.modules[key])
    return sys.modules[key]


answerer = load("ha-core-answer-check")
dl2 = load("dl2_audio")
announcer = answerer.announcer
core = answerer.core
audio = answerer.audio
check = core.check
until = core.until

FREQUENCY = 550
FORMAT = (dl2.RATE, dl2.CHANNELS)
OUTPUTS = ("simulated-dl2", "simulated")
REFUSAL = "96 kHz stereo"


class Place(answerer.Place):
    async def playing(self, label, frames=dl2.RATE // 4):
        await until(lambda: len(self.heard()) == 1, f"{label}: the answer reaches the output")
        begin = self.heard()[0][0]
        await until(
            lambda: self.player.capture.size > begin + dl2.FRAME_BYTES * frames, f"{label}: its samples flow"
        )
        return begin

    def sound(self, label):
        begin, rate, channels = self.heard()[0]
        check((rate, channels) == FORMAT, f"{label}: the output is {REFUSAL}, 16 bit ({rate} Hz, {channels} ch logged)")
        check(begin % dl2.FRAME_BYTES == 0, f"{label}: the answer starts on a frame")
        return begin

    async def whole(self, label):
        begin = self.sound(label)
        check(
            self.satellite.size_at_end() == self.player.capture.size,
            f"{label}: the last sample is out before the satellite turns idle",
        )
        return begin, await self.player.capture.aread(begin)

    async def judged(self, label, judge, *arguments):
        for ok, text in await asyncio.to_thread(judge, *arguments):
            check(ok, f"{label}: {text}")

    async def whole_answer(self, label, percent=70, muted=False, seconds=1):
        await self.say(f"tone {FREQUENCY} {seconds}")
        self.begin()
        await self.run()
        await self.reported(True, label)
        check(self.satellite.states == answerer.WHOLE, f"{label}: listening, processing, responding, idle")
        check(len(self.heard()) == 1, f"{label}: one sound and no cue")
        _, samples = await self.whole(label)
        await self.judged(label, dl2.judge_tone, samples, seconds, FREQUENCY, percent, muted)


async def levels(place):
    for percent, muted in ((100, False), (35, False), (100, True)):
        await place.player.level(percent, muted)
        await place.whole_answer(f"answer at {percent} %{', muted' * muted}", percent, muted)
    await place.player.level(70)


async def changes(place, before, after, label, seconds=3):
    await place.player.level(*before)
    await place.say(f"tone {FREQUENCY} {seconds}")
    place.begin()
    await place.run()
    begin = await place.playing(label)
    issued = (place.player.capture.size - begin) // dl2.FRAME_BYTES
    await place.player.level(*after)
    check(place.satellite.state == "responding", f"{label}: the satellite is still responding")
    run = core.event_names(core.pipeline_runs(place.hass)[-1])
    check(run[-1] == "run-end", f"{label}: the pipeline ended long before")
    await place.reported(True, label)
    _, samples = await place.whole(label)
    await place.judged(label, dl2.judge_change, samples, seconds, FREQUENCY, before, after, issued)
    await place.player.level(70)


async def stops(place):
    for name, stop in (
        ("stop", lambda: place.agent.command("stop")),
        ("media_stop", lambda: place.player.call("media_stop")),
    ):
        label = f"{name} in the answer"
        await place.say(f"tone {FREQUENCY} 20")
        place.begin()
        await place.run()
        await place.playing(label)
        await stop()
        await place.reported(False, label)
        await place.silent(label)
        begin = place.sound(label)
        check(
            place.satellite.size_at_end() == place.player.capture.size,
            f"{label}: the satellite turns idle after the last sample",
        )
        await place.judged(label, dl2.judge_part, await place.player.capture.aread(begin), FREQUENCY, 70)
        await place.whole_answer(f"the answer after {name}")


async def refused(place):
    await place.player.level(100)
    await place.whole_answer("an answer on the old output")
    raise SystemExit("FAIL: the old output is accepted")


async def trial(place, refusal):
    if refusal:
        try:
            await refused(place)
        except SystemExit as stop:
            message = str(stop.code)
            check(message.startswith("FAIL: ") and REFUSAL in message, f"the old output is refused: {message[6:]}")
        return
    await levels(place)
    await changes(place, (100, False), (20, False), "volume 100 to 20 % in an answer")
    await changes(place, (100, False), (100, True), "mute in an answer")
    await stops(place)


async def scenario(hass, binary, key_file, key, wrong_key, output, refusal):
    port = core.free_port()
    directory = pathlib.Path(tempfile.mkdtemp())
    agents = []

    def make_agent():
        capture = audio.Capture(directory / "capture")
        core.Agent.options = (
            "--output", output, "--announce-capture", str(capture.path),
            "--announce-source", answerer.SPEECH, "--announce-source", answerer.MEDIA,
        )
        agents.append(core.Agent(binary, port, str(key_file)))
        return agents[-1]

    try:
        answerer.watch_reports()
        await core.add_speech(hass)
        agent = make_agent()
        await agent.wait_for(0, "serving")
        entry = await core.add_device(hass, port, key, wrong_key)
        core.ENTITIES = core.ENTITIES | {"0/media_player/Announcer"}
        core.Satellite = answerer.Satellite
        satellite, _ = await core.check_entities(hass, entry)
        await agent.wait_for(0, "voice: client subscribed")
        items = entity_registry.async_entries_for_config_entry(entity_registry.async_get(hass), entry.entry_id)
        [entity_id] = [item.entity_id for item in items if item.domain == "media_player"]
        player = satellite.player = announcer.Announcer(hass, entity_id, audio.Capture(directory / "capture"))
        await core.quiet_start(hass, agent)
        await agent.command("mute off")
        await trial(Place(hass, agent, satellite, player), refusal)
    finally:
        for agent in agents:
            await agent.kill()
    log = "".join(core.Agent.log)
    check(key not in log and wrong_key not in log, "no key in the agent's log")
    check(not any(text in log for text in answerer.SECRETS), "no address, path, answer or message in the agent's log")
    check(not re.search(r"[0-9a-zA-Z_-]{22,}", log.replace("opendot-000001", "")), "nothing like a token in the agent's log")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    parser.add_argument("--output", choices=OUTPUTS, default=OUTPUTS[0])
    parser.add_argument("--expect-refusal", action="store_true")
    arguments = parser.parse_args()
    if arguments.expect_refusal == (arguments.output == OUTPUTS[0]):
        parser.error("--expect-refusal goes with --output simulated and only with it")
    core.run(
        arguments.agent,
        functools.partial(scenario, output=arguments.output, refusal=arguments.expect_refusal),
    )
