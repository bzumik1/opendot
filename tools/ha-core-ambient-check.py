import os

os.sched_setaffinity(0, {int(os.environ.get("CHECK_CPU") or max(os.sched_getaffinity(0)))})

import argparse
import asyncio
import importlib.util
import pathlib
import resource
import subprocess
import time

from homeassistant.core import callback
from homeassistant.helpers import entity_registry


def load(name):
    path = pathlib.Path(__file__).with_name(f"{name}.py")
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


climate = load("ha-core-sensors-check")
core = climate.core
check, say = core.check, core.say
ROOM, TRUSTWORTHY, AVAILABLE, MOVEMENT, TAP = climate.AMBIENT
AMBIENT = climate.AMBIENT
UNKNOWN, UNAVAILABLE = climate.UNKNOWN, climate.UNAVAILABLE
SLACK = climate.SLACK
RECONNECT = climate.RECONNECT

LOAD_SETTLE = 60
ESTIMATE = 60
CALIBRATION = f"offset = 5.5\nwarm_up = 0\nload_settle = {LOAD_SETTLE}\n"
ROOM_TEMPERATURE = 21.5
LOADED_WITHIN = 80
TOO_EARLY = LOAD_SETTLE - 5
FIRST_VALUE = ESTIMATE + RECONNECT + SLACK
APPEARS = 15
HOLD = 5
DEVICE = "bus/iio/devices/iio:device2"
CHIP = "lp5036"
UPTIME = "90000.12 340000.50"
IDLE = "closed\n"
RUNNING = "state: RUNNING\nowner_pid   : 100\n"
STATUS = "asound/card0/pcm0p/sub0/status"
ACCEL = {
    "name": "lis2dh12_accel",
    "in_accel_x_raw": "0",
    "in_accel_y_raw": "0",
    "in_accel_z_raw": "1000",
    "in_accel_x_scale": "0.009806",
    "in_accel_y_scale": "0.009806",
    "in_accel_z_scale": "0.009806",
    "in_accel_scale_available": "0.009806 0.019613 0.039226 0.117679",
    "sampling_frequency": "1",
    "sampling_frequency_available": "1 10 25 50 100 200 400",
    "mount_matrix": "1, 0, 0; 0, 1, 0; 0, 0, 1",
}
QUIET = climate.AMBIENT_QUIET


class Agent(core.Agent):
    def __init__(self, binary, port, key_file, *options):
        self.lines = []
        self.began = time.monotonic()
        self.process = core.check_run.Process(
            [binary, "serve", "--listen", f"127.0.0.1:{port}", "--mac", core.MAC, "--encryption-key-file", str(key_file), *options],
            self.heard,
            stdin=subprocess.PIPE,
        )


class Agents:
    def __init__(self, binary, port, key_file):
        self.started = []
        self.port = port
        self.start = lambda *options: self.started.append(Agent(binary, port, key_file, *options)) or self.started[-1]

    async def kill(self):
        for agent in self.started:
            await agent.kill()


class Tree(climate.Tree):
    def link(self, path, target):
        directory = self.root / target
        directory.mkdir(parents=True, exist_ok=True)
        source = self.root / path
        source.parent.mkdir(parents=True, exist_ok=True)
        source.unlink(missing_ok=True)
        source.symlink_to(directory)

    def leds(self):
        self.link("devices/i2c/0-0031/driver", "bus/i2c/drivers/lp50xx")
        for number in range(12):
            base = f"class/leds/{CHIP}:ledmod_{number}"
            self.put(f"{base}/multi_index", "green red blue")
            self.put(f"{base}/multi_intensity", "0 0 0")
            self.put(f"{base}/max_brightness", "255")
            self.put(f"{base}/brightness", "0")
            self.link(f"{base}/device", "devices/i2c/0-0031")

    def accelerometer(self):
        for name, value in ACCEL.items():
            self.put(f"{DEVICE}/{name}", value)

    def raw(self, axis, value):
        self.put(f"{DEVICE}/in_accel_{axis}_raw", value)

    def read(self, path):
        return (self.root / path).read_text().strip()


class Record:
    def __init__(self, hass, items):
        self.hass = hass
        self.items = items
        self.names = {items[name].entity_id: name for name in AMBIENT}
        self.log = []
        shown = hass.states.get(items[TAP].entity_id).state
        self.last = None if shown in (UNKNOWN, UNAVAILABLE) else shown
        self.stop = hass.bus.async_listen("state_changed", self.changed)

    @callback
    def changed(self, event):
        name = self.names.get(event.data["entity_id"])
        new = event.data["new_state"]
        if not (name and new):
            return
        fresh = name == TAP and new.state not in (UNKNOWN, UNAVAILABLE) and new.state != self.last
        if fresh:
            self.last = new.state
        self.log.append((time.monotonic(), name, new.state, new.attributes.get("event_type"), fresh))

    def mark(self):
        return len(self.log)

    def now(self):
        return climate.ambient_now(self.hass, self.items)

    def seen(self, mark, name):
        return [(at, state) for at, seen, state, _, _ in self.log[mark:] if seen == name]

    def events(self, mark):
        return [kind for _, name, _, kind, fresh in self.log[mark:] if name == TAP and fresh]

    async def until(self, wanted, seconds, label):
        started = time.monotonic()
        try:
            async with asyncio.timeout(seconds):
                while not all(climate.same(self.now()[name], value) for name, value in wanted.items()):
                    await asyncio.sleep(0.05)
        except TimeoutError:
            raise SystemExit(f"FAIL: {label}: {self.now()}, not {wanted}") from None
        elapsed = time.monotonic() - started
        check(True, f"{label} ({elapsed:.1f} s)")
        return elapsed

    async def event(self, mark, kind, seconds, label):
        started = time.monotonic()
        try:
            async with asyncio.timeout(seconds):
                while kind not in self.events(mark):
                    await asyncio.sleep(0.02)
        except TimeoutError:
            raise SystemExit(f"FAIL: {label}: events {self.events(mark)}, not {kind}") from None
        check(True, f"{label} ({time.monotonic() - started:.1f} s)")


def pulse(tree, base):
    tree.raw("z", base + 600)
    time.sleep(0.06)
    tree.raw("z", base)


def taps(tree, count):
    for number in range(count):
        if number:
            time.sleep(0.24)
        pulse(tree, 1000)


def check_surface(hass, entry, label):
    items = climate.registered(hass, entry)
    check(items.keys() == {"Uptime", *climate.NAMES, *AMBIENT}, f"{label}: the registry has Uptime, the three sensors and the five new entities, nothing else")
    climate.check_ambient(hass, items)
    return items


def shown(hass, items):
    state = hass.states.get(items[TAP].entity_id)
    return state.state, state.attributes.get("event_type")


async def plain(hass, entry, agent):
    await core.until(
        lambda: len(entity_registry.async_entries_for_config_entry(entity_registry.async_get(hass), entry.entry_id)) == 9,
        "no calibration and no accelerometer: the nine entities appear",
        RECONNECT,
    )
    await hass.async_block_till_done()
    items = check_surface(hass, entry, "no calibration")
    record = Record(hass, items)
    await record.until(QUIET, SLACK, "room unknown, trustworthy unknown, available off, movement unknown, no tap")
    mark = record.mark()
    await asyncio.sleep(3)
    check(record.now() == QUIET and record.mark() == mark, "the states stay the same")
    check(not record.events(0), "no tap event")
    record.stop()
    return items


async def calibrated(hass, items, agents, agent, tree, procfs, directory):
    await agent.kill()
    tree.put("class/thermal/thermal_zone5/type", "ap-ntc0-thermal")
    tree.put("class/thermal/thermal_zone5/temp", "27000")
    tree.leds()
    procfs.put("uptime", UPTIME)
    procfs.put(STATUS, IDLE)
    calibration = directory / "room.conf"
    calibration.write_text(CALIBRATION)
    record = Record(hass, items)
    mark = record.mark()
    agent = agents.start("--sensors", str(tree.root), "--proc", str(procfs.root), "--room-temperature", str(calibration))
    await agent.wait_for(0, "serving")
    began = agent.began
    await core.until(lambda: record.now()[ROOM] != UNAVAILABLE, "the agent is back, the room temperature is not unavailable", RECONNECT)
    first = record.now()
    say(f"  first states {time.monotonic() - began:.1f} s after the start: {first}")
    early = time.monotonic() - began < TOO_EARLY
    check(not early or (first[ROOM], first[TRUSTWORTHY]) == (UNKNOWN, UNKNOWN), "calibrated: room temperature and trustworthy are unknown at first")
    await record.until({ROOM: ROOM_TEMPERATURE, TRUSTWORTHY: "on"}, FIRST_VALUE, "after the load has been quiet: 21.5 and trustworthy on")
    say(f"  the value arrived {time.monotonic() - began:.1f} s after the agent started")
    numbers = [at for at, state in record.seen(mark, ROOM) if state not in (UNKNOWN, UNAVAILABLE)]
    check(min(numbers) - began >= TOO_EARLY, f"no number before {TOO_EARLY} s ({min(numbers) - began:.1f} s)")
    ons = [at for at, state in record.seen(mark, TRUSTWORTHY) if state == "on"]
    check(min(ons) - began >= TOO_EARLY, f"trustworthy is not on before {TOO_EARLY} s ({min(ons) - began:.1f} s)")
    check(record.now()[AVAILABLE] == "off" and record.now()[MOVEMENT] == UNKNOWN, "no accelerometer: available off, movement unknown")
    procfs.put(STATUS, RUNNING)
    await record.until({ROOM: UNKNOWN, TRUSTWORTHY: UNKNOWN}, LOADED_WITHIN, "playback is running: the room temperature and trustworthy are unknown")
    check(not record.events(mark), "no tap event")
    record.stop()
    return agent, calibration


async def accelerometer(hass, items, tree):
    record = Record(hass, items)
    tree.accelerometer()
    await record.until({AVAILABLE: "on", MOVEMENT: "off"}, APPEARS, "the accelerometer appears: available on, movement off")
    check(tree.read(f"{DEVICE}/sampling_frequency") == "100", "the agent set the sampling frequency to 100")
    await asyncio.sleep(1.5)

    mark = record.mark()
    await asyncio.to_thread(taps, tree, 1)
    await record.event(mark, "single", 5, "a synthetic tap gives a single event")
    await asyncio.sleep(2.5)
    check(record.events(mark) == ["single"], f"exactly one event for one tap ({record.events(mark)})")

    mark = record.mark()
    await asyncio.to_thread(taps, tree, 2)
    await record.event(mark, "double", 5, "two taps 300 ms apart give a double event")
    await asyncio.sleep(2.5)
    check(record.events(mark) == ["double"], f"exactly one event for two taps ({record.events(mark)})")
    check(not [state for _, state in record.seen(0, MOVEMENT) if state == "on"], "taps are no movement")
    last = shown(hass, items)

    mark = record.mark()
    tree.raw("x", "866")
    tree.raw("z", "500")
    await record.until({MOVEMENT: "on"}, SLACK, "a permanent tilt: movement on")
    began = time.monotonic()
    await record.until({MOVEMENT: "off"}, HOLD + SLACK, "movement goes off again")
    held = time.monotonic() - began
    check(held >= HOLD - 0.5, f"movement was on for {held:.1f} s, held for about {HOLD} s")
    check(not record.events(mark) and record.now()[AVAILABLE] == "on", "a tilt is no tap and the accelerometer stays available")

    mark = record.mark()
    tree.move(DEVICE, "gone")
    await record.until({AVAILABLE: "off", MOVEMENT: UNKNOWN}, SLACK, "the accelerometer directory is gone: available off, movement unknown")
    check(not record.events(mark), "no tap event from a missing sensor")
    tree.move("gone", DEVICE)
    await record.until({AVAILABLE: "on", MOVEMENT: "off"}, APPEARS + SLACK, "the accelerometer is back: available on, movement off")
    record.stop()
    return last


async def restart(hass, items, agents, agent, tree, procfs, calibration, last):
    record = Record(hass, items)
    check(shown(hass, items) == last, f"before the restart the event entity shows its last event ({last[0]})")
    await agent.kill()
    await record.until({AVAILABLE: UNAVAILABLE, TAP: UNAVAILABLE}, SLACK, "agent killed: unavailable")
    mark = record.mark()
    agent = agents.start("--sensors", str(tree.root), "--proc", str(procfs.root), "--room-temperature", str(calibration))
    await agent.wait_for(0, "serving")
    await record.until({AVAILABLE: "on", MOVEMENT: "off"}, RECONNECT, "agent restarted: available on, movement off")
    await asyncio.sleep(climate.SAMPLE + 2)
    check(shown(hass, items) == last, "the event entity still has the time of its old event")
    check(not record.events(mark), f"the restart replayed no event ({record.events(mark)})")
    tree.raw("x", "0")
    tree.raw("z", "1000")
    await record.until({MOVEMENT: "on"}, SLACK, "a tilt back after the restart: movement on")
    await record.until({MOVEMENT: "off"}, HOLD + SLACK, "and off again")
    mark = record.mark()
    await asyncio.to_thread(taps, tree, 1)
    await record.event(mark, "single", 5, "a tap after the restart is reported")
    check(shown(hass, items)[0] != last[0], "its event time is new")
    record.stop()


async def scenario(hass, directory, agents, key, wrong_key):
    tree, procfs = Tree(directory / "sysfs"), Tree(directory / "proc")
    tree.root.mkdir()
    procfs.root.mkdir()
    agent = agents.start("--sensors", str(tree.root), "--proc", str(procfs.root))
    await agent.wait_for(0, "serving")
    entry = await core.add_device(hass, agents.port, key, wrong_key)
    say("-- no calibration, no accelerometer")
    items = await plain(hass, entry, agent)
    say("-- calibrated room temperature")
    agent, calibration = await calibrated(hass, items, agents, agent, tree, procfs, directory)
    say("-- accelerometer")
    last = await accelerometer(hass, items, tree)
    say("-- agent restart")
    await restart(hass, items, agents, agent, tree, procfs, calibration, last)
    check(climate.identity(climate.registered(hass, entry)) == climate.identity(items), "the same nine registry entries at the end")


def main(binary):
    core.check_isolation()
    check(not any(pathlib.Path("/sys").iterdir()), "/sys of the host is not there")
    config, key_file, key, wrong_key = core.prepare()
    directory = key_file.parent
    agents = Agents(binary, core.free_port(), key_file)
    climate.run(config, agents, lambda hass: scenario(hass, directory, agents, key, wrong_key))
    log = "".join(core.Agent.log)
    check(key not in log and wrong_key not in log, "no key in the agent's log")
    say(f"peak memory of Home Assistant: {resource.getrusage(resource.RUSAGE_SELF).ru_maxrss // 1024} MiB")
    core.check_run.finish(f"PASS: {core.checks} checks")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    arguments = parser.parse_args()
    main(arguments.agent)
