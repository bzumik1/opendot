import argparse
import asyncio
import base64
import importlib.util
import os
import pathlib
import re
import shutil
import signal
import tempfile
import time
from importlib.metadata import version

from aioesphomeapi import (
    BinarySensorInfo,
    EntityCategory,
    MediaPlayerCommand,
    MediaPlayerEntityState,
    MediaPlayerFormatPurpose,
    MediaPlayerInfo,
    SensorInfo,
    TextSensorInfo,
)

spec = importlib.util.spec_from_file_location("ha_voice_check", pathlib.Path(__file__).with_name("ha-voice-check.py"))
voice = importlib.util.module_from_spec(spec)
spec.loader.exec_module(voice)
release_spec = importlib.util.spec_from_file_location("ring_release", pathlib.Path(__file__).with_name("ring_release.py"))
ring_release = importlib.util.module_from_spec(release_spec)
release_spec.loader.exec_module(ring_release)
api = voice.api
check_run = voice.check_run
check = check_run.check
say = check_run.say

LOG = api.AGENT_LOG
CEILING = 20
STEP_OF_50 = 11
STEP_OF_55 = 12
CHIPS = {"lp5036": [CEILING, 0, CEILING], "is31fl3246": [0, CEILING, CEILING]}
READY = [0, 0, CEILING]
SOURCES = {"synthetic": "synthetic", "ul9": "simulated-ul9:stepped"}
POLARITY = "set-is-muted"
STATUS = re.compile(
    r"panel: (lit|released), volume (\d+) %, mute (on|off), switch (\S+), voice mute (\S+) (.+), control (\S+), ring problem (yes|no|unknown), wake (on|off), peak (\d+)$"
)
LIT = re.compile(r"panel: ring (ready|volume|waiting) ")
OBJECT_ID = "announcer"
STABLE = 5
DIAGNOSTICS = {"ring_problem": BinarySensorInfo, "voice_control": TextSensorInfo, "voice_notice": TextSensorInfo}
NOTICE = "The last request was cancelled, check its result"
FEATURES = 4 | 8 | 1024
PLAYER_FEATURES = 0x36760D
PLAYER_FORMATS = [
    ("wav", 48000, 1, MediaPlayerFormatPurpose.DEFAULT, 2),
    ("wav", 0, 1, MediaPlayerFormatPurpose.ANNOUNCEMENT, 2),
]
PLAYER_SENSORS = {"output_problem", "announcement_notice", "spoken_answers"}
MEDIA = "http://media.invalid/answer.wav?token=not-for-any-log"
HARDWARE = ("/dev/input", "/dev/snd", "/dev/i2c", "/sys/")


def ring_history():
    return tempfile.TemporaryDirectory(prefix="opendot-ring-", dir="/dev/shm")


class Panel:
    def __init__(self, line):
        match = STATUS.match(line)
        if not match:
            raise SystemExit("FAIL: not a panel status")
        self.lit = match[1] == "lit"
        self.volume = int(match[2])
        self.output_muted = match[3] == "on"
        self.switch, self.mute, self.phase = match[4], match[5], match[6]
        self.control, self.problem = match[7], match[8]
        self.faulty = self.problem == "yes"
        self.wake = match[9] == "on"
        self.peak = int(match[10])


class Agent(voice.Agent):
    def __init__(self, binary, port, key_file, chip, source, polarity=POLARITY, output=True, history=None, player=False):
        options = [chip, str(CEILING), *([polarity] if polarity else [])]
        self.since = len(LOG)
        self.source = source
        self.history = history or ring_history()
        self.panel_options = ["--peripherals", "simulated-" + ":".join(options), "--ring-history", self.history.name]
        extra = [*self.panel_options, *(["--output", "simulated"] if output else [])]
        if output and not player:
            extra.append("--playback-disabled")
        super().__init__(binary, port, key_file, SOURCES[source], *extra)

    async def logged(self, text, since):
        async with asyncio.timeout(15):
            while not any(text in line for line in LOG[since:]):
                await asyncio.sleep(0.005)

    async def logged_release(self, since, chip):
        async with asyncio.timeout(15):
            while not ends_released(since, chip):
                await asyncio.sleep(0.005)

    async def panel(self, *commands):
        since = len(LOG)
        self.send("\n".join(f"panel {command}" for command in (*commands, "status")))
        async with asyncio.timeout(15):
            while True:
                for line in LOG[since:]:
                    if STATUS.match(line):
                        return Panel(line.strip())
                await asyncio.sleep(0.005)

    async def until(self, condition):
        async with asyncio.timeout(15):
            while not condition(status := await self.panel()):
                await asyncio.sleep(0.02)
        return status

    async def idle(self):
        await self.until(lambda status: status.phase == "idle")
        return await self.panel()

    async def start_by_button(self):
        async with asyncio.timeout(15):
            while True:
                since = len(LOG)
                await self.panel("tap action")
                if "panel: action refused, the input is not open\n" not in LOG[since:]:
                    return
                await asyncio.sleep(0.05)

    async def open_gate(self):
        if self.source == "synthetic":
            self.send("mute off")
        return await self.until(lambda status: status.control == "ready")


def rings(since):
    return [line.strip() for line in LOG[since:] if line.startswith("panel: ring ")]


def ring_mentions(since, chip):
    return ring_release.mentions(LOG, since, chip)


def ends_released(since, chip):
    return ring_release.ends_released(LOG, since, chip)


def shows(scene, color):
    return f"panel: ring {scene} 12 modules 255 x {color}".replace(", ", " ")


def open_files(process):
    for _ in range(100):
        try:
            return [os.readlink(entry) for entry in (process / "fd").iterdir()]
        except FileNotFoundError:
            time.sleep(0.01)
    raise SystemExit(f"FAIL: the open files of {process.name} never stayed the same during a look")


def owns_ring(process):
    for _ in range(100):
        if b"simulated-ring-owner" in (process / "cmdline").read_bytes().split(b"\0"):
            return True
        time.sleep(0.01)
    return False


def no_hardware(agent):
    parent = pathlib.Path(f"/proc/{agent.process.process.pid}")
    children = [pathlib.Path("/proc") / pid for path in (parent / "task").glob("*/children")
                for pid in path.read_text().split()]
    check(len(children) == 1 and owns_ring(children[0]), "the panel has an independent ring owner")
    for process in [parent, *children]:
        files = open_files(process)
        check(files and not any(name.startswith(HARDWARE) for name in files),
              f"none of the {len(files)} open files is an input, audio, I2C or sysfs file")
    return int(children[0].name)


async def owner_loss(agent, assist):
    await begin(agent, assist)
    pid = no_hardware(agent)
    handle = os.pidfd_open(pid)
    try:
        if b"simulated-ring-owner" not in pathlib.Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\0"):
            raise SystemExit("FAIL: the ring owner disappeared")
        signal.pidfd_send_signal(handle, signal.SIGKILL)
    finally:
        os.close(handle)
    await asyncio.wait_for(assist.ended.wait(), 10)
    check(assist.stops == [True], "losing the ring owner aborts speech once")
    await silent(agent, assist, "lost ring owner")
    await finish_faulty(agent, assist)
    since = len(LOG)
    assist.reset()
    status = await agent.panel("tap action")
    check(status.control == "blocked" and not status.wake and not assist.started.is_set()
          and "panel: action refused, the signalling is not verified\n" in LOG[since:],
          "no wake or button start after losing the owner")


async def begin(agent, assist, frames=5):
    assist.reset()
    since = len(LOG)
    await agent.until(lambda status: status.phase == "idle" and status.control == "ready")
    await agent.start_by_button()
    await assist.received(frames)
    await agent.logged(shows("ready", READY), since)
    check(LOG[since:].count("panel: action starts a run\n") == 1, "the action button starts a run and the ring shows that it is ready to speak")


async def silent(agent, assist, message):
    await assist.client.device_info()
    count = len(assist.frames)
    await asyncio.sleep(0.4)
    await assist.client.device_info()
    check(len(assist.frames) == count, f"{message}: no more audio")
    if agent.source == "synthetic":
        check(b"".join(assist.frames) == voice.synthetic(count), f"{message}: the {count} frames before it are complete")


async def finish(agent, assist):
    assist.event("VOICE_ASSISTANT_RUN_END")
    status = await agent.idle()
    check(not status.lit, "the ring is released when the run is over")


async def runs(agent, assist, chip):
    say("-- runs and volume")
    status = await agent.panel("tap volume-up")
    check(status.lit and status.volume == 55, "the volume button changes the simulated volume")
    check(rings(agent.since)[-1].startswith(shows("volume", [STEP_OF_55] * 3)), "the ring shows the volume")
    status = await agent.until(lambda status: not status.lit)
    await begin(agent, assist)
    since = len(LOG)
    status = await agent.panel("tap volume-down")
    check(status.volume == 50 and not rings(since), "the volume does not hide that the microphone is in use")
    assist.event("VOICE_ASSISTANT_STT_VAD_END")
    await agent.logged(shows("volume", [STEP_OF_50] * 3), since)
    await agent.logged(shows("waiting", CHIPS[chip]), since)
    await silent(agent, assist, "end of speech")
    assist.finish()
    status = await agent.idle()
    check(not status.lit and status.peak == CEILING, f"the ring is released, its peak was the ceiling of {CEILING}")
    await begin(agent, assist)
    await agent.panel("tap action")
    await asyncio.wait_for(assist.ended.wait(), 10)
    check(assist.stops == [True], "the second press of the action button stops the run")
    await silent(agent, assist, "stop button")
    await finish(agent, assist)


async def closed(agent, assist, chip, before, after, mute):
    say(f"-- {', '.join(before)} during a stream")
    await begin(agent, assist)
    await agent.panel("tap volume-up")
    since = len(LOG)
    status = await agent.panel(*before)
    check(status.mute == mute and not status.lit, f"mute {mute}, the ring is released")
    check(ring_mentions(since, chip) == ["release"], "the release is the only thing the ring was told")
    await asyncio.wait_for(assist.ended.wait(), 10)
    check(assist.stops == [True], "the run is aborted")
    await silent(agent, assist, before[0])
    since = len(LOG)
    if mute == "on":
        status = await agent.panel("tap action", "tap volume-up", "tap mute")
        check(status.mute == "on", "no button opens the microphone")
    for name in ("VOICE_ASSISTANT_STT_VAD_END", "VOICE_ASSISTANT_INTENT_START", "VOICE_ASSISTANT_TTS_START"):
        assist.event(name)
    await assist.client.device_info()
    status = await agent.panel()
    check(not status.lit and not rings(since), "late events of Home Assistant and buttons do not light the ring")
    if agent.source == "synthetic":
        agent.send("mute off")
        check((await agent.panel()).mute == mute, "the console cannot override the switch")
    await finish(agent, assist)
    count = len(assist.frames)
    await agent.panel(*after)
    await agent.until(lambda status: status.mute == "off")
    await asyncio.sleep(0.3)
    status = await agent.panel()
    check(status.phase == "idle" and len(assist.frames) == count and not rings(since), "open again: no audio, no light, no run by itself")


async def pulse(agent, assist, chip):
    say("-- a short mute during a stream")
    await begin(agent, assist)
    since = len(LOG)
    await agent.panel("switch 1", "switch 0")
    await asyncio.wait_for(assist.ended.wait(), 10)
    mentioned = ring_mentions(since, chip)
    check(assist.stops == [True] and mentioned[:1] == mentioned[-1:] == ["release"], "it aborts the run and releases the ring")
    await silent(agent, assist, "short mute")
    await finish(agent, assist)


async def write_errors(agent, assist, chip):
    say("-- writes that fail while the switch mutes")
    await begin(agent, assist)
    since = len(LOG)
    await agent.panel("fail 5 4", "switch 1")
    await agent.until(lambda status: not status.lit)
    lines = rings(since)
    check("not released" in lines[0] and ends_released(since, chip), f"the release is repeated until it works ({len(lines) - 1} times)")
    check(not any(LIT.match(line) for line in lines), "nothing is lit meanwhile")
    await finish(agent, assist)
    check((await agent.panel()).faulty, "the failed release is a fault; the working one while muted does not clear it")
    await agent.panel("switch 0")
    await agent.until(lambda status: not status.faulty)
    check(not any(LIT.match(line) for line in rings(since)), "open again, the signalling is verified without showing anything")


async def faults(agent, assist):
    say("-- faults of the ring")
    assist.reset()
    await agent.panel("take 5", "tap volume-up")
    status = await agent.until(lambda status: status.faulty)
    check(status.mute == "off" and not status.wake, "before a start: the missing module is a fault, the wake is off, the microphone stays as it was")
    since = len(LOG)
    await agent.panel("tap action", "wake")
    check("panel: action refused, the signalling is not verified\n" in LOG[since:], "the button starts nothing")
    check("panel: wake word ignored, the wake is off\n" in LOG[since:], "nor does the wake word")
    if agent.source == "synthetic":
        since = len(LOG)
        agent.send("start 5")
        await agent.logged("voice: refused, the signalling is not verified", since)
        check(True, "nor does the console")
    await verified(agent, assist, "before a start", "give 5")
    await agent.until(lambda status: not status.lit)

    await begin(agent, assist)
    since = len(LOG)
    await agent.panel("take 5")
    await asyncio.wait_for(assist.ended.wait(), 10)
    status = await agent.panel()
    check(status.faulty and assist.stops == [True], "during a run: the fault is found without any change of the scene and aborts it")
    check(status.mute == "off" and status.control == "blocked", "which is not a mute")
    await silent(agent, assist, "fault during a run")
    assist.event("VOICE_ASSISTANT_TTS_START")
    await agent.logged("late answer dropped, not played", since)
    await finish_faulty(agent, assist)
    check(any("check the result" in line for line in LOG[since:]), "the log asks to check the result")
    await agent.panel("tap action")
    check("panel: action refused, the signalling is not verified\n" in LOG[since:], "a new request is refused while the fault lasts")
    await verified(agent, assist, "after a run", "give 5")
    check(LOG[agent.since:].count("panel: signalling faulty, no run until it is verified\n") == 2, "each fault is reported once")

    await begin(agent, assist)
    status = await agent.panel("switch 1")
    await asyncio.wait_for(assist.ended.wait(), 10)
    check(not status.faulty and not status.lit, "the release by a mute is not a fault")
    await finish(agent, assist)
    await agent.panel("switch 0")
    await agent.until(lambda status: status.control == "ready")
    await agent.panel("take 5", "tap volume-up", "switch 1", "give 5")
    await asyncio.sleep(0.4)
    status = await agent.panel()
    check(status.faulty and not status.lit and status.control == "muted", "repaired while muted: dark, and still a fault until it can be verified")
    check("panel: too many faults, no run until ten quiet minutes have passed\n" in LOG[agent.since:], "the third fault within ten minutes holds the ring")
    await agent.panel("switch 0")
    await asyncio.sleep(STABLE + 1.5)
    status = await agent.panel()
    check(status.control == "blocked" and not status.wake, "five stable seconds are not enough any more")


async def finish_faulty(agent, assist):
    assist.event("VOICE_ASSISTANT_RUN_END")
    status = await agent.idle()
    check(status.faulty, "the end of the run does not clear the fault")


async def verified(agent, assist, when, repair):
    since = len(LOG)
    await asyncio.sleep(0.3)
    check((await agent.panel()).faulty, f"{when}: the fault stays while the module is missing")
    await assist.client.device_info()
    assist.reset()
    repaired = time.monotonic()
    await agent.panel(repair)
    await agent.until(lambda status: not status.faulty)
    check(time.monotonic() - repaired >= STABLE, f"{when}: not before {STABLE} s of good checks")
    await asyncio.sleep(0.4)
    await assist.client.device_info()
    status = await agent.panel()
    check(
        status.phase == "idle" and not assist.started.is_set() and not assist.frames,
        f"{when}: repaired and verified, no run starts by itself",
    )
    check(LOG[since:].count("panel: signalling verified, a new request may start a run\n") == 1, f"{when}: the recovery is reported once")


class Diagnostics:
    def __init__(self, client):
        self.client = client
        self.seen = {name: [] for name in DIAGNOSTICS}

    async def subscribe(self):
        entities, _ = await self.client.list_entities_services()
        found = {entity.object_id: entity for entity in entities}
        check(
            all(type(found[name]) is kind and found[name].entity_category == EntityCategory.DIAGNOSTIC for name, kind in DIAGNOSTICS.items()),
            "the ring problem, the voice control and the voice notice are read-only diagnostics",
        )
        others = {type(entity) for entity in entities} - {SensorInfo, *DIAGNOSTICS.values()}
        check(others == {MediaPlayerInfo}, "the media player is the only entity that takes commands")
        self.names = {found[name].key: name for name in DIAGNOSTICS}
        self.client.subscribe_states(self.heard)
        return self

    def heard(self, state):
        if name := self.names.get(state.key):
            value = None if state.missing_state else state.state
            if self.seen[name][-1:] != [value]:
                self.seen[name].append(value)

    def now(self):
        return tuple(values[-1] if values else "nothing" for values in self.seen.values())

    async def told(self, problem, control, notice, message):
        async with asyncio.timeout(15):
            while self.now() != (problem, control, notice):
                await asyncio.sleep(0.005)
        check(True, f"{message}: ring problem {problem}, control {control}, notice {notice}")


async def signalling(agent, assist, chip):
    say("-- diagnostics")
    told = await Diagnostics(assist.client).subscribe()
    if agent.source == "synthetic":
        await told.told(None, "mute_unknown", "none", "before the microphone's mute is known")
        agent.send("mute off")
    await told.told(False, "ready", "none", "verified")
    check(told.seen["voice_control"][-2:] == ["verifying", "ready"] and told.seen["ring_problem"] == [None, False], "unknown and verifying come before ready")
    check(not rings(agent.since), "the verification shows nothing")

    say("-- no light in time")
    assist.reset()
    since = len(LOG)
    await agent.panel("slow 30")
    await agent.start_by_button()
    await agent.logged("the ring was not confirmed in time", since)
    await told.told(True, "blocked", "none", "slow writes")
    await assist.client.device_info()
    check(not assist.frames, "no frame was sent")
    await agent.panel("slow 0")
    if assist.started.is_set():
        assist.event("VOICE_ASSISTANT_RUN_END")
    await told.told(False, "ready", "none", "fast again")
    assist.reset()
    await asyncio.sleep(0.4)
    check(not assist.started.is_set() and not assist.frames, "no run starts by itself")

    say("-- a fault while the answer is awaited")
    since = len(LOG)
    await agent.panel("wake")
    await assist.received(5)
    check("panel: the wake word starts a run\n" in LOG[since:], "the simulated wake word starts a run")
    assist.event("VOICE_ASSISTANT_STT_VAD_END")
    await agent.logged(shows("waiting", CHIPS[chip]), since)
    await asyncio.sleep(3.5)
    waiting = [line for line in rings(since) if line.startswith("panel: ring waiting ")]
    check(2 <= len(waiting) <= 5, f"the waiting ring changed its brightness {len(waiting) - 1} times in 3.5 s")
    since = len(LOG)
    await agent.panel("take 5")
    await told.told(True, "blocked", "none", "a fault after the listening")
    status = await agent.panel("wake", "tap volume-up")
    check(status.phase == "awaiting the end" and not assist.stops, "the answer may finish")
    assist.finish()
    status = await agent.idle()
    await assist.client.device_info()
    check(not assist.stops and assist.finished, "Home Assistant ends the run, nothing aborted it")
    since = len(LOG)
    await agent.panel("tap action")
    check("panel: action refused, the signalling is not verified\n" in LOG[since:], "but the next start is blocked")

    say("-- no remote bypass")
    for key in told.names:
        assist.client.switch_command(key, True)
        assist.client.button_command(key)
    player = await Speaker(assist.client).subscribe()
    for order in ("UNMUTE", "VOLUME_UP", "MUTE", "UNMUTE"):
        player.order(order)
    await assist.client.device_info()
    status = await agent.panel()
    check((status.control, status.problem, status.phase) == ("blocked", "yes", "idle"), "commands of a client change neither the block nor the fault")
    await agent.panel("switch 1", "give 5")
    await told.told(True, "muted", "none", "mute comes before the fault")
    await agent.panel("drop")
    await told.told(True, "mute_unknown", "none", "and so does an unknown mute")
    await agent.panel("switch 0", "report")
    await told.told(False, "ready", "none", "open and verified")

    say("-- a cancelled request")
    await begin(agent, assist)
    await agent.panel("switch 1")
    await told.told(False, "muted", NOTICE, "muted during a run")
    await asyncio.wait_for(assist.ended.wait(), 10)
    await finish(agent, assist)
    await agent.panel("switch 0")
    await told.told(False, "ready", NOTICE, "the notice stays")
    await begin(agent, assist)
    await told.told(False, "ready", "none", "until the next run starts")
    await agent.panel("tap action")
    await finish(agent, assist)


class Speaker:
    def __init__(self, client):
        self.client = client
        self.states = []

    async def subscribe(self):
        entities, _ = await self.client.list_entities_services()
        players = [entity for entity in entities if isinstance(entity, MediaPlayerInfo)]
        check(len(players) == 1, "there is one media player")
        self.info = players[0]
        self.sensors = PLAYER_SENSORS & {entity.object_id for entity in entities}
        self.client.subscribe_states(self.heard)
        await self.told(0)
        return self

    def heard(self, state):
        if isinstance(state, MediaPlayerEntityState) and state.key == self.info.key:
            self.states.append((round(state.volume * 100), state.muted, state.state.name))

    async def told(self, count):
        async with asyncio.timeout(10):
            while len(self.states) <= count:
                await asyncio.sleep(0.005)
        return self.states[-1]

    def order(self, command=None, **values):
        self.client.media_player_command(self.info.key, command=MediaPlayerCommand[command] if command else None, **values)

    async def answered(self, command=None, **values):
        count = len(self.states)
        self.order(command, **values)
        return await self.told(count)


async def agreed(agent, speakers, percent, muted, message):
    expected = (percent, muted, "IDLE")
    async with asyncio.timeout(10):
        while any(speaker.states[-1] != expected for speaker in speakers):
            await asyncio.sleep(0.005)
    status = await agent.panel()
    check((status.volume, status.output_muted) == (percent, muted), f"{message}: {percent} %, mute {'on' if muted else 'off'} for the panel and {len(speakers)} clients")
    return status


async def measured(agent, percent, muted):
    since = len(LOG)
    agent.send("output measure")
    await agent.logged("output: status ", since)
    found = [re.match(r"output: measured 9600 samples between (-?\d+) and (-?\d+)\n", line) for line in LOG[since:]]
    lowest, highest = next(tuple(map(int, match.groups())) for match in found if match)
    top = (0, 0) if muted else (32768 * percent / 100, 32767 * percent / 100)
    check(
        all(0 <= limit - size < 2 for limit, size in zip(top, (-lowest, highest))),
        f"a full-scale signal leaves the output between {lowest} and {highest}, never above {percent if not muted else 0} %",
    )


def fnv1(text):
    value = 0x811C9DC5
    for byte in text.encode():
        value = value * 0x01000193 % 2**32 ^ byte
    return value


async def output(agent, assist, port, key):
    say("-- output volume and mute")
    await agent.until(lambda status: status.phase == "idle" and status.mute == "off")
    first = await Speaker(assist.client).subscribe()
    second = await Speaker(await voice.connect(port, key)).subscribe()
    check(
        (first.info.object_id, first.info.key, first.info.feature_flags) == (OBJECT_ID, fnv1(OBJECT_ID), FEATURES),
        "it is the announcer, with volume, mute and volume steps only",
    )
    check(not first.info.supports_pause and not first.info.supported_formats, "it claims no pause and no format")
    check(not first.sensors, "and there is no sensor of a player")
    both = [first, second]
    since = len(LOG)
    first.order(volume=0.3)
    status = await agreed(agent, both, 30, False, "a client sets the volume")
    check(status.lit and rings(since)[-1].startswith("panel: ring volume "), "the ring shows the volume")
    await measured(agent, 30, False)
    second.order("VOLUME_UP")
    await agreed(agent, both, 35, False, "the other client steps up")
    await agent.panel("tap volume-down", "tap volume-down")
    await agreed(agent, both, 25, False, "the buttons step down twice")
    second.order("MUTE")
    await agreed(agent, both, 25, True, "a client mutes")
    await measured(agent, 25, True)
    await agent.panel("tap volume-up")
    await agreed(agent, both, 30, True, "a volume button does not unmute")
    await agent.panel("output-mute off")
    await agreed(agent, both, 30, False, "the panel unmutes")
    await agent.panel("output-mute toggle")
    await agreed(agent, both, 30, True, "the panel mutes")
    first.order("UNMUTE", volume=1.0)
    await agreed(agent, both, 100, False, "volume and unmute in one command")
    await measured(agent, 100, False)
    await agent.panel("tap volume-up")
    first.order("VOLUME_UP")
    await first.client.device_info()
    await agreed(agent, both, 100, False, "nothing goes above the top")
    first.order(volume=0.0)
    await agreed(agent, both, 0, False, "the bottom")
    await measured(agent, 0, False)
    second.order("VOLUME_DOWN")
    await second.client.device_info()
    await agreed(agent, both, 0, False, "nothing goes below it")

    say("-- refused commands")
    first.order(volume=0.4)
    await agreed(agent, both, 40, False, "a known state")
    for name, command, values in (
        ("NaN", None, {"volume": float("nan")}),
        ("infinity", None, {"volume": float("inf")}),
        ("minus infinity", None, {"volume": float("-inf")}),
        ("-0.01", None, {"volume": -0.01}),
        ("1.01", None, {"volume": 1.01}),
        ("55", None, {"volume": 55.0}),
        ("a bad volume with mute", "MUTE", {"volume": 2.0}),
        ("PLAY", "PLAY", {}),
        ("STOP with a volume", "STOP", {"volume": 0.9}),
        ("a URL", None, {"media_url": MEDIA}),
        ("an announcement with a volume", None, {"media_url": MEDIA, "announcement": True, "volume": 0.9}),
    ):
        since = len(LOG)
        check(await first.answered(command, **values) == (40, False, "IDLE"), f"{name}: the client is told the unchanged state")
        await agent.panel()
        check(any(line.startswith("output: refused, ") for line in LOG[since:]), f"{name}: refused")
    since = len(LOG)
    first.client.media_player_command(first.info.key + 1, volume=0.9)
    first.client.media_player_command(first.info.key, volume=0.9, device_id=7)
    await first.client.device_info()
    await agent.panel()
    check(LOG[since:].count("output: command for another entity ignored\n") == 2, "another key and another device are ignored")
    for line in ("output volume 101", "output volume -1", "output volume 5x", "output mute", "output louder"):
        since = len(LOG)
        agent.send(line)
        await agent.logged("output: refused, use ", since)
    await agreed(agent, both, 40, False, "after all of them")

    say("-- output mute and the microphone")
    await agent.until(lambda status: not status.lit)
    for command, mute in (("switch 1", "on"), ("drop", "unknown")):
        status = await agent.panel(command)
        check(status.mute == mute, f"{command}: the microphone's mute is {mute}")
        since = len(LOG)
        for order in ("MUTE", "UNMUTE", "VOLUME_UP", "UNMUTE"):
            first.order(order)
        first.order("UNMUTE", volume=0.4)
        second.order("UNMUTE")
        await first.client.device_info()
        await second.client.device_info()
        status = await agreed(agent, both, 40, False, "clients mute and unmute the output")
        status = await agent.panel("output-mute on", "output-mute off", *(["tap action"] if mute == "on" else []))
        check(status.mute == mute, f"the microphone's mute is still {mute}")
        check("panel: action starts a run\n" not in LOG[since:], "and no run starts")
        check(not any(LIT.match(line) for line in rings(since)), "the ring stays dark")
        await agent.panel("switch 0", "report")
        await agent.until(lambda status: status.mute == "off")
    await begin(agent, assist)
    frames = len(assist.frames)
    first.order("MUTE", volume=0.6)
    status = await agreed(agent, both, 60, True, "a client changes both during a run")
    check(status.mute == "off" and status.phase != "idle", "the microphone stays open, the run goes on")
    await assist.received(frames + 10)
    check(not assist.stops, "without an abort")
    first.order("UNMUTE")
    await agreed(agent, both, 60, False, "and unmutes")
    await agent.panel("tap action")
    await asyncio.wait_for(assist.ended.wait(), 10)
    await silent(agent, assist, "stopped run")
    assist.event("VOICE_ASSISTANT_RUN_END")
    await agent.until(lambda status: status.phase == "idle" and not status.lit)
    check(True, "the ring shows the last volume for a while, then it is released")

    say("-- several clients and a reconnect")
    third = await Speaker(await voice.connect(port, key)).subscribe()
    check(third.states[0] == (60, False, "IDLE"), "a new client is told the state at once")
    for step in range(30):
        first.order(volume=step / 100)
        second.order("MUTE" if step % 2 else "UNMUTE")
        await agent.panel("tap volume-up")
    for speaker in (first, second):
        await speaker.client.device_info()
    second.order("MUTE")
    await second.client.device_info()
    first.order(volume=0.45)
    await agreed(agent, [first, second, third], 45, True, "after 90 changes from three sides")
    await second.client.disconnect(force=True)
    await agent.panel("output-mute off", "tap volume-up")
    await agreed(agent, [first, third], 50, False, "changed while one client is away")
    second = await Speaker(await voice.connect(port, key)).subscribe()
    check(second.states[0] == (50, False, "IDLE"), "the first thing it is told after the reconnect is the present state")
    await agent.panel("tap volume-up")
    await agreed(agent, [first, second, third], 55, False, "and then every change")
    for speaker in (second, third):
        await speaker.client.disconnect()
    await agent.until(lambda status: not status.lit)


async def late_response(agent, assist):
    say("-- a client that answers late")
    for command, mute in (("switch 1", "on"), ("drop", "unknown"), ("tap action", "off")):
        await agent.until(lambda status: status.phase == "idle" and status.mute == "off")
        assist.reset()
        assist.delay = 0.8
        since = len(LOG)
        await agent.start_by_button()
        await asyncio.wait_for(assist.started.wait(), 10)
        status = await agent.panel(command)
        check(status.mute == mute and not status.lit, f"{command!r} before the answer: mute {mute}, the ring is released")
        dark = len(LOG)
        await asyncio.sleep(1.2)
        await assist.client.device_info()
        status = await agent.panel()
        check(not assist.frames and assist.stops == [True, True], "the answer that comes later gets no audio, only the abort once more")
        check(not status.lit and not rings(dark), "and does not light the ring")
        check(any("run" in line for line in LOG[since:]), "the run was requested")
        assist.delay = 0
        await finish(agent, assist)
        await agent.panel("switch 0", "report")


async def disconnection(agent, assist, chip, port, key):
    say("-- the client disconnects")
    for force in (True, False):
        await begin(agent, assist)
        since = len(LOG)
        await assist.client.disconnect(force=force)
        await agent.until(lambda status: status.phase == "idle")
        await agent.logged_release(since, chip)
        status = await agent.panel()
        check(not status.lit and ends_released(since, chip), f"disconnected mid-stream, force={force}: the ring is released")
        since = len(LOG)
        assist = voice.Assist(await voice.connect(port, key))
        await assist.client.device_info()
        await asyncio.sleep(0.3)
        check(not assist.started.is_set() and not assist.frames and not rings(since), "a new client gets no run and no light")
        await agent.start_by_button()
        await agent.logged("panel: action refused, waiting for the previous pipeline", since)
        check(not assist.started.is_set() and not assist.frames and not rings(since),
              "a button cannot overlap the lost pipeline or light the ring")
        assist.event("VOICE_ASSISTANT_RUN_END")
        await agent.logged("voice: previous pipeline ended after reconnect", since)
        check(not assist.started.is_set() and not rings(since), "ending the old pipeline starts nothing")
    say("-- the client disconnects before it answers")
    assist.delay = 5
    assist.reset()
    await agent.start_by_button()
    await asyncio.wait_for(assist.started.wait(), 10)
    await assist.client.disconnect(force=True)
    status = await agent.idle()
    check(not status.lit, "the ring is released")
    assist = voice.Assist(await voice.connect(port, key))
    await assist.client.device_info()
    await begin(agent, assist)
    await agent.panel("tap action")
    await finish(agent, assist)
    return assist


def mute_wins(since):
    reason = None
    count = 0
    for line in LOG[since:]:
        if "panel: switch 1" in line or "panel: events lost" in line or "panel: input closed" in line:
            reason = "a mute, lost events or a closed input"
        elif "panel: switch 0" in line or "panel: input open" in line:
            reason = None
        elif LIT.match(line):
            count += 1
            if reason:
                raise SystemExit(f"FAIL: the ring was lit after {reason}")
            values = [int(value) for value in re.findall(r"\d+", " ".join(re.findall(r"\[(.*?)\]", line)))]
            if not values or max(values) > CEILING:
                raise SystemExit(f"FAIL: the ring was lit above the ceiling of {CEILING}")
    check(count > 0, f"none of the {count} times the ring was lit was muted, unknown or above the ceiling")


async def chain(binary, port, key, key_file, chip, source):
    say(f"== {chip}, {source}")
    started = len(LOG)
    agent = Agent(binary, port, key_file, chip, source)
    try:
        await agent.wait_for("panel: input open")
        no_hardware(agent)
        assist = voice.Assist(await voice.connect(port, key))
        await assist.client.device_info()
        await agent.open_gate()
        check(not rings(started), "the ring is untouched until something is to be shown")
        await runs(agent, assist, chip)
        await closed(agent, assist, chip, ["switch 1"], ["switch 0"], "on")
        await closed(agent, assist, chip, ["drop"], ["report"], "unknown")
        await closed(agent, assist, chip, ["unplug"], ["plug"], "unknown")
        await pulse(agent, assist, chip)
        await write_errors(agent, assist, chip)
        await output(agent, assist, port, key)
        await late_response(agent, assist)
        assist = await disconnection(agent, assist, chip, port, key)
        mute_wins(agent.since)

        say("-- the agent is killed during a run and starts again")
        await begin(agent, assist)
        since = len(LOG)
        agent.stop()
        writes = 24 if chip == "lp5036" else 12
        check(LOG[since:].count(f"ring owner: disconnected, attempts=1, dark=12/12, writes={writes}\n") == 1,
              "after SIGKILL the ring owner restores every module")
        await assist.client.disconnect(force=True)
        agent = Agent(binary, port, key_file, chip, source, history=agent.history)
        await agent.wait_for("panel: input open")
        assist = voice.Assist(await voice.connect(port, key))
        await assist.client.device_info()
        status = await agent.panel()
        check((status.volume, status.output_muted, status.faulty) == (50, False, False), "the output is back at its first volume")
        check(not status.wake and status.control != "ready", "neither the mute nor the ring counts as verified")
        if source == "synthetic":
            check(status.mute == "unknown", "the mute state is unknown again")
        await asyncio.sleep(0.4)
        status = await agent.panel()
        check(not status.lit and status.phase == "idle" and not rings(agent.since), "no light and no run by itself")
        check(not assist.started.is_set() and not assist.frames, "no audio by itself")
        await agent.open_gate()

        say("-- the console closes during a run")
        await begin(agent, assist)
        since = len(LOG)
        agent.close_console()
        await agent.logged("console closed", since)
        await agent.logged_release(since, chip)
        await asyncio.wait_for(assist.ended.wait(), 10)
        await silent(agent, assist, "closed console")
        check(ends_released(since, chip) and not any(LIT.match(line) for line in rings(since)), "and nothing lights the ring again")
        mute_wins(agent.since)
        await assist.client.disconnect()
    finally:
        agent.stop()


async def extra(binary, port, key, key_file, chip, source):
    say(f"== {chip}, {source}, signalling")
    agent = Agent(binary, port, key_file, chip, source)
    try:
        await agent.wait_for("panel: input open")
        assist = voice.Assist(await voice.connect(port, key))
        await signalling(agent, assist, chip)
        await owner_loss(agent, assist)
        mute_wins(agent.since)
        await assist.client.disconnect()
        agent.stop()
        say(f"== {chip}, {source}, faults")
        agent = Agent(binary, port, key_file, chip, source)
        await agent.wait_for("panel: input open")
        assist = voice.Assist(await voice.connect(port, key))
        await assist.client.device_info()
        await agent.open_gate()
        await faults(agent, assist)
        mute_wins(agent.since)
        await assist.client.disconnect()
        await held(binary, port, key, key_file, chip, source, agent)
    finally:
        agent.stop()


async def held(binary, port, key, key_file, chip, source, agent):
    say("-- the agent is killed while the ring is held and starts again")
    options = ["--encryption-key-file", key_file, "--voice", SOURCES[source], *agent.panel_options]
    voice.refused_start(binary, options, "is used by another agent", "a second agent cannot take the history of a running one")
    agent.stop()
    agent = Agent(binary, port, key_file, chip, source, history=agent.history)
    try:
        await agent.wait_for("panel: input open")
        check(any("too many faults before the start" in line for line in LOG[agent.since:]), "the new agent knows of the three faults")
        assist = voice.Assist(await voice.connect(port, key))
        await assist.client.device_info()
        if source == "synthetic":
            agent.send("mute off")
        await agent.until(lambda status: status.mute == "off")
        end = time.monotonic() + STABLE + 1.5
        while time.monotonic() < end:
            status = await agent.panel("tap action")
            if status.control != "blocked" or status.wake or status.lit or not status.faulty:
                raise SystemExit("FAIL: a restart opened a held ring")
            await asyncio.sleep(0.2)
        check("panel: action refused, the signalling is not verified\n" in LOG[agent.since:], "a restart does not shorten the hold, every start is refused")
        check(not assist.started.is_set() and not assist.frames, "and no audio leaves")
        check(not any(LIT.match(line) for line in rings(agent.since)), "nothing lights the held ring")
        await assist.client.disconnect()
    finally:
        agent.stop()
    record = pathlib.Path(agent.history.name, "ring-faults")
    check(record.stat().st_size == 256, "the history is one small record")
    record.write_bytes(record.read_bytes()[:100])
    for directory, control, message in (
        (agent.history, "blocked", "a damaged history holds the ring"),
        (ring_history(), "verifying", "an agent with its own directory is not held by the others"),
    ):
        other = Agent(binary, port, key_file, chip, source, history=directory)
        try:
            await other.wait_for("panel: input open")
            if source == "synthetic":
                other.send("mute off")
            status = await other.until(lambda status: status.mute == "off")
            check(status.control == control and not status.wake, message)
        finally:
            other.stop()


async def unverified(binary, port, key, key_file, chip):
    say(f"== {chip}, unverified polarity")
    agent = Agent(binary, port, key_file, chip, "synthetic", None, output=False)
    try:
        await agent.wait_for("panel: input open")
        assist = voice.Assist(await voice.connect(port, key))
        await assist.client.device_info()
        agent.send("mute off")
        for switch in ("1", "0"):
            status = await agent.panel(f"switch {switch}", "tap action", "tap volume-up")
            check(status.mute == "unknown" and status.peak == 0, f"switch {switch}: the mute state stays unknown and the ring dark")
        check(not assist.started.is_set(), "no run starts")
        entities, _ = await assist.client.list_entities_services()
        check(not any(isinstance(entity, MediaPlayerInfo) for entity in entities), "without --output there is no media player")
        await assist.client.disconnect()
    finally:
        agent.stop()


async def with_player(binary, port, key, key_file, chip):
    say(f"== {chip}, an output that also plays")
    agent = Agent(binary, port, key_file, chip, "synthetic", player=True)
    try:
        await agent.wait_for("panel: input open")
        speaker = await Speaker(await voice.connect(port, key)).subscribe()
        info = speaker.info
        check(
            (info.object_id, info.key, info.feature_flags) == (OBJECT_ID, fnv1(OBJECT_ID), PLAYER_FEATURES),
            "it is the same announcer, with exactly the features of the player",
        )
        formats = [(item.format, item.sample_rate, item.num_channels, item.purpose, item.sample_bytes) for item in info.supported_formats]
        check(info.supports_pause and formats == PLAYER_FORMATS, "it claims pause and exactly the two WAV formats")
        check(speaker.sensors == PLAYER_SENSORS, "and it has every sensor of a player")
        speaker.order(volume=0.3)
        await agreed(agent, [speaker], 30, False, "a client sets the volume")
        await agent.panel("tap volume-up")
        await agreed(agent, [speaker], 35, False, "a button steps up")
        for announcement in (False, True):
            since = len(LOG)
            state = await speaker.answered(media_url=MEDIA, announcement=announcement)
            check(state == (35, False, "IDLE"), f"announcement={announcement}: the client is told the unchanged state")
            await agent.panel()
            check("output: refused, source not approved\n" in LOG[since:], f"announcement={announcement}: an address that is not approved is refused")
        await speaker.client.disconnect()
    finally:
        agent.stop()


def no_live_input(binary, key_file, build):
    for source in ("live", "ul9", "mic", "hw:0,0", "simulated-ul9:live", "/dev/snd/pcmC0D0c"):
        voice.refused_start(binary, ["--encryption-key-file", key_file, "--voice", source], "unknown voice source", f"{build}: no live input, {source} is refused")


def refusals(binary, key_file):
    encrypted = ["--encryption-key-file", key_file]
    no_live_input(binary, key_file, "simulation build")
    for profile in ("lp5036:20", "simulated-lp5036", "simulated-lp5036:0", "simulated-other:20", "/sys", "/dev/input/event0"):
        voice.refused_start(binary, [*encrypted, "--voice", "synthetic", "--peripherals", profile], "unknown peripherals", f"{profile}: refused")
    voice.refused_start(binary, [*encrypted, "--peripherals", "simulated-lp5036:20"], "needs a simulated --voice", "refused without a simulated voice")
    panel = [*encrypted, "--voice", "synthetic", "--peripherals", "simulated-lp5036:20"]
    voice.refused_start(binary, panel, "--peripherals needs --ring-history DIRECTORY", "refused without a place for the history of faults")
    for place, reason in (("/proc/self", "is not on a tmpfs"), ("/dev/shm/opendot-missing/ring", "No such file"), ("/dev/null", "cannot use --ring-history")):
        voice.refused_start(binary, [*panel, "--ring-history", place], reason, f"refused with the history in {place}")
    for sink in ("alsa", "hw:0,0", "/dev/snd/pcmC0D0p", "simulated:loud"):
        voice.refused_start(binary, [*encrypted, "--output", sink], "unknown output", f"{sink}: refused, there is no real output")
    voice.refused_start(binary, ["--output", "simulated"], "refusing --output without --encryption-key-file", "no output without encryption")


def agent_runner(runner):
    if not runner:
        return []
    executable = shutil.which(runner)
    if not executable:
        raise SystemExit("missing agent runner")
    os.environ["OPENDOT_SIMULATED_RING_RUNNER"] = os.path.abspath(executable)
    return [runner]


async def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary")
    parser.add_argument("--port", type=int, default=16056)
    parser.add_argument("--runner")
    parser.add_argument("--chip", choices=CHIPS)
    parser.add_argument("--source", choices=SOURCES)
    parser.add_argument("--default-build")
    args = parser.parse_args()
    binary = [*agent_runner(args.runner), args.binary]
    say(f"aioesphomeapi {version('aioesphomeapi')}")
    directory = tempfile.mkdtemp(prefix="opendot-peripherals-")
    key = base64.b64encode(os.urandom(32)).decode()
    key_file = api.write_key_file(directory, "api.key", api.MAC, key)
    try:
        refusals(binary, key_file)
        if args.default_build:
            default = [args.runner, args.default_build] if args.runner else [args.default_build]
            no_live_input(default, key_file, "default build")
            options = ["--voice", "synthetic", "--encryption-key-file", key_file, "--peripherals", "simulated-lp5036:20"]
            voice.refused_start(default, options, "unknown option --peripherals", "the default build has no simulated peripherals")
            options = ["--encryption-key-file", key_file, "--output", "simulated"]
            voice.refused_start(default, options, "unknown option --output", "the default build has no simulated output")
        for chip in [args.chip] if args.chip else CHIPS:
            await unverified(binary, args.port, key, key_file, chip)
            await with_player(binary, args.port, key, key_file, chip)
            for source in [args.source] if args.source else SOURCES:
                await chain(binary, args.port, key, key_file, chip, source)
                await extra(binary, args.port, key, key_file, chip, source)
    finally:
        shutil.rmtree(directory)
    log = "".join(LOG)
    check(key not in log and voice.SECRET not in log, "neither the key nor event texts are in the agent log")
    check("media.invalid" not in log and "token" not in log, "nor a media URL or its token")


if __name__ == "__main__":
    check_run.run(main)
