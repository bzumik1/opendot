import asyncio
import base64
import importlib.util
import pathlib
import sys
from types import SimpleNamespace

from ha_bench_relay import to_agent


spec = importlib.util.spec_from_file_location("light", pathlib.Path(__file__).with_name("ha-core-light-check.py"))
light = importlib.util.module_from_spec(spec)
spec.loader.exec_module(light)
core = light.core



class External(core.Agent):
    source = "simulated-ul9"

    def __init__(self, port, stream):
        self.port = port
        self.lines = []
        self.remaining = ["say 1", "say 2", "say 3", "say 4"]
        self.reader = asyncio.create_task(self.follow(stream))

    async def follow(self, stream):
        while line := await stream.readline():
            self.heard(line.decode("ascii").strip())

    async def command(self, line):
        core.check(self.remaining and line == self.remaining[0], "next fixed clip in sequence")
        self.remaining.pop(0)
        core.say("BENCH", line)

    async def kill(self):
        self.reader.cancel()
        await asyncio.gather(self.reader, return_exceptions=True)


async def scenario(hass, binary, key_file, unused, wrong):
    stream = asyncio.StreamReader(limit=4096)
    transport, _ = await asyncio.get_running_loop().connect_read_pipe(
        lambda: asyncio.StreamReaderProtocol(stream), sys.stdin.buffer
    )
    try:
        key = (await stream.readline()).decode("ascii").strip()
        if len(base64.b64decode(key, validate=True)) != 32:
            raise SystemExit("invalid test key")
        async with await asyncio.start_server(to_agent, "127.0.0.1", 0) as server:
            agent = External(server.sockets[0].getsockname()[1], stream)
            try:
                await light.scenario(hass, binary, key_file, key, wrong, agent)
            except SystemExit as error:
                core.say(str(error))
                raise
            core.check(not agent.remaining, "all clips sent")
            core.check(len(agent.since(0, "wake: heard")) == 3, "three detections")
            core.check(len(agent.since(0, "input: started at frame")) == 3, "three capture starts")
            [entry] = hass.config_entries.async_entries("esphome")
            core.check(await hass.config_entries.async_unload(entry.entry_id), "entry unloaded")
            await hass.config_entries.async_remove(entry.entry_id)
            core.check(not hass.config_entries.async_entries("esphome"), "temporary entry removed")
    finally:
        transport.close()


if __name__ == "__main__":
    clips = pathlib.Path("/recordings")
    light.args = SimpleNamespace(answers=False, feedback=False)
    light.word = (clips / "word.pcm").read_bytes()
    light.commands = {f"lights {name}": (clips / f"{name}.pcm").read_bytes() for name in ("on", "off")}
    light.clips = light.recordings(light.word, light.commands)
    core.CONFIGURATION += light.configuration()
    core.run(None, scenario)
