import argparse
import asyncio
import concurrent.futures
import importlib.util
import json
import math
import pathlib
import re
import stat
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


stall = load("ha-core-stall-check")
core = stall.base
audio = load("announce_audio")
check, say, until = core.check, core.say, core.until

PROXY = "http://127.0.0.1:8123/api/esphome/ffmpeg_proxy/"
TIMERS = re.compile(r"timers: (\d+) running, (\d+) paused, (\d+) ringing, (.+)")
PANEL = re.compile(r"panel: (lit|released), .*, voice mute (\S+) (.+), control .*, peak (\d+)$")
CEILING = 20
LOUDEST = math.floor(32767 * 10 ** (-3 / 20))
SLACK = 1.5
AWAY_SECONDS = 8
UNATTENDED_SECONDS = 300
NAMES = ("pizza", "tea", "eggs", "bread", "laundry", "rice", "potatoes")
FEATURE = 8
STARTED_SECONDS = 0.49
CANCELLED_SECONDS = 0.56


class Bench:
    def __init__(self, hass, binary, port, key_file, directory, history):
        self.hass = hass
        self.binary = binary
        self.port = port
        self.key_file = str(key_file)
        self.directory = directory
        self.history = history
        self.state_file = directory / "timers.json"
        self.agents = []
        self.agent = None
        self.capture = None
        self.sentence = None
        self.timer_list = None
        self.player = None
        self.button = None
        self.satellite = None

    def start(self):
        self.capture = audio.Capture(self.directory / f"capture-{len(self.agents)}")
        core.Agent.options = (
            "--output", "simulated",
            "--peripherals", f"simulated-lp5036:{CEILING}:set-is-muted",
            "--ring-history", self.history,
            "--announce-source", PROXY,
            "--announce-capture", str(self.capture.path),
            "--timers", str(self.state_file),
        )
        self.agent = core.Agent(self.binary, self.port, self.key_file)
        self.agents.append(self.agent)
        return self.agent

    def find(self, entry):
        items = entity_registry.async_entries_for_config_entry(entity_registry.async_get(self.hass), entry.entry_id)
        [self.timer_list] = [item.entity_id for item in items if item.domain == "timer_list"]
        [self.player] = [item.entity_id for item in items if item.domain == "media_player"]
        [self.button] = [item.entity_id for item in items if item.domain == "button"]

    async def answer(self, pattern, line):
        mark = self.agent.mark()
        self.agent.process.send(line)
        async with asyncio.timeout(10):
            while True:
                for text in self.agent.lines[mark:]:
                    if match := pattern.match(text):
                        return match
                await asyncio.sleep(0.005)

    async def timers(self):
        match = await self.answer(TIMERS, "timers")
        return tuple(int(match[index]) for index in (1, 2, 3)), match[4]

    async def ring(self):
        match = await self.answer(PANEL, "panel status")
        return match[1] == "lit", int(match[4])

    async def settle(self, expected, message, seconds=10):
        async with asyncio.timeout(seconds):
            while (await self.timers())[0] != expected:
                await asyncio.sleep(0.02)
        running, paused, ringing = expected
        check(True, f"{message}: {running} running, {paused} paused, {ringing} ringing")

    async def shows(self, lit, light, message):
        async with asyncio.timeout(10):
            while True:
                found = (await self.ring())[0], (await self.timers())[1]
                if found[0] == lit and found[1].startswith(light):
                    break
                await asyncio.sleep(0.02)
        peak = (await self.ring())[1]
        check(peak <= CEILING, f"{message}: {found[1]}, the ring is {'lit' if lit else 'dark'}, peak {peak} of {CEILING}")
        return found[1]

    async def call(self, service, response=False, **data):
        return await self.hass.services.async_call(
            "timer_list", service, {"entity_id": self.timer_list, **data}, blocking=True, return_response=response
        )

    async def create(self, seconds, name=None):
        extra = {"name": name} if name else {}
        found = await self.call("create_timer", True, duration={"seconds": seconds}, **extra)
        return found[self.timer_list]["timer_id"]

    async def held(self):
        found = await self.call("get_timers", True)
        return {item["timer_id"]: item for item in found[self.timer_list]["timers"]}

    async def saved(self):
        return json.loads(await asyncio.to_thread(self.state_file.read_text))

    async def entry(self, timer_id):
        return next((item for item in (await self.saved())["timers"] if item["id"] == timer_id), None)

    async def stored(self, timer_id, active, seconds, message):
        found = None
        try:
            async with asyncio.timeout(10):
                while True:
                    found = await self.entry(timer_id)
                    if found and found["active"] == active and abs(found["remaining_ms"] / 1000 - seconds) <= SLACK:
                        break
                    await asyncio.sleep(0.05)
        except TimeoutError:
            check(False, f"{message}: about {seconds} s left in the agent's file, it has {found}")
        check(True, f"{message}: the agent's file has the timer {'running' if active else 'paused'}, about {seconds} s left")
        return found

    async def emptied(self, message):
        async with asyncio.timeout(10):
            while (found := await self.saved())["timers"] or found["ringing"]:
                await asyncio.sleep(0.05)
        check(True, f"{message}: the agent's file has no timer left")

    async def say(self, sentence):
        self.sentence = sentence
        mark = self.agent.mark()
        runs = core.pipeline_runs(self.hass)
        await until(lambda: self.satellite.state == "idle", f"'{sentence}': the satellite is idle")
        answer = await self.agent.command("start 90")
        check("refused" not in answer, f"'{sentence}': the agent starts a run")
        await self.agent.wait_for(mark, "idle, ended by the client")
        [run] = core.new_runs(self.hass, runs)
        data = {str(event.type): event.data for event in run.events}
        check(data["stt-end"]["stt_output"]["text"] == sentence, f"'{sentence}': Assist hears it")
        response = data["intent-end"]["intent_output"]["response"]
        check(response["response_type"] == "action_done", f"'{sentence}': Assist handles it")
        return mark

    def streams(self, mark):
        return [start for start, rate, channels in audio.segments(self.agent.lines[mark:]) if (rate, channels) == (audio.RATE, 1)]

    def lengths(self, mark):
        starts = self.streams(mark)
        return [(begin, end - begin) for begin, end in zip(starts, [*starts[1:], self.capture.size])]

    async def cue(self, mark, seconds, message):
        size = round(seconds * audio.RATE) * 2
        async with asyncio.timeout(15):
            while True:
                before = self.lengths(mark)
                await asyncio.sleep(0.3)
                if before == self.lengths(mark) and [found for found in before if abs(found[1] - size) <= 4]:
                    break
        [(begin, length)] = [found for found in before if abs(found[1] - size) <= 4]
        check(True, f"{message}: one sound of {seconds} s among {len(before)}")
        return await self.capture.aread(begin, begin + length)

    async def heard(self, mark, message, count=1, seconds=15):
        await until(lambda: len(self.streams(mark)) >= count, f"{message}: {count} sound{'s' * (count > 1)}", seconds)
        return self.streams(mark)

    async def silence(self, message, seconds=4.5):
        mark = self.agent.mark()
        size = self.capture.size
        await asyncio.sleep(seconds)
        check(self.capture.size == size and not self.streams(mark), f"{message}: no sample for {seconds} s")

    async def quiet(self):
        async with asyncio.timeout(10):
            size = -1
            while size != self.capture.size:
                size = self.capture.size
                await asyncio.sleep(0.4)


def loud(samples):
    return max(map(abs, samples), default=0)


async def spoken(bench):
    say("-- timers by voice")
    mark = await bench.say("set a 5 minute timer for pizza")
    await bench.agent.wait_for(mark, "timers: started; 1 running")
    check(bench.hass.states.get(bench.timer_list).state == "1", "Home Assistant has one active timer")
    cue = await bench.cue(mark, STARTED_SECONDS, "the started cue")
    check(0 < loud(cue) <= LOUDEST, f"the started cue peaks at {loud(cue)}, at most {LOUDEST}")
    await bench.shows(True, "countdown 12 of 12", "a five minute timer")
    [pizza] = await bench.held()
    kept = await bench.stored(pizza, True, 300, "started")
    saved = kept["name"], kept["total_seconds"]
    check(saved == ("pizza", 300), f"the file has the name and the whole length: {saved}")
    check(stat.S_IMODE(bench.state_file.stat().st_mode) == 0o600, "only the agent's user reads the file")

    mark = await bench.say("set a timer for 40 seconds")
    await bench.agent.wait_for(mark, "timers: started; 2 running")
    [second] = [timer for timer in await bench.held() if timer != pizza]
    kept = await bench.stored(second, True, 40, "started without a name")
    check(kept["name"] == "", "the second timer has no name")

    mark = await bench.say("pause the pizza timer")
    await bench.agent.wait_for(mark, "timers: updated; 1 running, 1 paused")
    left = (await bench.held())[pizza]
    saved = await bench.stored(pizza, False, left["remaining"], "paused by voice")
    check(left["status"] == "paused", "Home Assistant has it paused")
    await asyncio.sleep(2)
    again = await bench.entry(pizza)
    check(again["remaining_ms"] == saved["remaining_ms"], "a paused timer does not run")

    mark = await bench.say("cancel the pizza timer")
    await bench.agent.wait_for(mark, "timers: cancelled; 1 running, 0 paused")
    cue = await bench.cue(mark, CANCELLED_SECONDS, "the cancel tone")
    check(0 < loud(cue) <= LOUDEST, f"the cancel tone peaks at {loud(cue)}, at most {LOUDEST}")
    check(bench.hass.states.get(bench.timer_list).state == "1", "Home Assistant has only the unnamed timer")
    return second


async def finished(bench, timer):
    say("-- a finished timer")
    mark = bench.agent.mark()
    await bench.shows(True, "countdown", "the last seconds")
    await bench.settle((0, 0, 1), "at the end", 60)
    await bench.shows(True, "ringing light", "at the end")
    runs = core.pipeline_runs(bench.hass)
    starts = await bench.heard(mark, "the melody repeats", 4, 40)
    parts = [await bench.capture.aread(begin, end) for begin, end in zip(starts, starts[1:])]
    peaks = [loud(part) for part in parts[-3:]]
    check(all(peak <= LOUDEST for peak in peaks), f"the melody peaks at {peaks}, at most {LOUDEST}")
    check(peaks == sorted(set(peaks)), "every pass is louder than the one before")
    mark = bench.agent.mark()
    bench.agent.process.send("panel tap action")
    await bench.agent.wait_for(mark, "timers: 1 dismissed by the Action button")
    await bench.settle((0, 0, 0), "after Action")
    await bench.shows(False, "no light", "after Action")
    await bench.quiet()
    await bench.silence("after Action")
    check(not bench.agent.since(mark, "requested") and not core.new_runs(bench.hass, runs), "the press that silences a timer starts no Assist run")
    await bench.emptied("after Action")
    check((await bench.held())[timer]["status"] == "finished", "Home Assistant has it finished")


async def changed(bench):
    say("-- pause, resume and change by service")
    mark = bench.agent.mark()
    timer = await bench.create(100, "tea")
    await bench.agent.wait_for(mark, "timers: started; 1 running")
    await bench.stored(timer, True, 100, "started by a service")
    await bench.call("pause_timer", timer_id=timer)
    await bench.settle((0, 1, 0), "paused")
    await bench.shows(False, "no light", "a paused timer")
    await bench.call("add_time", timer_id=timer, duration={"seconds": 60})
    await bench.stored(timer, False, 160, "time added while paused")
    await bench.call("unpause_timer", timer_id=timer)
    await bench.stored(timer, True, 160, "resumed")
    await bench.call("subtract_time", timer_id=timer, duration={"seconds": 100})
    await bench.stored(timer, True, 60, "time taken off")
    mark = bench.agent.mark()
    await bench.call("finish_timer", timer_id=timer)
    await bench.agent.wait_for(mark, "timers: finished; 0 running, 0 paused, 1 ringing")
    await bench.heard(mark, "finished by a service")
    await bench.agent.command("dismiss")
    check(bench.agent.since(mark, "timers: 1 dismissed by a command"), "the console command silences it")
    await bench.quiet()
    await bench.silence("after the command")
    mark = bench.agent.mark()
    timer = await bench.create(50, "eggs")
    await bench.agent.wait_for(mark, "timers: started")
    await bench.call("remove_timer", timer_id=timer)
    await bench.agent.wait_for(mark, "timers: cancelled; 0 running")
    await bench.shows(False, "no light", "a removed timer")


async def overlapping(bench):
    say("-- several timers at once")
    for seconds, name in ((8, "eggs"), (8, None), (9, "bread"), (600, "pizza")):
        await bench.create(seconds, name)
    await bench.settle((4, 0, 0), "four timers")
    await bench.quiet()
    await bench.settle((4, 0, 0), "after the cues")
    mark = bench.agent.mark()
    await bench.settle((1, 0, 3), "three have finished", 15)
    await bench.shows(True, "ringing light", "three have finished")
    await bench.heard(mark, "three have finished")
    await bench.hass.services.async_call("media_player", "media_stop", {"entity_id": bench.player}, blocking=True)
    stopped = bench.agent.mark()
    await bench.heard(stopped, "the melody goes on after media_stop")
    await bench.settle((1, 0, 3), "media_stop leaves all three ringing")
    mark = bench.agent.mark()
    await bench.hass.services.async_call("button", "press", {"entity_id": bench.button}, blocking=True)
    await bench.agent.wait_for(mark, "timers: 3 dismissed by the button")
    await bench.settle((1, 0, 0), "the button silences all three, the fourth runs on")
    await bench.shows(True, "countdown 12 of 12", "the fourth")
    await bench.quiet()
    await bench.silence("after the button")
    [timer] = [key for key, item in (await bench.held()).items() if item["status"] == "active"]
    await bench.call("cancel_timer", timer_id=timer)
    await bench.settle((0, 0, 0), "the fourth is cancelled")
    await bench.quiet()


async def muted(bench):
    say("-- a timer while the microphone is muted")
    await bench.create(5, "laundry")
    await bench.settle((1, 0, 0), "started")
    await bench.quiet()
    await bench.agent.command("mute on")
    await bench.settle((0, 0, 1), "finished while muted", 15)
    await bench.shows(False, "no light", "finished while muted")
    await bench.silence("finished while muted")
    mark = bench.agent.mark()
    await bench.agent.command("mute off")
    await bench.heard(mark, "unmuted in time")
    await bench.shows(True, "ringing light", "unmuted in time")
    mark = bench.agent.mark()
    await bench.agent.command("mute on")
    await bench.agent.command("mute off")
    await bench.agent.command("stop")
    await bench.agent.wait_for(mark, "timers: 1 dismissed by a command")
    await bench.settle((0, 0, 0), "the stop command")
    await bench.quiet()


async def disconnected(bench, proxy):
    say("-- Home Assistant is away")
    loop = asyncio.get_running_loop()
    began = loop.time()
    timer = await bench.create(12, "rice")
    longer = await bench.create(400, "pizza")
    await bench.settle((2, 0, 0), "started")
    await bench.quiet()
    mark = bench.agent.mark()
    proxy.accepting = False
    proxy.cut()
    await bench.agent.wait_for(mark, "voice: client gone")
    await until(lambda: bench.satellite.state == "unavailable", "Home Assistant has lost the device")
    await bench.shows(True, "countdown", "without Home Assistant")
    await bench.agent.wait_for(mark, "timers: 1 finished", 20)
    late = loop.time() - began - 12
    check(-0.2 <= late <= 1.2, f"without Home Assistant the timer rings on time ({late:+.2f} s)")
    await bench.heard(mark, "without Home Assistant")
    bench.agent.process.send("panel tap action")
    await bench.agent.wait_for(mark, "timers: 1 dismissed by the Action button")
    mark = bench.agent.mark()
    proxy.accepting = True
    await bench.agent.wait_for(mark, "voice: client subscribed", 90)
    await until(lambda: bench.satellite.state == "idle", "Home Assistant is back")
    await bench.settle((1, 0, 0), "the dismissed timer does not come back")
    check((await bench.held())[timer]["status"] == "finished", "it finished in Home Assistant too")
    held = (await bench.held())[longer]
    check(held["status"] == "active", "the longer timer runs on both sides")
    await bench.call("add_time", timer_id=longer, duration={"seconds": 100})
    await bench.stored(longer, True, round(500 - (loop.time() - began)), "changed after the reconnection")
    await bench.call("cancel_timer", timer_id=longer)
    await bench.settle((0, 0, 0), "cancelled after the reconnection")
    await bench.quiet()


async def restarted(bench, proxy):
    say("-- the agent is killed and started again")
    loop = asyncio.get_running_loop()
    began = loop.time()
    short = await bench.create(30, "potatoes")
    held = await bench.create(200, "tea")
    await bench.call("pause_timer", timer_id=held)
    await bench.settle((1, 1, 0), "started")
    await bench.stored(held, False, 200, "before the kill")
    proxy.accepting = False
    await bench.agent.kill()
    await until(lambda: bench.satellite.state == "unavailable", "the satellite is unavailable")
    await asyncio.sleep(AWAY_SECONDS)
    agent = bench.start()
    await agent.wait_for(0, "timers: restored 1 running, 1 paused and 0 ringing timers, 0 ended too long ago", 20)
    counts, light = await bench.timers()
    check(sum(counts) == 2 and light == "no light", "both timers are back, without a light while the mute state is unknown")
    await agent.command("mute off")
    check(loop.time() < began + 25, "the agent is back before the timer ends")
    await agent.wait_for(0, "timers: 1 finished", 45)
    late = loop.time() - began - 30
    check(-0.5 <= late <= 1.5, f"without Home Assistant it rings on time, not {AWAY_SECONDS} s late ({late:+.2f} s)")
    await bench.settle((0, 1, 1), "after the end")
    check(not agent.since(0, "voice: client subscribed"), "Home Assistant had no part in it")
    await bench.heard(0, "after the restart")
    mark = agent.mark()
    agent.process.send("panel tap action")
    await agent.wait_for(mark, "timers: 1 dismissed by the Action button")
    proxy.accepting = True
    await agent.wait_for(mark, "voice: client subscribed", 90)
    await until(lambda: bench.satellite.state == "idle", "the satellite is back")
    await bench.call("unpause_timer", timer_id=held)
    await bench.stored(held, True, 200, "resumed after the restart")
    await bench.call("cancel_timer", timer_id=held)
    await bench.settle((0, 0, 0), "cancelled after the restart")
    await bench.emptied("at the end")
    check((await bench.held())[short]["status"] == "finished", "the short one finished in Home Assistant too")


async def unattended(bench):
    say("-- nobody comes")
    loop = asyncio.get_running_loop()
    mark = bench.agent.mark()
    await bench.create(1, "tea")
    await bench.settle((0, 0, 1), "finished")
    began = loop.time()
    await bench.heard(mark, "it rings", 5, 60)
    await bench.agent.wait_for(mark, "timers: 1 rang unattended to the limit", UNATTENDED_SECONDS + 10)
    lasted = loop.time() - began
    check(abs(lasted - UNATTENDED_SECONDS) <= 3, f"it stops by itself after {lasted:.1f} s")
    starts = bench.streams(mark)
    samples = await bench.capture.aread(starts[0])
    check(loud(samples) <= LOUDEST, f"no sample of {len(starts)} sounds is above -3 dBFS ({loud(samples)})")
    await bench.settle((0, 0, 0), "after the limit")
    await bench.shows(False, "no light", "after the limit")
    await bench.quiet()
    await bench.silence("after the limit")
    await bench.emptied("after the limit")


async def prepare(bench, proxy, key, wrong_key):
    hass = bench.hass
    await core.add_speech(hass)
    hass.data["opendot_test_recognize"] = lambda _: bench.sentence
    agent = bench.start()
    await agent.wait_for(0, "serving")
    entry = await core.add_device(hass, proxy.port, key, wrong_key)
    core.ENTITIES = core.ENTITIES | core.PLAYER_ENTITIES | {
        "0/binary_sensor/Ring problem", "0/text_sensor/Voice control", "timer_list",
        "0/button/Dismiss ringing timers and alarms",
    }
    registry = entity_registry.async_get(hass)
    await until(
        lambda: registry.async_get_entity_id("timer_list", "esphome", f"{core.MAC}-timer_list"),
        "Home Assistant creates a timer list",
    )
    bench.satellite, _ = await core.check_entities(hass, entry)
    bench.find(entry)
    flags = entry.runtime_data.device_info.voice_assistant_feature_flags
    check(flags & FEATURE, f"the device offers timers (features {flags})")
    check(hass.states.get(bench.timer_list).state == "0", "its timer list is empty")
    await agent.wait_for(0, "voice: client subscribed")
    await hass.services.async_call(
        "media_player", "volume_set", {"entity_id": bench.player, "volume_level": 1.0}, blocking=True
    )
    mark = agent.mark()
    await agent.command("mute off")
    await agent.wait_for(mark, "panel: signalling verified")
    await bench.shows(False, "no light", "without a timer")


async def lifecycle(bench, proxy):
    timer = await spoken(bench)
    await finished(bench, timer)
    await changed(bench)
    await overlapping(bench)
    await muted(bench)
    await disconnected(bench, proxy)
    await restarted(bench, proxy)


def scenario(alone, history):
    async def run(hass, binary, key_file, key, wrong_key):
        port = core.free_port()
        proxy = stall.Proxy(port)
        bench = Bench(hass, binary, port, key_file, pathlib.Path(key_file).parent, history)
        try:
            await prepare(bench, proxy, key, wrong_key)
            await (unattended(bench) if alone else lifecycle(bench, proxy))
        finally:
            for agent in bench.agents:
                await agent.kill()
        log = "".join(core.Agent.log)
        check(key not in log and wrong_key not in log, "no key in the agent's log")
        check(not re.search(rf"\b({'|'.join(NAMES)})\b", log), "no name of a timer in the agent's log")
        check("http://" not in log.replace(PROXY, ""), "no address in the agent's log")

    return run


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    parser.add_argument("--unattended", action="store_true")
    arguments = parser.parse_args()
    history = tempfile.TemporaryDirectory(prefix="opendot-ring-", dir="/dev/shm")
    try:
        core.run(arguments.agent, scenario(arguments.unattended, history.name))
    finally:
        with concurrent.futures.ThreadPoolExecutor(max_workers=1) as worker:
            worker.submit(history.cleanup).result()
