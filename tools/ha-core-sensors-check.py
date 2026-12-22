import os

os.sched_setaffinity(0, {int(os.environ.get("CHECK_CPU") or max(os.sched_getaffinity(0)))})

import argparse
import asyncio
import hashlib
import importlib.util
import json
import pathlib
import resource
import signal
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor

from homeassistant import bootstrap, runner
from homeassistant.config_entries import ConfigEntryDisabler, ConfigEntryState
from homeassistant.const import __version__
from homeassistant.core import callback
from homeassistant.helpers import device_registry, entity_registry


def load(name):
    path = pathlib.Path(__file__).with_name(f"{name}.py")
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


core = load("ha-core-check")
sensors = load("ha-sensors-check")
check = core.check
say = core.say

SNAPSHOTS = (
    "85935fe92f20e568969c9e347df52ad04383ab6a76c770c5881117a7286a390f",
    "c88d72c69bca9ad6632f65252c49736dad5bbb96e3edb245d8d901457f1d884e",
)
CPU, CHANNEL_0, CHANNEL_1 = NAMES = ("CPU temperature", "Light channel 0 raw", "Light channel 1 raw")
LIGHT = (CHANNEL_0, CHANNEL_1)
ZONE, IIO = sensors.ZONE, sensors.IIO
UNKNOWN, UNAVAILABLE = "unknown", "unavailable"
ROOM, TRUSTWORTHY, AVAILABLE, MOVEMENT, TAP = AMBIENT = (
    "Room temperature",
    "Room temperature trustworthy",
    "Accelerometer available",
    "Movement",
    "Tap",
)
AMBIENT_UNIQUE = {
    ROOM: "0/sensor/Room temperature",
    TRUSTWORTHY: "0/binary_sensor/Room temperature trustworthy",
    AVAILABLE: "0/binary_sensor/Accelerometer available",
    MOVEMENT: "0/binary_sensor/Movement",
    TAP: "0/event/Tap",
}
AMBIENT_QUIET = {ROOM: UNKNOWN, TRUSTWORTHY: UNKNOWN, AVAILABLE: "off", MOVEMENT: UNKNOWN, TAP: UNKNOWN}
SAMPLE = sensors.SAMPLE_SECONDS
STALE = sensors.STALE_SECONDS
SLACK = 15
RECONNECT = 90
SILENCE = 150


def parse_snapshot(text):
    files = {}
    for line in text.splitlines():
        path, _, value = line.partition(" ")
        if not path.startswith("/sys/"):
            continue
        name = path.removeprefix("/sys/")
        if ".." in name.split("/") or name in files or not value:
            raise SystemExit("FAIL: a snapshot has an unexpected line")
        files[name] = value
    return files


def snapshots(directory):
    if not directory.is_dir():
        say("note: no snapshots given, the bench values of ha-sensors-check.py are used")
        return [sensors.BENCH, sensors.BENCH | {f"{ZONE}/temp": "32984"}]
    contents = {}
    for path in directory.iterdir():
        data = path.read_bytes()
        contents[hashlib.sha256(data).hexdigest()] = data.decode()
    check(contents.keys() >= set(SNAPSHOTS), "both bench snapshots are there with their SHA-256")
    return [parse_snapshot(contents[digest]) for digest in SNAPSHOTS]


class Tree(sensors.Sysfs):
    def __init__(self, root):
        self.root = root

    def play(self, files):
        for path, value in files.items():
            self.put(path, value)

    def light(self, channel_0, channel_1):
        self.put(f"{IIO}/in_intensity0_raw", channel_0)
        self.put(f"{IIO}/in_intensity1_raw", channel_1)


class Replay:
    def __init__(self, root):
        self.root = root
        self.tree = Tree(root)
        self.worker = ThreadPoolExecutor(1)

    def __getattr__(self, name):
        action = getattr(self.tree, name)
        return lambda *arguments: self.worker.submit(action, *arguments).result()


class Agent(core.Agent):
    def __init__(self, binary, port, key_file, root=None):
        self.lines = []
        extra = ["--sensors", str(root)] if root else []
        self.process = core.check_run.Process(
            [binary, "serve", "--listen", f"127.0.0.1:{port}", "--mac", core.MAC, "--encryption-key-file", str(key_file), *extra],
            self.heard,
            stdin=subprocess.PIPE,
        )

    def signal(self, number):
        self.process.process.send_signal(number)


def registered(hass, entry):
    registry = entity_registry.async_get(hass)
    items = entity_registry.async_entries_for_config_entry(registry, entry.entry_id)
    prefixes = tuple(f"{core.MAC}/0/{platform}/" for platform in ("sensor", "binary_sensor", "event"))
    found = {item.unique_id.removeprefix(next((p for p in prefixes if item.unique_id.startswith(p)), "")): item for item in items}
    check(len(found) == len(items), "no two entities of the device share a name")
    return found


def identity(items):
    return {name: [item.id, item.entity_id, item.unique_id] for name, item in items.items()}


def same(state, wanted):
    if isinstance(wanted, str):
        return state == wanted
    return state not in (UNKNOWN, UNAVAILABLE) and abs(float(state) - wanted) < 0.0005


class Watch:
    def __init__(self, hass, items):
        self.hass = hass
        self.ids = {name: items[name].entity_id for name in NAMES}
        self.names = {entity_id: name for name, entity_id in self.ids.items()}
        self.history = []
        self.stop = hass.bus.async_listen("state_changed", self.changed)

    @callback
    def changed(self, event):
        name = self.names.get(event.data["entity_id"])
        new = event.data["new_state"]
        if name:
            self.history.append((name, new.state if new else None))

    def now(self):
        return {name: self.hass.states.get(entity_id).state for name, entity_id in self.ids.items()}

    def seen(self, mark, name):
        return [state for seen, state in self.history[mark:] if seen == name]

    def only(self, mark, allowed, label):
        wrong = [
            (name, state)
            for name, state in self.history[mark:]
            if not any(same(state, value) for value in allowed.get(name, ()))
        ]
        check(not wrong, f"{label}: no state of another entity or another time ({len(self.history) - mark} changes) {wrong or ''}".rstrip())

    async def until(self, wanted, seconds, label):
        started = time.monotonic()
        try:
            async with asyncio.timeout(seconds):
                while not all(same(self.now()[name], value) for name, value in wanted.items()):
                    await asyncio.sleep(0.05)
        except TimeoutError:
            raise SystemExit(f"FAIL: {label}: {self.now()}, not {wanted}") from None
        elapsed = time.monotonic() - started
        check(True, f"{label}: {', '.join(self.now().values())} ({elapsed:.1f} s)")
        return elapsed


def values(cpu, channel_0, channel_1):
    return {CPU: cpu, CHANNEL_0: channel_0, CHANNEL_1: channel_1}


def allowed(*states):
    return {name: {state[name] for state in states} for name in NAMES}


NOTHING = values(UNKNOWN, UNKNOWN, UNKNOWN)
GONE = values(UNAVAILABLE, UNAVAILABLE, UNAVAILABLE)


async def without_sensors(hass, entry, label):
    def uptime_only():
        items = entity_registry.async_entries_for_config_entry(entity_registry.async_get(hass), entry.entry_id)
        states = [hass.states.get(item.entity_id) for item in items]
        return len(items) == 1 and states[0] and states[0].state.replace(".", "").isdigit()

    await core.until(uptime_only, f"{label}: one entity with a value is left", RECONNECT)
    await asyncio.sleep(core.QUIET_SECONDS)
    await hass.async_block_till_done()
    check(registered(hass, entry).keys() == {"Uptime"}, f"{label}: the registry has Uptime only")
    check(
        not [
            state.entity_id
            for state in hass.states.async_all()
            if any(part in state.entity_id for part in ("cpu_temp", "light_channel", "room_temp", "accelerometer", "movement", "_tap"))
        ],
        f"{label}: the state machine has no CPU temperature, light channel, room temperature, accelerometer, movement or tap",
    )


def check_registry(hass, entry):
    items = registered(hass, entry)
    for name, item in sorted(items.items()):
        say(f"  entity: {item.entity_id} = {hass.states.get(item.entity_id).state} ({item.unique_id})")
    check(items.keys() == {"Uptime", *NAMES, *AMBIENT}, "the registry has Uptime, the three sensors, the room temperature, its three binary sensors and the tap event, nothing else")
    devices = device_registry.async_entries_for_config_entry(device_registry.async_get(hass), entry.entry_id)
    check(len(devices) == 1 and {item.device_id for item in items.values()} == {devices[0].id}, "all belong to one device")
    for name in NAMES:
        item = items[name]
        check(item.disabled_by is None and item.hidden_by is None, f"{name}: enabled and visible")
        check(item.entity_category == "diagnostic", f"{name}: diagnostic")
        check(item.capabilities == {"state_class": "measurement"}, f"{name}: a measurement")
        precision = item.options["sensor"]["suggested_display_precision"]
        wanted = ("temperature", "°C", 1) if name == CPU else (None, None, 0)
        found = (item.original_device_class, item.unit_of_measurement, precision)
        check(found == wanted, f"{name}: device class, unit and decimals are {found}")
        attributes = hass.states.get(item.entity_id).attributes
        check(
            (attributes.get("device_class"), attributes.get("unit_of_measurement"), attributes.get("state_class")) == (*wanted[:2], "measurement"),
            f"{name}: its state has the same device class and unit",
        )
    check_ambient(hass, items)
    return items


def check_ambient(hass, items):
    wanted = {
        ROOM: ("sensor", "temperature", "°C", None),
        TRUSTWORTHY: ("binary_sensor", None, None, "diagnostic"),
        AVAILABLE: ("binary_sensor", None, None, "diagnostic"),
        MOVEMENT: ("binary_sensor", "moving", None, None),
        TAP: ("event", None, None, None),
    }
    for name, (domain, device_class, unit, category) in wanted.items():
        item = items[name]
        check(item.unique_id == f"{core.MAC}/{AMBIENT_UNIQUE[name]}", f"{name}: unique id {item.unique_id.removeprefix(core.MAC)}")
        check(item.disabled_by is None and item.hidden_by is None, f"{name}: enabled and visible")
        found = (item.domain, item.original_device_class, item.unit_of_measurement, item.entity_category)
        check(found == (domain, device_class, unit, category), f"{name}: platform, device class, unit and category are {found}")
        attributes = hass.states.get(item.entity_id).attributes
        check(
            (attributes.get("device_class"), attributes.get("unit_of_measurement")) == (device_class, unit),
            f"{name}: its state has the same device class and unit",
        )
    room = items[ROOM]
    check(room.capabilities == {"state_class": "measurement"}, f"{ROOM}: a measurement")
    check(room.options["sensor"]["suggested_display_precision"] == 1, f"{ROOM}: one decimal")
    check(items[TAP].capabilities == {"event_types": ["single", "double"]}, f"{TAP}: types single and double")
    check(hass.states.get(items[TAP].entity_id).attributes["event_types"] == ["single", "double"], f"{TAP}: its state lists the same types")
    check(not any(items[name].capabilities for name in (TRUSTWORTHY, AVAILABLE, MOVEMENT)), "the binary sensors have no capabilities")


def ambient_now(hass, items):
    return {name: hass.states.get(items[name].entity_id).state for name in AMBIENT}


async def replayed(sysfs, watch, second):
    mark = len(watch.history)
    sysfs.play(second)
    await watch.until(values(32.984, 0, 0), SAMPLE + SLACK, "second snapshot")
    watch.only(mark, allowed(values(33.12, 0, 0), values(32.984, 0, 0)), "second snapshot")


async def invalid(sysfs, watch):
    mark = len(watch.history)
    sysfs.put(f"{ZONE}/temp", "-274000")
    await watch.until(values(UNKNOWN, 0, 0), SAMPLE + SLACK, "invalid temperature, light unaffected")
    sysfs.put(f"{IIO}/in_intensity0_raw", "65535")
    await watch.until(values(UNKNOWN, UNKNOWN, 0), SAMPLE + SLACK, "channel 0 at the register limit, channel 1 unaffected")
    sysfs.put(f"{ZONE}/temp", "41500")
    sysfs.light(321, 45)
    await watch.until(values(41.5, 321, 45), SAMPLE + SLACK, "three different values come back")
    sysfs.move(ZONE, "gone-zone")
    sysfs.move(IIO, "gone")
    await watch.until(NOTHING, SAMPLE + SLACK, "removed devices are unknown")
    sysfs.move("gone-zone", "class/thermal/thermal_zone3")
    sysfs.move("gone", "bus/iio/devices/iio:device4")
    await watch.until(values(41.5, 321, 45), SAMPLE + SLACK, "back under other numbers")
    sysfs.move("class/thermal/thermal_zone3", ZONE)
    sysfs.move("bus/iio/devices/iio:device4", IIO)
    watch.only(mark, allowed(values(32.984, 0, 0), values(41.5, 321, 45), NOTHING), "invalid and removed")


async def stale(sysfs, watch):
    mark = len(watch.history)
    started = time.monotonic()
    sysfs.hang(f"{ZONE}/temp")
    await asyncio.sleep(SAMPLE + 2)
    sysfs.light(654, 98)
    await watch.until(values(41.5, 654, 98), SAMPLE + 2, "the temperature read hangs: its last value stays, light goes on")
    await watch.until(values(UNKNOWN, 654, 98), STALE + SLACK, "the temperature is too old, light unaffected")
    age = time.monotonic() - started
    check(STALE - SAMPLE - 1 <= age <= STALE + SLACK, f"it became unknown {age:.1f} s after the read began to hang")
    sysfs.release(f"{ZONE}/temp", "42500")
    await watch.until(values(42.5, 654, 98), 2 * SAMPLE + SLACK, "the temperature recovers")
    sysfs.hang(f"{IIO}/in_intensity1_raw")
    await watch.until(values(42.5, UNKNOWN, UNKNOWN), STALE + SLACK, "the light is too old, temperature unaffected")
    sysfs.release(f"{IIO}/in_intensity1_raw", "45")
    sysfs.put(f"{IIO}/in_intensity0_raw", "321")
    await watch.until(values(42.5, 321, 45), 2 * SAMPLE + SLACK, "the light recovers")
    watch.only(mark, allowed(values(41.5, 321, 45), values(42.5, 654, 98), NOTHING), "too old")


async def disabled(hass, entry, sysfs, watch):
    mark = len(watch.history)
    await hass.config_entries.async_set_disabled_by(entry.entry_id, ConfigEntryDisabler.USER)
    await core.until(lambda: entry.state is ConfigEntryState.NOT_LOADED, "the entry is disabled")
    sysfs.put(f"{ZONE}/temp", "43500")
    sysfs.light(11, 7)
    await asyncio.sleep(SAMPLE + 2)
    await hass.config_entries.async_set_disabled_by(entry.entry_id, None)
    await core.until(lambda: entry.state is ConfigEntryState.LOADED, "the entry is enabled")
    await watch.until(values(43.5, 11, 7), SAMPLE + SLACK, "entry enabled again")
    states = {name: [state for state in watch.seen(mark, name) if state not in (None, UNKNOWN, UNAVAILABLE)] for name in NAMES}
    check(all(len(numbers) == 1 for numbers in states.values()), "each entity got one new value, none from before")


async def restarted(sysfs, watch, agent, make_agent):
    mark = len(watch.history)
    await agent.kill()
    await watch.until(GONE, SLACK, "agent killed: unavailable, not unknown")
    sysfs.put(f"{ZONE}/temp", "44500")
    sysfs.move(IIO, "gone")
    agent = make_agent(sysfs.root)
    await watch.until(values(44.5, UNKNOWN, UNKNOWN), RECONNECT, "agent restarted without a light sensor: unknown, not unavailable")
    sysfs.move("gone", IIO)
    await watch.until(values(44.5, 11, 7), SAMPLE + SLACK, "the light sensor appears")
    for name, value in values(44.5, 11, 7).items():
        seen = [state for state in watch.seen(mark, name) if state not in (UNKNOWN, UNAVAILABLE)]
        check(len(seen) == 1 and same(seen[0], value), f"{name}: one value since the restart, nothing from before it")
    return agent


async def frozen(sysfs, watch, agent):
    mark = len(watch.history)
    agent.signal(signal.SIGSTOP)
    sysfs.put(f"{ZONE}/temp", "45500")
    sysfs.light(0, 0)
    try:
        elapsed = await watch.until(GONE, SILENCE, "the agent stands still with its connection open: unavailable")
    finally:
        agent.signal(signal.SIGCONT)
    check(elapsed > STALE, "that took longer than a sample is valid")
    await watch.until(values(45.5, 0, 0), RECONNECT, "the agent runs on, Home Assistant reconnects")
    for name, value in values(45.5, 0, 0).items():
        seen = [state for state in watch.seen(mark, name) if state not in (UNKNOWN, UNAVAILABLE)]
        check(len(seen) == 1 and same(seen[0], value), f"{name}: the value from before the stop is not repeated")


async def first_part(hass, directory, agents, key, wrong_key, first, second):
    sysfs = Replay(directory / "sysfs")
    sysfs.play(first)

    agent = agents.start()
    await agent.wait_for(0, "serving")
    entry = await core.add_device(hass, agents.port, key, wrong_key)
    await without_sensors(hass, entry, "option off")
    check(not agent.since(0, "sensors:"), "option off: the agent reads no sensor")

    await agent.kill()
    agent = agents.start(sysfs.root)
    await core.until(
        lambda: len(entity_registry.async_entries_for_config_entry(entity_registry.async_get(hass), entry.entry_id)) == 9,
        "option on: the sensors appear after a reconnect",
        RECONNECT,
    )
    await hass.async_block_till_done()
    items = check_registry(hass, entry)
    known = identity(items)
    watch = Watch(hass, items)
    await watch.until(values(33.12, 0, 0), SAMPLE + SLACK, "first snapshot")
    await core.until(lambda: ambient_now(hass, items) == AMBIENT_QUIET, "without a calibration and an accelerometer: room unknown, trustworthy unknown, available off, movement unknown, no tap", SLACK)

    def unchanged(label):
        check(identity(registered(hass, entry)) == known, f"{label}: the same nine registry entries")

    await replayed(sysfs, watch, second)
    await invalid(sysfs, watch)
    await stale(sysfs, watch)
    unchanged("after faults")
    await disabled(hass, entry, sysfs, watch)
    unchanged("after disabling")
    agent = await restarted(sysfs, watch, agent, agents.start)
    unchanged("after an agent restart")
    await frozen(sysfs, watch, agent)
    unchanged("after a silent connection")
    return known


async def second_part(hass, directory, agents, known):
    sysfs = Replay(directory / "sysfs")
    [entry] = hass.config_entries.async_entries("esphome")
    check(identity(registered(hass, entry)) == known, "Home Assistant restarted: the same nine registry entries")
    watch = Watch(hass, registered(hass, entry))
    await watch.until(GONE, SLACK, "Home Assistant restarted without the agent: unavailable")
    sysfs.put(f"{ZONE}/temp", "46500")
    sysfs.light(5, 3)
    agent = agents.start(sysfs.root)
    await watch.until(values(46.5, 5, 3), RECONNECT, "Home Assistant restarted, the agent is there")
    watch.only(0, allowed(values(46.5, 5, 3), NOTHING, GONE), "Home Assistant restarted")
    check(identity(check_registry(hass, entry)) == known, "Home Assistant restarted and connected: the same nine registry entries")

    path = f"{ZONE}/opendot_temperatures"
    sysfs.put(path, "31400 40200 38900 50200 37800 48100")
    await watch.until(values(50.2, 5, 3), SAMPLE + SLACK, "the hottest of six overrides the legacy value")
    sysfs.put(path, "31400 40200 -274000 50200 37800 48100")
    await watch.until(values(UNKNOWN, 5, 3), SAMPLE + SLACK, "one invalid CPU sensor hides the partial maximum")
    sysfs.put(path, "31400 40200 39000 40100 37800 48100")
    await watch.until(values(48.1, 5, 3), SAMPLE + SLACK, "all six CPU sensors recover")
    sysfs.move(path, "gone-temperatures")
    await watch.until(values(UNKNOWN, 5, 3), SAMPLE + SLACK, "loss of the six readings cannot restore legacy mode")
    sysfs.move("gone-temperatures", path)
    await watch.until(values(48.1, 5, 3), SAMPLE + SLACK, "the complete reading returns")
    await agent.kill()
    agents.start()
    await without_sensors(hass, entry, "option off again")


class Agents:
    def __init__(self, binary, port, key_file):
        self.started = []
        self.port = port
        self.start = lambda root=None: self.started.append(Agent(binary, port, key_file, root)) or self.started[-1]

    async def kill(self):
        for agent in self.started:
            await agent.kill()


async def home(config, agents, part):
    hass = await bootstrap.async_setup_hass(runner.RuntimeConfig(config_dir=str(config), skip_pip=True))
    check(hass is not None and not hass.config.recovery_mode, f"Home Assistant {__version__} starts")
    try:
        await hass.async_start()
        return await part(hass)
    finally:
        await agents.kill()
        await hass.async_stop()


def run(config, agents, part):
    loop = runner.create_event_loop()
    asyncio.set_event_loop(loop)
    try:
        return loop.run_until_complete(home(config, agents, part))
    finally:
        core.check_run.stop_all()


def main(binary, handover):
    core.check_isolation()
    check(not any(pathlib.Path("/sys").iterdir()), "/sys of the host is not there")
    following = None
    if handover:
        given = json.loads(handover.read_text())
        directory = handover.parent
        config, key_file, secrets = directory / "config", directory / "key", given["secrets"]
        agents = Agents(binary, given["port"], key_file)
        run(config, agents, lambda hass: second_part(hass, directory, agents, given["known"]))
    else:
        replay = snapshots(pathlib.Path("/snapshots"))
        config, key_file, *secrets = core.prepare()
        directory = key_file.parent
        agents = Agents(binary, core.free_port(), key_file)
        known = run(config, agents, lambda hass: first_part(hass, directory, agents, *secrets, *replay))
        handover = directory / "handover.json"
        given = json.dumps({"port": agents.port, "known": known, "secrets": secrets})
        with ThreadPoolExecutor(1) as worker:
            worker.submit(handover.write_text, given).result()
        following = [sys.executable, __file__, binary, "--handover", str(handover)]
    log = "".join(core.Agent.log)
    check(not any(secret in log for secret in secrets), "no key in the agent's log")
    say(f"peak memory of Home Assistant: {resource.getrusage(resource.RUSAGE_SELF).ru_maxrss // 1024} MiB")
    if following:
        core.check_run.finish(f"first part: {core.checks} checks")
        os.execv(sys.executable, following)
    core.check_run.finish(f"PASS, second part: {core.checks} checks")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    parser.add_argument("--handover", type=pathlib.Path)
    arguments = parser.parse_args()
    main(arguments.agent, arguments.handover)
