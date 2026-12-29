import argparse
import asyncio
import concurrent.futures
import datetime
import hashlib
import importlib.util
import json
import pathlib
import re
import shutil
import sys
import tempfile
import time

from homeassistant.components.http import config as http_config
from homeassistant.config_entries import ConfigEntryState
from homeassistant.exceptions import HomeAssistantError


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

NAME = "alarm-bench"
LABEL = "secretwakeup"
ALARMS = re.compile(r".*; alarms: (\d+) armed, (\d+) ringing")
BLUEPRINT = pathlib.Path("/home-assistant/blueprints/automation/opendot_next_alarm.yaml")
DATED, DAILY = "input_datetime.wake", "input_datetime.daily"
DATED_SWITCH, DAILY_SWITCH = "input_boolean.wake", "input_boolean.daily"
PHONE = "sensor.phone"
LONG = ("a" * 60 + "_one", "a" * 60 + "_two")
NO_BOOT = "00000000-0000-4000-8000-000000000000"
HELPERS = """\
input_datetime:
  wake:
    has_date: true
    has_time: true
  daily:
    has_date: false
    has_time: true
input_boolean:
  wake:
  daily:
"""


class Home:
    def __init__(self, config):
        self.config = config
        self.hass = None
        self.entry = None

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

    async def stop(self):
        hass, self.hass = self.hass, None
        if hass:
            await hass.async_stop()


class Bench(timers.Bench):
    def __init__(self, home, binary, port, key_file, directory, history, proxy):
        super().__init__(home.hass, binary, port, key_file, directory, history)
        self.home = home
        self.proxy = proxy
        self.alarm_file = directory / "alarms.json"
        self.name_file = directory / "name"
        self.name_file.write_text(NAME + "\n")
        self.device = NAME.replace("-", "_")

    def start(self):
        self.capture = timers.audio.Capture(self.directory / f"capture-{len(self.agents)}")
        core.Agent.options = (
            "--output", "simulated",
            "--peripherals", f"simulated-lp5036:{timers.CEILING}:set-is-muted",
            "--ring-history", self.history,
            "--announce-source", timers.PROXY,
            "--announce-capture", str(self.capture.path),
            "--name-file", str(self.name_file),
            "--timers", str(self.state_file),
            "--alarms", str(self.alarm_file),
        )
        self.agent = core.Agent(self.binary, self.port, self.key_file)
        self.agents.append(self.agent)
        return self.agent

    async def counts(self):
        light = (await self.timers())[1]
        found = ALARMS.match(light)
        return int(found[1]), int(found[2])

    async def alarms(self, armed, ringing, message, seconds=15):
        try:
            async with asyncio.timeout(seconds):
                while (found := await self.counts()) != (armed, ringing):
                    await asyncio.sleep(0.05)
        except TimeoutError:
            check(False, f"{message}: {armed} armed and {ringing} ringing, the agent has {found}")
        check(True, f"{message}: {armed} armed, {ringing} ringing")

    async def stored_alarms(self):
        text = await asyncio.to_thread(self.alarm_file.read_text)
        return {item["id"]: item for item in json.loads(text)["alarms"]}

    async def armed(self, alarm_id, due, message):
        found = None
        try:
            async with asyncio.timeout(15):
                while True:
                    if self.alarm_file.exists():
                        found = (await self.stored_alarms()).get(alarm_id)
                    if (found["due"] if found else None) == due:
                        break
                    await asyncio.sleep(0.05)
        except TimeoutError:
            check(False, f"{message}: {alarm_id} due {due}, the agent's file has {found}")
        check(True, f"{message}: the agent's file has {'due ' + str(due) if due else 'nothing armed'}")
        if due:
            left = found["left_ms"] / 1000
            written = self.alarm_file.stat().st_mtime
            check(abs(left - (due - written)) <= 2.5, f"{message}: {left:.1f} s left when written, as the clock says")
        return found

    async def action(self, verb, **data):
        await self.home.hass.services.async_call("esphome", f"{self.device}_alarm_{verb}", data, blocking=True)

    async def refused(self, verb, text, **data):
        try:
            await self.action(verb, **data)
        except HomeAssistantError as error:
            check(text in str(error), f"refused with '{text}': {error}")
        else:
            check(False, f"alarm_{verb} is refused with '{text}'")

    async def helper(self, entity, **data):
        domain = entity.split(".")[0]
        service = data.pop("service", "set_datetime")
        await self.home.hass.services.async_call(domain, service, {"entity_id": entity, **data}, blocking=True)

    async def at(self, seconds, message, entity=DATED, alarm_id="automation.wake"):
        due = int(time.time()) + seconds
        if entity == DATED:
            await self.helper(entity, timestamp=due)
        else:
            clock = datetime.datetime.fromtimestamp(due, datetime.UTC).strftime("%H:%M:%S")
            await self.helper(entity, time=clock)
        await self.armed(alarm_id, due, message)
        return due

    async def rings(self, due, message, seconds=60):
        await self.agent.wait_for(self.since, "alarms: 1 ring", seconds)
        late = time.time() - due
        check(-1.2 <= late <= 1.5, f"{message}: it rings on time ({late:+.2f} s)")
        await self.heard(self.since, message)

    def watch(self):
        self.since = self.agent.mark()

    async def silenced(self, message):
        mark = self.agent.mark()
        self.agent.process.send("panel tap action")
        await self.agent.wait_for(mark, "alarms: 1 dismissed by the Action button")
        await self.quiet()
        await self.silence(f"{message}: after Action")

    async def satellite_is(self, state, message):
        hass = self.home.hass
        [entity] = hass.states.async_entity_ids("assist_satellite")
        await until(lambda: hass.states.get(entity).state == state, f"{message}: the satellite is {state}", 90)

    async def connected(self, mark, message):
        await self.agent.wait_for(mark, "voice: client subscribed", 90)
        await self.satellite_is("idle", message)


async def set_up(bench, key, wrong_key):
    home = bench.home
    hass = bench.hass = home.hass
    await core.add_speech(hass)
    agent = bench.start()
    await agent.wait_for(0, "serving")
    entry = home.entry = await core.add_device(hass, bench.proxy.port, key, wrong_key)
    await agent.wait_for(0, "voice: client subscribed")
    await until(lambda: hass.services.has_service("esphome", f"{bench.device}_alarm_set"), "the actions appear")
    for verb in ("clear", "time"):
        check(hass.services.has_service("esphome", f"{bench.device}_alarm_{verb}"), f"alarm_{verb} is offered")
    await until(lambda: hass.states.async_entity_ids("media_player"), "the player entity appears")
    [bench.player] = hass.states.async_entity_ids("media_player")
    [bench.button] = hass.states.async_entity_ids("button")
    await hass.services.async_call(
        "media_player", "volume_set", {"entity_id": bench.player, "volume_level": 1.0}, blocking=True
    )
    mark = agent.mark()
    await agent.command("mute off")
    await agent.wait_for(mark, "panel: signalling verified")
    return entry


async def add_blueprint(bench):
    say("-- the blueprint")
    home = bench.home
    target = home.config / "blueprints" / "automation"
    target.mkdir(parents=True, exist_ok=True)
    shutil.copy(BLUEPRINT, target / BLUEPRINT.name)
    [satellite] = home.hass.states.async_entity_ids("assist_satellite")
    users = [("wake", DATED, DATED_SWITCH), ("daily", DAILY, DAILY_SWITCH), ("plain", PHONE, None)]
    users += [(name, f"sensor.{name}", None) for name in LONG]
    automations = [
        {
            "id": name,
            "alias": name,
            "use_blueprint": {
                "path": BLUEPRINT.name,
                "input": {
                    "alarm_time": source,
                    "device_name": bench.device,
                    "device_entity": satellite,
                    "alarm_name": LABEL,
                }
                | ({"enabled": switch} if switch else {}),
            },
        }
        for name, source, switch in users
    ]
    with (home.config / "configuration.yaml").open("a") as file:
        file.write(HELPERS)
        file.write(f"automation: {json.dumps(automations)}\n")
    await restart_home(bench, "with the blueprint")
    for name, _, _ in users:
        state = bench.home.hass.states.get(f"automation.{name}")
        check(state is not None and state.state == "on", f"the automation {name} of the blueprint is on")


async def restart_home(bench, label):
    home = bench.home
    mark = bench.agent.mark()
    await home.stop()
    await bench.agent.wait_for(mark, "voice: client gone", 30)
    await home.boot(label)
    bench.hass = home.hass
    [entry] = home.hass.config_entries.async_entries("esphome")
    home.entry = entry
    await until(lambda: entry.state is ConfigEntryState.LOADED, f"{label}: the entry is loaded", 90)
    await bench.connected(mark, label)


async def direct(bench):
    say("-- the three actions")
    now = int(time.time())
    due = now + 3600
    mark = bench.agent.mark()
    await bench.action("set", alarm_id="direct", due=due, now=now, name=LABEL)
    await bench.armed("direct", due, "set")
    await bench.alarms(1, 0, "set")
    await bench.action("set", alarm_id="direct", due=due, now=int(time.time()), name=LABEL)
    await bench.alarms(1, 0, "repeated")
    await bench.action("set", alarm_id="direct", due=due + 600, now=int(time.time()), name=LABEL)
    await bench.armed("direct", due + 600, "moved")
    await bench.alarms(1, 0, "moved")
    await bench.action("time", now=int(time.time()))
    await bench.armed("direct", due + 600, "the time alone")
    now = int(time.time())
    await bench.refused("set", "due is not within the next seven days", alarm_id="direct", due=now, now=now, name="")
    await bench.refused(
        "set", "due is not within the next seven days", alarm_id="direct", due=now + 604_801, now=now, name=""
    )
    await bench.refused("set", "alarm_id is not valid", alarm_id="x" * 65, due=now + 60, now=now, name="")
    await bench.refused("time", "now is not a time this device accepts", now=1_000_000)
    await bench.armed("direct", due + 600, "after the refusals")
    await bench.action("clear", alarm_id="direct", now=int(time.time()))
    await bench.armed("direct", None, "cleared")
    await bench.action("clear", alarm_id="direct", now=int(time.time()))
    await bench.alarms(0, 0, "cleared twice")
    check(bench.agent.since(mark, "alarms: set; "), "the agent logs the calls")


async def blueprint(bench):
    say("-- an alarm set through the blueprint")
    await bench.helper(DATED_SWITCH, service="turn_on")
    await bench.at(1800, "a time in the helper")
    due = await bench.at(3000, "the helper moved")
    await bench.helper(DATED_SWITCH, service="turn_off")
    await bench.armed("automation.wake", None, "the switch is off")
    await bench.helper(DATED_SWITCH, service="turn_on")
    await bench.armed("automation.wake", due, "the switch is on again")
    await bench.helper(DATED, timestamp=int(time.time()) - 3600)
    await bench.armed("automation.wake", None, "a time in the past")
    await bench.helper(DAILY_SWITCH, service="turn_on")
    await bench.at(7200, "a time of day", DAILY, "automation.daily")
    await bench.helper(DAILY_SWITCH, service="turn_off")
    await bench.armed("automation.daily", None, "the daily alarm is off")

    say("-- it rings and is silenced")
    bench.watch()
    due = await bench.at(10, "ten seconds ahead")
    await bench.rings(due, "connected")
    await bench.shows(True, "ringing light", "an alarm")
    await bench.alarms(0, 1, "it rings")
    await bench.home.hass.services.async_call("media_player", "media_stop", {"entity_id": bench.player}, blocking=True)
    await asyncio.sleep(1)
    await bench.alarms(0, 1, "media_stop leaves the alarm ringing")
    mark = bench.agent.mark()
    await bench.home.hass.services.async_call("button", "press", {"entity_id": bench.button}, blocking=True)
    await bench.agent.wait_for(mark, "alarms: 1 dismissed by the button")
    await bench.quiet()
    await bench.silence("after the button")
    mark = bench.agent.mark()
    await bench.home.hass.services.async_call("automation", "trigger", {"entity_id": "automation.wake"}, blocking=True)
    await bench.silence("after the same sync again", 3)
    await bench.alarms(0, 0, "the served time does not ring again")


async def unusual(bench):
    say("-- no switch, a removed entity, long names, an unavailable switch")
    states = bench.home.hass.states
    due = int(time.time()) + 1800

    def phone(entity, at):
        value = datetime.datetime.fromtimestamp(at, datetime.UTC).isoformat()
        states.async_set(entity, value, {"device_class": "timestamp"})

    phone(PHONE, due)
    await bench.armed("automation.plain", due, "without the optional switch")
    states.async_remove(PHONE)
    await bench.armed("automation.plain", None, "the entity is removed")
    soon = int(time.time()) + 240
    phone(PHONE, soon)
    await bench.armed("automation.plain", soon, "the entity is back")
    states.async_set(PHONE, "unavailable", timestamp=time.time() - 599.2)
    await asyncio.sleep(2)
    await bench.armed("automation.plain", soon, "unavailable for less than ten minutes")
    phone(PHONE, soon)
    await asyncio.sleep(1 + (0.5 - time.time()) % 1)
    states.async_set(PHONE, "unavailable", timestamp=time.time() - 600.01)
    await bench.armed("automation.plain", None, "unavailable for ten minutes, asked in the middle of a second")
    ids = [hashlib.md5(f"automation.{name}".encode()).hexdigest() for name in LONG]
    for offset, name in enumerate(LONG):
        phone(f"sensor.{name}", due + offset * 60)
    for offset, alarm_id in enumerate(ids):
        await bench.armed(alarm_id, due + offset * 60, "a long name")
    await bench.alarms(2, 0, "two long names with the same start")
    for name in LONG:
        states.async_remove(f"sensor.{name}")
    await bench.alarms(0, 0, "both removed")
    later = await bench.at(2400, "before the switch is unavailable")
    states.async_set(DATED_SWITCH, "unavailable")
    await asyncio.sleep(2)
    await bench.armed("automation.wake", later, "an unavailable switch counts as on")
    moved = await bench.at(2700, "moved while the switch is unavailable")
    await bench.helper(DATED_SWITCH, service="turn_off")
    await bench.armed("automation.wake", None, "only off clears")
    await bench.helper(DATED_SWITCH, service="turn_on")
    await bench.armed("automation.wake", moved, "on again")
    await bench.helper(DATED, timestamp=int(time.time()) - 3600)
    await bench.armed("automation.wake", None, "a time in the past")


async def cut(bench):
    say("-- the connection is cut over the time")
    bench.watch()
    due = await bench.at(15, "before the cut")
    mark = bench.agent.mark()
    bench.proxy.accepting = False
    bench.proxy.cut()
    await bench.agent.wait_for(mark, "voice: client gone")
    await bench.satellite_is("unavailable", "cut")
    await bench.rings(due, "without Home Assistant")
    await bench.silenced("without Home Assistant")
    mark = bench.agent.mark()
    bench.proxy.accepting = True
    await bench.connected(mark, "the connection is back")
    await bench.silence("after the sync at the return", 3)
    await bench.alarms(0, 0, "it does not ring again")


async def killed(bench):
    say("-- the agent is killed and started again, without a connection")
    due = await bench.at(30, "before the kill")
    bench.proxy.accepting = False
    await bench.agent.kill()
    await bench.satellite_is("unavailable", "killed")
    await asyncio.sleep(timers.AWAY_SECONDS)
    agent = bench.start()
    bench.watch()
    await agent.wait_for(0, "alarms: restored 1 armed and 0 ringing alarms", 20)
    await agent.command("mute off")
    check(time.time() < due, "the agent is back before the alarm")
    await bench.rings(due, "after the restart")
    check(not agent.since(0, "voice: client subscribed"), "Home Assistant had no part in it")
    await bench.silenced("after the restart")
    mark = agent.mark()
    bench.proxy.accepting = True
    await bench.connected(mark, "back again")
    await bench.alarms(0, 0, "it does not ring again")


async def no_clock(bench):
    say("-- a restart without a clock")
    due = await bench.at(45, "before the power cut")
    bench.proxy.accepting = False
    await bench.agent.kill()
    await bench.satellite_is("unavailable", "power cut")
    saved = json.loads(bench.alarm_file.read_text())
    saved["boot"], saved["wall_ms"] = NO_BOOT, None
    bench.alarm_file.write_text(json.dumps(saved, separators=(",", ":")))
    await asyncio.sleep(timers.AWAY_SECONDS)
    agent = bench.start()
    bench.watch()
    await agent.wait_for(0, "alarms: no clock tells how long the device was off", 20)
    await agent.command("mute off")
    bench.proxy.accepting = True
    await bench.connected(0, "the power is back")
    await bench.armed("automation.wake", due, "after the sync")
    await bench.rings(due, "after the first sync")
    await bench.silenced("after the first sync")


async def both(bench):
    say("-- both sides restart")
    due = await bench.at(3600, "before the restarts")
    await bench.agent.kill()
    bench.start()
    await bench.agent.wait_for(0, "alarms: restored 1 armed", 20)
    await bench.agent.wait_for(0, "voice: client subscribed", 90)
    await restart_home(bench, "Home Assistant restarts")
    await bench.armed("automation.wake", due, "after both restarts")
    await bench.alarms(1, 0, "after both restarts")
    await bench.helper(DATED_SWITCH, service="turn_off")
    await bench.alarms(0, 0, "switched off")


async def main(binary, config, key_file, key, wrong_key, history):
    port = core.free_port()
    proxy = stall.Proxy(port)
    home = Home(config)
    bench = None
    try:
        await home.boot("start")
        bench = Bench(home, binary, port, key_file, pathlib.Path(key_file).parent, history, proxy)
        await set_up(bench, key, wrong_key)
        await add_blueprint(bench)
        await direct(bench)
        await blueprint(bench)
        await unusual(bench)
        await cut(bench)
        await killed(bench)
        await no_clock(bench)
        await both(bench)
    finally:
        for agent in bench.agents if bench else []:
            await agent.kill()
        await home.stop()
    log = "".join(core.Agent.log)
    check(key not in log and wrong_key not in log, "no key in the agent's log")
    check(LABEL not in log, "no name of an alarm in the agent's log")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    arguments = parser.parse_args()
    history = tempfile.TemporaryDirectory(prefix="opendot-ring-", dir="/dev/shm")
    core.check_isolation()
    prepared = core.prepare()
    loop = core.runner.create_event_loop()
    asyncio.set_event_loop(loop)
    try:
        with core.check_run.plain_exit():
            loop.run_until_complete(main(arguments.agent, *prepared, history.name))
    finally:
        core.check_run.stop_all()
        with concurrent.futures.ThreadPoolExecutor(max_workers=1) as worker:
            worker.submit(history.cleanup).result()
    core.check_run.finish(f"PASS: {core.checks} checks")
