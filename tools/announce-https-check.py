import argparse
import asyncio
import base64
import contextlib
import datetime
import importlib.util
import ipaddress
import os
import pathlib
import ssl
import tempfile

from aioesphomeapi import MediaPlayerState, VoiceAssistantEventType
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.x509.oid import NameOID


def load(name):
    spec = importlib.util.spec_from_file_location(name, pathlib.Path(__file__).with_name(f"{name}.py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


base = load("announce-check")
audio = base.audio
check = base.check
NAME = "ha.example"
WORDS = "SYNTHETIC-WORDS-81d0"
DAY = datetime.timedelta(days=1)
PROXY = "/api/"


class Authority:
    def __init__(self, directory, label):
        self.directory = directory
        self.label = label
        self.key = ec.generate_private_key(ec.SECP256R1())
        self.name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, label)])
        constraints = x509.BasicConstraints(ca=True, path_length=0)
        self.path = directory / f"{label}.pem"
        self.path.write_bytes(self.sign(self.name, self.key, constraints, -DAY, 30 * DAY))
        self.path.chmod(0o644)

    def sign(self, subject, key, extension, begins, ends):
        now = datetime.datetime.now(datetime.UTC)
        builder = (
            x509.CertificateBuilder()
            .subject_name(subject)
            .issuer_name(self.name)
            .public_key(key.public_key())
            .serial_number(x509.random_serial_number())
            .not_valid_before(now + begins)
            .not_valid_after(now + ends)
            .add_extension(extension, critical=isinstance(extension, x509.BasicConstraints))
        )
        return builder.sign(self.key, hashes.SHA256()).public_bytes(serialization.Encoding.PEM)

    def server(self, label, names, begins=-DAY, ends=7 * DAY):
        key = ec.generate_private_key(ec.SECP256R1())
        subject = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "server")])
        chain = self.directory / f"{label}-server.pem"
        chain.touch(0o600)
        chain.write_bytes(
            self.sign(subject, key, x509.SubjectAlternativeName(names), begins, ends)
            + key.private_bytes(
                serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8, serialization.NoEncryption()
            )
        )
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(chain)
        return context


class Home:
    def __init__(self, context):
        self.context = context
        self.connections = 0
        self.heads = []

    async def start(self):
        self.server = await asyncio.start_server(self.handle, "127.0.0.1", 0)
        self.port = self.server.sockets[0].getsockname()[1]
        return self

    async def handle(self, reader, writer):
        self.connections += 1
        with contextlib.suppress(OSError, asyncio.IncompleteReadError, TimeoutError):
            await writer.start_tls(self.context, ssl_handshake_timeout=5)
            async with asyncio.timeout(5):
                head = (await reader.readuntil(b"\r\n\r\n")).decode()
            self.heads.append(head)
            if "redirect" in head.split("\r\n")[0]:
                writer.write(b"HTTP/1.1 302 Found\r\nLocation: /api/tts_proxy/x.wav\r\nContent-Length: 0\r\n\r\n")
            else:
                samples = base.SHORT.tobytes()
                header = audio.wav_header(audio.RATE, 1, len(samples))
                writer.write(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
                for part in (header, samples):
                    writer.write(b"%x\r\n" % len(part) + part + b"\r\n")
                writer.write(b"0\r\n\r\n")
            await writer.drain()
        writer.close()


class Session:
    def __init__(self, options, host, home, authority, extra=()):
        self.options = options
        self.home = home
        self.url = f"https://{host}:{home.port}{PROXY}"
        self.capture = audio.Capture(options["directory"] / f"capture-{os.urandom(4).hex()}")
        self.arguments = base.options(
            options["port"], str(options["key_file"]), "--output", "simulated", "--voice", "synthetic",
            "--announce-source", self.url, "--announce-ca", str(authority.path),
            "--announce-capture", str(self.capture.path), *extra,
        )

    async def __aenter__(self):
        self.agent = base.Agent(self.options["binary"], self.arguments)
        await self.agent.line("serving", 0)
        self.client = await base.Client(self.options["port"], self.options["key"]).connect()
        self.client.listen()
        await self.agent.line("voice: client subscribed", 0)
        await self.client.state(state=MediaPlayerState.IDLE)
        await self.client.level(100, False)
        return self

    async def __aexit__(self, *_):
        await self.client.api.disconnect()
        await asyncio.to_thread(self.agent.process.stop)
        self.options["log"].extend(self.agent.lines)

    def address(self, name):
        return f"{self.url}{name}?token={base.TOKEN}"

    async def announce(self, name, before=""):
        return await self.client.api.send_voice_assistant_announcement_await_response(
            self.address(name), 10, WORDS, preannounce_media_id=before and self.address(before)
        )

    def last(self, count=1):
        starts = [start for start, *_ in audio.segments(self.agent.lines)]
        return self.capture.read(starts[-count])


async def plays(session, host):
    agent, client, home = session.agent, session.client, session.home
    mark, seen = agent.mark, len(client.states)
    client.command(media_url=session.address("esphome/ffmpeg_proxy/a.wav"), announcement=True)
    await agent.line(r"announce: ended \(finished\)", mark)
    await client.state(seen, state=MediaPlayerState.IDLE)
    check(session.last() == base.SHORT, f"{host}: the media player plays the samples of the ffmpeg proxy")
    check(f"\r\nHost: {host}:{home.port}\r\n" in home.heads[-1], f"{host}: the Host header is the approved one")

    mark = agent.mark
    result = await session.announce("tts_proxy/b.wav", "esphome/ffmpeg_proxy/chime.wav")
    await agent.line(r"announce: ended \(finished\)", mark)
    check(result.success and agent.count("announce: ended", mark) == 1, f"{host}: an announcement with its chime ends as played")
    check([head.split("?")[0] for head in home.heads[-2:]] == ["GET /api/esphome/ffmpeg_proxy/chime.wav", "GET /api/tts_proxy/b.wav"], f"{host}: both are fetched in order")

    mark = agent.mark
    agent.process.send("mute off")
    agent.process.send("start 2")
    await base.until(lambda: len(client.frames) >= 2, "the voice client gets frames")
    for event, data in (
        (VoiceAssistantEventType.VOICE_ASSISTANT_TTS_START, {"text": WORDS}),
        (VoiceAssistantEventType.VOICE_ASSISTANT_TTS_END, {"url": session.address("tts_proxy/c.wav")}),
        (VoiceAssistantEventType.VOICE_ASSISTANT_RUN_END, None),
    ):
        client.api.send_voice_assistant_event(event, data)
    await agent.line("answer reported as played", mark)
    await client.api.device_info()
    check(session.last() == base.SHORT, f"{host}: the spoken answer is the source's")
    check(home.heads[-1].startswith("GET /api/tts_proxy/c.wav?"), f"{host}: it comes from the TTS proxy")


async def refuses(session, reason, name="tts_proxy/x.wav", contacted=1):
    mark, before, requests = session.agent.mark, session.home.connections, len(session.home.heads)
    result = await session.announce(name)
    check(not result.success, f"{reason}: reported as not played")
    await session.agent.line(reason, mark)
    check(session.home.connections - before == contacted, f"{reason}: {contacted} connection(s)")
    asked = int("redirect" in name)
    check(len(session.home.heads) - requests == asked, f"{reason}: {asked} request(s)")


async def suite(binary, port, directory):
    key = base64.b64encode(os.urandom(32)).decode()
    key_file = directory / "key"
    key_file.touch(0o600)
    key_file.write_text(f"{base.MAC} {key}\n")
    options = {"binary": binary, "port": port, "key": key, "key_file": key_file, "directory": directory, "log": []}
    ours, other = Authority(directory, "ours"), Authority(directory, "other")
    address = [x509.IPAddress(ipaddress.ip_address("127.0.0.1"))]
    name = [x509.DNSName(NAME)]
    pin = ("--announce-address", f"{NAME}=127.0.0.1")
    by_address = await Home(ours.server("address", address)).start()
    async with Session(options, "127.0.0.1", by_address, ours) as session:
        await plays(session, "127.0.0.1")
        await refuses(session, "redirect refused", "redirect.wav")
        outside = by_address.connections
        session.url = session.url.replace("127.0.0.1", "127.0.0.2")
        await refuses(session, "source not approved", contacted=0)
        check(by_address.connections == outside, "another address is not contacted")
    by_name = await Home(ours.server("name", name)).start()
    async with Session(options, NAME, by_name, ours, pin) as session:
        await plays(session, NAME)
    for reason, context, host, extra in (
        ("not from the chosen CA", other.server("stranger", address), "127.0.0.1", ()),
        ("for another name", ours.server("wrong", [x509.DNSName("other.example")]), NAME, pin),
        ("has expired", ours.server("expired", address, -3 * DAY, -DAY), "127.0.0.1", ()),
        ("not valid yet", ours.server("future", address, DAY, 3 * DAY), "127.0.0.1", ()),
    ):
        home = await Home(context).start()
        async with Session(options, host, home, ours, extra) as session:
            await refuses(session, reason)
    log = "\n".join(options["log"])
    secrets = (base.TOKEN, WORDS, key, "http:", "https:", "proxy", NAME, "127.0.0.2", str(directory))
    check(not any(secret in log for secret in secrets), "no address, path, name, token, text or key in the agent's log")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary")
    parser.add_argument("--port", type=int, default=16064)
    arguments = parser.parse_args()

    async def guarded():
        with tempfile.TemporaryDirectory() as directory:
            await suite(arguments.binary, arguments.port, pathlib.Path(directory))

    base.check_run.run(guarded)


if __name__ == "__main__":
    main()
