import argparse
import array
import asyncio
import contextlib
import datetime
import http.server
import importlib.util
import io
import logging
import math
import os
import pathlib
import re
import socket
import ssl
import statistics
import sys
import tempfile
import threading
import time
import wave

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.x509.oid import ExtendedKeyUsageOID, NameOID
from homeassistant.components import assist_pipeline
from homeassistant.components.assist_pipeline.pipeline import async_update_pipeline
from homeassistant.config_entries import ConfigEntryDisabler
from homeassistant.core import callback
from homeassistant.helpers import entity_registry
from homeassistant.helpers.event import async_track_state_change_event


def load(name):
    key = name.replace("-", "_")
    if key not in sys.modules:
        spec = importlib.util.spec_from_file_location(key, pathlib.Path(__file__).with_name(f"{name}.py"))
        sys.modules[key] = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(sys.modules[key])
    return sys.modules[key]


early = load("ha-core-early-answer-check")
answers, core, audio, announcer, judge = early.answers, early.core, early.audio, early.announcer, early.judge
say, until, check = core.say, core.until, core.check

NAME, SECOND, OTHER = "home.test", "second.test", "other.test"
DAY = datetime.timedelta(days=1)
RATES = {"https": audio.RATE, "connection": 16_000}
CHECK_SECONDS = 4
PAUSE_SECONDS = 15
TIMERS = re.compile(r"timers: (\d+) running, (\d+) paused, (\d+) ringing")
FIRST = "over the encrypted connection; no https address from Home Assistant yet"
HTTPS = "over HTTPS"
CONNECTION = "over the encrypted connection"
REFUSED = f"{CONNECTION}; HTTPS refused: "
FAILED = f"{CONNECTION}; HTTPS failed: "
STILL = "; answers still work"
NOTICE = "Not played: Home Assistant has no working HTTPS address"
SAYS_WHY = "announce: not played, there is no working HTTPS address for it"
TONE_SECONDS, SONG_SECONDS, MUSIC_SECONDS = 1.0, 4.0, 60
TONE_HERTZ, SONG_HERTZ = 440, 330
SILENT_SECONDS = 14


def usage(**flags):
    names = (
        "digital_signature", "content_commitment", "key_encipherment", "data_encipherment",
        "key_agreement", "key_cert_sign", "crl_sign", "encipher_only", "decipher_only",
    )
    return x509.KeyUsage(**{name: flags.get(name, False) for name in names})


class Signer:
    def __init__(self, label, above=None):
        self.key = ec.generate_private_key(ec.SECP256R1())
        self.name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, label)])
        issuer = above or self
        extension = x509.BasicConstraints(ca=True, path_length=0 if above else 1)
        self.certificate = issuer.sign(self.name, self.key, extension, -DAY, 30 * DAY)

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
            )
        if self.key is not key:
            builder = builder.add_extension(
                x509.AuthorityKeyIdentifier.from_issuer_public_key(self.key.public_key()), critical=False
            )
        return builder.sign(self.key, hashes.SHA256()).public_bytes(serialization.Encoding.PEM)


def server_context(directory, label, signer, chain=b"", begins=-DAY, ends=7 * DAY):
    key = signer.key if isinstance(signer, SelfSigned) else ec.generate_private_key(ec.SECP256R1())
    subject = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "server")])
    names = x509.SubjectAlternativeName([x509.DNSName(NAME), x509.DNSName(SECOND)])
    certificate = signer.sign(subject, key, names, begins, ends)
    path = directory / f"{label}.pem"
    path.touch(0o600)
    path.write_bytes(
        certificate + chain
        + key.private_bytes(
            serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8, serialization.NoEncryption()
        )
    )
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(path)
    return context


class SelfSigned(Signer):
    def __init__(self):
        self.key = ec.generate_private_key(ec.SECP256R1())
        self.name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "server")])


def servers(directory, root, middle, own):
    (directory / "root.pem").write_bytes(root.certificate)
    return (
        server_context(directory, "good", middle, middle.certificate),
        server_context(directory, "self", SelfSigned()),
        server_context(directory, "private", own),
        server_context(directory, "expired", middle, middle.certificate, -10 * DAY, -DAY),
    )


class Front:
    def __init__(self, context=None):
        self.context = context
        self.mode = "ok"
        self.connections = 0
        self.plain = 0
        self.requests = 0
        self.server = socket.create_server(("127.0.0.1", 0))
        self.port = self.server.getsockname()[1]
        self.held = []
        threading.Thread(target=self.accept, daemon=True).start()

    def url(self, name=NAME, scheme="https"):
        return f"{scheme}://{name}:{self.port}"

    def accept(self):
        while True:
            client, _ = self.server.accept()
            self.connections += 1
            threading.Thread(target=self.serve, args=(client,), daemon=True).start()

    def serve(self, client):
        mode = self.mode
        if mode == "mute":
            self.held.append(client)
            return
        with contextlib.suppress(OSError), client:
            first = client.recv(1, socket.MSG_PEEK)
            if not first:
                return
            if self.context is None or first != b"\x16":
                self.plain += 1
                return
            with self.context.wrap_socket(client, server_side=True) as secured:
                request = b""
                while b"\r\n\r\n" not in request:
                    data = secured.recv(4096)
                    if not data:
                        return
                    request += data
                self.requests += 1
                if mode == "break-before":
                    return
                if mode == "bad-gateway":
                    secured.sendall(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    return
                with socket.create_connection(("127.0.0.1", 8123)) as server:
                    server.sendall(request)
                    left = 40_000 if mode == "break-middle" else None
                    while left is None or left > 0:
                        data = server.recv(4096 if left is None else min(4096, left))
                        if not data:
                            return
                        secured.sendall(data)
                        if left is not None:
                            left -= len(data)


def tone(seconds, hertz=TONE_HERTZ):
    samples = (round(12_000 * math.sin(2 * math.pi * hertz * n / 16_000 + 0.5)) for n in range(int(seconds * 16_000)))
    body = io.BytesIO()
    with wave.open(body, "wb") as file:
        file.setnchannels(1)
        file.setsampwidth(2)
        file.setframerate(16_000)
        file.writeframes(array.array("h", samples).tobytes())
    return body.getvalue()


class Sounds:
    def __init__(self):
        files = {
            "/tone.wav": tone(TONE_SECONDS),
            "/song.wav": tone(SONG_SECONDS, SONG_HERTZ),
            "/music.wav": tone(MUSIC_SECONDS),
        }

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                body = files.get(self.path)
                if body is None:
                    self.send_error(404)
                    return
                with contextlib.suppress(OSError):
                    self.send_response(200)
                    self.send_header("Content-Type", "audio/wav")
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)

            def log_message(self, *arguments):
                pass

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def url(self, name):
        return f"http://127.0.0.1:{self.server.server_port}/{name}"


class Result:
    def __init__(self, reports, segments, heard, turn, rate, pauses):
        self.reports, self.segments, self.heard, self.turn, self.rate = reports, segments, heard, turn, rate
        self.pauses = pauses

    def whole(self):
        if len(self.segments) != 1 or self.segments[0][1:] != (self.rate, 1):
            return False
        found = judge.compare(self.heard, self.turn.samples, self.rate)
        return (
            len(self.turn.samples) == len(self.turn.all)
            and found.lost + found.tail < 0.001
            and not found.doubled + found.misshapen
        )

    def detail(self):
        return (
            f"segments {self.segments}, heard {len(self.heard)}, made {len(self.turn.samples)} "
            f"of {len(self.turn.all)}, {judge.compare(self.heard, self.turn.samples, self.rate)}, "
            f"the agent about pauses: {self.pauses or 'nothing'}"
        )


class Bench:
    def __init__(self, hass, binary, key_file, port, engines):
        self.hass, self.binary, self.key_file, self.port = hass, binary, key_file, port
        self.model, self.speech, self.whole_speech = engines
        self.directory = pathlib.Path(tempfile.mkdtemp())
        self.agents, self.agent, self.player, self.satellite = [], None, None, None
        self.sensor = self.timer_list = self.entry = self.notice = None
        self.outages = []

    def make_agent(self, *extra):
        capture = audio.Capture(self.directory / f"capture-{len(self.agents)}")
        core.Agent.options = (
            "--output", "simulated", "--announce-capture", str(capture.path),
            "--timers", str(self.directory / "timers"), *extra,
        )
        self.agent = core.Agent(self.binary, self.port, str(self.key_file))
        self.agents.append(self.agent)
        if self.player:
            self.player.capture = capture
        return self.agent

    def state(self, entity_id):
        found = self.hass.states.get(entity_id)
        return found.state if found else None

    async def shows(self, expected, label, seconds=40, prefix=False):
        def found():
            state = self.state(self.sensor)
            ready = state is not None and (state.startswith(expected) if prefix else state == expected)
            return ready and self.satellite.state == "idle"

        try:
            async with asyncio.timeout(seconds):
                while True:
                    if found():
                        await asyncio.sleep(1.5)
                        if found():
                            break
                    await asyncio.sleep(0.02)
        except TimeoutError:
            raise SystemExit(f"FAIL: {label}: Spoken answers is {expected!r} ({self.state(self.sensor)!r})") from None
        check(True, f"{label}: Spoken answers is {self.state(self.sensor)!r}")

    async def ask(self, **plan):
        state = self.state(self.sensor)
        rate = RATES["https" if state == HTTPS else "connection"]
        plan = early.Plan(script=early.SHORT, seconds=2, rate=rate, **plan)
        await self.hass.services.async_call("tts", "clear_cache", {}, blocking=True)
        turn = self.model.turn = self.speech.turn = self.whole_speech.turn = await asyncio.to_thread(early.Turn, plan)
        await until(lambda: self.satellite.state == "idle", "the satellite is idle before the run", 10)
        mark, count, size = self.agent.mark(), len(answers.reports), self.player.capture.size
        check((await self.agent.command("start 20")).startswith("voice: mute off"), "a run starts")
        await until(lambda: len(answers.reports) > count, "Home Assistant gets the finished message", 40)
        await asyncio.sleep(0.7)
        segments = audio.segments(self.agent.lines[mark:])
        heard = await self.player.capture.aread(segments[0][0]) if segments else array.array("h")
        pauses = [line for line in self.agent.lines[mark:] if "the answer paused" in line]
        return Result(answers.reports[count:], segments, heard, turn, rate, pauses)

    async def played(self, label):
        result = await self.ask()
        check(result.reports == [True], f"{label}: exactly one finished message, success ({result.reports})")
        whole = result.whole()
        check(
            whole,
            f"{label}: the answer is whole at {result.rate} Hz, sample for sample "
            f"({len(result.heard) if whole else result.detail()} samples)",
        )
        return result

    async def not_played(self, label, **plan):
        result = await self.ask(**plan)
        check(
            result.reports == [False] and not any(result.heard),
            f"{label}: exactly one finished message, not played and no sound ({result.reports}, {result.segments})",
        )
        return result

    async def restart(self):
        await self.agent.kill()
        await until(lambda: self.satellite.state == "unavailable", "the satellite is unavailable", 60)
        await self.make_agent().wait_for(0, "voice: client subscribed", 90)
        await until(lambda: self.satellite.state == "idle", "the satellite is idle after the restart", 30)
        await self.agent.command("mute off")
        await self.player.level(100)

    async def notice_is(self, expected, label):
        await until(lambda: self.state(self.notice) == expected, f"{label}: Announcement notice is {expected!r}", 10)

    async def announce(self, media):
        await until(lambda: self.satellite.state == "idle", "the satellite is idle before the announcement", 10)
        mark, count = self.agent.mark(), len(answers.reports)
        action = asyncio.create_task(self.hass.services.async_call(
            "assist_satellite", "announce",
            {"entity_id": self.satellite.entity_id, "media_id": media, "preannounce": False}, blocking=True,
        ))
        await until(lambda: len(answers.reports) > count, "Home Assistant gets the finished message", 30)
        await asyncio.wait_for(action, 20)
        await asyncio.sleep(0.5)
        return answers.reports[count:], mark

    async def tone_is_whole(self, mark, label, cue=False):
        segments = audio.segments(self.agent.lines[mark:])
        length = 0.0
        if segments:
            begin, rate, channels = segments[-1]
            samples = await self.player.capture.aread(begin)
            heard = [index for index, sample in enumerate(samples) if sample]
            length = (heard[-1] - heard[0] + 1) / rate / channels if heard else 0.0
        check(
            len(segments) == 1 + cue and abs(length - TONE_SECONDS) < 0.05,
            f"{label}: {'the cue, then ' if cue else ''}one sound, whole ({len(segments)} segments, {length:.3f} s of {TONE_SECONDS} s)",
        )

    async def ends_with_the_tone(self, mark, label):
        begin, rate, channels = audio.segments(self.agent.lines[:mark])[-1]
        begin = max(begin, self.player.capture.size - 6 * rate * channels * 2)
        samples = (await self.player.capture.aread(begin - begin % (2 * channels)))[::channels]
        last = next((index for index in range(len(samples) - 1, -1, -1) if samples[index]), 0)
        size, pieces = rate // 20, 0
        while (last + 1) >= size * (pieces + 1):
            piece = samples[last + 1 - size * (pieces + 1) : last + 1 - size * pieces]
            crossings = sum((left < 0) != (right < 0) for left, right in zip(piece, piece[1:]))
            if abs(crossings - TONE_HERTZ / 10) > 2:
                break
            pieces += 1
        check(abs(pieces / 20 - TONE_SECONDS) <= 0.1, f"{label}: whole ({pieces / 20:.2f} s of {TONE_SECONDS} s)")

    async def agent_timers(self):
        mark = self.agent.mark()
        self.agent.process.send("timers")
        async with asyncio.timeout(10):
            while True:
                for line in self.agent.lines[mark:]:
                    if match := TIMERS.match(line):
                        return tuple(map(int, match.groups()))
                await asyncio.sleep(0.005)

    async def timer_kept(self, label):
        check(await self.agent_timers() == (1, 0, 0), f"{label}: the timer still runs on the device")
        check(self.state(self.timer_list) == "1", f"{label}: Home Assistant still has the timer")

    async def address(self, url):
        await self.hass.config.async_update(internal_url=url)

    async def reconnect(self):
        mark = self.agent.mark()
        await self.entry.runtime_data.client.disconnect(force=True)
        await self.agent.wait_for(mark, "voice: client gone")
        await self.agent.wait_for(mark, "voice: client subscribed", 90)
        await until(lambda: self.satellite.state == "idle", "the satellite is idle after reconnecting")

    async def restart_integration(self, while_away):
        mark = self.agent.mark()
        await self.hass.config_entries.async_set_disabled_by(self.entry.entry_id, ConfigEntryDisabler.USER)
        await self.agent.wait_for(mark, "voice: client gone")
        await while_away()
        mark = self.agent.mark()
        await self.hass.config_entries.async_set_disabled_by(self.entry.entry_id, None)
        await self.agent.wait_for(mark, "voice: client subscribed", 90)
        await until(lambda: self.satellite.state == "idle", "the satellite is idle after enabling")

    async def setup(self, key, wrong_key, *extra):
        await self.make_agent(*extra).wait_for(0, "serving")
        self.entry = await core.add_device(self.hass, self.port, key, wrong_key)
        core.ENTITIES = core.ENTITIES | core.PLAYER_ENTITIES | {"0/text_sensor/Spoken answers", "timer_list"}
        registry = entity_registry.async_get(self.hass)
        await until(
            lambda: registry.async_get_entity_id("timer_list", "esphome", f"{core.MAC}-timer_list"),
            "Home Assistant creates the timer list",
        )
        core.Satellite = answers.Satellite
        self.satellite, _ = await core.check_entities(self.hass, self.entry)
        items = entity_registry.async_entries_for_config_entry(registry, self.entry.entry_id)
        [player] = [item.entity_id for item in items if item.domain == "media_player"]
        [self.sensor] = [item.entity_id for item in items if item.unique_id.endswith("Spoken answers")]
        [self.timer_list] = [item.entity_id for item in items if item.domain == "timer_list"]
        [self.notice] = [item.entity_id for item in items if item.unique_id.endswith("Announcement notice")]
        await self.agent.wait_for(0, "voice: client subscribed")
        self.player = announcer.Announcer(self.hass, player, audio.Capture(self.directory / "capture-0"))
        await core.quiet_start(self.hass, self.agent)
        await self.agent.command("mute off")
        await self.player.level(100)
        await self.hass.services.async_call(
            "timer_list", "create_timer", {"entity_id": self.timer_list, "duration": {"seconds": 3600}}, blocking=True
        )
        await until(lambda: self.state(self.timer_list) == "1", "Home Assistant has one timer")
        away = None

        @callback
        def changed(event):
            nonlocal away
            new = event.data["new_state"]
            if not new or new.state == "unavailable":
                away = away or time.monotonic()
            elif away:
                self.outages.append(time.monotonic() - away)
                away = None

        async_track_state_change_event(self.hass, self.satellite.entity_id, changed)


async def choice(bench, fronts, key, wrong_key):
    good, selfsigned, private, expired, silent, plain, closed = fronts
    await bench.address(good.url())
    await bench.setup(key, wrong_key)
    await bench.shows(FIRST, "after the start")

    await bench.played("the first answer, which names the address")
    check(good.requests == 0, "nothing is requested before the address has passed the check")
    await bench.shows(HTTPS, "a public-style chain")
    await bench.timer_kept("after the change to HTTPS")
    await bench.played("over HTTPS")
    check(good.requests >= 1, "the answer is fetched over HTTPS")

    await bench.reconnect()
    await bench.shows(HTTPS, "after Home Assistant reconnects")
    await bench.played("after the reconnection")
    await bench.timer_kept("after the reconnection")

    for mode, label in (("break-before", "HTTPS that breaks before an answer"), ("break-middle", "HTTPS that breaks in an answer")):
        await bench.shows(HTTPS, f"{label}: before")
        good.mode = mode
        result = await bench.ask()
        check(result.reports == [False], f"{label}: exactly one finished message, not played ({result.reports})")
        say(f"simulated: {label}: {len(result.heard)} of {len(result.turn.samples)} samples were played")
        await bench.shows(FAILED, label, prefix=True)
        await bench.played(f"{label}: the next answer")
        await bench.timer_kept(label)
        good.mode = "ok"
        await bench.shows(HTTPS, f"{label}: HTTPS comes back", seconds=PAUSE_SECONDS * 2 + 20)
        await bench.played(f"{label}: over HTTPS again")

    refused = (
        ("a name the certificate does not have", good.url(OTHER), "its certificate is for another name"),
        ("a self-signed certificate", selfsigned.url(), "its certificate is not trusted"),
        ("a private authority", private.url(), "its certificate is not trusted"),
        ("an expired certificate", expired.url(), "its certificate has expired"),
        ("plain HTTP only", plain.url(scheme="http"), None),
        ("a name that does not resolve", "https://nowhere.invalid:8443", "its name was not found"),
        ("a .local name", "https://house.local:8443", "its name was not found, .local names are not looked up"),
        ("a closed port", f"https://{NAME}:{closed}", "it was not reachable"),
        ("a port that accepts and never answers", silent.url(), "no secure connection could be set up"),
    )
    for index, (label, url, reason) in enumerate(refused):
        requests = good.requests
        await bench.address(url)
        if index == 0:
            await bench.not_played(f"{label}: the first answer")
        else:
            await bench.played(f"{label}: the first answer")
        expected = REFUSED + (reason or "Home Assistant names no https address") + STILL
        await bench.shows(expected, label)
        await bench.played(f"{label}: the next answer")
        check(good.requests == requests, f"{label}: nothing is requested")
        await bench.timer_kept(label)

    await bench.address(good.url())
    await bench.played("HTTPS is back: the first answer")
    await bench.shows(HTTPS, "HTTPS is back", seconds=PAUSE_SECONDS * 2 + 20)
    await bench.played("HTTPS is back: the next answer")
    await bench.timer_kept("HTTPS is back")

    await bench.restart_integration(lambda: bench.address(good.url(SECOND)))
    await bench.played("Home Assistant loaded again with another address: the first answer")
    await bench.shows(HTTPS, "another address")
    await bench.played("another address: the next answer")
    check(await bench.agent_timers() == (1, 0, 0), "another address: the timer still runs on the device")

    check(plain.connections == 0, "no connection to the address that speaks plain HTTP")
    check(all(front.plain == 0 for front in (good, selfsigned, private, expired)), "no plain request to any https address")


async def fetched(bench, front, label, requests):
    check(front.requests == requests + 1, f"{label}: one request over HTTPS ({front.requests - requests})")


async def announcements(bench, fronts, sounds):
    good, selfsigned = fronts[0], fronts[1]
    await bench.address(good.url())
    for label, over in (("an announcement as the very first thing", "satellite"), ("a media player announcement as the very first thing", "player")):
        await bench.restart()
        await bench.shows(FIRST, f"{label}: before")
        requests = good.requests
        if over == "satellite":
            reports, mark = await bench.announce(sounds.url("tone.wav"))
            check(reports == [True], f"{label}: reported as played ({reports})")
        else:
            mark = bench.agent.mark()
            await bench.player.play(sounds.url("tone.wav"))
            await bench.agent.wait_for(mark, "announce: ended (finished)", 30)
            await asyncio.sleep(0.5)
        await bench.tone_is_whole(mark, label, cue=over == "player")
        await fetched(bench, good, label, requests)
        await bench.notice_is("none", label)
        await bench.shows(HTTPS, label)

    label = "an announcement over the learned address"
    requests = good.requests
    reports, mark = await bench.announce(sounds.url("tone.wav"))
    check(reports == [True], f"{label}: reported as played ({reports})")
    await bench.tone_is_whole(mark, label)
    await fetched(bench, good, label, requests)

    label = "an announcement with a refused certificate"
    await bench.address(selfsigned.url())
    await bench.restart()
    await bench.shows(FIRST, f"{label}: before")
    requests = selfsigned.requests
    reports, mark = await bench.announce(sounds.url("tone.wav"))
    check(reports == [False] and not audio.segments(bench.agent.lines[mark:]), f"{label}: not played, no sound ({reports})")
    await bench.agent.wait_for(mark, SAYS_WHY, 5)
    check(True, f"{label}: the agent's log says why")
    await bench.notice_is(NOTICE, label)
    check(selfsigned.requests == requests, f"{label}: nothing is requested")
    await bench.shows(f"{REFUSED}its certificate is not trusted{STILL}", label)

    label = "an announcement from a good address after a refused one"
    await bench.address(good.url())
    requests = good.requests
    reports, mark = await bench.announce(sounds.url("tone.wav"))
    check(reports == [True], f"{label}: reported as played ({reports})")
    await bench.tone_is_whole(mark, label)
    await fetched(bench, good, label, requests)
    await bench.notice_is("none", label)
    await bench.shows(HTTPS, label)


async def backoff(bench, good):
    await bench.played("before the failures")
    measured = []
    for number, times in enumerate((1, 2, 4), 1):
        label = f"status 502, failure number {number}"
        good.mode = "bad-gateway"
        result = await bench.ask()
        failed = time.monotonic()
        good.mode = "ok"
        check(result.reports == [False], f"{label}: exactly one finished message, not played ({result.reports})")
        await bench.shows(f"{FAILED}it did not deliver an answer{STILL}", label)
        await bench.shows(HTTPS, f"{label}: HTTPS is used again", seconds=PAUSE_SECONDS * times + 30)
        waited = time.monotonic() - failed - 1.5
        check(
            PAUSE_SECONDS * times - 2 <= waited < PAUSE_SECONDS * times + 12,
            f"{label}: HTTPS was held off {times} times {PAUSE_SECONDS} s ({waited:.1f} s)",
        )
        measured.append(round(waited, 1))
    say(f"simulated: pauses after three answers with status 502 in a row: {measured} s")
    await bench.played("after the three failures")


async def slow_or_broken_speech(bench, good):
    outages = len(bench.outages)
    for label, plan in (
        ("a speech engine that fails", {"fails_after": 0}),
        ("a speech engine that stays silent", {"first": SILENT_SECONDS}),
    ):
        await bench.shows(HTTPS, f"{label}: before")
        requests = good.requests
        await bench.not_played(label, **plan)
        check(good.requests > requests, f"{label}: the answer was asked for over HTTPS")
        await asyncio.sleep(3)
        check(bench.state(bench.sensor) == HTTPS, f"{label}: the answers stay over HTTPS")
        check(len(bench.outages) == outages, f"{label}: no reconnection")
        await bench.played(f"{label}: the next answer")


async def queued_media(bench, good, sounds):
    label = "media that waits in the queue while HTTPS breaks"
    mark, size = bench.agent.mark(), bench.player.capture.size
    await bench.player.play(sounds.url("song.wav"), announce=None)
    await bench.player.call(
        "play_media", media_content_id=sounds.url("tone.wav"), media_content_type="music", enqueue="add"
    )
    await bench.agent.wait_for(mark, "media: first block", 30)
    await until(lambda: bench.player.capture.size > size + 50_000, f"{label}: the first one sounds", 20)
    await bench.player.call("media_pause")
    await until(lambda: bench.state(bench.player.entity_id) == "paused", f"{label}: paused", 10)
    outages = len(bench.outages)
    good.mode = "break-before"
    result = await bench.ask()
    good.mode = "ok"
    check(result.reports == [False], f"{label}: the answer is not played ({result.reports})")
    await bench.shows(FAILED, f"{label}: HTTPS is left", prefix=True)
    check(len(bench.outages) == outages + 1, f"{label}: one reconnection ({len(bench.outages) - outages})")
    again, requests = bench.agent.mark(), good.requests
    await bench.player.call("media_play")
    await until(
        lambda: len(bench.agent.since(again, "media: ended (finished)")) == 2, f"{label}: both play to their end", 40
    )
    await asyncio.sleep(0.5)
    check(good.requests == requests + 1, f"{label}: the second one is asked for after the reconnection")
    await bench.ends_with_the_tone(bench.agent.mark(), f"{label}: the second one")
    await bench.notice_is("none", label)


async def paused_media(bench, good, sounds):
    label = "HTTPS that breaks while media is paused"
    await bench.played(f"{label}: before")
    mark, size = bench.agent.mark(), bench.player.capture.size
    await bench.player.play(sounds.url("music.wav"), announce=None)
    await bench.agent.wait_for(mark, "media: first block", 30)
    await until(lambda: bench.player.capture.size > size + 100_000, f"{label}: the music sounds", 20)
    await bench.player.call("media_pause")
    await until(lambda: bench.state(bench.player.entity_id) == "paused", f"{label}: paused", 10)
    requests, outages = good.requests, len(bench.outages)
    good.mode = "break-before"
    result = await bench.ask()
    good.mode = "ok"
    check(result.reports == [False], f"{label}: the answer is not played ({result.reports})")
    await bench.shows(FAILED, f"{label}: HTTPS is left while the media is paused", prefix=True)
    check(len(bench.outages) == outages + 1, f"{label}: one reconnection ({len(bench.outages) - outages})")
    await until(lambda: bench.state(bench.player.entity_id) == "paused", f"{label}: still paused after it", 10)
    size = bench.player.capture.size
    await bench.player.call("media_play")
    await until(lambda: bench.state(bench.player.entity_id) == "playing", f"{label}: playing again", 10)
    await until(lambda: bench.player.capture.size > size + 100_000, f"{label}: the music goes on", 20)
    check(not bench.agent.since(mark, "media: ended"), f"{label}: the same stream, nothing ended or failed")
    check(good.requests == requests + 1, f"{label}: the media is not asked for again")
    await bench.player.call("media_stop")
    await until(lambda: bench.state(bench.player.entity_id) == "idle", f"{label}: idle after media_stop", 10)


async def measure(bench, fronts, key, wrong_key, repeat):
    good = fronts[0]
    warnings = []

    class Collect(logging.Handler):
        def emit(self, record):
            warnings.append(f"{record.levelname} {record.name}: {record.getMessage()}"[:200])

    handler = Collect(logging.WARNING)
    logging.getLogger().addHandler(handler)
    await bench.address(good.url())
    await bench.setup(key, wrong_key)
    towards = {"https": [], "connection": []}
    for turn in range(repeat):
        for way, url, shown in (("https", good.url(), HTTPS), ("connection", "https://nowhere.invalid:8443", REFUSED)):
            bench.outages.clear()
            warnings.clear()
            await bench.address(url)
            expected = bench.played if way == "https" else bench.not_played
            await expected(f"change {turn + 1} towards {way}")
            await bench.shows(shown, f"change {turn + 1} towards {way}", prefix=True)
            check(len(bench.outages) == 1, f"one reconnection ({len(bench.outages)})")
            towards[way] += bench.outages
            for line in warnings:
                say(f"  Home Assistant log: {line}")
            await bench.timer_kept(f"change {turn + 1} towards {way}")
    for way, values in towards.items():
        say(
            f"simulated: towards {way}: satellite unavailable for median {statistics.median(values):.3f} s, "
            f"{min(values):.3f} to {max(values):.3f} s, {len(values)} changes"
        )
    logging.getLogger().removeHandler(handler)


async def scenario(hass, binary, key_file, key, wrong_key, repeat):
    model, speech, whole_speech = await early.add_engines(hass)
    answers.reports = early.Stamped()
    answers.watch_reports()
    directory = pathlib.Path(tempfile.mkdtemp())
    root = Signer("test root")
    middle = Signer("test intermediate", root)
    own = Signer("private root")
    contexts = await asyncio.to_thread(servers, directory, root, middle, own)
    silent = Front()
    silent.mode = "mute"
    fronts = (*map(Front, contexts), silent, Front(), core.free_port())
    os.environ.update(
        OPENDOT_TEST_AUTHORITY=str(directory / "root.pem"),
        OPENDOT_TEST_CHECK_SECONDS=str(CHECK_SECONDS),
        OPENDOT_TEST_PAUSE_SECONDS=str(1 if repeat else PAUSE_SECONDS),
    )
    bench = Bench(hass, binary, key_file, core.free_port(), (model, speech, whole_speech))
    sounds = Sounds()
    await async_update_pipeline(
        hass, assist_pipeline.async_get_pipeline(hass), conversation_engine=model.entity_id,
        conversation_language="en", tts_engine=speech.entity_id, tts_language="en", tts_voice=None,
        prefer_local_intents=False,
    )
    try:
        if repeat:
            await measure(bench, fronts, key, wrong_key, repeat)
        else:
            await choice(bench, fronts, key, wrong_key)
            await announcements(bench, fronts, sounds)
            await slow_or_broken_speech(bench, fronts[0])
            await backoff(bench, fronts[0])
            await queued_media(bench, fronts[0], sounds)
            await bench.shows(HTTPS, "after the queued media", seconds=PAUSE_SECONDS * 2 + 30)
            await paused_media(bench, fronts[0], sounds)
    finally:
        await asyncio.sleep(1)
        for agent in bench.agents:
            await agent.kill()
    log = "".join(core.Agent.log)
    check(key not in log and wrong_key not in log, "no key in the agent's log")
    words = (*answers.SECRETS, "garden", NAME, SECOND, OTHER, "nowhere", "house.local", ":8123", ".wav", f":{sounds.server.server_port}", *(f":{front.port}" for front in fronts[:-1]))
    check(not any(text in log for text in words), "no address, name, path or answer in the agent's log")
    check(not re.search(r"[0-9a-zA-Z_-]{22,}", log.replace("opendot-000001", "")), "nothing like a token in the agent's log")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    parser.add_argument("--measure", type=int, default=0)
    args = parser.parse_args()

    async def run(hass, binary, key_file, key, wrong_key):
        await scenario(hass, binary, key_file, key, wrong_key, args.measure)

    core.run(args.agent, run)
