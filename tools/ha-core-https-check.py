import argparse
import asyncio
import datetime
import importlib.util
import json
import pathlib
import re
import secrets
import ssl
import sys
import tempfile

from aiohttp import web
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.x509.oid import ExtendedKeyUsageOID
from homeassistant.helpers import entity_registry


def load(name):
    key = name.replace("-", "_")
    if key not in sys.modules:
        spec = importlib.util.spec_from_file_location(key, pathlib.Path(__file__).with_name(f"{name}.py"))
        sys.modules[key] = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(sys.modules[key])
    return sys.modules[key]


media = load("ha-core-media-check")
answer = load("ha-core-answer-check")
tls = load("announce-https-check")
announcer = media.announcer
core = announcer.core
audio = announcer.audio
check = core.check
until = core.until

NAME = tls.NAME
PORT = 8123
HOME = f"https://{NAME}:{PORT}"
MEDIA = f"{HOME}/api/esphome/ffmpeg_proxy/"
SPEECH = f"{HOME}/api/tts_proxy/"
RATE = audio.RATE
FREQUENCY = 770
REFUSAL = "failed: the certificate is not from the chosen CA"
LEVELS = media.LEVELS
SECRETS = (*announcer.SECRETS, "tts_proxy", NAME, f":{PORT}")
authorities = {}
original = core.prepare


def usage(**flags):
    names = (
        "digital_signature", "content_commitment", "key_encipherment", "data_encipherment",
        "key_agreement", "key_cert_sign", "crl_sign", "encipher_only", "decipher_only",
    )
    return x509.KeyUsage(**{name: flags.get(name, False) for name in names})


class Authority(tls.Authority):
    def sign(self, subject, key, extension, begins, ends):
        now = datetime.datetime.now(datetime.UTC)
        authority = isinstance(extension, x509.BasicConstraints)
        builder = (
            x509.CertificateBuilder()
            .subject_name(subject)
            .issuer_name(self.name)
            .public_key(key.public_key())
            .serial_number(x509.random_serial_number())
            .not_valid_before(now + begins)
            .not_valid_after(now + ends)
            .add_extension(extension, critical=authority)
            .add_extension(x509.SubjectKeyIdentifier.from_public_key(key.public_key()), critical=False)
        )
        if authority:
            builder = builder.add_extension(usage(key_cert_sign=True, crl_sign=True), critical=True)
        else:
            builder = (
                builder.add_extension(x509.BasicConstraints(ca=False, path_length=None), critical=True)
                .add_extension(usage(digital_signature=True), critical=True)
                .add_extension(x509.ExtendedKeyUsage([ExtendedKeyUsageOID.SERVER_AUTH]), critical=False)
                .add_extension(x509.AuthorityKeyIdentifier.from_issuer_public_key(self.key.public_key()), critical=False)
            )
        return builder.sign(self.key, hashes.SHA256()).public_bytes(serialization.Encoding.PEM)


def prepare():
    config, key_file, key, wrong_key = original()
    directory = config.parent / "tls"
    directory.mkdir(mode=0o700)
    ours, other = Authority(directory, "ours"), Authority(directory, "other")
    ours.server("home", [x509.DNSName(NAME)])
    chain = (directory / "home-server.pem").read_text()
    divide = chain.index("-----BEGIN PRIVATE KEY-----")
    certificate, private = directory / "home.pem", directory / "home.key"
    certificate.write_text(chain[:divide])
    private.touch(0o600)
    private.write_text(chain[divide:])
    (directory / "home-server.pem").unlink()
    authorities.update(ours=ours.path, other=other.path, certificate=certificate)
    text = core.CONFIGURATION
    for old, new in (
        ("  internal_url: http://127.0.0.1:8123\n", f"  internal_url: {HOME}\n"),
        (
            "  server_host: 127.0.0.1\n",
            f"  server_host: 127.0.0.1\n  server_port: {PORT}\n"
            f"  ssl_certificate: {json.dumps(str(certificate))}\n  ssl_key: {json.dumps(str(private))}\n",
        ),
    ):
        if text.count(old) != 1:
            raise SystemExit("FAIL: the base configuration of ha-core-check.py changed")
        text = text.replace(old, new)
    (config / "configuration.yaml").write_text(text)
    return config, key_file, key, wrong_key


class Source:
    def __init__(self, body):
        self.body = body
        self.name = f"{secrets.token_hex(8)}.wav"
        self.requests = []
        self.runner = None
        self.port = None

    @property
    def url(self):
        return f"http://127.0.0.1:{self.port}/{self.name}"

    async def serve(self, request):
        self.requests.append(request.headers.get("User-Agent", ""))
        return web.Response(body=self.body, content_type="audio/wav")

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


def wav():
    samples = audio.tone(RATE, 1, FREQUENCY).tobytes()
    return audio.wav_header(RATE, 1, len(samples)) + samples


async def make_source():
    source = Source(await asyncio.to_thread(wav))
    await source.start()
    check(source.port and source.port != PORT, "a loopback web server on an ephemeral port serves the plain media")
    return source


async def serves(authority):
    def context():
        return ssl.create_default_context(cafile=str(authority))

    reader, writer = await asyncio.open_connection(
        "127.0.0.1", PORT, ssl=await asyncio.to_thread(context), server_hostname=NAME
    )
    try:
        writer.write(f"GET /api/ HTTP/1.1\r\nHost: {NAME}:{PORT}\r\nConnection: close\r\n\r\n".encode())
        await writer.drain()
        async with asyncio.timeout(10):
            line = (await reader.readline()).decode()
    finally:
        writer.close()
    check(line.startswith("HTTP/1.1 401"), "Home Assistant answers over TLS with the test certificate and wants a login")


async def refused_by(authority, label):
    def context():
        return ssl.create_default_context(cafile=str(authority))

    try:
        await asyncio.open_connection(
            "127.0.0.1", PORT, ssl=await asyncio.to_thread(context), server_hostname=NAME
        )
    except ssl.SSLCertVerificationError:
        check(True, label)
    else:
        raise SystemExit(f"FAIL: {label}")


class Place:
    def __init__(self, hass, agent, satellite, player, source):
        self.hass, self.agent, self.player, self.source = hass, agent, player, source
        self.speech = answer.Place(hass, agent, satellite, player)
        self.ids = []

    async def plain(self, label, percent, muted=False):
        agent, player, source = self.agent, self.player, self.source
        await player.level(percent, muted)
        mark, size, requests = agent.mark(), player.capture.size, len(source.requests)
        known = set(media.conversions(self.hass))
        player.states, player.sizes = [], []
        await player.play(source.url, announce=None)
        line = await agent.wait_for(mark, "media: first block", 20)
        check("(cue " not in line and not agent.since(mark, "announce: first block"), f"{label}: the log has no cue time")
        found = media.STREAM_FORMAT.search(line)
        check(found and tuple(map(int, found.groups())) == media.STREAM, f"{label}: the stream is 48 kHz mono")
        await announcer.ended(agent, mark, "finished", label, plain=True)
        await until(lambda: player.states == ["playing", "idle"], f"{label}: Home Assistant shows playing, then idle")
        seen = announcer.streams(agent, mark)
        check(len(seen) == 1, f"{label}: one sound and no cue")
        [(begin, rate, channels)] = seen
        check((rate, channels) == (RATE, 1), f"{label}: the output is 48 kHz mono ({rate} Hz, {channels} ch logged)")
        check(begin == size, f"{label}: the sound starts right after the earlier samples")
        added = [info for number, info in media.conversions(self.hass).items() if number not in known]
        check(len(added) == 1, f"{label}: Home Assistant makes one conversion in its ffmpeg proxy")
        [info] = added
        self.ids.append(info.convert_id)
        check(info.media_url.split("?")[0] == source.url, f"{label}: the conversion reads the loopback media")
        found = (info.media_format, info.rate, info.channels, info.width)
        check(found == media.CONVERSION, f"{label}: it converts to WAV, {info.rate} Hz, {info.channels} ch, {info.width} bytes a sample")
        fetched = source.requests[requests:]
        check(
            fetched and all(name.startswith(media.FETCHER) for name in fetched),
            f"{label}: only Home Assistant's ffmpeg fetched the media, never the agent",
        )
        size = player.capture.size
        await asyncio.sleep(0.5)
        check(player.capture.size == size == player.size_at_idle(), f"{label}: the last sample is out before Home Assistant shows idle")
        samples = await player.capture.aread(begin)
        expected = audio.scaled(audio.tone(RATE, 1, FREQUENCY), percent, muted)
        check(samples == expected, f"{label}: the output gets the media sample for sample, scaled ({len(samples)} samples)")

    async def spoken(self, label, percent, muted=False):
        await self.player.level(percent, muted)
        await self.speech.whole_answer(label, percent, muted)

    async def refused_plain(self, label):
        agent, player, source = self.agent, self.player, self.source
        mark, size, requests = agent.mark(), player.capture.size, len(source.requests)
        await player.play(source.url, announce=None)
        line = await agent.wait_for(mark, "media: ended", 20)
        check(f"({REFUSAL})" in line, f"{label}: the agent refuses it, the certificate is not from the chosen CA")
        await until(lambda: player.state == "idle", f"{label}: the player is idle")
        await asyncio.sleep(0.5)
        check(not announcer.streams(agent, mark) and not agent.since(mark, "announce: first block"), f"{label}: no stream and no cue")
        check((player.capture.size, player.state) == (size, "idle"), f"{label}: no sample reaches the output")
        check(len(source.requests) == requests, f"{label}: nobody fetched the media")

    async def refused_spoken(self, label):
        speech = self.speech
        await speech.say("tone 550 1")
        speech.begin()
        await speech.run()
        await speech.reported(False, label)
        check(self.player.capture.size == speech.size and not speech.heard(), f"{label}: no sample reaches the output")
        check(speech.satellite.states == answer.WHOLE, f"{label}: the satellite still comes to idle")
        lines = self.agent.since(speech.mark, "announce: ended")
        check(len(lines) == 1 and f"({REFUSAL})" in lines[0], f"{label}: the agent refuses the answer, the certificate is not from the chosen CA")


async def restart(place, make_agent, authority, label):
    satellite = place.speech.satellite
    await place.agent.kill()
    await until(lambda: satellite.state == "unavailable", f"{label}: the satellite is unavailable")
    place.agent = place.speech.agent = make_agent(authority)
    await place.agent.wait_for(0, "voice: client subscribed", 90)
    await until(lambda: satellite.state == "idle", f"{label}: the satellite is idle after the restart")
    await until(lambda: place.player.state == "idle", f"{label}: the player is idle after the restart")
    await core.quiet(place.hass, place.agent, label)
    check((await place.agent.command("mute off")).startswith("voice: mute off"), f"{label}: the owner unmutes")


async def scenario(hass, binary, key_file, key, wrong_key):
    port = core.free_port()
    directory = pathlib.Path(tempfile.mkdtemp())
    agents = []
    player = None
    source = None

    def make_agent(authority):
        capture = audio.Capture(directory / f"capture-{len(agents)}")
        core.Agent.options = (
            "--output", "simulated", "--announce-capture", str(capture.path),
            "--announce-source", MEDIA, "--announce-source", SPEECH,
            "--announce-address", f"{NAME}=127.0.0.1", "--announce-ca", str(authority),
        )
        agents.append(core.Agent(binary, port, str(key_file)))
        if player:
            player.capture = capture
        return agents[-1]

    try:
        check(hass.config.internal_url == HOME, "Home Assistant's internal URL is its own https address")
        await serves(authorities["ours"])
        await refused_by(authorities["other"], "a client that trusts another CA refuses Home Assistant's certificate")
        source = await make_source()
        answer.watch_reports()
        await core.add_speech(hass)
        agent = make_agent(authorities["ours"])
        await agent.wait_for(0, "serving")
        entry = await core.add_device(hass, port, key, wrong_key)
        core.ENTITIES = core.ENTITIES | core.PLAYER_ENTITIES
        core.Satellite = answer.Satellite
        satellite, _ = await core.check_entities(hass, entry)
        await agent.wait_for(0, "voice: client subscribed")
        items = entity_registry.async_entries_for_config_entry(entity_registry.async_get(hass), entry.entry_id)
        [entity_id] = [item.entity_id for item in items if item.domain == "media_player"]
        player = satellite.player = media.Player(hass, entity_id, audio.Capture(directory / "capture-0"))
        check(player.state == "idle", "the announcer is idle")
        check(player.attributes["supported_features"] == announcer.FEATURES, "it has exactly the features of the media player")
        await core.quiet_start(hass, agent)
        check((await agent.command("mute off")).startswith("voice: mute off"), "the owner unmutes")
        place = Place(hass, agent, satellite, player, source)
        for percent, muted in LEVELS:
            await place.plain(f"plain media at {percent} %{', muted' * muted}", percent, muted)
        for percent, muted in LEVELS:
            await place.spoken(f"answer at {percent} %{', muted' * muted}", percent, muted)
        check(
            not agent.since(0, "no time from Home Assistant") and not agent.since(0, "invalid time from Home Assistant"),
            "Home Assistant answered every time request of the agent: no https source failed for its time",
        )
        await restart(place, make_agent, authorities["other"], "agent trusting another CA")
        await player.level(70)
        await place.refused_plain("plain media, wrong CA")
        await place.refused_spoken("answer, wrong CA")
        await restart(place, make_agent, authorities["ours"], "agent trusting the right CA again")
        await place.plain("plain media after the refusals", 70)
        await place.spoken("answer after the refusals", 70)
    finally:
        for agent in agents:
            await agent.kill()
        if source:
            await source.stop()
    log = "".join(core.Agent.log)
    check(key not in log and wrong_key not in log, "no key in the agent's log")
    private = (*SECRETS, source.name, f":{source.port}", *place.ids, str(directory), *map(str, authorities.values()))
    check(not any(text in log for text in private), "no address, path, name, CA or conversion in the agent's log")
    check(not re.search(r"[0-9a-zA-Z_-]{22,}", log.replace("opendot-000001", "")), "nothing like a token in the agent's log")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    core.prepare = prepare
    core.run(parser.parse_args().agent, scenario)
