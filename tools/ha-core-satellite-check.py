import argparse
import asyncio
import collections
import importlib.util
import pathlib
import random
import re
import signal
import time

from homeassistant.components.http import config as http_config
from homeassistant.config_entries import ConfigEntryState

spec = importlib.util.spec_from_file_location("wake", pathlib.Path(__file__).with_name("ha-core-wake-check.py"))
wake = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wake)
wired, core, chain = wake.wired, wake.core, wake.chain
aborts = wired.aborts
check, say, until = core.check, core.say, core.until
check_run = core.check_run

NAME = "satellite-bench"
RATE = 16000
SEED = 20261222
WARM = 1.6
LISTEN = 0.6
ATTEMPTS = 4
STATE = re.compile(r"input: (open|closed|rearming)")
ENDED = re.compile(r"voice: run (\d+) idle, (.+), (\d+) frames sent")
STATUS = re.compile(r"voice: mute (\w+), client (\w+), run (\d+) (\w+)")
STREAM = 10 * core.FRAME_BYTES
SIGTERM_SECONDS = 4.0
HEALTHY_SECONDS = 70
RESTART_SECONDS = 600
SAMPLE_SECONDS = 60
SETTLE_MINUTES = 3
RSS_GROWTH_KB = 2048
MISS_RATE = 0.10
FAILURES = ("fail", "xrun", "unplug", "events", "gap", "stall")
KINDS = {"wake": 38, "action": 20, "mute-run": 12, "mute-idle": 6, "failure": 12, "client": 6, "restart-run": 0}


class Agent(core.Agent):
    def __init__(self, binary, port, key_file, source="simulated-satellite"):
        self.source = source
        super().__init__(binary, port, key_file)

    def state(self):
        states = [line for line in self.lines if STATE.match(line)]
        return states[-1] if states else None

    def requests(self, mark):
        return len(self.since(mark, "requested"))

    def ends(self, mark):
        return [match for line in self.lines[mark:] if (match := ENDED.fullmatch(line))]

    async def status(self):
        match = STATUS.match(await self.command("status"))
        return match.groups() if match else None

    async def steady(self, seconds=150):
        try:
            async with asyncio.timeout(seconds):
                while True:
                    if self.state() == "input: open":
                        status = await self.status()
                        if status and status[:2] == ("off", "yes") and status[3] == "idle":
                            return
                    await asyncio.sleep(0.25)
        except TimeoutError:
            raise SystemExit("FAIL: timeout: the unit is open, unmuted and idle") from None


class Satellite(core.Satellite):
    @property
    def state(self):
        state = self.hass.states.get(self.entity_id)
        return state.state if state else "missing"


class Home:
    def __init__(self, config):
        self.config = config
        self.hass = None
        self.entity = None
        self.notice = None
        self.entry = None
        self.satellite = None

    async def boot(self, label):
        core.bootstrap.block_async_io._BLOCKED_CALLS.calls.clear()
        self.hass = await core.bootstrap.async_setup_hass(
            core.runner.RuntimeConfig(config_dir=str(self.config), skip_pip=True)
        )
        check(self.hass is not None and not self.hass.config.recovery_mode, f"{label}: Home Assistant starts")
        await self.hass.async_start()
        store = self.hass.data[http_config.DATA_STORE]
        if store.pending is not None:
            await store.async_promote_pending()
        check(
            store.pending is None and store.revert_deadline is None,
            f"{label}: the HTTP configuration is confirmed, so Home Assistant does not restart itself",
        )

    async def stop(self):
        hass, self.hass = self.hass, None
        if hass:
            await hass.async_stop()

    async def restart(self, agent, label):
        mark = agent.mark()
        entry = self.entry
        await self.stop()
        check(True, f"{label}: Home Assistant is stopped")
        await agent.wait_for(mark, "voice: client gone", 30)
        await self.boot(label)
        self.hass.data["opendot_test_notice"] = self.notice
        known = self.hass.config_entries.async_entries("esphome")
        check(
            [item.entry_id for item in known] == [entry.entry_id] and known[0].unique_id == entry.unique_id,
            f"{label}: the device entry is still configured",
        )
        self.entry = known[0]
        await until(lambda: self.entry.state is ConfigEntryState.LOADED, f"{label}: the entry is loaded", 90)
        self.satellite = Satellite(self.hass, self.entity)
        await until(lambda: self.satellite.state == "idle", f"{label}: the satellite is idle again", 90)
        await agent.wait_for(mark, "voice: client subscribed", 90)

    async def adopt(self, entry, agent):
        self.entry = entry
        satellite, _ = await core.check_entities(self.hass, entry)
        self.entity, self.notice = satellite.entity_id, self.hass.data["opendot_test_notice"]
        self.satellite = Satellite(self.hass, self.entity)
        await agent.wait_for(0, "voice: client subscribed")


class Unit(wake.Bench):
    def __init__(self, home, agent, recordings):
        super().__init__(home.hass, agent, home.satellite, recordings)
        self.home = home
        self.limit = wake.MISSES
        self.failed = 0.0

    def bind(self):
        self.hass, self.satellite = self.home.hass, self.home.satellite
        self.calls = self.hass.data["opendot_test"]

    def snapshot(self):
        return len(self.calls), sum(len(call.audio) for call in self.calls), core.pipeline_runs(self.hass), self.agent.mark()

    def silent(self, snapshot):
        calls, audio, runs, mark = snapshot
        now = self.snapshot()
        return now[:2] == (calls, audio) and not core.new_runs(self.hass, runs) and not self.agent.requests(mark) and not self.agent.since(mark, "wake: heard")

    async def spoken(self, name, condition="wake"):
        loop = asyncio.get_running_loop()
        for attempt in range(ATTEMPTS):
            await self.agent.steady()
            await asyncio.sleep(WARM)
            count, runs, mark = len(self.calls), core.pipeline_runs(self.hass), self.agent.mark()
            await self.agent.command(f"say {self.numbers[name]}")
            await until(lambda: self.agent.since(mark, "input: speaking from frame"), f"the unit speaks {name!r}")
            self.attempts[condition] += 1
            end = loop.time() + len(self.samples[name]) / RATE + LISTEN
            while loop.time() < end:
                if self.agent.since(mark, "wake: heard"):
                    break
                await asyncio.sleep(0.002)
            else:
                self.missed += 1
                self.misses[condition] += 1
                say(f"note: the detector missed {name!r} ({self.missed} so far)")
                check(self.missed <= self.limit, "the detector misses few words")
                continue
            check(bool(self.agent.since(mark, ", started")), f"the wake word starts a run ({self.agent.since(mark, 'wake: heard')[0]})")
            return count, runs, mark
        check(False, f"the detector hears {name!r} within {ATTEMPTS} attempts")

    async def finished(self, count, runs, mark, label, seconds=60):
        await until(lambda: self.agent.ends(mark), f"{label}: the run ends", seconds)
        await until(lambda: self.satellite.state == "idle", f"{label}: the satellite is idle again")
        await until(lambda: all(call.outcome != "listening" for call in self.calls), f"{label}: the STT call ends")
        await asyncio.sleep(core.QUIET_SECONDS)
        check(len(self.calls) == count + 1, f"{label}: the test STT is called once")
        call = self.calls[-1]
        check(call.outcome == "finished", f"{label}: the audio stream ends normally")
        check(len(call.audio) >= 40 * core.FRAME_BYTES, f"{label}: the STT got the audio ({len(call.audio)} bytes)")
        check(len(call.audio) <= self.sent(mark) * core.FRAME_BYTES, f"{label}: no more than the agent sent")
        check(len(core.new_runs(self.hass, runs)) == 1, f"{label}: Home Assistant ran one pipeline")
        run = core.pipeline_runs(self.hass)[-1]
        names = [name for name in core.event_names(run) if name not in core.OPTIONAL_STAGES]
        check(names == core.STAGES, f"{label}: the pipeline runs from run-start to run-end without an error")
        text = next(event.data for event in run.events if str(event.type) == "stt-end")["stt_output"]["text"]
        check(text == core.TRANSCRIPT, f"{label}: the pipeline takes the test transcript")
        await self.listening(mark, label)
        return call

    def sent(self, mark):
        return int(self.agent.ends(mark)[-1][3])

    async def listening(self, mark, label):
        await self.agent.steady()
        status = await self.agent.status()
        check(status == ("off", "yes", status[2], "idle"), f"{label}: the unit is idle, unmuted and listening again")
        check(self.home.hass.states.is_state(self.home.entity, "idle"), f"{label}: Home Assistant shows it idle")

    async def button(self, label, speech="command"):
        await self.agent.steady()
        count, runs, mark = len(self.calls), core.pipeline_runs(self.hass), self.agent.mark()
        await self.agent.command("action")
        await until(lambda: self.agent.since(mark, "ready to speak"), f"{label}: the Action button starts a run", 20)
        check(not self.agent.since(mark, "Action refused"), f"{label}: the button is not refused")
        if speech:
            await self.agent.command(f"say {self.numbers[speech]}")
        return count, runs, mark

    async def streaming(self, count, label):
        await until(
            lambda: len(self.calls) == count + 1 and len(self.calls[-1].audio) > STREAM,
            f"{label}: audio reaches the test STT",
        )
        return self.calls[-1]

    async def pressed(self, label, latency=100, how="wake"):
        if how == "wake":
            count, runs, mark = await self.spoken("paused", "mute")
        else:
            count, runs, mark = await self.button(label, None)
        call = await self.streaming(count, label)
        [number] = await wired.logged(self.agent, mark, r"voice: run (\d+) requested")
        cut_mark = self.agent.mark()
        await self.agent.command(f"press {latency}")
        await wired.logged(self.agent, cut_mark, r"pressed at frame (\d+), reported at frame (\d+)")
        await wired.cut(self.hass, self.agent, self.satellite, call, mark, number, label)
        return count, runs, mark, call

    async def muted_checks(self, label, snapshot):
        status = await self.agent.status()
        check(status[0] == "on", f"{label}: the unit reports the mute")
        answer = await self.agent.command("start 5")
        check(answer == "voice: refused, muted", f"{label}: a start is refused ({answer})")
        await self.agent.command("action")
        mark = self.agent.mark()
        await self.agent.command(f"say {self.numbers['joined']}")
        await asyncio.sleep(len(self.samples["joined"]) / RATE + core.QUIET_SECONDS)
        check(bool(self.agent.since(mark, "input: speaking from frame")), f"{label}: the wake word is spoken while muted")
        check(self.silent(snapshot), f"{label}: no audio, STT call or pipeline run, no wake word, while muted")

    async def released(self, label):
        mark = self.agent.mark()
        await self.agent.command("release")
        await until(lambda: self.agent.since(mark, "input: released at frame"), f"{label}: the mute is released")
        await self.agent.steady()
        check(True, f"{label}: the microphone is open and unmuted again")
        return self.agent.since(mark, "bad-timestamp")


def clips(directory):
    spoken = wake.record(directory)
    sentences = (directory / "sentences.pcm").read_bytes()
    spoken["command"] = sentences[: int(wake.COMMAND * RATE) * 2]
    spoken["other"] = (directory / "other.pcm").read_bytes()
    return spoken


async def start_agent(binary, port, key_file, source="simulated-satellite"):
    agent = Agent(binary, port, str(key_file), source)
    await agent.wait_for(0, "serving")
    return agent


async def end_agent(agent, label):
    code, elapsed = await asyncio.to_thread(agent.process.end, [signal.SIGTERM], SIGTERM_SECONDS)
    check(code == 0, f"{label}: SIGTERM ends the agent with exit code 0 (code {code})")
    check(elapsed < SIGTERM_SECONDS, f"{label}: it ends in {elapsed:.2f} s, within {SIGTERM_SECONDS} s")
    check(bool(agent.since(0, "stopping on SIGTERM")) and bool(agent.since(0, "stopped")), f"{label}: it reports the stop")


async def before_home_assistant(agent, unit_speech):
    check(NAME in agent.since(0, "serving")[0], f"the device name comes from the name file ({NAME})")
    await until(lambda: agent.state() == "input: open", "the microphone opens with no Home Assistant")
    status = await agent.status()
    check(status[:2] == ("off", "no"), f"no Home Assistant: the unit is unmuted and has no client ({status})")
    answer = await agent.command("start 5")
    check(answer.endswith("no Assist client is subscribed"), f"no Home Assistant: a start is refused ({answer})")
    mark = agent.mark()
    await agent.command(f"say {unit_speech}")
    await asyncio.sleep(2.5)
    check(bool(agent.since(mark, "input: speaking from frame")), "no Home Assistant: the wake word is spoken")
    check(not agent.since(mark, "wake: heard") and not agent.requests(mark), "no Home Assistant: the wake word starts nothing")


async def waited(condition, seconds):
    try:
        async with asyncio.timeout(seconds):
            while not condition():
                await asyncio.sleep(0.05)
    except TimeoutError:
        return False
    return True


async def sweep(unit, label):
    for command in ("fail", "unplug", "stall", "xrun", "gap", "events"):
        name = f"{label} {command}"
        unit.satellite.states = []
        mark = unit.agent.mark()
        await unit.agent.command(command)
        closed = await waited(
            lambda: unit.agent.since(mark, "microphone: refused") or unit.agent.since(mark, "input: closed"), 20
        )
        check(closed, f"{name}: the input closes")
        await unit.agent.steady()
        check(not unit.agent.since(mark, "client gone"), f"{name}: the API connection stays")
        check("unavailable" not in unit.satellite.states, f"{name}: Home Assistant never marks the satellite unavailable")
        if command in ("fail", "unplug"):
            check(bool(unit.agent.since(mark, "microphone: open")), f"{name}: the microphone reopens")
        check(unit.agent.state() == "input: open", f"{name}: the input is open again")
        count, runs, mark = await unit.spoken("paused", f"after {command}")
        await unit.finished(count, runs, mark, f"{name}: wake run afterwards")


async def setup(home, binary, key_file, key, wrong_key):
    port = core.free_port()
    await core.add_speech(home.hass)
    agent = await start_agent(binary, port, key_file)
    await before_home_assistant(agent, arguments.numbers["joined"])
    entry = await core.add_device(home.hass, port, key, wrong_key)
    await home.adopt(entry, agent)
    check(entry.title == NAME, f"the entry carries the name file's name ({entry.title})")
    unit = Unit(home, agent, arguments.spoken)
    await core.quiet_start(home.hass, agent)
    return port, agent, unit


async def swap(unit, home, binary, port, key_file, source, label):
    await end_agent(unit.agent, f"before {label}")
    agent = await start_agent(binary, port, key_file, source)
    unit.agent = agent
    await agent.wait_for(0, "voice: client subscribed", 120)
    await until(lambda: home.satellite.state == "idle", f"{label}: Home Assistant reconnects by itself", 120)
    unit.bind()
    return agent


async def scenario(home, binary, key_file, key, wrong_key):
    agent = None
    try:
        hass = home.hass
        port, agent, unit = await setup(home, binary, key_file, key, wrong_key)

        say("== wake word runs")
        for label in ("first wake run", "second wake run"):
            count, runs, mark = await unit.spoken("paused")
            await unit.finished(count, runs, mark, label)
        count, runs, mark = await unit.spoken("joined")
        await unit.finished(count, runs, mark, "wake run without a pause")

        say("== the Action button")
        count, runs, mark = await unit.button("Action run")
        await unit.finished(count, runs, mark, "Action run")

        say("== mute in the middle of speech")
        for latency in (0, 100):
            label = f"mute reported after {latency} ms"
            count, runs, mark, call = await unit.pressed(label, latency)
            await unit.muted_checks(label, unit.snapshot())
            await unit.released(label)
            count, runs, mark = await unit.spoken("paused", "after mute")
            await unit.finished(count, runs, mark, f"wake run after {label}")
            count, runs, mark = await unit.button(f"Action run after {label}")
            await unit.finished(count, runs, mark, f"Action run after {label}")
        label = "mute in an Action run"
        count, runs, mark, call = await unit.pressed(label, 100, "action")
        await unit.muted_checks(label, unit.snapshot())
        await unit.released(label)
        count, runs, mark = await unit.spoken("paused", "after mute")
        await unit.finished(count, runs, mark, f"wake run after {label}")

        say("== unknown mute")
        for command in ("events", "gap", "xrun"):
            label = f"simulated {command}"
            count, runs, mark = await unit.spoken("paused", command)
            call = await unit.streaming(count, label)
            [number] = await wired.logged(agent, mark, r"voice: run (\d+) requested")
            cut = agent.mark()
            await agent.command(command)
            await wired.cut(hass, agent, unit.satellite, call, mark, number, label)
            check(not agent.since(cut, "client gone"), f"{label}: the API connection stays")
            await agent.steady()
            count, runs, mark = await unit.spoken("paused", f"after {command}")
            await unit.finished(count, runs, mark, f"wake run after {label}")
        agent = await swap(unit, home, binary, port, key_file, "simulated-satellite", "a fresh unit")
        label = "an input that refuses to open"
        mark = agent.mark()
        await agent.command("refuse 2")
        await agent.command("fail")
        await until(lambda: agent.since(mark, "the simulated microphone refuses to open"), f"{label}: the microphone refuses")
        snapshot = unit.snapshot()
        answer = await agent.command("start 5")
        check(answer.startswith("voice: refused"), f"{label}: a start is refused ({answer})")
        await agent.command("action")
        await asyncio.sleep(1.5)
        check(unit.silent(snapshot), f"{label}: no audio, no run")
        await agent.steady(120)
        count, runs, mark = await unit.spoken("paused", "after refusals")
        await unit.finished(count, runs, mark, f"wake run after {label}")

        say("== a switch that cannot be verified")
        agent = await swap(unit, home, binary, port, key_file, "simulated-satellite:unverified", "the unverified unit")
        home.satellite.states = []
        snapshot = unit.snapshot()
        for _ in range(3):
            await agent.command("action")
            await asyncio.sleep(1.5)
            answer = await agent.command("start 5")
            check(answer.startswith("voice: refused"), f"the unverified unit: a start is refused ({answer})")
        await asyncio.sleep(2)
        status = await agent.status()
        check(status[0] != "off" and status[1] == "yes", f"the unverified unit: the mute is not off and the API is connected ({status})")
        check(unit.silent(snapshot), "the unverified unit: no audio, STT call or pipeline run")
        check(not agent.since(0, "microphone: open") and not agent.since(0, "input: open"), "the unverified unit: the input never opens")
        check("unavailable" not in home.satellite.states, "the unverified unit: the API connection stays throughout")
        agent = await swap(unit, home, binary, port, key_file, "simulated-satellite", "the normal unit")

        say("== the answer stage")
        say("note: this build has no speaker, so the unit cannot be made to play an answer and a wake word cannot be spoken while it plays; only the answer stage is checked")
        home.satellite.states = []
        count, runs, mark = await unit.spoken("paused", "answer")
        await unit.finished(count, runs, mark, "the answered run")
        check(
            home.satellite.states == ["listening", "processing", "responding", "idle"],
            f"the satellite goes through listening, processing and responding to idle ({home.satellite.states})",
        )
        check(bool(agent.since(mark, "answer reported as not played")), "the unit reports the answer as not played, it has no output")
        count, runs, mark = await unit.spoken("paused", "after the answer")
        await unit.finished(count, runs, mark, "wake run after the answer")

        say("== input failures under a live API")
        await sweep(unit, "under a live API")

        say("== a Core restart")
        await home.restart(agent, "Core restart")
        unit.bind()
        count, runs, mark = await unit.spoken("paused", "after the restart")
        await unit.finished(count, runs, mark, "wake run after the Core restart")
        count, runs, mark = await unit.button("Action run after the Core restart")
        await unit.finished(count, runs, mark, "Action run after the Core restart")
        count, runs, mark = await unit.button("Action run to be cut by a restart", None)
        await unit.streaming(count, "run to be cut by a restart")
        await home.restart(agent, "Core restart during a run")
        unit.bind()
        await agent.steady()
        count, runs, mark = await unit.spoken("paused", "after the restart in a run")
        await unit.finished(count, runs, mark, "wake run after the Core restart in a run")
        count, runs, mark = await unit.button("Action run after the Core restart in a run")
        await unit.finished(count, runs, mark, "Action run after the Core restart in a run")

        say("== SIGTERM")
        await end_agent(agent, "the satellite")
        log = "\n".join(core.Agent.log)
        check(key not in log and wrong_key not in log, "no key in the agent's log")
        say(f"== the detector missed {unit.missed} of {sum(unit.attempts.values())} spoken wake words")
    finally:
        if agent:
            await agent.kill()


def sample(agent):
    pid = agent.process.process.pid
    fields = dict(
        line.split(":", 1) for line in pathlib.Path(f"/proc/{pid}/status").read_text().splitlines() if ":" in line
    )
    return int(fields["VmRSS"].split()[0]), len(list(pathlib.Path(f"/proc/{pid}/fd").iterdir())), int(fields["Threads"])


async def soak(home, binary, key_file, key, wrong_key):
    minutes = arguments.minutes
    original = core.say
    ring = collections.deque(maxlen=300)

    def quiet_say(*parts, **keywords):
        text = " ".join(map(str, parts))
        ring.append(text)
        if text.startswith("soak"):
            original(text)

    port, agent, unit = await setup(home, binary, key_file, key, wrong_key)
    unit.limit = 10**9
    core.say = quiet_say
    random_source = random.Random(SEED)
    kinds, weights = zip(*[(kind, weight) for kind, weight in KINDS.items() if weight])
    counts, failures, leaks = collections.Counter(), [], 0
    interval = min(RESTART_SECONDS, minutes * 60 / 2)
    started = time.monotonic()
    end = started + minutes * 60
    next_sample, next_restart = started, started + interval
    samples = []
    try:
        while time.monotonic() < end:
            now = time.monotonic()
            if now >= next_sample:
                await agent.steady()
                samples.append((now - started, *sample(agent)))
                elapsed, rss, fds, threads = samples[-1]
                original(
                    f"soak minute {len(samples) - 1}: rss {rss} kB, fds {fds}, threads {threads}, runs {dict(counts)}, "
                    f"missed {unit.missed}, leaked {leaks}, failures {len(failures)}"
                )
                next_sample = now + SAMPLE_SECONDS
            if now >= next_restart:
                kind = "restart"
                next_restart = now + interval
            else:
                kind = random_source.choices(kinds, weights)[0]
            try:
                await event(unit, home, agent, kind, random_source)
                counts[kind] += 1
            except SystemExit as stopped:
                message = str(stopped)
                failures.append(f"{kind}: {message}")
                if "while muted" in message or "before the cut" in message:
                    leaks += 1
                original(f"soak failure in {kind}: {message}")
                await agent.steady(60)
    except SystemExit:
        for line in ring:
            original(line)
        raise
    finally:
        core.say = original
    samples.append((time.monotonic() - started, *sample(agent)))
    attempts = sum(unit.attempts.values())
    rate = unit.missed / attempts if attempts else 0.0
    first, last = samples[0], samples[-1]
    say(f"soak summary: {dict(counts)}")
    say(f"soak summary: {attempts} wake words spoken, {unit.missed} missed ({rate:.1%}), {leaks} audio leaks while muted, {len(failures)} failures")
    say(f"soak summary: rss {first[1]} -> {last[1]} kB, fds {first[2]} -> {last[2]}, threads {first[3]} -> {last[3]}")
    settled = [item for item in samples if item[0] >= SETTLE_MINUTES * 60]
    check(not failures, "no run is lost and no check failed")
    check(leaks == 0, "no audio leaks while muted")
    check(rate <= MISS_RATE, f"the detector misses at most {MISS_RATE:.0%} of the wake words ({rate:.1%})")
    check(last[2] <= first[2], f"open file descriptors do not grow ({first[2]} -> {last[2]})")
    check(last[3] <= first[3], f"threads do not grow ({first[3]} -> {last[3]})")
    if len(settled) >= 2:
        growth = settled[-1][1] - settled[0][1]
        check(growth <= RSS_GROWTH_KB, f"RSS grows by at most {RSS_GROWTH_KB} kB after {SETTLE_MINUTES} minutes ({growth} kB)")
    else:
        say(f"soak: RSS growth is not judged, the run is shorter than {SETTLE_MINUTES} minutes plus a sample")
    await end_agent(agent, "after the soak")


async def event(unit, home, agent, kind, source):
    if kind == "wake":
        count, runs, mark = await unit.spoken("paused", "soak")
        await unit.finished(count, runs, mark, "wake run")
    elif kind == "action":
        count, runs, mark = await unit.button("Action run")
        await unit.finished(count, runs, mark, "Action run")
    elif kind == "mute-run":
        how = source.choice(("wake", "action"))
        count, runs, mark, call = await unit.pressed("mute in a run", source.choice((0, 100)), how)
        await unit.muted_checks("mute in a run", unit.snapshot())
        await unit.released("mute in a run")
    elif kind == "mute-idle":
        await agent.steady()
        await agent.command("press 100")
        await until(lambda: agent.state() != "input: open", "the press closes the input")
        await unit.muted_checks("mute while idle", unit.snapshot())
        await unit.released("mute while idle")
    elif kind == "failure" and time.monotonic() - unit.failed < HEALTHY_SECONDS:
        count, runs, mark = await unit.spoken("paused", "soak")
        await unit.finished(count, runs, mark, "wake run")
    elif kind == "failure":
        name = source.choice(FAILURES)
        unit.failed = time.monotonic()
        await agent.steady()
        await agent.command(name)
        await waited(lambda: agent.state() != "input: open", 5)
        await agent.steady()
        count, runs, mark = await unit.spoken("paused", f"after {name}")
        await unit.finished(count, runs, mark, f"wake run after {name}")
    elif kind == "client":
        mark = agent.mark()
        await agent.steady()
        await home.hass.config_entries.async_reload(home.entry.entry_id)
        await agent.wait_for(mark, "voice: client subscribed", 90)
        await until(lambda: home.satellite.state == "idle", "the client is back")
        unit.bind()
        count, runs, mark = await unit.spoken("paused", "after the reconnect")
        await unit.finished(count, runs, mark, "wake run after the reconnect")
    elif kind == "restart":
        await agent.steady()
        await home.restart(agent, "Core restart")
        unit.bind()
        count, runs, mark = await unit.spoken("paused", "after the restart")
        await unit.finished(count, runs, mark, "wake run after the Core restart")
        count, runs, mark = await unit.button("Action run after the Core restart")
        await unit.finished(count, runs, mark, "Action run after the Core restart")


async def main(binary, config, key_file, key, wrong_key, scenario=scenario):
    home = Home(config)
    await home.boot("start")
    try:
        await scenario(home, binary, key_file, key, wrong_key)
    finally:
        await home.stop()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    parser.add_argument("model")
    parser.add_argument("recordings", type=pathlib.Path)
    parser.add_argument("--minutes", type=float)
    arguments = parser.parse_args()
    if arguments.minutes is not None and arguments.minutes <= 0:
        parser.error("--minutes must be above 0")
    arguments.spoken = clips(arguments.recordings)
    arguments.numbers = {name: index + 1 for index, name in enumerate(arguments.spoken)}
    paths = []
    directory = pathlib.Path("/tmp")
    for name, data in arguments.spoken.items():
        path = directory / f"satellite-{name}.pcm"
        path.write_bytes(data)
        paths += ["--simulated-speech", str(path)]
    name_file = directory / "satellite-name"
    name_file.write_text(NAME + "\n")
    core.Agent.options = ["--name-file", str(name_file), "--wake-word", arguments.model, *paths]
    core.main = main
    core.run(arguments.agent, soak if arguments.minutes else scenario)
