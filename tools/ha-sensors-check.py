import argparse
import asyncio
import base64
import contextlib
import importlib.util
import os
import pathlib
import shutil
import subprocess
import tempfile
import time
from importlib.metadata import version

from aioesphomeapi import ReconnectLogic, SensorInfo, SensorState, SensorStateClass

spec = importlib.util.spec_from_file_location("ha_voice_check", pathlib.Path(__file__).with_name("ha-voice-check.py"))
voice = importlib.util.module_from_spec(spec)
spec.loader.exec_module(voice)
api = voice.api
check = api.check

CPU, CHANNEL_0, CHANNEL_1 = NAMES = ("cpu_temperature", "light_channel_0_raw", "light_channel_1_raw")
LIGHT = (CHANNEL_0, CHANNEL_1)
ZONE = "class/thermal/thermal_zone0"
IIO = "bus/iio/devices/iio:device1"
BENCH = {
    f"{ZONE}/type": "cpu-thermal",
    f"{ZONE}/temp": "33120",
    f"{ZONE}/trip_point_0_type": "passive",
    f"{ZONE}/trip_point_0_temp": "85000",
    f"{ZONE}/trip_point_1_type": "critical",
    f"{ZONE}/trip_point_1_temp": "105000",
    "bus/iio/devices/iio:device0/name": "11001000.adc",
    f"{IIO}/name": "tsl2540",
    f"{IIO}/in_intensity0_raw": "0",
    f"{IIO}/in_intensity1_raw": "0",
    f"{IIO}/in_intensity_calibscale": "256",
    f"{IIO}/in_intensity_calibscale_available": "1 2 8 32 128 256",
    f"{IIO}/in_intensity_integration_time": "0.721000",
    f"{IIO}/in_intensity_integration_time_available": "[0.003000 0.001000 0.721000]",
}
SAMPLE_SECONDS = 10
STALE_SECONDS = 30
SLACK = 8


class Sysfs:
    def __init__(self, directory):
        self.root = pathlib.Path(directory) / "sysfs"
        for path, value in BENCH.items():
            self.put(path, value)

    def put(self, path, value):
        target = self.root / path
        target.parent.mkdir(parents=True, exist_ok=True)
        staged = target.with_name(f"{target.name}.staged")
        staged.write_text(f"{value}\n")
        staged.rename(target)

    def move(self, source, target):
        (self.root / source).rename(self.root / target)

    def hang(self, path):
        staged = self.root / "fifo"
        os.mkfifo(staged)
        staged.rename(self.root / path)

    def release(self, path, value):
        self.move(path, "hung")
        self.put(path, value)
        with contextlib.suppress(OSError):
            os.close(os.open(self.root / "hung", os.O_WRONLY | os.O_NONBLOCK))
        (self.root / "hung").unlink()


class Agent(voice.Agent):
    def __init__(self, binary, port, key_file, root):
        self.lines = asyncio.Queue()
        self.loop = asyncio.get_running_loop()
        self.process = api.check_run.Process(
            [
                *binary, "serve", "--listen", f"127.0.0.1:{port}", "--mac", api.MAC, "--encryption-key-file", key_file,
                "--voice", "synthetic", "--sensors", str(root),
            ],
            self.heard,
            stdin=subprocess.PIPE,
        )
        self.send = self.process.send
        self.stop = self.process.stop


class Watch:
    def __init__(self):
        self.keys = {}
        self.now = {}
        self.seen = []
        self.changed = asyncio.Event()

    async def attach(self, client):
        entities, _ = await client.list_entities_services()
        self.entities = {e.object_id: e for e in entities if isinstance(e, SensorInfo)}
        self.keys = {e.key: name for name, e in self.entities.items()}
        self.now = {}
        self.seen = []
        client.subscribe_states(self.state)

    def state(self, state):
        name = self.keys.get(state.key)
        if name not in NAMES:
            return
        assert isinstance(state, SensorState)
        self.now[name] = None if state.missing_state else state.state
        self.seen.append((name, self.now[name]))
        self.changed.set()

    async def until(self, wanted, seconds, message):
        started = time.monotonic()
        try:
            async with asyncio.timeout(seconds):
                while not matches(self.now, wanted):
                    self.changed.clear()
                    await self.changed.wait()
        except TimeoutError:
            raise SystemExit(f"FAIL: {message}: {self.now}, not {wanted}") from None
        check(True, f"{message} ({time.monotonic() - started:.1f} s)")


def matches(now, wanted):
    return all(
        name in now and (now[name] is None if value is None else now[name] is not None and abs(now[name] - value) < 0.0005)
        for name, value in wanted.items()
    )


def light(value):
    return dict.fromkeys(LIGHT, value)


def metadata(entities):
    check(len(entities) == 4 and "uptime" in entities, "uptime and the three sensors, nothing else")
    cpu = entities[CPU]
    check((cpu.unit_of_measurement, cpu.device_class, cpu.accuracy_decimals) == ("°C", "temperature", 1), f"{cpu.name}: °C, temperature")
    for name in LIGHT:
        info = entities[name]
        check((info.unit_of_measurement, info.device_class, info.accuracy_decimals) == ("", "", 0), f"{info.name}: no unit and no device class")
    check(all(entities[name].state_class is SensorStateClass.MEASUREMENT for name in NAMES), "all three are measurements")


async def faults(sysfs, watch):
    sysfs.put(f"{ZONE}/temp", "32984")
    await watch.until({CPU: 32.984, **light(0)}, SAMPLE_SECONDS + SLACK, "the second bench temperature arrives")
    check(all(value == 0 for name, value in watch.seen if name in LIGHT and value is not None), "a raw zero is a value")

    sysfs.put(f"{ZONE}/temp", "-274000")
    sysfs.put(f"{IIO}/in_intensity0_raw", "65535")
    await watch.until({CPU: None, CHANNEL_0: None, CHANNEL_1: 0}, SAMPLE_SECONDS + SLACK, "an invalid temperature and a channel at its limit have no value")
    sysfs.put(f"{ZONE}/temp", "33120")
    sysfs.put(f"{IIO}/in_intensity0_raw", "321")
    sysfs.put(f"{IIO}/in_intensity1_raw", "45")
    await watch.until({CPU: 33.12, CHANNEL_0: 321, CHANNEL_1: 45}, SAMPLE_SECONDS + SLACK, "valid values come back")

    sysfs.move(IIO, "gone")
    sysfs.move(ZONE, "gone-zone")
    await watch.until({CPU: None, **light(None)}, SAMPLE_SECONDS + SLACK, "removed devices have no value")
    sysfs.move("gone", "bus/iio/devices/iio:device4")
    sysfs.move("gone-zone", "class/thermal/thermal_zone3")
    await watch.until({CPU: 33.12, CHANNEL_0: 321, CHANNEL_1: 45}, SAMPLE_SECONDS + SLACK, "they are found again under other numbers")
    sysfs.move("bus/iio/devices/iio:device4", IIO)
    sysfs.move("class/thermal/thermal_zone3", ZONE)


async def hung_reads(sysfs, watch, agent, assist):
    for path in (f"{ZONE}/temp", f"{IIO}/in_intensity1_raw"):
        sysfs.hang(path)
    started = time.monotonic()
    await asyncio.sleep(SAMPLE_SECONDS + 1)
    await voice.full_run(agent, assist, 94)
    check(time.monotonic() - started < STALE_SECONDS - SAMPLE_SECONDS, "both reads hang during that run")
    await watch.until({CPU: None, **light(None)}, STALE_SECONDS + SLACK, "values older than 30 s are taken back while the reads hang")
    await voice.full_run(agent, assist, 94)
    sysfs.release(f"{ZONE}/temp", "32984")
    sysfs.release(f"{IIO}/in_intensity1_raw", "0")
    sysfs.put(f"{IIO}/in_intensity0_raw", "0")
    await watch.until({CPU: 32.984, **light(0)}, 2 * SAMPLE_SECONDS + SLACK, "the sensors recover when the reads end")


async def suite(binary, port, directory):
    key = base64.b64encode(os.urandom(32)).decode()
    key_file = api.write_key_file(directory, "api.key", api.MAC, key)
    sysfs = Sysfs(directory)
    watch = Watch()
    sessions = []
    connected, disconnected = asyncio.Event(), asyncio.Event()
    client = api.make_client(port, key)

    async def on_connect():
        sessions.append(voice.Assist(client))
        await watch.attach(client)
        connected.set()

    async def on_disconnect(expected):
        disconnected.set()

    logic = ReconnectLogic(client=client, on_connect=on_connect, on_disconnect=on_disconnect, name=api.NAME, zeroconf_wake=False)
    agent = Agent(binary, port, key_file, sysfs.root)
    try:
        await agent.wait_for("commands on stdin")
        await logic.start()
        await asyncio.wait_for(connected.wait(), 15)
        metadata(watch.entities)
        keys = watch.keys
        await watch.until({CPU: 33.12, **light(0)}, SLACK, "the bench values arrive")
        await agent.command("mute off")
        await faults(sysfs, watch)
        await hung_reads(sysfs, watch, agent, sessions[-1])

        connected.clear()
        agent.stop()
        await asyncio.wait_for(disconnected.wait(), 15)
        sysfs.move(IIO, "gone")
        agent = Agent(binary, port, key_file, sysfs.root)
        await asyncio.wait_for(connected.wait(), 60)
        check(watch.keys == keys, "the entities keep their keys after an agent restart")
        await watch.until({CPU: 32.984, **light(None)}, SLACK, "after the reconnect a missing sensor has no value")
        check(not any(value is not None for name, value in watch.seen if name in LIGHT), "no value from before the restart is repeated")
        sysfs.move("gone", IIO)
        await watch.until({CPU: 32.984, **light(0)}, SAMPLE_SECONDS + SLACK, "and gets one when it appears")

        await client.disconnect(force=True)
        await logic.stop()
        again = await voice.connect(port, key)
        await watch.attach(again)
        await watch.until({CPU: 32.984, **light(0)}, 2, "a new session gets the present values at once")
        await again.disconnect()
    finally:
        await logic.stop()
        agent.stop()


async def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary")
    parser.add_argument("--port", type=int, default=16057)
    parser.add_argument("--runner")
    args = parser.parse_args()
    binary = [args.runner, args.binary] if args.runner else [args.binary]
    api.check_run.say(f"aioesphomeapi {version('aioesphomeapi')}")
    directory = tempfile.mkdtemp(prefix="opendot-sensors-")
    try:
        await suite(binary, args.port, directory)
    finally:
        shutil.rmtree(directory)


if __name__ == "__main__":
    api.check_run.run(main)
