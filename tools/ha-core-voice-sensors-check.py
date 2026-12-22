import argparse
import asyncio
import contextlib
import importlib.util
import logging
import pathlib
import resource
import threading
import time

from homeassistant.core import callback
from homeassistant.helpers import intent


def load(name):
    path = pathlib.Path(__file__).with_name(f"{name}.py")
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


climate = load("ha-core-sensors-check")
voice = load("ha-core-input-check")
core = climate.core = voice.core
check = climate.check = core.check
say = core.say
values, allowed, same = climate.values, climate.allowed, climate.same
NAMES, NOTHING, GONE = climate.NAMES, climate.NOTHING, climate.GONE
SAMPLE, STALE, SLACK, RECONNECT = climate.SAMPLE, climate.STALE, climate.SLACK, climate.RECONNECT

SOURCE = "simulated-ul9"
HUNG_READS = (f"{climate.ZONE}/temp", f"{climate.IIO}/in_intensity1_raw")
READERS = {"CPU temperature", "light sensor"}
LOOK = 1
LEAD = 2.5
LONG_RUN = 250
BEFORE = values(33.12, 0, 0)
DURING = values(41.5, 321, 45)
AGEING = values(42.5, 654, 98)
RECOVERED = values(43.5, 12, 34)
MUTED = values(44.5, 56, 78)
UNMUTED = values(45.5, 90, 11)
DISABLED = values(46.5, 22, 33)
RESTARTED = values(47.5, 44, 55)


class Watch(climate.Watch):
    def __init__(self, hass, items):
        self.times = []
        super().__init__(hass, items)

    @callback
    def changed(self, event):
        super().changed(event)
        self.times += [time.monotonic()] * (len(self.history) - len(self.times))

    def last(self):
        return {name: at for (name, _), at in zip(self.history, self.times)}


class Secrets(logging.Handler):
    def __init__(self, secrets):
        super().__init__()
        self.secrets = secrets
        self.found = 0

    def emit(self, record):
        text = record.getMessage()
        self.found += any(secret in text for secret in self.secrets) or "\\x" in text


class Starved(threading.Thread):
    def __init__(self, agents):
        super().__init__(daemon=True)
        self.agents = agents
        self.waited = {}
        self.worst = (0, "no thread", 0)
        self.began = time.monotonic()
        self.done = threading.Event()

    def look(self):
        for agent in list(self.agents):
            for task in pathlib.Path(f"/proc/{agent.process.process.pid}/task").glob("*"):
                with contextlib.suppress(OSError):
                    waited = int((task / "schedstat").read_text().split()[1]) / 1e6
                    name = (task / "comm").read_text().strip()
                    more = waited - self.waited.get(task, 0)
                    self.waited[task] = waited
                    self.worst = max(self.worst, (more, name, time.monotonic() - self.began))

    def run(self):
        while not self.done.wait(0.1):
            self.look()

    def stop(self):
        self.done.set()
        self.join()
        more, name, at = self.worst
        return (
            f"the agent's threads waited {sum(self.waited.values()) / 1000:.1f} s for the CPU, "
            f"at most {more:.0f} ms between two looks ('{name}', {at:.0f} s after the start)"
        )


class Bench:
    def __init__(self, hass, agents, satellite, entry, sysfs):
        self.hass = hass
        self.agents = agents
        self.satellite = satellite
        self.entry = entry
        self.sysfs = sysfs
        self.content = voice.Content()
        self.calls = hass.data["opendot_test"]
        self.intents = []
        self.completed = 0
        self.lost = 0
        self.items = climate.registered(hass, entry)
        self.known = climate.identity(self.items)
        self.watch = Watch(hass, self.items)
        self.count_intents()
        self.run, voice.run = voice.run, self.complete
        self.cut, voice.cut = voice.cut, self.without_intent

    @property
    def agent(self):
        return self.agents[-1]

    def count_intents(self):
        handle = intent.async_handle

        async def counted(hass, platform, intent_type, *arguments, **options):
            self.intents.append(intent_type)
            return await handle(hass, platform, intent_type, *arguments, **options)

        intent.async_handle = counted

    async def complete(self, hass, agent, satellite, content, label, frames=core.FRAMES):
        before = len(self.intents)
        await self.run(hass, agent, satellite, content, label, frames)
        self.completed += 1
        check(self.intents[before:] == ["HassGetCurrentTime"], f"{label}: Home Assistant handles exactly one intent")

    async def without_intent(self, hass, agent, satellite, call, mark, number, label):
        before = len(self.intents)
        await self.cut(hass, agent, satellite, call, mark, number, label)
        check(len(self.intents) == before, f"{label}: no intent")

    def lost_run(self, before, label):
        intents = len(self.intents) - before
        self.lost += intents
        say(f"note: {label}: Home Assistant handled {intents} intents of the run it lost")

    async def speak(self, label, frames=core.FRAMES):
        await voice.run(self.hass, self.agent, self.satellite, self.content, label, frames)

    def unchanged(self, label):
        found = climate.identity(climate.registered(self.hass, self.entry))
        check(found == self.known, f"{label}: the same {len(found)} registry entries")

    async def show(self, state, label, seconds=SAMPLE + SLACK):
        self.sysfs.put(f"{climate.ZONE}/temp", f"{state[climate.CPU] * 1000:.0f}")
        self.sysfs.light(*(state[name] for name in climate.LIGHT))
        await self.watch.until(state, seconds, label)

    async def waiting(self):
        def blocked():
            tasks = pathlib.Path(f"/proc/{self.agent.process.process.pid}/task")
            return {
                (task / "comm").read_text().strip()
                for task in tasks.iterdir()
                if (task / "wchan").read_text() == "wait_for_partner"
            }

        return await asyncio.to_thread(blocked)

    async def hang(self):
        for path in HUNG_READS:
            self.sysfs.hang(path)
        deadline = time.monotonic() + SAMPLE + SLACK
        while (waiting := await self.waiting()) != READERS and time.monotonic() < deadline:
            await asyncio.sleep(0.1)
        check(waiting == READERS, "the reads of both devices hang")

    async def still_hung(self, label):
        check(await self.waiting() == READERS, f"{label}: both reads hung all the time")

    def release(self, state):
        self.sysfs.put(f"{climate.IIO}/in_intensity0_raw", state[climate.CHANNEL_0])
        self.sysfs.release(HUNG_READS[0], f"{state[climate.CPU] * 1000:.0f}")
        self.sysfs.release(HUNG_READS[1], state[climate.CHANNEL_1])

    async def changing(self, state, label, act=None):
        mark = len(self.watch.history)
        count = len(self.calls)

        async def halfway():
            while len(self.calls) == count or len(self.calls[-1].audio) < LONG_RUN // 4 * core.FRAME_BYTES:
                await asyncio.sleep(0.01)
            await asyncio.to_thread(act)

        task = asyncio.create_task(halfway()) if act else None
        await self.speak(label, LONG_RUN)
        if task:
            await task
        arrivals = self.calls[-1].arrivals
        first, last = arrivals[0][0], arrivals[-1][0]
        for name, wanted in state.items():
            seen = self.watch.seen(mark, name)
            check(len(seen) == 1 and same(seen[0], wanted), f"{label}: {name} changes once, to {wanted}")
        times = [at - first for at in self.watch.times[mark:]]
        check(
            all(0 < at < last - first for at in times),
            f"{label}: the sensors change {min(times):.1f} to {max(times):.1f} s into {last - first:.1f} s of audio",
        )


async def values_change(bench):
    say("-- new values during a run")
    await bench.show(BEFORE, "first values", RECONNECT)
    await bench.show(values(34.5, 1, 2), "the sample clock is known")
    sampled = max(bench.watch.last().values())
    bench.sysfs.put(f"{climate.ZONE}/temp", "41500")
    bench.sysfs.light(321, 45)
    await asyncio.sleep(sampled + SAMPLE / 2 - time.monotonic())
    await bench.changing(DURING, "new values during the run")


async def both_hang(bench):
    say("-- both reads hang, age and recover during runs")
    await bench.show(AGEING, "values before the reads hang")
    changed = [bench.watch.last()[name] for name in NAMES]
    mark = len(bench.watch.history)
    await bench.hang()
    await bench.speak("run while both reads hang")
    await bench.still_hung("run while both reads hang")
    check(len(bench.watch.history) == mark, "run while both reads hang: the sensors keep their last values")
    ageing = max(changed) + STALE - LOOK - LEAD
    check(time.monotonic() < ageing, "the samples are not too old yet")
    await asyncio.sleep(ageing - time.monotonic())
    await bench.changing(NOTHING, "samples too old during the run")
    await bench.still_hung("samples too old during the run")
    age = [at - since for at, since in zip((bench.watch.last()[name] for name in NAMES), changed)]
    check(
        all(STALE - LOOK - 0.5 <= seconds <= STALE + LOOK + 0.5 for seconds in age),
        f"the values became unknown {min(age):.1f} to {max(age):.1f} s after they came",
    )
    mark = len(bench.watch.history)
    await bench.speak("run without any value")
    await bench.still_hung("run without any value")
    check(len(bench.watch.history) == mark, "run without any value: the sensors stay unknown")
    await bench.changing(RECOVERED, "samples back during the run", lambda: bench.release(RECOVERED))
    bench.unchanged("after hung reads")


async def muted(bench):
    say("-- mute while both reads hang")
    await bench.hang()
    mark = len(bench.watch.history)

    async def while_muted():
        calls, intents = len(bench.calls), len(bench.intents)
        await bench.still_hung("muted")
        await bench.watch.until(NOTHING, STALE + SLACK, "muted: the samples get too old")
        await asyncio.to_thread(bench.release, MUTED)
        await bench.watch.until(MUTED, SLACK, "muted: the samples are back")
        await core.quiet(bench.hass, bench.agent, "muted, the samples are back")
        check((len(bench.calls), len(bench.intents)) == (calls, intents), "muted: no run and no intent by itself")
        answer = await bench.agent.command("start 5")
        check(answer == "voice: refused, muted", f"muted, the samples are back: a start is still refused ({answer})")

    await voice.press(bench.hass, bench.agent, bench.satellite, bench.content, 100, while_muted)
    bench.watch.only(mark, allowed(RECOVERED, NOTHING, MUTED), "mute while both reads hang")
    await bench.show(UNMUTED, "values after the mute")
    await bench.hang()
    await voice.press(bench.hass, bench.agent, bench.satellite, bench.content, voice.chain.ASSUMED_LATENCY_MS)
    await bench.still_hung("mute, release and new start")
    await asyncio.to_thread(bench.release, UNMUTED)
    await bench.watch.until(UNMUTED, SLACK, "the samples are back")
    bench.unchanged("after the mutes")


async def disabled(bench):
    say("-- the entry is disabled during a run")
    mark, intents = len(bench.watch.history), len(bench.intents)

    async def while_disabled():
        bench.sysfs.put(f"{climate.ZONE}/temp", "46500")
        bench.sysfs.light(22, 33)
        await asyncio.sleep(SAMPLE + 2)
        bench.lost_run(intents, "entry disabled")

    await voice.reconnect(bench.hass, bench.agent, bench.satellite, bench.content, bench.entry, while_disabled)
    await bench.watch.until(DISABLED, SLACK, "entry enabled again: new values")
    one_value_each(bench, mark, DISABLED, "entry enabled again")
    bench.unchanged("entry enabled again")


def one_value_each(bench, mark, state, label):
    for name, value in state.items():
        seen = [given for given in bench.watch.seen(mark, name) if given not in (None, climate.UNKNOWN, climate.UNAVAILABLE)]
        check(len(seen) == 1 and same(seen[0], value), f"{label}: {name} has one value, none from before")


async def restarted(bench, make_agent):
    say("-- the agent is killed during a run and starts with both reads hung")
    label = "agent killed"
    mark = len(bench.watch.history)
    call, started, _ = await voice.begin(bench.hass, bench.agent, label)
    intents = len(bench.intents)
    await bench.agent.kill()
    await bench.watch.until(GONE, SLACK, f"{label}: the sensors are unavailable")
    await core.until(lambda: bench.satellite.state == "unavailable", f"{label}: the satellite is unavailable")
    await core.until(lambda: call.outcome != "listening", f"{label}: the STT call ends")
    await bench.content.locate(bytes(call.audio), started, label)
    core.note_lost_run(bench.hass, call, label)
    bench.content = voice.Content()
    for path in HUNG_READS:
        bench.sysfs.hang(path)
    agent = make_agent()
    await agent.wait_for(0, "voice: client subscribed", RECONNECT)
    await core.until(lambda: bench.satellite.state == "idle", "agent restarted: the satellite is back")
    await bench.watch.until(NOTHING, SLACK, "agent restarted: unknown, not unavailable")
    await voice.until_open(agent)
    await core.quiet(bench.hass, agent, "agent restarted")
    bench.lost_run(intents, label)
    await bench.speak("run after the restart")
    await bench.still_hung("run after the restart")
    await bench.changing(RESTARTED, "first samples during a run", lambda: bench.release(RESTARTED))
    one_value_each(bench, mark, RESTARTED, "agent restarted")
    bench.unchanged("agent restarted")


async def scenario(hass, binary, key_file, key, wrong_key):
    secrets = Secrets((key, wrong_key))
    logging.getLogger().addHandler(secrets)
    port = core.free_port()
    agents = []
    starved = Starved(agents)
    starved.start()

    def make_agent():
        agents.append(core.Agent(binary, port, str(key_file)))
        return agents[-1]

    try:
        sysfs = await asyncio.to_thread(climate.Replay, key_file.parent / "sysfs")
        sysfs.play(climate.sensors.BENCH)
        core.Agent.options = ("--sensors", str(sysfs.root))
        await core.add_speech(hass)
        agent = make_agent()
        await agent.wait_for(0, "serving")
        await voice.check_profile(agent, SOURCE)
        entry = await core.add_device(hass, port, key, wrong_key)
        satellite, _ = await core.check_entities(hass, entry)
        await agent.wait_for(0, "voice: client subscribed")
        bench = Bench(hass, agents, satellite, entry, sysfs)
        await voice.until_open(agent)
        await core.quiet_start(hass, agent)
        await values_change(bench)
        await both_hang(bench)
        await muted(bench)
        await disabled(bench)
        await restarted(bench, make_agent)
        starts = sum("input: started at frame" in line for line in core.Agent.log)
        check(len(bench.calls) == starts, f"{starts} accepted starts, as many STT calls")
        check(len(bench.intents) - bench.lost == bench.completed, f"{bench.completed} complete runs, as many intents")
    finally:
        say(await asyncio.to_thread(starved.stop))
        for agent in agents:
            await agent.kill()
    log = "".join(core.Agent.log)
    check(key not in log and wrong_key not in log, "no key in the agent's log")
    check(core.TRANSCRIPT not in log and "http://" not in log, "no transcript or URL in the agent's log")
    check(not secrets.found, "no key and no raw bytes in Home Assistant's log")
    say(f"peak memory of Home Assistant: {resource.getrusage(resource.RUSAGE_SELF).ru_maxrss // 1024} MiB")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    arguments = parser.parse_args()
    check(not any(pathlib.Path("/sys").iterdir()), "/sys of the host is not there")
    core.Agent.source = SOURCE
    core.ENTITIES |= {f"0/sensor/{name}" for name in NAMES} | set(climate.AMBIENT_UNIQUE.values())
    core.run(arguments.agent, scenario)
