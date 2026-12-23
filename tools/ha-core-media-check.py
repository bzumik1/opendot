import argparse
import asyncio
import importlib.util
import math
import pathlib
import re
import secrets
import sys
import tempfile

from aiohttp import web
from homeassistant.components import ffmpeg
from homeassistant.components.esphome.ffmpeg_proxy import DATA_FFMPEG_PROXY
from homeassistant.core import callback
from homeassistant.helpers import entity_registry


def load(name):
    key = name.replace("-", "_")
    if key not in sys.modules:
        spec = importlib.util.spec_from_file_location(key, pathlib.Path(__file__).with_name(f"{name}.py"))
        sys.modules[key] = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(sys.modules[key])
    return sys.modules[key]


announcer = load("ha-core-announce-check")
dl2 = load("dl2_audio")
core = announcer.core
audio = announcer.audio
check = core.check
until = core.until

OUTPUT = "simulated-dl2"
SECONDS = 3
SOURCE_RATE = 44_100
TONES = ((440, 0.27), (1000, 0.15))
FULL_SCALE = 32768
MIX = 0.5
STREAM = (48_000, 1)
CONVERSION = ("wav", 48_000, 1, 2)
FORMAT = (dl2.RATE, dl2.CHANNELS)
FETCHER = "Lavf/"
AGENT = "opendot-agent"
FFMPEG_SECONDS = 60
LENGTH = 0.04
AMPLITUDE = 0.06
PITCH = 0.001
RESIDUAL = 0.06
EDGE = 0.1
EDGE_LEVEL = 0.1
EDGE_SPAN = 0.3
MEASURED = 1.0
FIRST = 0.5
LEVELS = ((100, False), (35, False), (100, True))
STREAM_END = re.compile(r"media: ended \(.*\) after ([\d.]+) s")
STREAM_FORMAT = re.compile(r"(\d+) Hz (\d+) ch$")


async def ffmpeg_run(binary, *arguments, level="error"):
    process = await asyncio.create_subprocess_exec(
        binary, "-nostdin", "-hide_banner", "-loglevel", level, *arguments,
        stdin=asyncio.subprocess.DEVNULL, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.STDOUT,
    )
    try:
        async with asyncio.timeout(FFMPEG_SECONDS):
            output, _ = await process.communicate()
    except TimeoutError:
        process.kill()
        await process.wait()
        raise SystemExit("FAIL: timeout: ffmpeg") from None
    return process.returncode, output.decode(errors="replace")


class Source:
    def __init__(self, path):
        self.path = path
        self.name = f"{secrets.token_hex(8)}.mp3"
        self.requests = []
        self.runner = None
        self.port = None

    @property
    def url(self):
        return f"http://127.0.0.1:{self.port}/{self.name}"

    async def serve(self, request):
        self.requests.append((request.method, request.headers.get("User-Agent", "")))
        return web.FileResponse(self.path, headers={"Content-Type": "audio/mpeg"})

    async def start(self):
        app = web.Application()
        app.router.add_get(f"/{self.name}", self.serve)
        self.runner = web.AppRunner(app, access_log=None)
        await self.runner.setup()
        await web.TCPSite(self.runner, "127.0.0.1", 0).start()
        [(_, self.port), *_] = self.runner.addresses

    async def stop(self):
        if self.runner:
            await self.runner.cleanup()


async def make_source(hass, directory):
    binary = ffmpeg.get_ffmpeg_manager(hass).binary
    code, text = await ffmpeg_run(binary, "-encoders")
    check(code == 0 and re.search(r"\blibmp3lame\b", text), "Home Assistant's ffmpeg has the MP3 encoder libmp3lame")
    expressions = "|".join(f"{amplitude}*sin(2*PI*{frequency}*t)" for frequency, amplitude in TONES)
    path = directory / "source.mp3"
    code, text = await ffmpeg_run(
        binary, "-f", "lavfi", "-i", f"aevalsrc={expressions}:s={SOURCE_RATE}:d={SECONDS}:c=stereo",
        "-c:a", "libmp3lame", "-b:a", "320k", "-f", "mp3", str(path),
    )
    check(code == 0 and await asyncio.to_thread(path.is_file), f"ffmpeg makes the stereo MP3 ({text[-200:].strip()})")
    code, text = await ffmpeg_run(binary, "-i", str(path), "-f", "null", "-", level="info")
    check(
        code == 0 and re.search(rf"Audio: mp3[^\n]*, {SOURCE_RATE} Hz, stereo", text),
        f"the source is a stereo MP3 at {SOURCE_RATE / 1000:g} kHz",
    )
    source = Source(path)
    await source.start()
    check(source.port and source.port != 8123, "a loopback web server on an ephemeral port serves it")
    return source


class Player(announcer.Announcer):
    def __init__(self, hass, entity_id, capture):
        self.sizes = []
        super().__init__(hass, entity_id, capture)

    @callback
    def changed(self, event):
        super().changed(event)
        new = event.data["new_state"]
        if new:
            self.sizes.append((new.state, self.capture.size))

    def size_at_idle(self):
        playing = [index for index, (state, _) in enumerate(self.sizes) if state == "playing"]
        return next((size for state, size in self.sizes[playing[0] :] if state == "idle"), None) if playing else None


def conversions(hass):
    return {info.convert_id: info for infos in hass.data[DATA_FFMPEG_PROXY].conversions.values() for info in list(infos)}


def solve(matrix, vector):
    size = len(vector)
    rows = [[*row, value] for row, value in zip(matrix, vector)]
    for column in range(size):
        pivot = max(range(column, size), key=lambda row: abs(rows[row][column]))
        rows[column], rows[pivot] = rows[pivot], rows[column]
        for row in range(size):
            if row != column and rows[column][column]:
                factor = rows[row][column] / rows[column][column]
                rows[row] = [a - factor * b for a, b in zip(rows[row], rows[column])]
    return [rows[index][size] / rows[index][index] if rows[index][index] else math.nan for index in range(size)]


def fit_tones(samples, start, size, frequencies):
    basis = []
    for frequency in frequencies:
        step = 2 * math.pi * frequency / dl2.RATE
        angles = [step * (start + index) for index in range(size)]
        basis += [[math.cos(angle) for angle in angles], [math.sin(angle) for angle in angles]]
    values = [float(value) for value in samples[start : start + size]]
    matrix = [[math.sumprod(p, q) for q in basis] for p in basis]
    vector = [math.sumprod(values, p) for p in basis]
    found = solve(matrix, vector)
    error = max(math.sumprod(values, values) - sum(a * b for a, b in zip(found, vector)), 0.0)
    amplitudes = [math.hypot(found[2 * index], found[2 * index + 1]) for index in range(len(frequencies))]
    phases = [math.atan2(-found[2 * index + 1], found[2 * index]) for index in range(len(frequencies))]
    level = math.sqrt(sum(value * value for value in amplitudes) / 2)
    return amplitudes, phases, (math.sqrt(error / size) / level if level else math.inf)


def band(samples, start, end):
    return dl2.rms(samples[round(start * dl2.RATE) : round(end * dl2.RATE)])


def judge_media(samples, percent, muted):
    left, results = dl2.frames(samples)
    if left is None:
        return results
    seen = len(left)
    results.append(
        (
            abs(seen - SECONDS * dl2.RATE) <= LENGTH * dl2.RATE,
            f"{seen / dl2.RATE:.3f} s of audio for {SECONDS} s of media, within {LENGTH * 1000:g} ms",
        )
    )
    gain = dl2.gain(percent, muted)
    if gain == 0:
        peak = max(map(abs, left), default=0)
        return results + [(peak <= dl2.MUTED_PEAK, f"silent, peak {peak}")]
    wanted = [amplitude * FULL_SCALE * MIX * gain for _, amplitude in TONES]
    level = math.sqrt(sum(value * value for value in wanted) / 2)
    end = seen / dl2.RATE
    for name, begin in (("start", EDGE), ("end", end - EDGE - EDGE_SPAN)):
        found = band(left, begin, begin + EDGE_SPAN)
        results.append(
            (
                abs(found / level - 1) <= EDGE_LEVEL,
                f"the {name} of the media: level {found:.0f}, {level:.0f} expected, within {EDGE_LEVEL * 100:g} %",
            )
        )
    size = round(MEASURED * dl2.RATE)
    starts = [round(FIRST * dl2.RATE) + index * size for index in range(2)]
    if starts[-1] + size > seen:
        return results + [(False, f"{seen} frames are too few to measure")]
    nominal = [frequency for frequency, _ in TONES]
    first = [fit_tones(left, start, size, nominal) for start in starts]
    span = (starts[1] - starts[0]) / dl2.RATE
    turns = [(first[1][1][index] - first[0][1][index] + math.pi) % (2 * math.pi) - math.pi for index in range(len(TONES))]
    measured = [frequency + turn / (2 * math.pi * span) for frequency, turn in zip(nominal, turns)]
    fits = [fit_tones(left, start, size, measured) for start in starts]
    for index, frequency in enumerate(nominal):
        results.append(
            (
                abs(measured[index] / frequency - 1) <= PITCH,
                f"pitch {measured[index]:.2f} Hz, {frequency} Hz expected, within {PITCH * 100:g} %",
            )
        )
        for number, (amplitudes, _, _) in enumerate(fits, 1):
            results.append(
                (
                    abs(amplitudes[index] / wanted[index] - 1) <= AMPLITUDE,
                    f"{frequency} Hz, second {number}: amplitude {amplitudes[index]:.0f}, {wanted[index]:.0f} expected, within {AMPLITUDE * 100:g} %",
                )
            )
    for number, (_, _, residual) in enumerate(fits, 1):
        results.append(
            (residual <= RESIDUAL, f"second {number}: {residual * 100:.1f} % off the two tones, at most {RESIDUAL * 100:g} %")
        )
    return results


async def judged(label, samples, percent, muted):
    for ok, text in await asyncio.to_thread(judge_media, samples, percent, muted):
        check(ok, f"{label}: {text}")


class Place:
    def __init__(self, hass, agent, player, source):
        self.hass, self.agent, self.player, self.source = hass, agent, player, source
        self.ids = []

    async def play(self, label, percent, muted=False):
        player, agent, source = self.player, self.agent, self.source
        await player.level(percent, muted)
        mark, size, requests = agent.mark(), player.capture.size, len(source.requests)
        known = set(conversions(self.hass))
        player.states, player.sizes = [], []
        await player.play(source.url, announce=None)
        line = await agent.wait_for(mark, "media: first block", 20)
        check("(cue " not in line and not agent.since(mark, "announce: first block"), f"{label}: the log has no cue time and no announcement line")
        found = STREAM_FORMAT.search(line)
        check(found and tuple(map(int, found.groups())) == STREAM, f"{label}: the stream is 48 kHz mono")
        await announcer.ended(agent, mark, "finished", label, plain=True)
        await until(lambda: player.states == ["playing", "idle"], f"{label}: Home Assistant shows playing, then idle")
        seen = announcer.streams(agent, mark)
        check(len(seen) == 1, f"{label}: one sound and no cue")
        [(begin, rate, channels)] = seen
        check((rate, channels) == FORMAT, f"{label}: the output is 96 kHz stereo, 16 bit ({rate} Hz, {channels} ch logged)")
        check(begin == size and begin % dl2.FRAME_BYTES == 0, f"{label}: the media starts on a frame, right after the earlier samples")
        [spent] = [float(match.group(1)) for text in agent.since(mark, "media: ended") if (match := STREAM_END.search(text))]
        check(abs(spent - SECONDS) <= LENGTH, f"{label}: {spent:.2f} s of stream audio for {SECONDS} s of media")
        self.proxy(label, known)
        self.fetches(label, requests)
        size = player.capture.size
        await asyncio.sleep(0.5)
        check(player.capture.size == size == player.size_at_idle(), f"{label}: the last sample is out before Home Assistant shows idle")
        await judged(label, await player.capture.aread(begin), percent, muted)

    def proxy(self, label, known):
        added = [info for number, info in conversions(self.hass).items() if number not in known]
        check(len(added) == 1, f"{label}: Home Assistant makes one conversion in its ffmpeg proxy")
        [info] = added
        self.ids.append(info.convert_id)
        check(info.media_url.split("?")[0] == self.source.url, f"{label}: the conversion reads the loopback media")
        found = (info.media_format, info.rate, info.channels, info.width)
        check(found == CONVERSION, f"{label}: it converts to WAV, {info.rate} Hz, {info.channels} ch, {info.width} bytes a sample")

    def fetches(self, label, count):
        made = self.source.requests[count:]
        check(bool(made), f"{label}: the source was fetched")
        check(
            all(agent.startswith(FETCHER) for _, agent in made) and not any(AGENT in agent for _, agent in made),
            f"{label}: only Home Assistant's ffmpeg fetched it, never the agent",
        )

    async def bypass(self):
        label = "plain media with bypass_proxy"
        player, agent, source = self.player, self.agent, self.source
        await player.level(70)
        mark, size, requests = agent.mark(), player.capture.size, len(source.requests)
        known = set(conversions(self.hass))
        player.states = []
        await player.call(
            "play_media", media_content_id=source.url, media_content_type="music", extra={"bypass_proxy": True}
        )
        await agent.wait_for(mark, "output: refused, source not approved")
        await asyncio.sleep(0.5)
        check(not any(agent.since(mark, text) for text in ("announce: first block", "announce: ended", "media: first block", "media: ended", "capturing from")), f"{label}: no stream, no cue and no end")
        check(len(source.requests) == requests, f"{label}: nobody fetched the source")
        check(set(conversions(self.hass)) == known, f"{label}: Home Assistant made no proxy conversion")
        check(
            (player.capture.size, player.state) == (size, "idle") and "playing" not in player.states,
            f"{label}: nothing is played and the player stays idle",
        )


async def scenario(hass, binary, key_file, key, wrong_key):
    port = core.free_port()
    directory = pathlib.Path(tempfile.mkdtemp())
    agents = []
    source = None
    try:
        source = await make_source(hass, directory)
        await core.add_speech(hass)
        capture = audio.Capture(directory / "capture")
        core.Agent.options = (
            "--output", OUTPUT, "--announce-capture", str(capture.path), "--announce-source", announcer.PROXY,
        )
        agents.append(core.Agent(binary, port, str(key_file)))
        agent = agents[0]
        await agent.wait_for(0, "serving")
        entry = await core.add_device(hass, port, key, wrong_key)
        core.ENTITIES = core.ENTITIES | core.PLAYER_ENTITIES
        await core.check_entities(hass, entry)
        await agent.wait_for(0, "voice: client subscribed")
        items = entity_registry.async_entries_for_config_entry(entity_registry.async_get(hass), entry.entry_id)
        [entity_id] = [item.entity_id for item in items if item.domain == "media_player"]
        player = Player(hass, entity_id, capture)
        check(player.state == "idle", "the announcer is idle")
        check(player.attributes["supported_features"] == announcer.FEATURES, "it has exactly the features of the media player")
        await core.quiet_start(hass, agent)
        place = Place(hass, agent, player, source)
        for percent, muted in LEVELS:
            await place.play(f"plain media at {percent} %{', muted' * muted}", percent, muted)
        await place.bypass()
        await place.play("plain media after the refusal", 70)
        check(not agent.since(0, "requested") and not core.pipeline_runs(hass), "plain media starts no Assist run")
    finally:
        for agent in agents:
            await agent.kill()
        if source:
            await source.stop()
    log = "".join(core.Agent.log)
    check(key not in log and wrong_key not in log, "no key in the agent's log")
    private = (*announcer.SECRETS, "mp3", source.name, f":{source.port}", *place.ids)
    check(not any(text in log for text in private), "no address, path, name or conversion in the agent's log")
    check(not re.search(r"[0-9a-zA-Z_-]{22,}", log.replace("opendot-000001", "")), "nothing like a token in the agent's log")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    core.run(parser.parse_args().agent, scenario)
