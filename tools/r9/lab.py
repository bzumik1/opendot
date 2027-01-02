import asyncio
import base64
import bisect
import hashlib
import itertools
import json
import os
import pathlib
import shutil
import signal
import statistics
import subprocess
import threading
import time

import aiohttp

ROOT = pathlib.Path(__file__).resolve().parents[2]
IMAGE = os.environ["SETUPS_IMAGE"]
WORK = pathlib.Path("/tmp/journeys")
RUN = pathlib.Path("/dev/shm/journeys")
CORE = "198.18.0.2"
NAME = "home.test"
BRIDGE = "jbr"
now = time.monotonic


def sh(*words, check=True, quiet=False):
    done = subprocess.run([str(word) for word in words], capture_output=True, text=True)
    if check and done.returncode:
        raise RuntimeError(f"{' '.join(map(str, words))}: {done.stderr.strip()}")
    if done.returncode and not quiet and not check:
        print("note:", " ".join(map(str, words)), done.stderr.strip()[:200], flush=True)
    return done.stdout.strip()


def spread(values):
    values = [value for value in values if value is not None]
    if not values:
        return "none"
    ordered = sorted(values)
    return f"{statistics.median(ordered):8.1f} ({ordered[0]:.1f}..{ordered[-1]:.1f}) n={len(ordered)}"


class Echo:
    def __init__(self, lab, number, binary="agent", identity=None):
        self.lab, self.number, self.binary = lab, number, binary
        self.space = f"e{number}"
        self.link = f"v{number}"
        self.address = f"{lab.prefix}.{1 + number // 200}.{10 + number % 200}"
        self.identify(identity or number)
        self.process = None
        self.lines = []
        self.entry = None
        self.voice = "synthetic"
        self.extra = []
        self.env = {}
        self.network()

    def identify(self, identity):
        self.mac = f"02:00:00:00:{identity // 256:02x}:{identity % 256:02x}"
        self.key = base64.b64encode(hashlib.sha256(f"journey {identity}".encode()).digest()).decode()
        self.name = "opendot-" + self.mac.replace(":", "")[-6:]
        self.keys = WORK / f"key-{identity}"
        self.keys.touch(0o600)
        self.keys.write_text(f"{self.mac} {self.key}\n")

    def inside(self, *words, check=True, quiet=False):
        return sh("ip", "netns", "exec", self.space, *words, check=check, quiet=quiet)

    def network(self):
        sh("ip", "netns", "add", self.space)
        sh("ip", "link", "add", self.link, "type", "veth", "peer", "name", "wlan0", "netns", self.space)
        sh("ip", "link", "set", self.link, "master", self.lab.side, "up")
        self.inside("ip", "link", "set", "lo", "up")
        self.inside("ip", "addr", "add", f"{self.address}/16", "brd", f"{self.lab.prefix}.255.255", "dev", "wlan0")
        self.inside("ip", "link", "set", "wlan0", "up")
        self.inside("ip", "route", "add", "default", "via", f"{self.lab.prefix}.0.1")
        sh("ethtool", "-K", self.link, "tso", "off", "gso", "off", "gro", "off", check=False)
        self.inside("ethtool", "-K", "wlan0", "tso", "off", "gso", "off", "gro", "off", check=False)
        self.inside("sysctl", "-qw", "net.ipv4.conf.all.route_localnet=1")
        self.inside(
            "iptables", "-t", "nat", "-A", "OUTPUT", "-d", "127.0.0.1", "-p", "tcp", "--dport", "8123",
            "-j", "DNAT", "--to-destination", f"{CORE}:8123",
        )
        self.inside("iptables", "-t", "nat", "-A", "POSTROUTING", "-o", "wlan0", "-j", "MASQUERADE")

    def move(self, address):
        self.address = address
        self.inside("ip", "addr", "flush", "dev", "wlan0")
        self.inside("ip", "addr", "add", f"{address}/16", "brd", "198.18.255.255", "dev", "wlan0")
        self.inside("ip", "route", "replace", "default", "via", "198.18.0.1")

    def shape(self, rtt=0, loss=0):
        rule = ["netem", "limit", "20000", "delay", f"{rtt / 2}ms"]
        if loss:
            rule += ["loss", f"{loss}%"]
        sh("tc", "qdisc", "replace", "dev", self.link, "root", *rule)
        self.inside("tc", "qdisc", "replace", "dev", "wlan0", "root", *rule)

    def carrier(self, up):
        sh("ip", "link", "set", self.link, "up" if up else "down")

    def start(self):
        folder = RUN / self.space
        shutil.rmtree(folder, ignore_errors=True)
        ring = folder / "ring"
        ring.mkdir(parents=True)
        ring.chmod(0o700)
        fake = WORK / "sys"
        fake.mkdir(exist_ok=True)
        base = f"https://{NAME}:8123" if self.lab.secure else "http://127.0.0.1:8123"
        secure = ["--announce-address", f"{NAME}={CORE}", "--announce-ca", WORK / "tls/ca.pem"] if self.lab.secure else []
        words = [
            "ip", "netns", "exec", self.space, WORK / self.binary, "serve", "--mac", self.mac, "--listen", "0.0.0.0:6053",
            "--encryption-key-file", self.keys, "--mdns", "wlan0", "--voice", self.voice,
            "--sensors", fake, "--diagnostics", fake, "--timers", "memory", "--output", "simulated",
            "--announce-source", f"{base}/api/tts_proxy/", "--announce-source", f"{base}/api/esphome/ffmpeg_proxy/", *secure,
        ]
        if self.voice != "synthetic":
            words += ["--peripherals", "simulated-lp5036:26:set-is-muted", "--ring-history", ring]
            words += ["--simulated-speech", WORK / "speech.pcm"]
        self.lines = []
        self.sound = []
        self.started = now()
        self.process = subprocess.Popen(
            [str(word) for word in words + self.extra], stdin=subprocess.PIPE, stderr=subprocess.PIPE, stdout=subprocess.DEVNULL, bufsize=0, env={**os.environ, **self.env}
        )
        threading.Thread(target=self.read, args=(self.process, self.lines, self.sound), daemon=True).start()

    def read(self, process, lines, sound):
        for raw in process.stderr:
            at, line = now(), raw.decode(errors="replace").strip()
            if line.startswith("lab: w "):
                when, pitch, peak, count = line.split()[2:]
                sound.append((at, float(when), float(pitch), float(peak), int(count) / 96000))
            else:
                lines.append((at, line))
            self.lab.record(f"echo{self.number}", (at, line))

    def pid(self):
        return self.process.pid

    def end(self, number=signal.SIGKILL):
        self.process.send_signal(number)
        self.process.wait()

    def say(self, line):
        self.process.stdin.write(f"{line}\n".encode())

    def after(self, since):
        return itertools.islice(self.lines, bisect.bisect_left(self.lines, since, key=lambda entry: entry[0]), len(self.lines))

    def at(self, text, since=0.0):
        return next((at for at, line in self.after(since) if text in line), None)

    def waves(self, since=0.0, end=1e18, floor=8):
        begin = bisect.bisect_left(self.sound, since - 1, key=lambda entry: entry[0])
        return [
            (when, pitch, peak, span) for _, when, pitch, peak, span in itertools.islice(self.sound, begin, len(self.sound))
            if since <= when + span and when < end and peak >= floor
        ]

    def count(self, text, since=0.0, end=1e18):
        return sum(at < end and text in line for at, line in self.after(since))

    async def until(self, text, since=0.0, limit=30):
        return await until(lambda: self.at(text, since), limit, f"{self.space}: {text}")


async def until(look, limit, label):
    end = now() + limit
    while now() < end:
        if (value := look()) is not None:
            return value
        await asyncio.sleep(0.002)
    print(f"note: timeout: {label}", flush=True)
    return None


class Lab:
    def __init__(self, label, secure=False, processors=None):
        self.label, self.secure, self.processors = label, secure, processors
        self.journal = []
        self.position = 0
        self.file = None
        self.out = open(WORK / "out" / f"{label}.jsonl", "a", buffering=1)
        self.lock = threading.Lock()
        self.echoes = []
        self.identifier = 10
        self.waiting = {}
        self.pushed = []
        self.web = None
        self.confirmed = False
        self.extra = []
        self.cas = ""
        self.http = ""
        self.hosts = []
        self.inner = "http://127.0.0.1:8123"
        self.side, self.prefix = BRIDGE, "198.18"
        self.adapters = ["eth0"]

    def record(self, who, item):
        with self.lock:
            if not self.out.closed:
                self.out.write(json.dumps([who, *item]) + "\n")

    def result(self, journey, **data):
        with self.lock:
            self.out.write(json.dumps(["result", now(), {"journey": journey, **data}]) + "\n")

    def lay(self):
        self.trial = bool(self.secure or self.http)
        for stale in (WORK / "lab", WORK / "config", RUN):
            shutil.rmtree(stale, ignore_errors=True)
        (WORK / "lab").mkdir()
        RUN.mkdir()
        config = WORK / "config"
        shutil.copytree(ROOT / "tools/r9/component", config / "custom_components")
        storage = config / ".storage"
        storage.mkdir()
        for key, version, data in (
            ("onboarding", 4, {"done": ["user", "core_config", "analytics", "integration"]}),
            ("core.network", 1, {"configured_adapters": self.adapters}),
        ):
            (storage / key).write_text(json.dumps({"version": version, "minor_version": 1, "key": key, "data": data}))
        home = f"https://{NAME}:8123" if self.secure else self.inner
        tls = "  ssl_certificate: /lab/tls/server.pem\n  ssl_key: /lab/tls/server.key\n" if self.secure else ""
        (config / "configuration.yaml").write_text(
            "homeassistant:\n  name: Journeys\n  time_zone: UTC\n  unit_system: metric\n  country: CZ\n  language: en\n"
            f"  internal_url: {home}\ndefault_config:\nhttp:\n  server_port: 8123\n{tls}{self.http}journey:\n"
            "logger:\n  default: warning\n  logs:\n    aioesphomeapi.reconnect_logic: debug\n    homeassistant.components.esphome.ffmpeg_proxy: debug\n"
        )
        if self.secure:
            shutil.copytree(WORK / "tls", WORK / "lab/tls")
        shutil.copy(WORK / "speech.mp3", config / "speech.mp3")

    def network(self):
        sh("ip", "link", "add", BRIDGE, "type", "bridge", "forward_delay", "0", "mcast_snooping", "0")
        sh("ip", "addr", "add", "198.18.0.1/16", "dev", BRIDGE)
        sh("ip", "addr", "add", "10.77.0.1/16", "dev", BRIDGE)
        sh("ip", "link", "set", BRIDGE, "up")
        sh("sysctl", "-qw", "net.bridge.bridge-nf-call-iptables=0", check=False, quiet=True)
        sh("iptables", "-I", "FORWARD", "-i", BRIDGE, "-o", BRIDGE, "-j", "ACCEPT")
        hosts = [f"{NAME}:{CORE}", *self.hosts]
        hosts = [word for host in hosts for word in ("--add-host", host)]
        sh("docker", "run", "-d", "--name", "jnet", "--network", "none", *hosts, "--entrypoint", "sleep", IMAGE, "infinity")
        pid = sh("docker", "inspect", "-f", "{{.State.Pid}}", "jnet")
        sh("ip", "link", "add", "vcore", "type", "veth", "peer", "name", "eth0", "netns", pid)
        sh("ip", "link", "set", "vcore", "master", BRIDGE, "up")
        for words in (
            ["ip", "addr", "add", f"{CORE}/16", "brd", "198.18.255.255", "dev", "eth0"],
            ["ip", "addr", "add", "10.77.0.2/16", "dev", "eth0"],
            ["ip", "link", "set", "eth0", "up"],
            ["ip", "route", "add", "default", "via", "198.18.0.1"],
            ["ethtool", "-K", "eth0", "tso", "off", "gso", "off", "gro", "off"],
        ):
            sh("nsenter", "-t", pid, "-n", *words)

    async def open(self, count, binary="agent", voice="synthetic", processors=None, env=None):
        self.lay()
        self.network()
        await self.boot()
        await self.fill(count, binary, voice, env)

    async def boot(self):
        cpus = ["--cpus", str(self.processors)] if self.processors else []
        sh(
            "docker", "run", "-d", "--name", "jcore", "--network", "container:jnet", *cpus,
            "-v", f"{WORK}/config:/config", "-v", f"{WORK}/lab:/lab", "--entrypoint", "sh", IMAGE,
            "-c", "while :; do python3 -m homeassistant -c /config; echo again; done",
        )
        await self.core_ready(0, 240)
        await self.core("""
result = await hass.config_entries.flow.async_init("opendot_test", context={"source": "user"})
await hass.async_block_till_done()
from homeassistant.components.assist_pipeline.pipeline import KEY_ASSIST_PIPELINE, async_create_default_pipeline
store = hass.data[KEY_ASSIST_PIPELINE].pipeline_store
for engine in ("tts.opendot_test_stream_tts", "tts.opendot_test_tts"):
    made = await async_create_default_pipeline(hass, "stt.opendot_test_stt", engine, engine)
    store.async_set_preferred_item(made.id)
return str(result["type"])
""")
        self.token = await self.core("""
from datetime import timedelta
from homeassistant.auth.models import TOKEN_TYPE_LONG_LIVED_ACCESS_TOKEN as LONG
user = await hass.auth.async_create_user("bench", group_ids=["system-admin"])
token = await hass.auth.async_create_refresh_token(user, client_name="page", token_type=LONG, access_token_expiration=timedelta(days=2))
return hass.auth.async_create_access_token(token)
""")

    async def fill(self, count, binary="agent", voice="synthetic", env=None):
        for number in range(1, count + 1):
            echo = Echo(self, number, binary if isinstance(binary, str) else binary(number))
            echo.voice = voice
            echo.env = env(number) if env else {}
            echo.extra = list(self.extra)
            echo.inside("ip", "addr", "add", f"10.77.1.{number}/16", "dev", "wlan0")
            self.echoes.append(echo)
            echo.start()
        for echo in self.echoes:
            if await echo.until("serving") is None:
                raise SystemExit(f"{echo.space} does not serve: {echo.lines}")
            await self.add(echo)
        await asyncio.sleep(2)

    async def add(self, echo):
        echo.entry = await self.core(f"""
flow = hass.config_entries.flow
result = await flow.async_init("esphome", context={{"source": "user"}}, data={{"host": "{echo.address}", "port": 6053}})
if result["type"] != "create_entry":
    result = await flow.async_configure(result["flow_id"], {{"noise_psk": "{echo.key}"}})
return result["result"].entry_id
""")
        mark = now() - 30
        await until(lambda: self.satellite(echo), 30, f"{echo.space}: the satellite entity")
        await asyncio.sleep(0.3)
        echo.known = {entity for entity in await self.available(echo) if not entity.startswith(("select.", "timer_list."))}
        echo.player = next(entity for entity in echo.known if entity.startswith("media_player."))
        echo.assist = next(entity for entity in echo.known if entity.startswith("assist_satellite."))
        return mark

    def satellite(self, echo):
        self.read()
        return next(
            (
                item["t"] for item in self.journal
                if item["k"] == "state" and item["entry"] == echo.entry and item["entity"].startswith("assist_satellite.")
                and item["new"] not in (None, "unavailable")
            ),
            None,
        )

    async def available(self, echo):
        return await self.core(f"""
from homeassistant.helpers import entity_registry
items = entity_registry.async_entries_for_config_entry(entity_registry.async_get(hass), "{echo.entry}")
return [item.entity_id for item in items if (state := hass.states.get(item.entity_id)) and state.state != "unavailable"]
""")

    async def core_ready(self, since, limit=120):
        def look():
            self.read()
            return next((item["t"] for item in self.journal if item["k"] == "homeassistant_started" and item["t"] > since), None)

        found = await until(look, limit, "Home Assistant started")
        if found is None:
            print(sh("docker", "logs", "--tail", "60", "jcore", check=False), flush=True)
            raise SystemExit("Home Assistant did not start")
        return found

    async def core(self, code):
        reader, writer = await asyncio.open_unix_connection(str(WORK / "lab/journey.sock"), limit=1 << 20)
        writer.write(json.dumps(code).encode() + b"\n")
        await writer.drain()
        answer = json.loads(await reader.readline())
        writer.close()
        if "error" in answer:
            raise RuntimeError(answer["error"])
        return answer["ok"]

    def read(self):
        path = WORK / "lab/journal.jsonl"
        if self.file is None:
            if not path.exists():
                return
            self.file = open(path)
            self.partial = ""
        self.partial += self.file.read()
        *lines, self.partial = self.partial.split("\n")
        for line in lines:
            item = json.loads(line)
            self.journal.append(item)
            self.record("core", [item["t"], item])

    def seen(self, kind, since, until=None, **match):
        self.read()
        for item in self.journal:
            if item["k"] == kind and item["t"] >= since and (until is None or item["t"] < until):
                if all(item.get(key) == value for key, value in match.items()):
                    return item["t"]
        return None

    def back(self, echo, since):
        self.read()
        times = {}
        for item in self.journal:
            if item["t"] < since or item["k"] != "state" or item["entity"] not in echo.known:
                continue
            if item["new"] in (None, "unavailable"):
                times.pop(item["entity"], None)
            elif item["entity"] not in times:
                times[item["entity"]] = item["t"]
        return max(times.values()) if len(times) == len(echo.known) else None

    def lost(self, echo, since):
        self.read()
        return next(
            (
                item["t"] for item in self.journal
                if item["t"] >= since and item["k"] == "state" and item["entity"] == echo.player and item["new"] == "unavailable"
            ),
            None,
        )

    async def page(self):
        self.http = aiohttp.ClientSession()
        scheme = "wss" if self.secure else "ws"
        self.web = await self.http.ws_connect(f"{scheme}://{CORE}:8123/api/websocket", ssl=False, max_msg_size=0)
        await self.web.receive_json()
        await self.web.send_json({"type": "auth", "access_token": self.token})
        answer = await self.web.receive_json()
        assert answer["type"] == "auth_ok", answer
        self.listener = asyncio.create_task(self.listen())
        await self.ask(type="subscribe_events", event_type="state_changed")
        if self.trial and not self.confirmed:
            self.confirmed = True
            _, item = await self.ask(type="http/config/promote")
            assert item.get("success"), item

    async def listen(self):
        async for message in self.web:
            data = json.loads(message.data)
            for item in data if isinstance(data, list) else [data]:
                if item["type"] == "event":
                    changed = item["event"]["data"]
                    self.pushed.append((now(), changed["entity_id"], changed["new_state"]))
                elif item["id"] in self.waiting:
                    self.waiting.pop(item["id"]).set_result((now(), item))

    def post(self, **message):
        self.identifier += 1
        answer = asyncio.get_running_loop().create_future()
        self.waiting[self.identifier] = answer
        return answer, self.web.send_json({"id": self.identifier, **message})

    async def ask(self, **message):
        if self.web.closed or self.listener.done():
            print("note: the page's connection closed:", self.web.close_code, self.listener, flush=True)
            await self.http.close()
            self.waiting.clear()
            await self.page()
        answer, sending = self.post(**message)
        await sending
        at, item = await answer
        if not item.get("success"):
            print("note: refused:", message.get("service", message["type"]), item.get("error"), flush=True)
        return at, item

    async def forget(self):
        await self.ask(type="call_service", domain="tts", service="clear_cache", service_data={})

    async def call(self, domain, service, entity, **data):
        return await self.ask(
            type="call_service", domain=domain, service=service, service_data=data, target={"entity_id": entity}
        )

    def shown(self, entity, since, test):
        for at, name, state in reversed(self.pushed):
            if at < since:
                return None
            if name == entity and state and test(state):
                found = at
                for at, name, state in self.pushed:
                    if at >= since and name == entity and state and test(state):
                        return at
                return found
        return None

    async def close(self):
        if self.web:
            await self.web.close()
            await self.http.close()
        self.read()
        for echo in self.echoes:
            if echo.process and echo.process.poll() is None:
                echo.end()
        (WORK / "out" / f"{self.label}-core.log").write_text(
            subprocess.run(["docker", "logs", "jcore"], capture_output=True, text=True).stderr[-200000:]
        )
        sh("docker", "rm", "-f", "jcore", "jnet", check=False)
        for echo in self.echoes:
            sh("ip", "netns", "del", echo.space, check=False)
        sh("ip", "link", "del", BRIDGE, check=False)
        if self.side != BRIDGE:
            sh("ip", "link", "del", self.side, check=False)
        self.out.close()


def prepare():
    (WORK / "out").mkdir(parents=True, exist_ok=True)
    tls = WORK / "tls"
    if tls.exists():
        return
    tls.mkdir()
    (tls / "ca.cnf").write_text(
        "[req]\ndistinguished_name=dn\nx509_extensions=v3\nprompt=no\n[dn]\nCN=Journeys CA\n[v3]\n"
        "basicConstraints=critical,CA:true\nkeyUsage=critical,keyCertSign,cRLSign\nsubjectKeyIdentifier=hash\n"
    )
    (tls / "server.cnf").write_text(
        f"basicConstraints=critical,CA:false\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=serverAuth\n"
        f"subjectAltName=DNS:{NAME}\nsubjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid\n"
    )
    curve = ["-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes"]
    sh("openssl", "req", "-x509", *curve, "-days", "30", "-keyout", tls / "ca.key", "-out", tls / "ca.pem", "-config", tls / "ca.cnf")
    sh("openssl", "req", "-new", *curve, "-keyout", tls / "server.key", "-out", tls / "server.csr", "-subj", f"/CN={NAME}")
    sh(
        "openssl", "x509", "-req", "-in", tls / "server.csr", "-CA", tls / "ca.pem", "-CAkey", tls / "ca.key",
        "-CAcreateserial", "-days", "30", "-extfile", tls / "server.cnf", "-out", tls / "server.pem",
    )
