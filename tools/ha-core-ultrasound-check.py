import os

os.sched_setaffinity(0, {int(os.environ.get("CHECK_CPU") or max(os.sched_getaffinity(0)))})

import argparse
import asyncio
import importlib.util
import pathlib
import resource
import time

from homeassistant.core import callback
from homeassistant.helpers import device_registry, entity_registry


def load(name):
    path = pathlib.Path(__file__).with_name(f"{name}.py")
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


ambient = load("ha-core-ambient-check")
climate, core = ambient.climate, ambient.core
check, say = core.check, core.say
UNKNOWN, UNAVAILABLE = climate.UNKNOWN, climate.UNAVAILABLE
SLACK, RECONNECT = climate.SLACK, climate.RECONNECT

OCCUPANCY, AVAILABLE, STATUS = NAMES = (
    "Occupancy",
    "Ultrasonic presence available",
    "Ultrasonic presence status",
)
UNIQUE = {
    OCCUPANCY: "0/binary_sensor/Occupancy",
    AVAILABLE: "0/binary_sensor/Ultrasonic presence available",
    STATUS: "0/text_sensor/Ultrasonic presence status",
}
WANTED = {
    OCCUPANCY: ("binary_sensor", "occupancy", None),
    AVAILABLE: ("binary_sensor", None, "diagnostic"),
    STATUS: ("sensor", None, "diagnostic"),
}
OTHERS = {"Uptime", *climate.NAMES, *climate.AMBIENT}
READY = "Ready"
LEARNING = "Learning the room"
MASKED = "Too much noise near the ultrasound"
NOT_ENABLED = "The speaker is not enabled on this system"
DISABLED = "Playback is disabled"
CLEAR = {OCCUPANCY: "off", AVAILABLE: "on", STATUS: READY}
OCCUPIED = {OCCUPANCY: "on", AVAILABLE: "on", STATUS: READY}
GONE = dict.fromkeys(NAMES, UNAVAILABLE)
HOLD = 4
STOPS = (
    ("walk muted", "The microphones are muted"),
    ("walk mute-unknown", "The state of the mute switch is unknown"),
    ("walk capture-fault", "The microphone input failed"),
    ("walk bad-samples", "The microphone input failed"),
    ("walk unknown-board", "Unknown hardware variant"),
    ("walk speaker-fault", "The speaker reports a fault"),
    ("walk safe-mode-off", "The safe mode of the speaker is off"),
    ("walk speaker-busy", "The speaker is playing"),
    ("walk playback-not-enabled", NOT_ENABLED),
)
QUIET = (("speech", 6), ("music", 6), ("hiss", 4))


def blocked(reason):
    return {OCCUPANCY: UNKNOWN, AVAILABLE: "off", STATUS: reason}


def registered(hass, entry):
    items = entity_registry.async_entries_for_config_entry(entity_registry.async_get(hass), entry.entry_id)
    found = {item.unique_id.split("/", 3)[-1]: item for item in items}
    check(len(found) == len(items), "no two entities of the device share a name")
    return found


class Record:
    def __init__(self, hass, items):
        self.hass = hass
        self.ids = {name: items[name].entity_id for name in NAMES}
        self.names = {entity_id: name for name, entity_id in self.ids.items()}
        self.log = []
        self.stop = hass.bus.async_listen("state_changed", self.changed)

    @callback
    def changed(self, event):
        name, new = self.names.get(event.data["entity_id"]), event.data["new_state"]
        if name and new:
            self.log.append((name, new.state))

    def now(self):
        return {name: self.hass.states.get(entity_id).state for name, entity_id in self.ids.items()}

    def seen(self, mark, name):
        return {state for seen, state in self.log[mark:] if seen == name}

    async def until(self, wanted, seconds, label):
        started = time.monotonic()
        try:
            async with asyncio.timeout(seconds):
                while self.now() != wanted:
                    await asyncio.sleep(0.02)
        except TimeoutError:
            raise SystemExit(f"FAIL: {label}: {self.now()}, not {wanted}") from None
        elapsed = time.monotonic() - started
        check(True, f"{label} ({elapsed:.1f} s)")
        return elapsed

    async def stays(self, wanted, seconds, label):
        mark = len(self.log)
        await asyncio.sleep(seconds)
        check(self.now() == wanted and len(self.log) == mark, f"{label}: nothing changes in {seconds} s {self.log[mark:] or ''}".rstrip())


def check_surface(hass, entry):
    items = registered(hass, entry)
    check(items.keys() == {*OTHERS, *NAMES}, "the opt-in adds the occupancy and its two diagnostic entities, nothing else")
    devices = device_registry.async_entries_for_config_entry(device_registry.async_get(hass), entry.entry_id)
    check(len(devices) == 1 and {item.device_id for item in items.values()} == {devices[0].id}, "all belong to one device")
    for name, (domain, device_class, category) in WANTED.items():
        item = items[name]
        say(f"  entity: {item.entity_id} ({item.unique_id.removeprefix(core.MAC)})")
        check(item.unique_id == f"{core.MAC}/{UNIQUE[name]}", f"{name}: its unique id")
        check(item.disabled_by is None and item.hidden_by is None, f"{name}: enabled and visible")
        found = (item.domain, item.original_device_class, item.entity_category)
        check(found == (domain, device_class, category), f"{name}: platform, device class and category are {found}")
        check(hass.states.get(item.entity_id).attributes.get("device_class") == device_class, f"{name}: its state has the same device class")
    return items


class Dot:
    def __init__(self, directory, agents):
        self.agents = agents
        self.agent = None
        self.scene = directory / "scene"
        self.sys, self.proc = ambient.Tree(directory / "sysfs"), ambient.Tree(directory / "proc")
        self.sys.root.mkdir()
        self.proc.root.mkdir()

    def play(self, text):
        fresh = self.scene.with_suffix(".new")
        fresh.write_text(text)
        fresh.replace(self.scene)

    async def start(self, *options):
        if self.agent:
            await self.agent.kill()
        self.agent = self.agents.start("--sensors", str(self.sys.root), "--proc", str(self.proc.root), *options)
        await self.agent.wait_for(0, "serving")

    async def simulated(self, *options):
        await self.start("--ultrasound-presence", f"simulated:{self.scene}", *options)

    def client(self, address, name, driver):
        self.sys.put(f"bus/i2c/devices/{address}/name", name)
        self.sys.link(f"bus/i2c/devices/{address}/driver", f"bus/i2c/drivers/{driver}")


async def off_by_default(hass, entry):
    await core.until(
        lambda: len(entity_registry.async_entries_for_config_entry(entity_registry.async_get(hass), entry.entry_id)) == len(OTHERS),
        "without the option the other nine entities appear",
        RECONNECT,
    )
    await asyncio.sleep(core.QUIET_SECONDS)
    await hass.async_block_till_done()
    check(registered(hass, entry).keys() == OTHERS, "without the option there is no occupancy entity")
    check(not [state.entity_id for state in hass.states.async_all() if "occupancy" in state.entity_id or "ultrasonic" in state.entity_id], "and no occupancy state")


async def motion(record, dot):
    await record.until(CLEAR, RECONNECT, "a still room: occupancy off, ready")
    check(record.seen(0, OCCUPANCY) <= {UNKNOWN, UNAVAILABLE, "off"}, "the occupancy was never on before")
    await record.stays(CLEAR, 5, "a still room")
    dot.play("walk")
    await record.until(OCCUPIED, SLACK, "somebody walks: occupancy on")
    await record.stays(OCCUPIED, 6, "somebody walks")
    dot.play("still")
    held = await record.until(CLEAR, HOLD + SLACK, "the room is still again: occupancy off")
    check(held >= HOLD - 1, f"the occupancy was held for about {HOLD} s")
    for scene, seconds in QUIET:
        dot.play(scene)
        await record.stays(CLEAR, seconds, f"{scene} and nobody moves")
    dot.play("shout")
    await record.until(blocked(MASKED), 10 + SLACK, "noise over the tone: unknown, not off")
    await record.stays(blocked(MASKED), 5, "noise over the tone")
    mark = len(record.log)
    dot.play("still")
    await record.until(CLEAR, 10 + SLACK, "the noise is over: occupancy off")
    check("on" not in record.seen(mark, OCCUPANCY), "and the occupancy did not go through on")


async def stops(record, dot):
    for scene, reason in STOPS:
        dot.play("walk")
        await record.until(OCCUPIED, SLACK + RECONNECT, "somebody walks: occupancy on")
        dot.play(scene)
        await record.until(blocked(reason), 3, f"{scene}: occupancy unknown, \"{reason}\"")
        await record.stays(blocked(reason), 2, scene)
        mark = len(record.log)
        dot.play("still")
        await record.until(CLEAR, SLACK + RECONNECT, "back to normal: occupancy off")
        check(LEARNING in record.seen(mark, STATUS), "the room was learned again")
        check("on" not in record.seen(mark, OCCUPANCY), "and the occupancy did not go through on")
    dot.play("deaf")
    await record.until(blocked("The microphones do not hear the ultrasound"), SLACK, "no ultrasound at the microphones: unknown, not off")
    dot.scene.unlink()
    await record.until(blocked(NOT_ENABLED), 3, "no scene file: blocked")
    dot.play("still nonsense")
    await record.stays(blocked(NOT_ENABLED), 2, "a scene file with an unknown word")


async def restarts(record, dot):
    dot.play("walk")
    await dot.agent.kill()
    await record.until(GONE, SLACK, "agent killed: unavailable")
    await dot.simulated("--playback-disabled")
    await record.until(blocked(DISABLED), RECONNECT, "--playback-disabled wins over the option: occupancy unknown")
    await record.stays(blocked(DISABLED), 5, "--playback-disabled and somebody walks")
    mark = len(record.log)
    await dot.simulated()
    await record.until(blocked(LEARNING), RECONNECT + SLACK, "agent restarted and somebody walks: still learning")
    await record.stays(blocked(LEARNING), 8, "somebody walks while the room is learned")
    dot.play("still")
    await record.until(CLEAR, RECONNECT + SLACK, "nobody walks any more: occupancy off")
    check("on" not in record.seen(mark, OCCUPANCY), "the restart gave no false occupancy")


async def hardware(record, dot):
    await dot.start("--ultrasound-presence", "hardware")
    await record.until(blocked(NOT_ENABLED), RECONNECT, "hardware mode, no property in the device tree: blocked")
    allowed = "device-tree/sound/opendot,playback-enabled"
    dot.proc.put(allowed, "1")
    await record.stays(blocked(NOT_ENABLED), 3, "a property with data does not count")
    (dot.proc.root / allowed).write_text("")
    await record.until(blocked("Unknown hardware variant"), SLACK, "the property alone does not help: unknown hardware")
    dot.client("0-004c", "tlv320adc5140", "tlv320adcx140-codec")
    dot.client("0-0031", "lp5036", "lp50xx")
    await record.until(blocked("The state of the mute switch is unknown"), SLACK, "a known board: the mute switch still blocks it")
    dot.client("0-0012", "ak5704", "ak5704")
    await record.until(blocked("Unknown hardware variant"), SLACK, "a second converter: unknown hardware")
    await record.stays(blocked("Unknown hardware variant"), 3, "hardware mode")


async def scenario(hass, directory, agents, key, wrong_key):
    dot = Dot(directory, agents)
    say("-- off by default")
    await dot.start()
    entry = await core.add_device(hass, agents.port, key, wrong_key)
    await off_by_default(hass, entry)
    say("-- opt-in, a still room, motion and sounds")
    dot.play("still")
    await dot.simulated()
    await core.until(
        lambda: len(entity_registry.async_entries_for_config_entry(entity_registry.async_get(hass), entry.entry_id)) == len(OTHERS) + len(NAMES),
        "the opt-in adds three entities",
        RECONNECT,
    )
    await hass.async_block_till_done()
    items = check_surface(hass, entry)
    record = Record(hass, items)
    await motion(record, dot)
    say("-- every stop")
    await stops(record, dot)
    say("-- restarts and --playback-disabled")
    await restarts(record, dot)
    say("-- hardware mode")
    mark = len(record.log)
    await hardware(record, dot)
    check(record.seen(mark, OCCUPANCY) <= {UNKNOWN, UNAVAILABLE}, "hardware mode never gives an occupancy")
    record.stop()
    check(climate.identity(registered(hass, entry)) == climate.identity(items), "the same registry entries at the end")
    say("-- opt-out")
    await dot.start()
    await core.until(
        lambda: len(entity_registry.async_entries_for_config_entry(entity_registry.async_get(hass), entry.entry_id)) == len(OTHERS),
        "without the option the three entities are gone again",
        RECONNECT,
    )


def main(binary):
    core.check_isolation()
    check(not any(pathlib.Path("/sys").iterdir()), "/sys of the host is not there")
    config, key_file, key, wrong_key = core.prepare()
    agents = ambient.Agents(binary, core.free_port(), key_file)
    climate.run(config, agents, lambda hass: scenario(hass, key_file.parent, agents, key, wrong_key))
    log = "".join(core.Agent.log)
    check(key not in log and wrong_key not in log, "no key in the agent's log")
    say(f"peak memory of Home Assistant: {resource.getrusage(resource.RUSAGE_SELF).ru_maxrss // 1024} MiB")
    core.check_run.finish(f"PASS: {core.checks} checks")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    arguments = parser.parse_args()
    main(arguments.agent)
