import os

os.sched_setaffinity(0, {int(os.environ.get("CHECK_CPU") or max(os.sched_getaffinity(0)))})

import argparse
import asyncio
import importlib.util
import pathlib
import resource
import time

from homeassistant.components.http.config import async_get_and_load_store
from homeassistant.core import callback
from homeassistant.helpers import device_registry, entity_registry


def load(name):
    path = pathlib.Path(__file__).with_name(f"{name}.py")
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


ambient = load("ha-core-ambient-check")
climate = ambient.climate
core = climate.core
check, say = core.check, core.say
UNKNOWN, UNAVAILABLE = climate.UNKNOWN, climate.UNAVAILABLE
SLACK, RECONNECT, ZONE = climate.SLACK, climate.RECONNECT, climate.ZONE
ROOM, TRUSTWORTHY = ambient.ROOM, ambient.TRUSTWORTHY
SOC, THROTTLING, SOAK, WIFI, MEMORY, NOISE = NAMES = (
    "SoC temperature",
    "Thermal throttling",
    "Heat soak",
    "Wi-Fi signal",
    "Memory available",
    "Acoustic noise floor",
)
SURFACE = {
    SOC: ("sensor", "temperature", "°C", 1),
    THROTTLING: ("binary_sensor", "problem", None, None),
    SOAK: ("binary_sensor", "heat", None, None),
    WIFI: ("sensor", "signal_strength", "dBm", 0),
    MEMORY: ("sensor", None, "%", 0),
    NOISE: ("sensor", None, "dBFS", 1),
}
PERIOD = 10
WIFI_PERIOD = 30
LOOK = 5
REPORT = 60
MAX_AGE = 45
WIFI_MAX_AGE = 100
THROTTLE_HOLD = 60
SOAK_AFTER = 300
SEEN = PERIOD + LOOK + SLACK
WIFI_SEEN = WIFI_PERIOD + LOOK + SLACK
QUIET = 80
COOLING = "class/thermal/cooling_device0"
POLICY = "devices/system/cpu/cpufreq/policy0"
WIRELESS = """\
Inter-| sta-|   Quality        |   Discarded packets               | Missed | WE
 face | tus | link level noise |  nwid  crypt   frag  retry   misc | beacon | 22"""
FIRST = {SOC: 33.8, THROTTLING: "off", SOAK: "off", WIFI: -52, MEMORY: 64, NOISE: UNKNOWN}


class Sys(ambient.Tree):
    def bench(self):
        for path, value in {
            f"{ZONE}/type": "cpu-thermal",
            f"{ZONE}/temp": "33789",
            f"{ZONE}/trip_point_0_type": "passive",
            f"{ZONE}/trip_point_0_temp": "85000",
            f"{ZONE}/trip_point_1_type": "critical",
            f"{ZONE}/trip_point_1_temp": "105000",
            f"{COOLING}/type": "cpufreq-cpu0",
            f"{COOLING}/cur_state": "0",
            f"{POLICY}/scaling_cur_freq": "1100000",
            f"{POLICY}/scaling_min_freq": "500000",
            f"{POLICY}/scaling_max_freq": "2000000",
            f"{POLICY}/cpuinfo_min_freq": "500000",
            f"{POLICY}/cpuinfo_max_freq": "2000000",
            f"{POLICY}/scaling_governor": "schedutil",
        }.items():
            self.put(path, value)
        self.heat(33789)

    def heat(self, millidegrees):
        others = " ".join(str(millidegrees - below) for below in (900, 700, 500, 300, 100))
        self.put(f"{ZONE}/opendot_temperatures", f"{others} {millidegrees}")

    def throttle(self, state):
        self.put(f"{COOLING}/cur_state", state)


class Proc(ambient.Tree):
    def bench(self):
        self.put("loadavg", "0.07 1.23 12.00 1/83 412")
        self.put("uptime", ambient.UPTIME)
        self.put(ambient.STATUS, ambient.IDLE)
        self.memory(320000)
        self.signal(-52)

    def memory(self, available):
        self.put("meminfo", f"MemTotal:         500000 kB\nMemFree:          200000 kB\nMemAvailable:     {available} kB")

    def signal(self, dbm):
        row = "" if dbm is None else f"\n wlan0: 0000   58.  {dbm}.  -256        0      0      0      0      0        0"
        self.put("net/wireless", f"{WIRELESS}{row}")


class Record:
    def __init__(self, hass, items, names):
        self.hass = hass
        self.ids = {name: items[name].entity_id for name in names}
        self.names = {entity_id: name for name, entity_id in self.ids.items()}
        self.log = []
        self.stop = hass.bus.async_listen("state_changed", self.changed)

    @callback
    def changed(self, event):
        name = self.names.get(event.data["entity_id"])
        new = event.data["new_state"]
        if name and new:
            self.log.append((time.monotonic(), name, new.state))

    def mark(self):
        return len(self.log)

    def now(self):
        return {name: self.hass.states.get(entity_id).state for name, entity_id in self.ids.items()}

    def seen(self, mark, name):
        return [(at, state) for at, seen, state in self.log[mark:] if seen == name]

    def holds(self, wanted):
        now = self.now()
        return all(climate.same(now[name], value) for name, value in wanted.items())

    async def until(self, wanted, seconds, label):
        started = time.monotonic()
        try:
            async with asyncio.timeout(seconds):
                while not self.holds(wanted):
                    await asyncio.sleep(0.05)
        except TimeoutError:
            raise SystemExit(f"FAIL: {label}: {self.now()}, not {wanted}") from None
        elapsed = time.monotonic() - started
        check(True, f"{label} ({elapsed:.1f} s)")
        return elapsed


def options(tree, procfs, report):
    return "--diagnostics", str(tree.root), "--proc", str(procfs.root), "--acoustic-report", str(report)


def entries(hass, entry):
    return entity_registry.async_entries_for_config_entry(entity_registry.async_get(hass), entry.entry_id)


async def only_uptime(hass, entry, label):
    def alone():
        items = entries(hass, entry)
        states = [hass.states.get(item.entity_id) for item in items]
        return len(items) == 1 and states[0] and states[0].state.replace(".", "").isdigit()

    await core.until(alone, f"{label}: one entity with a value is there", RECONNECT)
    await asyncio.sleep(PERIOD + LOOK)
    await hass.async_block_till_done()
    check(climate.registered(hass, entry).keys() == {"Uptime"}, f"{label}: the registry has Uptime only")
    words = ("soc_temp", "throttling", "heat_soak", "signal", "memory", "noise")
    left = [state.entity_id for state in hass.states.async_all() if any(word in state.entity_id for word in words)]
    check(not left, f"{label}: the state machine has no diagnostic value {left or ''}".rstrip())


def check_surface(hass, entry, extra, label):
    items = climate.registered(hass, entry)
    check(items.keys() == {"Uptime", *NAMES, *extra}, f"{label}: the registry has Uptime, the six diagnostics and {len(extra)} more, nothing else")
    devices = device_registry.async_entries_for_config_entry(device_registry.async_get(hass), entry.entry_id)
    check(len(devices) == 1 and {item.device_id for item in items.values()} == {devices[0].id}, f"{label}: all belong to one device")
    for name, (domain, device_class, unit, decimals) in SURFACE.items():
        item = items[name]
        check(item.unique_id == f"{core.MAC}/0/{domain}/{name}", f"{name}: unique id 0/{domain}/{name}")
        check(item.disabled_by is None and item.hidden_by is None, f"{name}: enabled and visible")
        found = (item.domain, item.original_device_class, item.unit_of_measurement, item.entity_category)
        check(found == (domain, device_class, unit, "diagnostic"), f"{name}: platform, device class, unit and category are {found}")
        if domain == "sensor":
            check(item.capabilities == {"state_class": "measurement"}, f"{name}: a measurement")
            check(item.options["sensor"]["suggested_display_precision"] == decimals, f"{name}: {decimals} decimals")
        else:
            check(not item.capabilities, f"{name}: no capabilities")
    return items


async def appear(hass, entry, count, label):
    await core.until(lambda: len(entries(hass, entry)) == count, f"{label}: {count} entities are there", RECONNECT)
    await hass.async_block_till_done()


async def quiet(record, tree, procfs):
    await asyncio.sleep(REPORT)
    mark = record.mark()
    for number in range(QUIET // PERIOD):
        up = number % 2 == 0
        tree.heat(34189 if up else 33489)
        procfs.signal(-54 if up else -50)
        procfs.memory(326000 if up else 314000)
        await asyncio.sleep(PERIOD)
    check(record.mark() == mark, f"small changes for {QUIET} s give no state change ({record.log[mark:]})")


async def bounded(record, tree):
    mark = record.mark()
    tree.heat(40000)
    await record.until({SOC: 40.0}, SEEN, "a large change after a quiet minute arrives soon")
    for number in range(9):
        tree.heat(45000 + 1000 * number)
        await asyncio.sleep(PERIOD)
    tree.heat(47000)
    await record.until({SOC: 47.0}, REPORT + SEEN, "the last value arrives")
    times = [at for at, _ in record.seen(mark, SOC)]
    gaps = [after - before for before, after in zip(times, times[1:])]
    check(gaps and min(gaps) >= REPORT - 1, f"a temperature that changes every {PERIOD} s is sent at most once a minute ({', '.join(f'{gap:.0f} s' for gap in gaps)})")


async def throttled(record, tree):
    mark = record.mark()
    tree.throttle(1)
    await record.until({THROTTLING: "on"}, SEEN, "the CPU frequency is limited: throttling on")
    tree.throttle(0)
    began = time.monotonic()
    await record.until({THROTTLING: "off"}, THROTTLE_HOLD + SEEN, "the limit is gone: throttling off after the hold")
    held = time.monotonic() - began
    check(held >= THROTTLE_HOLD - PERIOD - 1, f"it stayed on for {held:.0f} s, so a short limit is seen")
    check([state for _, state in record.seen(mark, THROTTLING)] == ["on", "off"], "throttling changed twice")
    check(record.now()[SOAK] == "off", "throttling alone is no heat soak")


async def noise(record, report):
    def write(level, age):
        staged = report.with_name("staged")
        staged.write_text(f"noise_floor_dbfs = {level}\nmeasured_at = {int(time.time() - age)}\n")
        staged.rename(report)

    check(all(state == UNKNOWN for _, state in record.seen(0, NOISE)), "without a report the noise floor never had a value")
    write("-72.31", 60)
    await record.until({NOISE: -72.3}, SEEN, "a report of a capture: the noise floor")
    write("-72.31", 24 * 3600 + 60)
    await record.until({NOISE: UNKNOWN}, SEEN, "a report older than a day: unknown")
    write("-68.00", 60)
    await record.until({NOISE: -68.0}, SEEN, "a new report: its value")
    write("nan", 60)
    await record.until({NOISE: UNKNOWN}, SEEN, "a malformed report: unknown")
    write("-70.00", 60)
    await record.until({NOISE: -70.0}, SEEN, "a good report again")
    report.unlink()
    await record.until({NOISE: UNKNOWN}, SEEN, "the report is gone: unknown")


async def lost(record, tree, procfs):
    began = time.monotonic()
    procfs.signal(None)
    tree.move(ZONE, "gone-zone")
    await record.until({SOC: UNKNOWN}, MAX_AGE + SEEN, "the thermal zone is gone: the SoC temperature is unknown")
    check(time.monotonic() - began >= MAX_AGE - PERIOD - 1, "one missed reading is no loss")
    await record.until({SOAK: UNKNOWN}, SEEN + REPORT, "then the heat soak is unknown too")
    check(climate.same(record.now()[WIFI], -52), "the Wi-Fi signal still has its last value")
    await record.until({WIFI: UNKNOWN}, WIFI_MAX_AGE + WIFI_SEEN, "Wi-Fi is not associated: the signal is unknown")
    lasted = time.monotonic() - began
    check(lasted >= WIFI_MAX_AGE - WIFI_PERIOD - 1, f"after {lasted:.0f} s")
    check(record.now()[THROTTLING] == "off" and record.holds({MEMORY: 64}), "throttling and memory are not affected")
    tree.move("gone-zone", ZONE)
    tree.heat(35000)
    procfs.signal(-61)
    await record.until({SOC: 35.0, SOAK: "off", WIFI: -61}, WIFI_SEEN, "all three come back")


async def killed(hass, entry, items, record, agents, agent, tree, given):
    known = climate.identity(items)
    await agent.kill()
    await record.until(dict.fromkeys(NAMES, UNAVAILABLE), SLACK, "agent killed: unavailable, not unknown")
    tree.heat(36000)
    mark = record.mark()
    agent = agents.start(*given)
    await record.until({**FIRST, SOC: 36.0, WIFI: -61}, RECONNECT, "agent restarted: all values are back")
    before = [state for _, state in record.seen(mark, SOC) if climate.same(state, 35.0)]
    check(not before, "no value from before the restart")
    check(climate.identity(climate.registered(hass, entry)) == known, "the same registry entries")
    return agent


async def alone(hass, entry, agents, agent, tree, procfs, report):
    await agent.kill()
    given = options(tree, procfs, report)
    agent = agents.start(*given)
    await agent.wait_for(0, "serving")
    await appear(hass, entry, 7, "option on")
    items = check_surface(hass, entry, (), "option on")
    record = Record(hass, items, NAMES)
    await record.until(FIRST, SEEN, "first values, the noise floor is unknown without a report")
    say("-- small and large changes")
    await quiet(record, tree, procfs)
    await bounded(record, tree)
    say("-- throttling")
    await throttled(record, tree)
    say("-- noise floor")
    await noise(record, report)
    say("-- lost readings")
    procfs.signal(-52)
    procfs.memory(320000)
    await record.until({WIFI: -52, MEMORY: 64}, SLACK, "Wi-Fi and memory still have their first values")
    await asyncio.sleep(WIFI_PERIOD + LOOK)
    await lost(record, tree, procfs)
    say("-- agent restart")
    agent = await killed(hass, entry, items, record, agents, agent, tree, given)
    record.stop()
    return agent


async def combined(hass, entry, agents, agent, tree, procfs, report, directory):
    await agent.kill()
    tree.put("class/thermal/thermal_zone5/type", "ap-ntc0-thermal")
    tree.put("class/thermal/thermal_zone5/temp", "27000")
    tree.leds()
    calibration = directory / "room.conf"
    calibration.write_text(ambient.CALIBRATION)
    given = options(tree, procfs, report)
    agent = agents.start("--sensors", str(tree.root), "--room-temperature", str(calibration), *given)
    await agent.wait_for(0, "serving")
    extra = (*climate.NAMES, *climate.AMBIENT)
    await appear(hass, entry, 7 + len(extra), "with --sensors")
    items = check_surface(hass, entry, extra, "with --sensors")
    climate.check_ambient(hass, items)
    record = Record(hass, items, (*NAMES, climate.CPU, ROOM, TRUSTWORTHY))
    good = {ROOM: ambient.ROOM_TEMPERATURE, TRUSTWORTHY: "on"}
    nothing = {ROOM: UNKNOWN, TRUSTWORTHY: UNKNOWN}
    settle = ambient.FIRST_VALUE + SEEN
    await record.until(good, settle, "cool and quiet: a trustworthy room temperature")
    check(record.holds({climate.CPU: 36.0, SOC: 36.0}), "the CPU temperature and the SoC temperature agree")

    tree.throttle(2)
    await record.until({THROTTLING: "on", **nothing}, ambient.LOADED_WITHIN, "throttling: the room temperature is unknown")
    tree.throttle(0)
    began = time.monotonic()
    await record.until(good, THROTTLE_HOLD + settle, "no throttling any more: the room temperature is back")
    waited = time.monotonic() - began
    check(waited >= ambient.LOAD_SETTLE, f"only after the settling time ({waited:.0f} s)")

    mark = record.mark()
    tree.heat(61000)
    began = time.monotonic()
    await record.until({SOAK: "on"}, SOAK_AFTER + SEEN, "61 °C for five minutes: heat soak on")
    waited = time.monotonic() - began
    check(waited >= SOAK_AFTER - 1, f"not earlier ({waited:.0f} s)")
    check(all(climate.same(state, ambient.ROOM_TEMPERATURE) or at - began >= SOAK_AFTER - 1 for at, state in record.seen(mark, ROOM)), "until then the room temperature stays")
    await record.until(nothing, ambient.LOADED_WITHIN, "heat soak: the room temperature is unknown")
    tree.heat(56000)
    await asyncio.sleep(SEEN + REPORT)
    check(record.now()[SOAK] == "on" and record.holds(nothing), "56 °C is inside the hysteresis: still a heat soak")
    record.stop()
    return agent


async def scenario(hass, directory, agents, key, wrong_key):
    await (await async_get_and_load_store(hass)).async_promote_pending()
    tree, procfs = Sys(directory / "sysfs"), Proc(directory / "proc")
    tree.bench()
    procfs.bench()
    report = directory / "acoustic.report"
    say("-- option off")
    agent = agents.start()
    await agent.wait_for(0, "serving")
    entry = await core.add_device(hass, agents.port, key, wrong_key)
    await only_uptime(hass, entry, "option off")
    check(not agent.since(0, "diagnostics:"), "option off: the agent reads no telemetry")
    say("-- option on")
    agent = await alone(hass, entry, agents, agent, tree, procfs, report)
    say("-- together with --sensors")
    agent = await combined(hass, entry, agents, agent, tree, procfs, report, directory)
    say("-- option off again")
    await agent.kill()
    agent = agents.start()
    await only_uptime(hass, entry, "option off again")


def main(binary):
    core.check_isolation()
    check(not any(pathlib.Path("/sys").iterdir()), "/sys of the host is not there")
    config, key_file, key, wrong_key = core.prepare()
    directory = key_file.parent
    agents = ambient.Agents(binary, core.free_port(), key_file)
    climate.run(config, agents, lambda hass: scenario(hass, directory, agents, key, wrong_key))
    log = "".join(core.Agent.log)
    check(key not in log and wrong_key not in log, "no key in the agent's log")
    check("wlan0" not in log, "no interface name in the agent's log")
    say(f"peak memory of Home Assistant: {resource.getrusage(resource.RUSAGE_SELF).ru_maxrss // 1024} MiB")
    core.check_run.finish(f"PASS: {core.checks} checks")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    arguments = parser.parse_args()
    main(arguments.agent)
