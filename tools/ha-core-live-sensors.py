import asyncio
import base64
import importlib.util
import pathlib
import sys


spec = importlib.util.spec_from_file_location("sensors", pathlib.Path(__file__).with_name("ha-core-sensors-check.py"))
sensors = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sensors)
core = sensors.core
check = core.check


async def pump(reader, writer):
    while data := await reader.read(16384):
        writer.write(data)
        await writer.drain()


async def bridge(reader, writer):
    other = None
    tasks = set()
    try:
        async with asyncio.timeout(6):
            while True:
                try:
                    upstream, other = await asyncio.open_unix_connection("/relay/agent.sock")
                    break
                except (FileNotFoundError, ConnectionRefusedError):
                    await asyncio.sleep(0.05)
        tasks = {asyncio.create_task(pump(reader, other)), asyncio.create_task(pump(upstream, writer))}
        await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
    finally:
        for task in tasks:
            task.cancel()
        writer.close()
        if other:
            other.close()
        await asyncio.gather(*tasks, return_exceptions=True)


async def scenario(hass, binary, key_file, unused, wrong):
    async with await asyncio.start_server(bridge, "127.0.0.1", 0) as server:
        port = server.sockets[0].getsockname()[1]
        entry = await core.add_device(hass, port, key, wrong)
        await core.until(lambda: len(sensors.registered(hass, entry)) == 4, "all sensors registered")
        await hass.async_block_till_done()
        items = sensors.check_registry(hass, entry)
        watch = sensors.Watch(hass, items)
        def ready():
            return all(v not in (sensors.UNKNOWN, sensors.UNAVAILABLE) for v in watch.now().values())
        await core.until(ready, "live samples arrive", 20)
        for index in range(4):
            if index:
                await asyncio.sleep(11)
            values = watch.now()
            check(ready(), "all three readings available")
            temp, visible, infrared = (float(values[name]) for name in sensors.NAMES)
            check(-20 <= temp <= 150 and all(v.is_integer() and 0 <= v < 65535 for v in (visible, infrared)),
                  "temperature and raw counts are in range")
            core.say(f"sample {index} cpu_c={temp:.3f} visible={int(visible)} infrared={int(infrared)}")
        check(not any(v in (None, sensors.UNKNOWN, sensors.UNAVAILABLE) for _, v in watch.history),
              "no missing sample during observation")
        core.say(f"state changes {len(watch.history)}")
        watch.stop()
        check(await hass.config_entries.async_unload(entry.entry_id), "entry unloaded")
        await hass.config_entries.async_remove(entry.entry_id)
        check(not hass.config_entries.async_entries("esphome"), "temporary entry removed")


if __name__ == "__main__":
    key = sys.stdin.readline().strip()
    if len(base64.b64decode(key, validate=True)) != 32:
        raise SystemExit("invalid test key")
    core.run(None, scenario)
