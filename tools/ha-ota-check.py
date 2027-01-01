import asyncio
import contextlib
import fcntl
import functools
import hashlib
import inspect
import json
import logging
import os
import pathlib
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
from datetime import timedelta
from types import SimpleNamespace
from uuid import uuid4

import aiohttp
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey

from ha_boot_check import exercise, exercise_ssh
from ha_nand_check import exercise as nand_exercise
from ha_ubi_update import exercise as ubi_update_exercise
from ha_ubi_ssh import exercise as ubi_ssh_exercise, exercise_rounds as ubi_ssh_rounds_exercise
from homeassistant import bootstrap, runner
from homeassistant.auth.const import GROUP_ID_ADMIN, GROUP_ID_USER
from homeassistant.components import conversation
from homeassistant.components.homeassistant.exposed_entities import (
    async_expose_entity,
    async_should_expose,
)
from homeassistant.const import __version__
from homeassistant.core import Context
from homeassistant.exceptions import HomeAssistantError, Unauthorized
from homeassistant.helpers import entity_registry as er, issue_registry as ir, label_registry as lr
from homeassistant.helpers.chat_session import async_get_chat_session
from homeassistant.util import dt as dt_util

CONFIGURATION = """\
homeassistant:
  name: OTA test
  time_zone: UTC
  unit_system: metric
  country: CZ
  language: en
http:
  server_host: 127.0.0.1
  server_port: 8123
conversation:
repairs:
script:
  update_by_voice:
    alias: Kitchen refresh
    sequence:
      - action: update.install
        target:
          entity_id: update.one
automation:
  - alias: Update by event
    triggers:
      - trigger: event
        event_type: ota_test
    actions:
      - action: update.install
        target:
          entity_id: update.one
logger:
  default: warning
"""
BUILDS = ["1.0:good", "1.1:good", "1.2:good", "sick:unhealthy", "crash:crashing"]
ONE = "update.one"
TWO = "update.two"
REQUEST = "sensor.one_last_request"
ROUNDS = 50
FORMER_SETTLE_TIME = 10
MUTATIONS = ("install", "rollback", "abandon", "allow-retry")
APPROVALS = pathlib.Path("/approvals")
REFUSED = pathlib.Path("/refused")
UNAPPROVED = {"foreign": "1.1", "unsigned": "1.1", "mispaired": "1.0"}
VOLUMES = {"a": ("9-system_a", "7-boot_a"), "b": ("10-system_b", "8-boot_b")}
POINTS = ["system 0", "system 3000000", "fit 0", "fit 5000000", "readback 0"]
MAX_RESIDENT_KB = 8192

checks = 0
blocked = []


class Blocked(logging.Handler):
    def emit(self, record):
        text = record.getMessage()
        if "blocking call" in text:
            blocked.append(text.splitlines()[0])


def check(condition, message):
    global checks
    if not condition:
        raise SystemExit(f"FAIL: {message}")
    checks += 1
    print(f"ok: {message}", flush=True)


def check_isolation():
    routes = pathlib.Path("/proc/net/route").read_text().splitlines()[1:]
    interfaces = [name for _, name in socket.if_nameindex()]
    check(not routes and interfaces == ["lo"], "the container has no network besides loopback")


class Lab:
    def __init__(self, root):
        self.root = pathlib.Path(root)
        self.state = self.root / "state"
        self.boards = self.root / "boards"
        self.config = self.root / "config"
        self.socket = self.config / "opendot_ota" / "control.sock"
        self.processes = {}

    def prepare(self, real=False):
        self.state.mkdir()
        self.boards.mkdir()
        self.socket.parent.mkdir(parents=True)
        shutil.copytree("/integration", self.config / "custom_components")
        (self.config / "configuration.yaml").write_text(CONFIGURATION)
        key = subprocess.run(
            ["/controller", "init", self.state], check=True, capture_output=True, text=True
        ).stdout.strip()
        if real:
            shutil.copytree(APPROVALS / "first" / "builds", self.state / "builds")
            create = ["create-approved", APPROVALS / "first" / "approved",
                      (APPROVALS / "approver.pub").read_text().strip(), APPROVALS / "first" / "builds",
                      self.root, key, "1.0", "one", BUILDS[0]]
        else:
            create = ["create", self.root, key, "1.1", "one,two", *BUILDS]
        registry = subprocess.run(
            ["/simulator", *create], check=True, capture_output=True, text=True
        ).stdout
        if not real:
            (self.root / "builds").rename(self.state / "builds")
            shutil.copy(self.root / "approved", self.state / "approved")
        (self.state / "registry").write_text(registry)

    def add_builds(self):
        line = next(l for l in self.approval("second").decode().splitlines() if l.startswith("build 1.1 "))
        fit = line.split()[3]
        for file in (APPROVALS / "second" / "builds").iterdir():
            if not (self.state / "builds" / file.name).exists():
                shutil.copy(file, self.state / "builds")
        with (self.root / "one" / "behaviours").open("a") as file:
            file.write(f"{fit} good\n")
        header, first, device = (self.state / "registry").read_text().splitlines()
        *fields, _, _ = device.split()
        device = " ".join([*fields, "1.1", "1.0,1.1"])
        registry = self.with_unapproved("\n".join([header, first, line, device]))
        (self.state / "registry").write_text(registry)

    def approval(self, name):
        return (APPROVALS / name / "approved").read_bytes()

    def signed_by_controller(self):
        body = self.approval("second").rpartition(b"signature ")[0]
        seed = bytes.fromhex((self.state / "controller.key").read_text().strip())
        signature = Ed25519PrivateKey.from_private_bytes(seed).sign(b"opendot approved builds 1\0" + body)
        return body + f"signature {signature.hex()}\n".encode()

    def carry(self, approval):
        new = self.state / "approved.new"
        new.write_bytes(approval)
        new.rename(self.state / "approved")

    def held(self):
        return (self.root / "one" / "approved").read_bytes()

    def untouched(self):
        slots = [(self.pair(s), self.written(s)) for s in "ab"]
        return self.held(), self.records(), slots, self.attempts()

    def swap_fits(self, one, other):
        store = self.state / "builds"
        a, b, aside = store / f"{one}.itb", store / f"{other}.itb", store / "aside"
        for source, destination in ((a, aside), (b, a), (aside, b)):
            source.rename(destination)

    def with_unapproved(self, registry):
        header, *lines, device = registry.splitlines()
        systems = {line.split()[1]: line.split()[4:] for line in lines}
        for version, system in UNAPPROVED.items():
            fit = (REFUSED / f"{version}.itb").read_bytes()
            digest = hashlib.sha256(fit).hexdigest()
            (self.state / "builds" / f"{digest}.itb").write_bytes(fit)
            lines.append(" ".join(["build", version, str(len(fit)), digest, *systems[system]]))
            device += f",{version}"
        return "\n".join([header, *lines, device, ""])

    def start(self, name):
        if name == "controller":
            command = ["/controller", "serve", self.state, self.socket, "--simulation",
                       "--idle-ms", "300", "--step-ms", "50", "--link-timeout-ms", "3000",
                       "--prepare-limit-ms", "30000"]
        else:
            command = ["/simulator", "run", self.root, name, "/supervisor", self.boards]
        self.processes[name] = subprocess.Popen(command)

    def kill(self, name):
        process = self.processes.pop(name)
        process.send_signal(signal.SIGKILL)
        process.wait()

    def fault(self, name, text):
        self.replace(name, "fault", text)

    async def lost_power(self, name):
        process = self.processes.pop(name)
        async with asyncio.timeout(40):
            while process.poll() is None:
                await asyncio.sleep(0.02)

    @contextlib.contextmanager
    def locked(self, name):
        directory = os.open(self.root / name, os.O_RDONLY)
        try:
            fcntl.flock(directory, fcntl.LOCK_EX)
            yield
        finally:
            os.close(directory)

    def replace(self, name, file, text):
        path = self.root / name / file
        staged = path.with_suffix(".staged")
        staged.write_text(text)
        with self.locked(name):
            staged.rename(path)

    def record_faults(self, name, text):
        self.replace(name, "record-faults", text)

    def conditions(self, name, **changes):
        changes = {key.replace("_", "-"): value for key, value in changes.items()}
        lines = (self.root / name / "conditions").read_text().splitlines()
        pairs = dict(line.split(" ") for line in lines)
        if changes.keys() - pairs.keys():
            raise SystemExit(f"FAIL: unknown conditions {changes}")
        self.replace(name, "conditions", "".join(f"{k} {v}\n" for k, v in (pairs | changes).items()))

    def record_faults_left(self, name):
        return (self.root / name / "record-faults").read_text()

    def supervisor_fault(self, name, text):
        self.replace(name, "supervisor-fault", text)

    def supervisor_fault_left(self, name):
        return (self.root / name / "supervisor-fault").read_text()

    def trials(self, name):
        path = self.root / name / "trials"
        return path.read_text().splitlines() if path.exists() else []

    def boots(self, name):
        return int((self.root / name / "boots").read_text() or 0)

    def heal(self, name):
        with self.locked(name):
            (self.root / name / "fault").unlink(missing_ok=True)

    def stalled(self, name):
        mark = self.root / name / "stalled"
        until = time.monotonic() + 40
        while not mark.exists():
            if time.monotonic() > until:
                raise SystemExit("FAIL: timeout: the simulated device stops at the fault")
            time.sleep(0.02)
        mark.unlink()

    def serving(self):
        while not self.socket.exists():
            time.sleep(0.05)

    def flip_volume_byte(self, slot, part):
        path = self.root / "one" / "volumes" / VOLUMES[slot][part]
        with path.open("r+b") as file:
            file.seek(-1, 2)
            last, = file.read(1)
            file.seek(-1, 2)
            file.write(bytes([last ^ 1]))

    def damage_committed_fit(self):
        if "one" in self.processes:
            raise RuntimeError("stop the simulator before changing its FIT")
        path = self.root / "one" / "volumes" / VOLUMES["b"][1]
        with path.open("r+b") as fit:
            first, = fit.read(1)
            fit.seek(0)
            fit.write(bytes([first ^ 1]))

    def storage(self, name):
        root = self.root / name
        paths = [root / "cache" / f"leb-{n:02}" for n in range(20)]
        paths.extend(root / "volumes" / name for pair in VOLUMES.values() for name in pair)
        return [(p.name, p.stat().st_mtime_ns, hashlib.sha256(p.read_bytes()).digest()) for p in paths]

    def pair(self, slot):
        digests = []
        for volume in VOLUMES[slot]:
            with (self.root / "one" / "volumes" / volume).open("rb") as file:
                digests.append(hashlib.file_digest(file, "sha256").hexdigest())
        return tuple(digests)

    def written(self, slot):
        stats = [(self.root / "one" / "volumes" / v).stat() for v in VOLUMES[slot]]
        return [(s.st_size, s.st_mtime_ns) for s in stats]

    def records(self):
        files = sorted(f for f in (self.root / "one" / "cache").rglob("*") if f.is_file())
        return [(f.name, f.stat().st_mtime_ns, f.read_bytes()) for f in files]

    def running(self, name):
        return self.processes[name].poll() is None

    def resident_kb(self, name):
        status = pathlib.Path(f"/proc/{self.processes[name].pid}/status").read_text()
        return int(next(l for l in status.splitlines() if l.startswith("VmHWM")).split()[1])

    def attempts(self):
        lines = (self.state / "ledger").read_text().splitlines()
        return [line for line in lines if line.startswith(("started", "committed", "failed", "retry", "not-started"))]

    def committed(self):
        return sum(line.startswith("committed") for line in self.attempts())

    def close(self):
        for name in list(self.processes):
            self.kill(name)


class Aside:
    def __init__(self, lab):
        self.lab = lab
        self.socket = lab.socket
        self.config = lab.config

    def __getattr__(self, name):
        method = getattr(self.lab, name)
        if inspect.iscoroutinefunction(method):
            return method
        return functools.partial(asyncio.to_thread, method)


class Proxy:
    def __init__(self, lab):
        self.front = lab.socket
        self.back = lab.socket.with_name("real.sock")
        self.drop = 0
        self.mute = None
        self.forget = False
        self.hold = None
        self.held = False
        self.seen = []
        self.received = []
        self.looked = []

    async def __aenter__(self):
        await asyncio.to_thread(self.front.rename, self.back)
        self.server = await asyncio.start_unix_server(self.serve, self.front)
        return self

    async def __aexit__(self, *_):
        self.server.close()
        await asyncio.to_thread(self.front.unlink, missing_ok=True)
        await asyncio.to_thread(self.back.rename, self.front)

    async def serve(self, reader, writer):
        line = await reader.readline()
        operation = line.split()[0].decode()
        if operation in MUTATIONS:
            self.received.append(line)
        if operation == "result":
            self.looked.append(line)
        if self.hold and operation == "result":
            self.held = True
            await self.hold.wait()
        if self.forget and operation == "result":
            writer.write(b'{"ok":true,"state":"unknown","error":null}\n')
            writer.close()
            return
        if self.mute == "before" or (self.mute and operation not in ("install", "rollback")):
            writer.close()
            return
        there, back = await asyncio.open_unix_connection(self.back)
        back.write(line)
        answer = await there.readline()
        back.close()
        if operation in ("install", "rollback"):
            self.seen.append((line, answer))
            if self.drop or self.mute:
                self.drop = max(0, self.drop - 1)
                answer = b""
        writer.write(answer)
        writer.close()


async def settled(condition):
    answer = condition()
    return await answer if inspect.isawaitable(answer) else answer


class Home:
    def __init__(self, lab):
        self.lab = lab

    async def start(self):
        self.hass = await bootstrap.async_setup_hass(
            runner.RuntimeConfig(config_dir=str(self.lab.config), skip_pip=True)
        )
        check(self.hass is not None and not self.hass.config.recovery_mode, "Home Assistant is set up")
        await self.hass.async_start()
        await self.hass.async_block_till_done()
        auth = self.hass.auth
        users = {user.name: user for user in await auth.async_get_users()}
        self.admin = users.get("Operator") or await auth.async_create_user(
            "Operator", group_ids=[GROUP_ID_ADMIN]
        )
        self.guest = users.get("Guest") or await auth.async_create_user(
            "Guest", group_ids=[GROUP_ID_USER]
        )

    async def stop(self):
        await self.hass.async_stop(force=True)

    async def add_entry(self):
        flow = self.hass.config_entries.flow
        form = await flow.async_init("opendot_ota", context={"source": "user"})
        check(form["type"] == "form" and not form["data_schema"], "the config flow asks for no path")
        return await flow.async_configure(form["flow_id"], {})

    async def refresh(self):
        await self.hass.config_entries.async_entries("opendot_ota")[0].runtime_data.async_refresh()

    def state(self, entity=ONE):
        return self.hass.states.get(entity)

    async def call(self, service, entity=ONE, user="admin", **data):
        domain = "update" if service == "install" else "opendot_ota"
        user_id = getattr(self, user).id if user else None
        await self.hass.services.async_call(
            domain, service, {"entity_id": entity, **data}, blocking=True,
            context=Context(user_id=user_id),
        )

    async def refused(self, key, service, entity=ONE, user="admin", **data):
        before = await self.lab.attempts()
        try:
            await self.call(service, entity, user, **data)
        except Unauthorized:
            got = "unauthorized"
        except HomeAssistantError as err:
            got = err.translation_key
        else:
            got = "accepted"
        check(got == key, f"{service} {data or ''} by {user or 'nobody'} is refused: {key} (got {got})")
        check(await self.lab.attempts() == before, "and no attempt was added or changed")

    async def fails(self, key, service, entity=ONE, **data):
        try:
            await self.call(service, entity, **data)
        except HomeAssistantError as err:
            check(err.translation_key == key, f"{service} {data} fails with {key} (got {err.translation_key})")
            check("{" not in str(err) and len(str(err)) > 12, f"the operator reads: {err}")
            if key == "rollback_not_started":
                check("reinstall the approved version" in str(err) and "local recovery" in str(err),
                      "the refusal explains both recovery options")
            if key == "device_undecided":
                check("recovery options before restarting" in str(err),
                      "the error does not promise automatic repair on reboot")
        else:
            raise SystemExit(f"FAIL: {service} {data} did not fail with {key}")

    async def until(self, condition, message, seconds=40):
        try:
            async with asyncio.timeout(seconds):
                while not await settled(condition):
                    await asyncio.sleep(0.05)
        except TimeoutError:
            state = self.state()
            raise SystemExit(f"FAIL: timeout: {message}: {state and state.as_dict()}") from None
        check(True, message)

    def issues(self):
        registry = ir.async_get(self.hass)
        return sorted(
            (issue.translation_key, issue.translation_placeholders["request"])
            for issue in registry.issues.values()
            if issue.domain == "opendot_ota"
            and issue.translation_key in ("request_not_sent", "outcome_unknown")
        )

    def reports(self, state, *issues):
        shown = getattr(self.state(REQUEST), "state", None)
        check(shown == state and self.issues() == sorted(issues),
              f"the error state is {state} with the reports {list(issues)} (got {shown}, {self.issues()})")

    def other(self):
        return "1.1" if self.state().attributes["installed_version"] == "1.2" else "1.2"

    def runs(self, version, entity=ONE):
        state = self.state(entity)
        a = state.attributes
        right = a["installed_version"] == version and a["committed"] is True and not a["in_progress"]
        check(right, f"{entity} runs committed {version} in slot {a['slot']}")


@contextlib.asynccontextmanager
async def signed_in(home):
    auth = home.hass.auth
    refresh = await auth.async_create_refresh_token(home.admin, "http://127.0.0.1:8123/")
    access = auth.async_create_access_token(refresh)
    headers = {"Authorization": f"Bearer {access}"}
    async with aiohttp.ClientSession(headers=headers) as session:
        yield session, access
    auth.async_remove_refresh_token(refresh)


async def acknowledge(home, issue_id):
    fix = "http://127.0.0.1:8123/api/repairs/issues/fix"
    async with signed_in(home) as (session, _):
        async with session.post(fix, json={"handler": "opendot_ota", "issue_id": issue_id}) as answer:
            form = await answer.json()
        async with session.post(f"{fix}/{form['flow_id']}", json={}) as answer:
            done = await answer.json()
    check(form["step_id"] == "confirm" and done["type"] == "create_entry", "the operator closes the report in Repairs")


def unknown_issues(home):
    return [
        issue for issue in ir.async_get(home.hass).issues.values()
        if issue.domain == "opendot_ota" and issue.translation_key == "outcome_unknown"
    ]


async def close_in_repairs(home, issue):
    listed, = await websocket(home, {"type": "repairs/list_issues"})
    shown = [i for i in listed["result"]["issues"] if i["issue_id"] == issue.issue_id]
    check(len(shown) == 1 and shown[0]["is_fixable"], "Repairs offers to close the report of the unknown result")
    await acknowledge(home, issue.issue_id)


async def asked_after_former_limit(home):
    former = timedelta(seconds=FORMER_SETTLE_TIME)
    created = max(issue.created for issue in unknown_issues(home))
    await asyncio.sleep(max((former - (dt_util.utcnow() - created)).total_seconds(), 0) + 1)
    await home.refresh()
    check(dt_util.utcnow() - created > former, f"the controller was asked again after the former {FORMER_SETTLE_TIME} s limit")


async def websocket(home, *messages):
    answers = []
    async with signed_in(home) as (session, access):
        async with session.ws_connect("http://127.0.0.1:8123/api/websocket") as ws:
            await ws.receive_json()
            await ws.send_json({"type": "auth", "access_token": access})
            check((await ws.receive_json())["type"] == "auth_ok", "an administrator signs in over the websocket")
            for number, message in enumerate(messages, 1):
                await ws.send_json({"id": number, **message})
                answers.append(await ws.receive_json())
    return answers


async def background(coroutine):
    task = asyncio.create_task(coroutine)
    await asyncio.sleep(0)
    return task


async def selection(home):
    lab = home.lab
    for version in ["9.9", "../1.1", "/etc/passwd", "1.1;reboot", "1.1 1.2", "1.1\nstatus"]:
        key = "malformed" if any(c.isspace() for c in version) else "unknown_build"
        await home.refused(key, "install", version=version)
    await home.refused("already_running", "install", version="1.0")
    await home.refused("nothing_to_roll_back_to", "rollback")
    await home.refused("not_failed", "allow_retry", version="1.1")
    await home.refused("not_in_trial", "abandon")
    await home.refused("unauthorized", "install", user="guest")
    await home.refused("unauthorized", "rollback", user="guest")
    for service, data in (("install", {}), ("rollback", {}), ("abandon", {}), ("allow_retry", {"version": "1.1"})):
        await home.refused("operator_only", service, user=None, **data)
    services = home.hass.services.async_services()["opendot_ota"]
    check(set(services) == {"rollback", "allow_retry", "abandon"}, "there is no service to commit or confirm")
    check(not await lab.attempts(), "no refusal reached the ledger")


async def voice(home):
    hass = home.hass
    assistants = ("conversation", "cloud.alexa", "cloud.google_assistant")
    check(not any(async_should_expose(hass, a, ONE) for a in assistants), "no assistant sees the entity by default")
    async_expose_entity(hass, "conversation", "script.update_by_voice", True)
    await hass.async_block_till_done()
    calls = []
    remove = hass.bus.async_listen("call_service", lambda e: calls.append(e.data["service"]))
    for text in ("run Kitchen refresh", "update one", "install the update on one", "turn on one"):
        await conversation.async_converse(
            hass, text, None, Context(user_id=home.admin.id), language="en"
        )
        await hass.async_block_till_done()
    remove()
    check("install" in calls, "the voice command really started the exposed script")
    check(not await home.lab.attempts() and not home.state().attributes["in_progress"], "voice starts no update")
    with async_get_chat_session(hass, context=Context(user_id=home.admin.id)):
        for service, data in (("install", {}), ("rollback", {}), ("abandon", {}), ("allow_retry", {"version": "1.1"})):
            await home.refused("operator_only", service, **data)
    try:
        await hass.services.async_call(
            "script", "update_by_voice", {}, blocking=True, context=Context(user_id=home.admin.id)
        )
    except HomeAssistantError as err:
        check(err.translation_key == "operator_only", "a script run by an administrator is refused")
    else:
        raise SystemExit("FAIL: a script started an update")
    hass.bus.async_fire("ota_test", context=Context(user_id=home.admin.id))
    await hass.async_block_till_done()
    check(not await home.lab.attempts(), "an automation starts no update")
    async_expose_entity(hass, "conversation", ONE, True)
    await home.refused("exposed_to_assistant", "install")
    async_expose_entity(hass, "conversation", ONE, False)


async def normal_use(home):
    target = {"entity_id": ONE}
    a, b = await websocket(
        home,
        {"type": "call_service", "domain": "update", "service": "install", "target": target},
        {"type": "execute_script", "sequence": [{"action": "opendot_ota.rollback", "target": target}]},
    )
    check(a["success"], "the Install button's websocket call updates the device")
    check(b["success"], f"the rollback from the developer tools works {b.get('error', '')}")
    home.runs("1.0")
    attributes = home.state().attributes
    check(home.state().state == "on" and attributes["latest_version"] == "1.1", "the offer is still shown")
    check(attributes["rollback_version"] == "1.1", "the entity names what a rollback would start")
    check(attributes["evidence"] == "simulated", "the entity says that the device is simulated")


async def concurrency(home):
    await home.lab.fault("one", "lose-request statement 100000")
    first = await background(home.call("install", version="1.1"))
    await home.until(lambda: home.state().attributes["in_progress"], "the entity shows the job")
    check(home.state().attributes["job_phase"] == "preparing", "the phase is preparing")
    await home.refused("update_in_progress", "install", version="1.1")
    await home.refused("busy", "rollback")
    await home.call("install", TWO, version="1.2")
    home.runs("1.2", TWO)
    await home.lab.heal("one")
    await first
    home.runs("1.1")
    before = len(await home.lab.attempts())
    together = await asyncio.gather(
        *(home.call("install", version="1.2") for _ in range(4)), return_exceptions=True
    )
    keys = sorted(getattr(r, "translation_key", "done") for r in together)
    check(keys.count("done") == 1 and len(await home.lab.attempts()) == before + 1,
          f"of four simultaneous installs one runs: {keys}")
    home.runs("1.2")


async def lost_answers(home):
    async with Proxy(home.lab) as proxy:
        before = len(await home.lab.attempts())
        proxy.drop = 2
        await home.call("rollback")
        request = proxy.seen[0][0].split()[1]
        check(len(proxy.seen) == 1 and proxy.drop == 1, "a lost answer does not send the request again")
        check(proxy.looked and {line.split()[1] for line in proxy.looked} == {request},
              "the result of the same request is asked for instead")
        check(len(await home.lab.attempts()) == before + 1, "and the controller runs it once")
        home.runs("1.1")
        proxy.seen.clear()
        proxy.looked.clear()
        proxy.drop = 5
        before = len(await home.lab.attempts())
        await home.call("install", version="1.2")
        request = proxy.seen[0][0].split()[1]
        check(len(proxy.seen) == 1 and proxy.drop == 4 and len(await home.lab.attempts()) == before + 1
              and proxy.looked and {line.split()[1] for line in proxy.looked} == {request},
              "an update whose answer was lost is found again by its request and runs once")
        proxy.drop = 0
        home.runs("1.2")
        home.reports("ok")
    await home.lab.fault("one", "lose-reply try 1")
    await home.call("rollback")
    home.runs("1.1")
    await home.lab.fault("one", "lose-reply confirm 1")
    await home.call("rollback")
    home.runs("1.2")
    before = await home.lab.attempts()
    for kind in ("lose-request", "lose-reply"):
        await home.lab.fault("one", f"{kind} install 1")
        await home.fails("transfer_unknown", "install", version="1.1")
        attrs = home.state().attributes
        check(attrs["last_error"] == "transfer_unknown" and
              "could not confirm the transfer of 1.1" in attrs["release_summary"] and
              "did not request a trial boot or retry" in attrs["release_summary"],
              "the entity explains the uncertain transfer and keeps the error code")
        home.runs("1.2")
        home.reports("ok")
    check(await home.lab.attempts() == before, "an install without its answer is not tried")
    await home.refused("nothing_to_roll_back_to", "rollback")
    for version in ("1.1", "1.2"):
        await home.call("install", version=version)
        home.runs(version)


async def late_fallback(home):
    lab = home.lab
    await home.call("install", version="1.1")
    home.runs("1.1")
    check(home.state().attributes["slot"] == "b" and await lab.committed() == 1,
          "the first device committed the offered version in B")
    kept = await lab.pair("a")
    await lab.fault("two", "lose-request statement 100000")
    before = await lab.storage("two")
    waiting = await background(home.fails("build_failed", "install", TWO, version="1.1"))
    await home.until(lambda: home.state(TWO).attributes["job_phase"] == "preparing",
                     "the same version is queued on the second device")
    await lab.kill("one")
    await lab.damage_committed_fit()
    damaged = await lab.storage("one")
    await lab.start("one")
    await home.until(lambda: home.state().attributes.get("boot_reason") == "fallback",
                     "the first device falls back after the commit")
    first = home.state().attributes
    check(first["slot"] == "a" and first["installed_version"] == "1.0"
          and first["reverted"] and not first["committed"] and not first["record_undecided"],
          "the fallback runs A while the agreed record still names B")
    check(all(home.state(entity).attributes["blocked_versions"] == ["1.1"] for entity in (ONE, TWO)),
          "both entities show the block on the first observation")
    await lab.heal("two")
    await waiting
    home.runs("1.0", TWO)
    check(await lab.storage("two") == before and not await lab.trials("two"),
          "the queued request wrote neither volume nor record and started no trial")
    check(await lab.pair("a") == kept and await lab.storage("one") == damaged,
          "the fallback did not repair, adopt or rewrite either slot")
    check(len(await lab.attempts()) == 1 and (await lab.attempts())[0].startswith("failed "),
          "the existing attempt is recorded as failed")
    for entity in (ONE, TWO):
        await home.refused("build_failed", "install", entity, version="1.1")
        await home.refused("build_failed", "install", entity)
    await home.refused("unauthorized", "allow_retry", user="guest", version="1.1")
    await lab.kill("controller")
    await home.until(lambda: home.state().state == "unavailable", "the controller stops")
    await lab.start("controller")
    await home.until(lambda: home.state().state != "unavailable" and home.state().attributes.get("reverted")
                     and all(home.state(entity).attributes.get("reachable") for entity in (ONE, TWO)),
                     "the controller reloads the failure after restart", 90)
    for entity in (ONE, TWO):
        attrs = home.state(entity).attributes
        summary = attrs["release_summary"]
        check(attrs["blocked_versions"] == ["1.1"] and "1.1 is blocked" in summary
              and "failed a trial" not in summary, f"{entity} describes the block accurately")
        check(attrs["recovery_required"] is (entity == ONE),
              f"{entity} distinguishes a local fallback from a shared block")
    check("after its commit" in home.state().attributes["release_summary"],
          "the affected entity distinguishes a late fallback from a trial failure")
    await home.call("allow_retry", version="1.1")
    check(all(not home.state(entity).attributes["blocked_versions"] for entity in (ONE, TWO)),
          "operator permission lifts the block on both devices")
    check(await lab.storage("one") == damaged and await lab.storage("two") == before
          and len(await lab.attempts()) == 1 and (await lab.attempts())[0].startswith("retry-allowed "),
          "permission changes the ledger only")
    await home.fails("device_not_committed", "install", version="1.1")
    check(home.state().attributes["recovery_required"]
          and "manual recovery" in home.state().attributes["release_summary"]
          and await lab.storage("one") == damaged,
          "the fallback still requires manual recovery after permission and a new request")
    await home.call("install", TWO, version="1.1")
    home.runs("1.1", TWO)
    check(len(await lab.attempts()) == 2 and await lab.committed() == 1
          and await lab.storage("one") == damaged, "only the healthy device committed the retry")
    home.reports("ok")
    healthy = await lab.storage("two")
    boots = await lab.boots("two")
    await lab.record_faults("two", "statement 100000 1 read-fails\n")
    await home.until(lambda: home.state(TWO).attributes["record_undecided"],
                     "one record copy on the healthy device becomes unreadable")
    check(home.state(TWO).attributes["recovery_required"] is False,
          "an undecided record alone does not imply a fallback")
    await home.fails("device_undecided", "install", TWO, version="1.2")
    await lab.record_faults("two", "")
    await home.until(lambda: home.state(TWO).attributes["committed"],
                     "a fresh observation confirms both copies when the read error clears")
    check(await lab.storage("two") == healthy and await lab.boots("two") == boots
          and len(await lab.attempts()) == 2, "the transient read error caused no writes, boots or trials")


async def failures(home):
    lab = home.lab
    for version in ("sick", "crash"):
        committed = await lab.committed()
        await home.fails("trial_failed", "install", version=version)
        await home.until(lambda: home.state().attributes["installed_version"] == "1.2",
                         "the device is back in its committed build")
        home.runs("1.2")
        attributes = home.state().attributes
        check(attributes["last_error"] == "trial_failed" and version in attributes["release_summary"],
              f"the entity shows the failure: {attributes['release_summary']}")
        check(await lab.committed() == committed, "nothing was committed")
        await home.refused("build_failed", "install", version=version)
        await home.refused("build_failed", "install", TWO, version=version)
    check(home.state().attributes["blocked_versions"] == ["sick", "crash"], "both builds are shown as blocked")
    await home.refused("unauthorized", "allow_retry", user="guest", version="sick")
    await home.call("allow_retry", version="sick")
    check(home.state().attributes["blocked_versions"] == ["crash"], "a retry is allowed for one build")
    await home.fails("trial_failed", "install", version="sick")

    committed = await lab.committed()
    await lab.fault("one", "lose-request confirm 100000")
    await home.fails("trial_failed", "install", version="1.1")
    check(await lab.committed() == committed, "a healthy, reachable trial without the signed confirmation is not committed")
    await lab.heal("one")
    await home.until(lambda: home.state().attributes["installed_version"] == "1.2", "it fell back")
    home.runs("1.2")
    await home.call("allow_retry", version="1.1")

    await lab.kill("one")
    await home.fails("device_silent", "install", version="1.1")
    check(home.state().attributes["reachable"] is False, "a silent device is shown as such")
    await lab.start("one")
    await home.until(lambda: home.state().attributes["reachable"], "the device is back")

    await lab.fault("one", "lose-request confirm 100000")
    waiting = await background(home.fails("abandoned", "install", version="1.1"))
    await home.until(lambda: home.state().attributes["job_phase"] == "trial", "a trial is shown")
    await lab.kill("one")
    await home.refused("busy", "rollback")
    await home.call("abandon")
    await waiting
    await home.until(lambda: not home.state().attributes["reachable"], "the abandoned device is shown as silent")
    summary = home.state().attributes["release_summary"]
    check(home.state().attributes["last_error"] == "abandoned"
          and summary.startswith("Simulated device. Last install of 1.1 was abandoned.")
          and summary.endswith("The device does not answer.") and "failed" not in summary
          and "last verified report" not in summary,
          "a silent device is not described from its last statement")
    await lab.heal("one")
    await lab.start("one")
    await home.until(lambda: home.state().attributes["reachable"], "the abandoned device is back")
    home.runs("1.2")
    summary = home.state().attributes["release_summary"]
    check(summary.startswith("Simulated device. Last install of 1.1 was abandoned.")
          and "does not answer" not in summary and "failed" not in summary
          and "last verified report" not in summary and "fell back" not in summary and "manual recovery" not in summary,
          "the old build runs again and the entity promises no rollback")
    await home.call("allow_retry", version="1.1")


def last_report_summary(messages):
    from custom_components.opendot_ota.update import OtaUpdateEntity

    simulated = "Simulated device. "
    recovery = "This device needs manual recovery before another update. "
    showed = "The last verified report showed this version committed."
    unconfirmed = "The last verified report did not confirm a committed build."
    silent = "The device does not answer."
    unverified = "The controller could not verify approval for {}. Check the signed build list before retrying."
    refusal = "statement_refused:Mismatch(Nonce)"
    notes = ((None, "an accepted statement"), (refusal, "a refused statement"))
    long = "v" + "1" * 63
    other = "v" + "2" * 39
    job = {"op": "install", "version": "1.3", "trial": False, "request": "0123456789abcdef" * 2}

    def build(version, committed, reason="normal", undecided=False):
        return {"version": version, "committed": committed, "reason": reason, "undecided": undecided,
                "slot": "a", "fit_sha256": "0" * 64}

    def described(running, op, version, error="abandoned", **fields):
        status = {
            "evidence": "simulated", "reachable": True, "running": running, "job": None, "note": None,
            "reverted": False, "last": {"op": op, "version": version, "error": error},
            "offer": None, "blocked": [], "previous": None, "versions": [],
        } | fields
        coordinator = SimpleNamespace(data={"one": status}, last_update_success=True, messages=messages)
        return OtaUpdateEntity(coordinator, "one").release_summary

    for op in ("install", "rollback"):
        outcome = f"Last {op} of 1.1 was abandoned."
        for note, heard in notes:
            for label, running, fields, before, after in (
                ("an uncommitted build of that version", build("1.1", False, "trial", True), {}, "", unconfirmed),
                ("an uncommitted build of another version", build("1.0", False, "trial"), {}, "", unconfirmed),
                ("an uncommitted fallback build", build("1.0", False, "fallback"), {}, recovery, unconfirmed),
                ("a committed build of that version", build("1.1", True), {}, "", showed),
                ("a committed build of another version", build("1.2", True), {}, "", None),
                ("an unregistered committed build", build(None, True), {}, "", None),
                ("no report of a build", None, {}, "", None),
                ("a silent device with an uncommitted build", build("1.1", False, "trial", True),
                 {"reachable": False}, "", silent),
                ("a silent device with a committed build of that version", build("1.1", True),
                 {"reachable": False}, "", silent),
                ("a new job over an uncommitted build", build("1.1", False, "trial", True), {"job": job}, "", None),
                ("a new job over a committed build of that version", build("1.1", True), {"job": job}, "", None),
            ):
                want = simulated + before + outcome + (f" {after}" if after else "")
                got = described(running, op, "1.1", note=note, **fields)
                check(got == want and len(got) <= 255, f"an abandoned {op} over {label} after {heard} is summarized exactly")

        for note, heard in notes:
            for label, running, after in (
                ("an uncommitted build", build("1.1", False, "trial", True), unconfirmed),
                ("a committed build", build("1.1", True), showed),
            ):
                want = f"{simulated}{outcome} {after} 1.1 is blocked on all devices."
                got = described(running, op, "1.1", note=note, offer="1.1", blocked=["1.1"])
                check(got == want and len(got) <= 255,
                      f"a blocked offer after an abandoned {op} over {label} and {heard} is summarized exactly")

        outcome = f"Last {op} of {long} was abandoned."
        for note, heard in notes:
            for label, running, before, after in (
                ("an uncommitted build", build(long, False, "fallback"), recovery, unconfirmed),
                ("a committed build", build(long, True), "", showed),
            ):
                want = f"{simulated}{before}{outcome} {after}"
                got = described(running, op, long, note=note, offer=long, blocked=[long])
                check(got == f"{want} Offer blocked." and len(got) <= 255,
                      f"a 64 character {op} over {label} and {heard} shortens the blocked sentence")
                got = described(running, op, long, note=note)
                check(got == want and len(got) <= 255,
                      f"a 64 character {op} over {label} and {heard} without a block keeps the whole report")
            want = f"{simulated}{outcome} {long} is blocked on all devices. {silent}"
            got = described(build(long, True), op, long, note=note, offer=long, blocked=[long], reachable=False)
            check(got == want and len(got) <= 255,
                  f"a 64 character {op} on a silent device after {heard} keeps the whole blocked sentence")

            refused = f"{simulated}{unverified.format(long)}"
            got = described(build(long, True), op, long, "approval_not_available", note=note, offer=other, blocked=[other])
            check(got == f"{refused} {other} is blocked on all devices." and len(got) <= 255,
                  f"a refused approval for a 64 character {op} after {heard} keeps the whole blocked sentence")
            got = described(build(long, True), op, long, "approval_not_available", note=note, offer=other,
                            blocked=[other], reachable=False)
            check(got == f"{refused} Offer blocked. {silent}" and len(got) <= 255,
                  f"a refused approval for a 64 character {op} on a silent device after {heard} keeps room for the silence")

    real = described(build("1.1", False, "trial", True), "install", "1.1", evidence="device")
    check(real == "Last install of 1.1 was abandoned. " + unconfirmed,
          "a real device is not called simulated in the summary")
    check(described(build("1.1", True), "install", "1.1").startswith(simulated),
          "a simulated device is still called simulated in the summary")


async def unclear(home):
    texts = json.loads(await asyncio.to_thread(pathlib.Path("/integration/opendot_ota/translations/en.json").read_text))
    last_report_summary(texts["entity"]["update"]["release_notes_messages"])
    lab = home.lab

    async def opened(target):
        waiting = await background(home.call("install", version=target))
        await home.until(lambda: home.state().attributes["job_phase"] == "trial", "a trial is open")
        return waiting

    async def returned():
        await home.until(lambda: home.state().state != "unavailable"
                         and home.state().attributes["reachable"], "the device and the controller are back")

    for change, back in (
        ({"reachable": "never"}, {"reachable": "20"}),
        ({"sshd": "no"}, {"sshd": "yes"}),
        ({"agent": "no"}, {"agent": "yes"}),
        ({"boot_completed": "no"}, {"boot_completed": "yes"}),
    ):
        target, running = home.other(), home.state().attributes["installed_version"]
        before, committed = len(await lab.attempts()), await lab.committed()
        await lab.conditions("one", **change)
        await home.fails("trial_failed", "install", version=target)
        await home.until(lambda: home.state().attributes["installed_version"] == running, "it fell back")
        home.runs(running)
        check(len(await lab.attempts()) == before + 1 and await lab.committed() == committed,
              f"a trial with {change} in the device is not committed")
        await lab.conditions("one", **back)
        await home.call("allow_retry", version=target)

    target, running = home.other(), home.state().attributes["installed_version"]
    active = home.state().attributes["slot"]
    kept, stamp = await lab.pair(active), await lab.written(active)
    committed = await lab.committed()
    await lab.record_faults("one", "commit 9 2 cut-torn\n")
    waiting = await background(home.fails("trial_failed", "install", version=target))
    await lab.lost_power("one")
    check(await lab.committed() == committed, "power lost in the first copy: nothing is called committed")
    await lab.start("one")
    await waiting
    await returned()
    home.runs(running)
    check(await lab.record_faults_left("one") == "commit 8 2 cut-torn\n", "the commit was written once")
    check(await lab.pair(active) == kept and await lab.written(active) == stamp, "the old pair is unchanged")
    await lab.record_faults("one", "")
    await home.call("allow_retry", version=target)

    for op, when, restart in ((4, "after the first copy", False), (6, "after both copies, before the answer", False),
                              (6, "after both copies, with the controller killed", True)):
        target = home.other()
        before, committed = len(await lab.attempts()), await lab.committed()
        active = home.state().attributes["slot"]
        kept, stamp = await lab.pair(active), await lab.written(active)
        await lab.record_faults("one", f"commit 9 {op} cut-before\n")
        waiting = await background(home.call("install", version=target))
        await lab.lost_power("one")
        await home.until(lambda: not home.state().attributes["reachable"], "the device is silent")
        check(await lab.committed() == committed and home.state().attributes["job_phase"] == "trial",
              f"power lost {when}: the job stays open and nothing is called committed")
        if restart:
            await lab.kill("controller")
            await lab.start("controller")
        boots = await lab.boots("one")
        await lab.start("one")
        await waiting
        await returned()
        home.runs(target)
        check(len(await lab.attempts()) == before + 1 and await lab.committed() == committed + 1,
              "both copies read after the restart decide it, in one attempt")
        check(await lab.record_faults_left("one") == f"commit 8 {op} cut-before\n" and await lab.boots("one") == boots + 1,
              "without a second commit and without a second trial")
        check(await lab.pair(active) == kept and await lab.written(active) == stamp, "the old pair is unchanged")
        await lab.record_faults("one", "")

    target = home.other()
    before, committed = len(await lab.attempts()), await lab.committed()
    trials = len(await lab.trials("one"))
    await lab.conditions("one", speed="20")
    await lab.record_faults("one", "commit 9 4 write-fails\n")
    waiting = await opened(target)
    await home.until(lambda: home.state().attributes["record_undecided"], "the entity shows an undecided record")
    await asyncio.sleep(2)
    attributes = home.state().attributes
    check(attributes["committed"] is False and attributes["in_progress"] and await lab.committed() == committed,
          "one new copy is neither committed nor failed while the device runs")
    check(await lab.record_faults_left("one") == "commit 8 4 write-fails\n", "and the commit is not written again")
    await lab.conditions("one", speed="300")
    await waiting
    home.runs(target)
    check(len(await lab.attempts()) == before + 1 and home.state().attributes["record_undecided"] is False,
          "the repair at the next boot decides it")
    check((await lab.trials("one"))[trials:] == [f"boot {await lab.boots('one') - 1} uptime 925.00 fed 895.00 committed no"],
          "which the supervisor forced by ending the trial at 900 s")
    await lab.record_faults("one", "")
    await lab.conditions("one", speed="100")

    target = home.other()
    before, committed, trials = len(await lab.attempts()), await lab.committed(), len(await lab.trials("one"))
    attributes = home.state().attributes
    active = attributes["slot"]
    kept, stamp = await lab.pair(active), await lab.written(active)
    await lab.conditions("one", speed="20")
    await lab.record_faults("one", "commit 9 4 write-fails\n")
    waiting = await background(home.fails("abandoned", "install", version=target))
    await home.until(lambda: home.state().attributes["job_phase"] == "trial", "a trial is open")
    await home.until(lambda: home.state().attributes["record_undecided"], "the entity shows an undecided record")
    await home.call("abandon")
    await waiting
    attributes = home.state().attributes
    summary = attributes["release_summary"]
    check(attributes["last_error"] == "abandoned" and attributes["last_version"] == target
          and target in attributes["blocked_versions"] and not attributes["in_progress"],
          "the caller was told that the trial was abandoned, and the build is blocked")
    check(attributes["reverted"] is False and attributes["recovery_required"] is False
          and attributes["boot_reason"] != "fallback" and attributes["record_undecided"] is True
          and attributes["committed"] is False,
          "an abandoned trial is not shown as a fallback while the record is undecided")
    check(summary.startswith(f"Simulated device. Last install of {target} was abandoned. "
                             "The last verified report did not confirm a committed build.")
          and len(summary) <= 255 and "failed" not in summary and " now " not in summary
          and "fell back" not in summary and "manual recovery" not in summary,
          "the entity reports the abandoned install and that the last verified report did not confirm a committed build")
    check(len(await lab.attempts()) == before + 1 and (await lab.attempts())[-1].startswith("failed ")
          and await lab.committed() == committed, "the controller counts one failed attempt and no commit")
    check(await lab.record_faults_left("one") == "commit 8 4 write-fails\n", "and the commit is not written again")
    check(attributes["rollback_version"] is None, "the open trial left no rollback target")
    await lab.conditions("one", speed="300")
    await home.until(lambda: home.state().attributes["committed"] and not home.state().attributes["record_undecided"],
                     "the repair at the next boot finds the build committed", 90)
    attributes = home.state().attributes
    summary = attributes["release_summary"]
    home.runs(target)
    check((await lab.trials("one"))[trials:] == [f"boot {await lab.boots('one') - 1} uptime 925.00 fed 895.00 committed no"],
          "the supervisor stopped feeding at 900 s and reset the device at 925 s")
    check(attributes["last_error"] == "abandoned" and target in attributes["blocked_versions"]
          and attributes["reverted"] is False and attributes["recovery_required"] is False
          and attributes["boot_reason"] != "fallback" and attributes["rollback_version"] is None,
          "the device runs the committed build with no false fallback")
    check(summary.startswith(f"Simulated device. Last install of {target} was abandoned. "
                             "The last verified report showed this version committed.")
          and len(summary) <= 255 and "failed" not in summary and "did not confirm" not in summary
          and " now " not in summary
          and "fell back" not in summary and "manual recovery" not in summary,
          "the entity separates the abandoned install from the committed build in the last verified report")
    check(len(await lab.attempts()) == before + 1 and (await lab.attempts())[-1].startswith("failed ")
          and await lab.committed() == committed,
          "the controller still counts one failed attempt, not the commit the device made")
    check(await lab.pair(active) == kept and await lab.written(active) == stamp, "the old pair is unchanged")
    await lab.record_faults("one", "")
    await home.call("allow_retry", version=target)
    await home.refused("nothing_to_roll_back_to", "rollback")
    check(target not in home.state().attributes["blocked_versions"] and len(await lab.attempts()) == before + 1
          and (await lab.attempts())[-1].startswith("retry-allowed "), "permission lifts the block and adds no attempt")
    await lab.conditions("one", speed="100")

    for agent, speed, want in (("no", "100", "Agent"), ("841", "30", "TooLittleTime")):
        target, running = home.other(), home.state().attributes["installed_version"]
        before, committed, trials = len(await lab.attempts()), await lab.committed(), len(await lab.trials("one"))
        await lab.conditions("one", agent=agent, speed=speed)
        waiting = await background(home.fails("trial_failed", "install", version=target))
        await home.until(lambda: want in (home.state().attributes["note"] or ""), f"the commit is refused: {want}")
        summary = home.state().attributes["release_summary"]
        check(home.state().attributes["in_progress"] and "last verified report" not in summary,
              "a new job makes no claim about the device state left by an earlier install")
        await waiting
        await home.until(lambda: home.state().attributes["installed_version"] == running, "it fell back")
        check((await lab.trials("one"))[trials:][0].endswith(" uptime 925.00 fed 895.00 committed no"),
              "the supervisor fed a confirmed trial up to 895 s and not at 900 s")
        check(len(await lab.attempts()) == before + 1 and await lab.committed() == committed, "and nothing was committed")
        await lab.conditions("one", agent="yes", speed="100")
        await home.call("allow_retry", version=target)

    for fault, count, restarts in (("lose-reply committed", 2, 0), ("lose-request committed", 1000000, 1)):
        target = home.other()
        before, committed, trials = len(await lab.attempts()), await lab.committed(), len(await lab.trials("one"))
        left = home.state().attributes["boot_reason"] == "trial"
        boots = await lab.boots("one") + left
        await lab.conditions("one", speed="20")
        await lab.supervisor_fault("one", f"{fault} {count}")
        await home.call("install", version=target)
        home.runs(target)
        check(await lab.boots("one") == boots + 1, f"{fault}: committed in the boot of the trial, after {int(left)} restarts out of an older one")
        reason = home.state().attributes["boot_reason"]
        await lab.conditions("one", speed="300")

        async def ended():
            return len(await lab.trials("one")) > trials

        async def restarted():
            return await lab.boots("one") == boots + 1 + restarts

        await home.until(ended, f"{fault}: the trial ends")
        await home.until(restarted, f"{restarts} restarts follow")
        if restarts:
            await home.until(lambda: home.state().attributes["boot_reason"] != reason, "the next boot is seen")
            check((await lab.trials("one"))[trials].endswith(" fed 895.00 committed yes"), "ended by the supervisor at 900 s")
            check(await lab.supervisor_fault_left("one") != f"{fault} {count}", "and no message was heard")
        else:
            check((await lab.trials("one"))[trials].endswith(" committed yes"), "the message was sent again in the same boot")
            check(await lab.supervisor_fault_left("one") == f"{fault} 0", "after every lost answer")
        home.runs(target)
        check(len(await lab.attempts()) == before + 1 and await lab.committed() == committed + 1,
              f"{fault}: one attempt and one commit")
        await lab.supervisor_fault("one", f"{fault} 0")
        await lab.conditions("one", speed="100")

    target, running = home.other(), home.state().attributes["installed_version"]
    before = await lab.attempts()
    await lab.record_faults("one", "statement 100000 1 read-fails\n")
    await home.until(lambda: home.state().attributes["record_undecided"], "one copy cannot be read")
    check(home.state().attributes["committed"] is False, "and nothing is called committed")
    await home.fails("device_undecided", "install", version=target)
    check(await lab.attempts() == before, "an undecided record starts no transfer and no trial")
    await lab.record_faults("one", "")
    await home.until(lambda: home.state().attributes["committed"], "both copies can be read again")
    home.runs(running)


async def outages(home):
    lab, hass = home.lab, home.hass
    target = home.other()
    current = home.state().attributes["installed_version"]
    before = await lab.attempts()
    operator = Context(user_id=home.admin.id)
    device = {"device_id": er.async_get(hass).async_get(ONE).device_id}
    await hass.services.async_call("update", "install", device, blocking=True, context=operator)
    check(await lab.attempts() == before, "Home Assistant leaves an update entity out of a device target")
    label = lr.async_get(hass).async_create("speakers").label_id
    er.async_get(hass).async_update_entity(ONE, labels={label})
    await lab.kill("controller")
    await home.until(lambda: home.state().state == "unavailable", "the controller is gone, the entity is unavailable")
    answer, = await websocket(home, {
        "type": "call_service", "domain": "update", "service": "install",
        "target": {"entity_id": ONE}, "service_data": {"version": target},
    })
    check(answer["success"], "Home Assistant itself skips the unavailable entity and reports success")
    skipped = ("request_not_sent", f"install {target}")
    home.reports("request_not_sent", skipped)
    listed, = await websocket(home, {"type": "repairs/list_issues"})
    shown = [i for i in listed["result"]["issues"] if i["domain"] == "opendot_ota"]
    check(len(shown) == 1 and shown[0]["is_fixable"], "Repairs lists the skipped install")
    await acknowledge(home, shown[0]["issue_id"])
    home.reports("ok")

    await hass.services.async_call("update", "install", device, blocking=True, context=operator)
    await hass.services.async_call(
        "update", "install", {"entity_id": "all", "exclude": {"entity_id": [ONE, TWO]}},
        blocking=True, context=operator,
    )
    home.reports("ok")
    for data in ({"label_id": label}, {"entity_id": "all"}, {"entity_id": f"{ONE}, {TWO}"}):
        await hass.services.async_call("update", "install", data, blocking=True, context=operator)
        check(home.state(REQUEST).state == "request_not_sent", f"an install for {data} is reported")
        for name in ("one", "two"):
            ir.async_delete_issue(hass, "opendot_ota", f"request_not_sent_{name}")
    home.reports("ok")

    await home.refused("unauthorized", "install", user="guest")
    for service, data in (("rollback", {}), ("abandon", {}), ("allow_retry", {"version": "1.1"})):
        await home.refused("unauthorized", service, user="guest", **data)
        await home.refused("operator_only", service, user=None, **data)
    await home.call("install", user=None)
    async_expose_entity(hass, "conversation", "script.update_by_voice", True)
    await hass.async_block_till_done()
    await conversation.async_converse(
        hass, "run Kitchen refresh", None, Context(user_id=home.admin.id), language="en"
    )
    hass.bus.async_fire("ota_test", context=Context(user_id=home.admin.id))
    await hass.async_block_till_done()
    with async_get_chat_session(hass, context=Context(user_id=home.admin.id)):
        await home.refused("operator_only", "rollback")
    home.reports("ok")

    for service, data in (("abandon", {}), ("allow_retry", {"version": "1.1"}), ("rollback", {})):
        await home.fails("request_not_sent", service, **data)
    home.reports("request_not_sent", ("request_not_sent", "rollback"))
    check(home.state().state == "unavailable", "the update entity stays unavailable")

    await lab.start("controller")
    await home.until(lambda: home.state().state != "unavailable", "the controller is back")
    await asyncio.sleep(3)
    home.runs(current)
    check(await lab.attempts() == before, "nothing that was skipped starts by itself")
    home.reports("request_not_sent", ("request_not_sent", "rollback"))
    await home.call("install", version=target)
    check(len(await lab.attempts()) == len(before) + 1, "the repeated install is one attempt")
    home.runs(target)
    home.reports("ok")

    before = await lab.attempts()
    await lab.kill("controller")
    check(home.state().state != "unavailable", "Home Assistant has not noticed the next outage")
    await home.fails("request_not_sent", "rollback")
    check(await lab.attempts() == before, "and nothing was started")
    home.reports("request_not_sent", ("request_not_sent", f"rollback {current}"))
    await lab.start("controller")
    await home.until(lambda: home.state().state != "unavailable", "the controller is back")

    await lab.kill("controller")
    waiting = await background(home.call("rollback"))
    await asyncio.sleep(1.5)
    await lab.start("controller")
    await waiting
    check(len(await lab.attempts()) == len(before) + 1, "a short outage during the call costs no second attempt")
    home.runs(current)
    home.reports("ok")

    async with Proxy(lab) as proxy:
        before = await lab.attempts()
        proxy.mute = "after"
        await home.fails("outcome_unknown", "rollback")
        lost = ("outcome_unknown", f"rollback {target}")
        home.reports("outcome_unknown", lost)
        check(home.state().state == "unavailable", "the entity is unavailable after the lost answer")
        await home.call("install", version=current)
        home.reports("outcome_unknown", lost, ("request_not_sent", f"install {current}"))
        proxy.mute = None
        await home.until(lambda: home.state().state != "unavailable", "the controller answers again")
        home.reports("request_not_sent", ("request_not_sent", f"install {current}"))
        await home.until(lambda: not home.state().attributes["in_progress"], "the rollback ends")
        home.runs(target)
        check(len(await lab.attempts()) == len(before) + 1, "the request with the lost answer ran once")

        before = await lab.attempts()
        proxy.received.clear()
        proxy.looked.clear()
        proxy.mute = "before"
        await home.fails("outcome_unknown", "rollback")
        unknown = ("outcome_unknown", f"rollback {current}")
        skipped = ("request_not_sent", f"install {current}")
        home.reports("outcome_unknown", unknown, skipped)
        proxy.mute = None
        await home.until(lambda: home.state().state != "unavailable", "the controller answers again")
        await asked_after_former_limit(home)
        home.reports("outcome_unknown", unknown, skipped)
        check(await lab.attempts() == before, "a request the controller does not know stays unknown and nothing was started")
        check([line.split()[0] for line in proxy.received] == [b"rollback"] and proxy.looked
              and {line.split()[1] for line in proxy.looked} == {proxy.received[0].split()[1]},
              "the unanswered request was received once and afterwards only its result was asked for")
        texts = json.loads(await asyncio.to_thread(pathlib.Path("/integration/opendot_ota/translations/en.json").read_text))
        confirmation = texts["issues"]["outcome_unknown"]["fix_flow"]["step"]["confirm"]["description"]
        refusal = texts["exceptions"]["outcome_unknown"]["message"]
        unsent = texts["issues"]["request_not_sent"]["fix_flow"]["step"]["confirm"]["description"]
        check("Do not repeat it" in confirmation and "Submit only closes this message" in confirmation
              and "does not start, repeat, stop or undo anything" in confirmation
              and "even while the request is still running" in confirmation
              and "Do not repeat it" in refusal and "or you close it there" in refusal,
              "the translated texts say that the result is unknown and that closing it changes nothing")
        check("not certain that nothing was started" in unsent and "repeat the request" not in unsent,
              "the text of a report that an older version may have converted promises nothing and advises no retry")
        sent = list(proxy.received)
        issue, = unknown_issues(home)
        await close_in_repairs(home, issue)
        home.reports("request_not_sent", skipped)
        check(await lab.attempts() == before and proxy.received == sent and not home.state().attributes["in_progress"],
              "closing the report starts nothing, repeats nothing and keeps the other report of the device")
    await home.call("rollback")
    check(len(await lab.attempts()) == len(before) + 1, "the repeated rollback is one attempt")
    home.runs(current)
    home.reports("ok")

    async with Proxy(lab) as proxy:
        before = await lab.attempts()
        proxy.forget = True
        await home.fails("outcome_unknown", "install", version=target)
        accepted = ("outcome_unknown", f"install {target}")
        home.reports("outcome_unknown", accepted)
        await home.until(lambda: home.state().attributes["installed_version"] == target
                         and home.state().attributes["committed"] is True
                         and not home.state().attributes["in_progress"],
                         "the accepted install goes on and finishes", 90)
        await asked_after_former_limit(home)
        home.reports("outcome_unknown", accepted)
        check(len(await lab.attempts()) == len(before) + 1 and [line.split()[0] for line in proxy.received] == [b"install"]
              and proxy.looked and {line.split()[1] for line in proxy.looked} == {proxy.received[0].split()[1]},
              "the install whose result is unknown ran once, was sent once and only its result was asked for")
        proxy.forget = False
        await home.refresh()
        home.reports("ok")
        home.runs(target)


async def restarts(home):
    lab = home.lab
    for fault in ("statement", "confirm"):
        target = home.other()
        before = len(await lab.attempts())
        await lab.fault("one", f"lose-request {fault} 12")
        running = await background(home.call("install", version=target))
        await home.until(lambda: home.state().attributes["in_progress"], f"a job is open ({fault} is lost)")
        await lab.kill("controller")
        await home.until(lambda: home.state().state == "unavailable", "without a controller the entity is unavailable")
        await lab.start("controller")
        await running
        home.runs(target)
        check(len(await lab.attempts()) == before + 1, "the killed controller finished the same single attempt")

    target = home.other()
    before = len(await lab.attempts())
    await lab.fault("one", "lose-request statement 100000")
    waiting = await background(home.fails("outcome_unknown", "install", version=target))
    await home.until(lambda: home.state().attributes["in_progress"], "a job is open")
    await lab.kill("controller")
    await waiting
    home.reports("outcome_unknown", ("outcome_unknown", f"install {target}"))
    await before_upgrade(home)
    return target, before


def unknown_report(home, device, request, label, fixable):
    entry, = home.hass.config_entries.async_entries("opendot_ota")
    issue_id = f"outcome_unknown_{request}"
    ir.async_create_issue(
        home.hass, "opendot_ota", issue_id, config_entry_id=entry.entry_id,
        data={"device": device, "label": label, "request": request}, is_fixable=fixable,
        is_persistent=True, severity=ir.IssueSeverity.WARNING, translation_key="outcome_unknown",
        translation_placeholders={"device": device, "request": label},
    )
    return issue_id


async def before_upgrade(home):
    lost, = unknown_issues(home)
    unknown_report(home, lost.data["device"], lost.data["request"], lost.data["label"], False)
    quiet = unknown_report(home, "two", "a" * 32, "rollback 1.1", False)
    ir.async_ignore_issue(home.hass, "opendot_ota", quiet, True)
    ir.async_create_issue(
        home.hass, "unrelated", "kept", is_fixable=True, is_persistent=True,
        severity=ir.IssueSeverity.ERROR, translation_key="kept",
    )


async def stored_issues(lab):
    path = lab.config / ".storage" / "repairs.issue_registry"
    stored = json.loads(await asyncio.to_thread(path.read_text))
    return {issue["issue_id"]: issue for issue in stored["data"]["issues"]}


def kept(home, stored):
    issue = ir.async_get(home.hass).async_get_issue("unrelated", "kept")
    check(issue is not None and issue.to_json() == stored["kept"], "the report of another integration is untouched")


async def upgraded(home, stored):
    old = {name: issue for name, issue in stored.items() if issue["domain"] == "opendot_ota"}
    check(len(old) == 2 and not any(issue["is_fixable"] for issue in old.values()),
          "the reports of unknown results were stored as not fixable")
    now = {issue.issue_id: issue for issue in unknown_issues(home)}
    check(now.keys() == old.keys() and all(now[name].to_json() == {**old[name], "is_fixable": True} for name in old),
          "setup without a controller makes them fixable and keeps their id, data, entry, age and ignored state")
    quiet, = (name for name, issue in old.items() if issue["dismissed_version"])
    listed, = await websocket(home, {"type": "repairs/list_issues"})
    shown = {issue["issue_id"]: issue for issue in listed["result"]["issues"] if issue["domain"] == "opendot_ota"}
    check(shown.keys() == old.keys() and all(issue["is_fixable"] for issue in shown.values())
          and [name for name, issue in shown.items() if issue["ignored"]] == [quiet],
          "Repairs offers to close both and still shows the ignored one as ignored")
    await acknowledge(home, quiet)
    check([issue.issue_id for issue in unknown_issues(home)] == [name for name in old if name != quiet],
          "closing the ignored report leaves the other one")
    kept(home, stored)


async def acknowledged_during_lookup(home):
    racing = unknown_report(home, "two", "b" * 32, "install 1.2", True)
    async with Proxy(home.lab) as proxy:
        proxy.hold = asyncio.Event()
        lookup = await background(home.refresh())
        await home.until(lambda: proxy.held, "the controller is asked about the request")
        await acknowledge(home, racing)
        proxy.hold.set()
        await lookup
        check(not unknown_issues(home) and not proxy.received and home.issues() == [("request_not_sent", "install 1.0")]
              and {line.split()[1] for line in proxy.looked} == {b"b" * 32},
              "a report closed while it is looked up does not come back and nothing is sent")


async def after_restart(home, target, before, stored):
    lab = home.lab
    lost = ("outcome_unknown", f"install {target}")
    entry = home.hass.config_entries.async_entries("opendot_ota")[0]
    check(entry.state.value == "loaded" and home.state().state == "unavailable",
          "Home Assistant restarts without a controller: the entity is there and unavailable")
    await upgraded(home, stored)
    check(home.issues() == [lost], "the unknown result is still reported after the restart")
    await home.refused("request_not_sent", "rollback")
    await home.call("install", version="1.0")
    check(home.issues() == [lost, ("request_not_sent", "install 1.0")],
          "a skipped install is reported before the controller has answered")
    await lab.start("controller")
    await home.until(lambda: home.state().state != "unavailable", "the controller returns and the entities follow", 120)
    attributes = home.state().attributes
    check(attributes["in_progress"] and attributes["job_version"] == target, "it shows the job that is still open")
    home.reports("request_not_sent", ("request_not_sent", "install 1.0"))
    await acknowledged_during_lookup(home)
    await home.refused("update_in_progress", "install", version=target)
    await lab.heal("one")
    await home.until(lambda: home.state().attributes["installed_version"] == target
                     and not home.state().attributes["in_progress"], "the job went on and is shown")
    home.runs(target)
    check(len(await lab.attempts()) == before + 1, "and it was one attempt")
    await home.call("rollback")
    check(len(await lab.attempts()) == before + 2, "a rollback after both restarts is one attempt")
    home.reports("ok")
    kept(home, stored)


async def rounds(home):
    lab = home.lab
    start = time.monotonic()
    if home.state().attributes["installed_version"] != "1.0":
        await home.call("install", version="1.0")
    before, committed = len(await lab.attempts()), await lab.committed()
    installs = rollbacks = 0
    slots = []
    slot = home.state().attributes["slot"]
    current = "1.0"
    for number in range(1, ROUNDS + 1):
        target = "1.2" if current == "1.1" else "1.1"
        steps = [("install", target, {"version": target})]
        if number % 2 == 0:
            steps.append(("rollback", current, {}))
        for service, expected, data in steps:
            await home.call(service, **data)
            attributes = home.state().attributes
            good = (
                attributes["installed_version"] == expected
                and attributes["committed"] is True
                and attributes["slot"] != slot
                and attributes["last_operation"] == service
                and attributes["last_error"] is None
            )
            if not good:
                raise SystemExit(f"FAIL: round {number} {service}: {dict(attributes)}")
            slot, current = attributes["slot"], expected
            slots.append(slot)
            installs += service == "install"
            rollbacks += service == "rollback"
    trials = len(await lab.attempts()) - before
    check(installs == ROUNDS and rollbacks == ROUNDS // 2, f"{installs} updates and {rollbacks} rollbacks called in Home Assistant")
    check(trials == installs + rollbacks and await lab.committed() - committed == trials, f"{trials} trials, all committed")
    check({slots.count("a"), slots.count("b")} <= {trials // 2, trials // 2 + 1}, "the slots alternated")
    print(f"note: {time.monotonic() - start:.0f} s; simulated devices over files, not a hardware test of #21", flush=True)


def approved_pairs():
    lines = (APPROVALS / "second" / "approved").read_text().splitlines()
    builds = [line.split() for line in lines if line.startswith("build ")]
    return {version: (system, fit) for _, version, _, fit, _, system in builds}


async def offer_second(home):
    lab = home.lab
    await lab.kill("controller")
    await lab.add_builds()
    await lab.start("controller")
    await home.until(lambda: home.state().state == "on" and home.state().attributes["latest_version"] == "1.1",
                     "the operator gave the controller the files of 1.1, Home Assistant offers it")


async def new_build(home):
    lab = home.lab
    first, second = await lab.approval("first"), await lab.approval("second")
    pairs = await asyncio.to_thread(approved_pairs)
    check(await lab.held() == first and b"build 1.1 " not in first, "the device is set up with an approval of 1.0 only")
    check(home.state().state == "off" and home.state().attributes["latest_version"] == "1.0", "nothing newer is offered")
    await home.refused("unknown_build", "install", version="1.1")

    async def refuses(approval, code, why, version="1.1"):
        if approval is not None:
            await lab.carry(approval)
        running = home.state().attributes["installed_version"]
        before = await lab.untouched()
        await home.fails("job_failed", "install", version=version)
        error = home.state().attributes["last_error"]
        check(error == f"device_refused:{code}", f"{why}: the device answers {code} (got {error})")
        check(await lab.untouched() == before, "the stored approval, the boot records, both slots and the ledger are unchanged")
        home.runs(running)

    await offer_second(home)
    await refuses(None, "not-approved", "without a new approval")
    await refuses(first, "not-approved", "with the approval it already has")
    await refuses(await lab.approval("foreign"), "approval-bad-signature", "an approval by another approver")
    await refuses(await lab.signed_by_controller(), "approval-bad-signature", "an approval signed with the controller's key")
    await refuses(second.replace(b"sequence 2\n", b"sequence 9\n"), "approval-bad-signature", "a changed sequence")
    await refuses(second.rpartition(b"signature ")[0], "approval-not-signed", "an approval without its signature")
    await refuses(second[:-2], "approval-not-signed", "a cut approval")
    await refuses(await lab.approval("dropped"), "approval-drops-the-running-build", "an approval without 1.0")
    await lab.carry(bytes(17 * 1024))
    before = await lab.untouched()
    await home.fails("approval_not_available", "install", version="1.1")
    attrs = home.state().attributes
    check(attrs["last_error"] == "approval_not_available" and
          "could not verify approval for 1.1" in attrs["release_summary"] and
          "signed build list" in attrs["release_summary"],
          "the approval error identifies the version and the signed build list")
    check(await lab.untouched() == before, "a file that is too long is not sent")

    await lab.carry(second)
    await lab.fault("one", "lose-request approve 100000")
    await home.fails("device_silent", "install", version="1.1")
    check(await lab.untouched() == before, "an approval that never arrives changes nothing and starts no transfer")

    attempts = await lab.attempts()
    active = home.state().attributes["slot"]
    kept, stamp = await lab.pair(active), await lab.written(active)
    await lab.fault("one", "stall approval-written 0")
    waiting = await background(home.call("install", version="1.1"))
    await lab.stalled("one")
    await home.refused("update_in_progress", "install", version="1.1")
    await home.refused("busy", "rollback")
    await lab.kill("one")
    check(await lab.untouched() == before, "killed before the rename the device has its old approval")
    await lab.fault("one", "lose-reply approve 1")
    await lab.start("one")
    await waiting
    home.runs("1.1")
    check(await lab.held() == second, "the device has the new approval after its restart and a lost answer")
    check(len(await lab.attempts()) == len(attempts) + 1 and await lab.committed() == 1,
          "the repeated approval led to one install, one trial")
    check(await lab.pair(active) == kept and await lab.written(active) == stamp, f"slot {active} still holds 1.0")
    check(await lab.pair("b" if active == "a" else "a") == pairs["1.1"], "the other slot holds the approved files of 1.1")

    for name, code, why in (
        ("first", "approval-older", "the earlier approval"),
        ("conflict", "approval-conflicts", "another approval with the same sequence"),
        ("dropped", "approval-drops-the-retained-build", "an approval without the build kept for the rollback"),
    ):
        await refuses(await lab.approval(name), code, why, "1.0")
    check(await lab.held() == second, "the device kept the approval of both builds")
    await home.call("rollback")
    home.runs("1.0")
    check(home.state().attributes["slot"] == active and await lab.pair(active) == kept
          and await lab.written(active) == stamp, "the rollback starts the untouched 1.0, whatever the controller carries")

    await lab.carry(second)
    await lab.heal("one")
    await lab.fault("one", "lose-request approve 100000")
    before = len(await lab.attempts())
    waiting = await background(home.call("install", version="1.1"))
    await home.until(lambda: home.state().attributes["in_progress"], "an install waits for the answer to its approval")
    await lab.kill("controller")
    await home.until(lambda: home.state().state == "unavailable", "the controller was killed")
    await lab.heal("one")
    await lab.start("controller")
    await waiting
    home.runs("1.1")
    check(len(await lab.attempts()) == before + 1, "the restarted controller sends the approval again and installs once")
    await home.call("rollback")
    home.runs("1.0")
    check(await lab.held() == second, "the approval is the same after the rollback")


async def real_files(home):
    lab = home.lab
    pairs = await asyncio.to_thread(approved_pairs)
    check(set(pairs) == {"1.0", "1.1"} and not set(pairs["1.0"]) & set(pairs["1.1"]),
          "the two approved builds share neither the system nor the FIT")
    slot = home.state().attributes["slot"]
    check(await lab.pair(slot) == pairs["1.0"], f"slot {slot} starts with the approved files of 1.0")

    async def step(service, expected, **data):
        active = home.state().attributes["slot"]
        target = "b" if active == "a" else "a"
        kept, stamp = await lab.pair(active), await lab.written(active)
        await home.call(service, **data)
        home.runs(expected)
        check(home.state().attributes["slot"] == target and await lab.pair(target) == pairs[expected],
              f"after the {service} slot {target} holds the approved system and FIT of {expected}")
        check(await lab.pair(active) == kept and await lab.written(active) == stamp, f"slot {active} was not written")

    async def unapproved(running):
        records, attempts = await lab.records(), await lab.attempts()
        check(bool(records), "the device has boot records")
        both = [(await lab.pair(s), await lab.written(s)) for s in "ab"]
        for version in UNAPPROVED:
            await home.fails("job_failed", "install", version=version)
            error = home.state().attributes["last_error"]
            check(error == "device_refused:not-approved", f"the device does not know {version} as approved ({error})")
            home.runs(running)
        check(await lab.records() == records and await lab.attempts() == attempts
              and [(await lab.pair(s), await lab.written(s)) for s in "ab"] == both,
              "the refusals changed no boot record, no slot and started no trial")

    await unapproved("1.0")
    await step("install", "1.1", version="1.1")
    await unapproved("1.1")
    active = home.state().attributes["slot"]
    check(home.state().attributes["boot_reason"] == "normal", "the running pair is checked after a normal boot")
    boots = await lab.boots("one")
    attempts = await lab.attempts()
    for part, label in enumerate(("system", "FIT")):
        await lab.flip_volume_byte(active, part)
        try:
            before = await lab.storage("one")
            await home.fails("job_failed", "install", version="1.0")
            state = home.state().attributes
            check(state["last_error"] == "device_refused:running-pair-unverified"
                  and state["rollback_version"] == "1.0", f"a changed running {label} preserves the rollback offer")
            check(await lab.storage("one") == before and await lab.boots("one") == boots
                  and await lab.attempts() == attempts, "neither slot nor the records changed and no trial started")
        finally:
            await lab.flip_volume_byte(active, part)
        check(await lab.pair(active) == pairs["1.1"], f"the lab restored the original {label}")
    await lab.fault("one", "lose-request try 100000")
    waiting = await background(home.fails("trial_not_started", "install", version="1.0"))
    await home.until(lambda: home.state().attributes["job_phase"] == "trial", "the install is waiting to start the trial")
    await lab.flip_volume_byte(active, 1)
    try:
        await lab.heal("one")
        await waiting
        refused = await lab.attempts()
        check(len(refused) == len(attempts) + 1 and refused[-1].startswith("not-started ")
              and await lab.boots("one") == boots, "the install refusal closed one order without a restart")
        check(home.state().attributes["rollback_version"] == "1.0", "the retained slot is offered after refusal")
        check(home.state().attributes["last_trial_refusal"] == "trial-pair-unverified",
              "the entity keeps the reported install refusal after refreshing")
        check(await lab.pair(active) != pairs["1.1"], "the running FIT is still damaged at rollback")
        target = "b" if active == "a" else "a"
        trials = await lab.trials("one")
        await lab.fault("one", "lose-request try-retained 100000")
        rollback = await background(home.fails("rollback_not_started", "rollback"))
        await home.until(lambda: home.state().attributes["job_phase"] == "trial",
                         "rollback passed the initial retained pair check")
        await lab.kill("controller")
        await lab.flip_volume_byte(target, 0)
        try:
            damaged = await lab.storage("one")
            await lab.heal("one")
            await lab.start("controller")
            await rollback
            home.runs("1.1")
            state = home.state().attributes
            check(state["rollback_version"] == "1.0" and not state["blocked_versions"]
                  and state["last_error"] == "trial_not_started"
                  and state["last_trial_refusal"] == "the-slot-holds-another-build",
                  "a late rollback refusal keeps the offer without blocking the build")
            after = await lab.attempts()
            check(after[:-1] == refused and after[-1].startswith("not-started ")
                  and await lab.boots("one") == boots and await lab.trials("one") == trials
                  and await lab.storage("one") == damaged,
                  "the resumed rollback found damaged files and changed neither slot nor the records")
        finally:
            await lab.flip_volume_byte(target, 0)
        check(await lab.pair(target) == pairs["1.0"], "the lab restored only the rollback target")
        await lab.fault("one", "lose-request try-retained 1")
        await step("rollback", "1.0")
        check(home.state().attributes["last_trial_refusal"] is None,
              "the successful rollback replaced the refusal")
        check(len(await lab.attempts()) == len(after) + 1,
              "one rollback leaves a damaged running FIT after a lost trial request")
    finally:
        await lab.heal("one")
        await lab.flip_volume_byte(active, 1)
    check(await lab.pair(active) == pairs["1.1"], "the lab restored the retained FIT")
    await step("rollback", "1.1")
    await lab.fault("one", "lose-request try-retained 100000")
    rollback = await background(home.fails("rollback_not_started", "rollback"))
    await home.until(lambda: home.state().attributes["job_phase"] == "trial",
                     "the retained system was checked before the second refusal")
    await lab.flip_volume_byte(target, 1)
    await lab.heal("one")
    await rollback
    home.runs("1.1")
    check(await lab.pair(target) != pairs["1.0"] and await lab.pair(active) == pairs["1.1"],
          "only the retained FIT needs repair")
    await step("install", "1.0", version="1.0")
    for running, target in (("1.0", "1.1"), ("1.1", "1.0")):
        active = home.state().attributes["slot"]
        other = "b" if active == "a" else "a"
        kept, stamp = await lab.pair(active), await lab.written(active)
        before = await lab.attempts()
        for point in POINTS:
            for victim in ("one", "controller"):
                await lab.fault("one", f"stall {point}")
                waiting = await background(home.fails("transfer_unknown", "install", version=target))
                await lab.stalled("one")
                part, at = point.split()
                sizes = [size for size, _ in await lab.written(other)]
                if part != "readback":
                    check(sizes[part == "fit"] == int(at) and (part == "fit" or sizes[1] == 0),
                          f"the transfer is stopped at {point}, volumes {sizes}")
                await lab.kill(victim)
                await lab.heal("one")
                await asyncio.sleep(0.5)
                await lab.start(victim)
                await waiting
                await home.until(lambda: home.state().state != "unavailable"
                                 and home.state().attributes["reachable"], f"{victim} is back")
                home.runs(running)
                late = await lab.written(other)
                await asyncio.sleep(1)
                check(await lab.written(other) == late, "nothing is sent again by itself")
                check(await lab.pair(active) == kept and await lab.written(active) == stamp,
                      f"{victim} killed at {point}: the active pair is unchanged")
        check(await lab.attempts() == before, "no interrupted transfer led to a trial")
        await home.refused("nothing_to_roll_back_to", "rollback")
        for kind in ("lose-request", "lose-reply"):
            await lab.fault("one", f"{kind} install 1")
            await home.fails("transfer_unknown", "install", version=target)
            late = await lab.written(other)
            await asyncio.sleep(2)
            check(await lab.written(other) == late and await lab.attempts() == before,
                  f"{kind}: one transfer at most and no trial")
            home.runs(running)
        for part in ("system 6000000", "fit 11000000"):
            await lab.fault("one", f"corrupt {part}")
            await home.fails("job_failed", "install", version=target)
            check(await lab.attempts() == before, f"a byte changed while writing ({part}) is found by the readback")
            await lab.heal("one")
        await lab.fault("one", "lose-request confirm 100000")
        await home.fails("trial_failed", "install", version=target)
        await lab.heal("one")
        await home.until(lambda: home.state().attributes["installed_version"] == running, "it fell back")
        home.runs(running)
        check(await lab.pair(active) == kept and await lab.written(active) == stamp,
              "a trial without its confirmation leaves the active pair unchanged")
        await home.call("allow_retry", version=target)
        await step("install", target, version=target)

    fits = [pairs[v][1] for v in ("1.0", "1.1")]
    await lab.swap_fits(*fits)
    both, before = [await lab.written(s) for s in "ab"], await lab.attempts()
    await home.fails("build_not_available", "install", version="1.1")
    check([await lab.written(s) for s in "ab"] == both and await lab.attempts() == before,
          "two swapped FITs in the controller never reach the device")
    await lab.swap_fits(*fits)
    await step("rollback", "1.1")
    await step("install", "1.0", version="1.0")
    await step("rollback", "1.1")
    for name in ("controller", "one"):
        peak = await lab.resident_kb(name)
        check(peak < MAX_RESIDENT_KB, f"{name} never held a file in memory: peak {peak} kB")


async def real_rounds(home):
    lab = home.lab
    first, second = await lab.approval("first"), await lab.approval("second")
    pairs = await asyncio.to_thread(approved_pairs)
    check(set(pairs) == {"1.0", "1.1"} and not set(pairs["1.0"]) & set(pairs["1.1"]),
          "the two approved builds share neither the system nor the FIT")
    slot, current = home.state().attributes["slot"], "1.0"
    check(await lab.held() == first and await lab.pair(slot) == pairs["1.0"],
          f"the device starts with the approval of 1.0 only and its approved files in slot {slot}")
    await offer_second(home)
    await lab.carry(second)
    start = time.monotonic()
    first_attempts, first_committed = len(await lab.attempts()), await lab.committed()
    first_trials = len(await lab.trials("one"))
    installs = rollbacks = 0
    slots = []

    async def step(service, expected, **data):
        nonlocal slot, current, installs, rollbacks
        target = "b" if slot == "a" else "a"
        stamps = {s: await lab.written(s) for s in "ab"}
        attempts, committed = len(await lab.attempts()), await lab.committed()
        await home.call(service, **data)
        home.runs(expected)
        attributes = home.state().attributes
        written = await lab.written(target)
        changed = [new != old for new, old in zip(written, stamps[target], strict=True)]
        facts = {
            "slot": attributes["slot"] == target,
            "operation": attributes["last_operation"] == service,
            "error": attributes["last_error"] is None,
            "target files": await lab.pair(target) == pairs[expected],
            "previous files": await lab.pair(slot) == pairs[current],
            "previous slot not written": await lab.written(slot) == stamps[slot],
            "target written only by an install": changed == [service == "install"] * 2,
            "one attempt": len(await lab.attempts()) == attempts + 1,
            "one commit": await lab.committed() == committed + 1,
            "approval": await lab.held() == second,
        }
        wrong = [name for name, right in facts.items() if not right]
        installs += service == "install"
        rollbacks += service == "rollback"
        check(not wrong, f"install {installs}, rollback {rollbacks}: {service} of {expected} into slot {target}, "
              f"both pairs are the approved files, slot {slot} is untouched, one committed attempt (wrong: {wrong})")
        slot, current = target, expected
        slots.append(slot)

    for number in range(1, ROUNDS + 1):
        previous = current
        target = "1.0" if current == "1.1" else "1.1"
        await step("install", target, version=target)
        if number % 2 == 0:
            await step("rollback", previous)
    total = ROUNDS + ROUNDS // 2
    check(installs == ROUNDS and rollbacks == ROUNDS // 2, f"{installs} full-size installs and {rollbacks} rollbacks called in Home Assistant")
    check(len(await lab.attempts()) - first_attempts == total and await lab.committed() - first_committed == total,
          f"{total} attempts, all committed")
    check(len(slots) == total and all(one != other for one, other in zip(slots, slots[1:])), "the slots alternated")
    trials = (await lab.trials("one"))[first_trials:]
    check(len(trials) == total and all(line.endswith(" committed yes") for line in trials),
          f"{total} supervised trials ended committed")
    for name in ("controller", "one"):
        check(await lab.running(name), f"{name} ran to the end")
        peak = await lab.resident_kb(name)
        check(peak < MAX_RESIDENT_KB, f"{name} peak resident memory {peak} kB is below {MAX_RESIDENT_KB} kB")
    before = await lab.untouched()
    boots = await lab.boots("one")
    await lab.kill("controller")
    await home.until(lambda: home.state().state == "unavailable", "the controller has stopped")
    await lab.kill("one")
    await lab.start("one")
    await lab.start("controller")
    await home.until(lambda: home.state().state != "unavailable" and home.state().attributes["reachable"],
                     "the restarted controller reaches the restarted device")
    home.runs(current)
    check(home.state().attributes["slot"] == slot and await lab.boots("one") == boots + 1,
          "one fresh boot retained the final slot")
    check(await lab.untouched() == before and (await lab.trials("one"))[first_trials:] == trials,
          "both restarts preserved the approval, records, slots and ledger without another trial")
    print(f"note: {time.monotonic() - start:.0f} s; simulated devices over files, not a hardware test of #21", flush=True)


class Holding(Proxy):
    def __init__(self, lab):
        super().__init__(lab)
        self.parking = False
        self.old = False
        self.lines = []
        self.parked = []
        self.arrived = asyncio.Event()

    async def serve(self, reader, writer):
        line = await reader.readline()
        if not line.startswith(b"rollback "):
            await self.pass_on(line, writer)
            return
        self.lines.append(line.decode().split())
        if self.old and len(self.lines[-1]) != 3:
            writer.write(b'{"ok":false,"error":"malformed"}\n')
            writer.close()
        elif self.parking:
            self.parked.append((line, writer))
            self.arrived.set()
        else:
            await self.pass_on(line, writer)

    async def pass_on(self, line, writer):
        there, back = await asyncio.open_unix_connection(self.back)
        back.write(line)
        answer = await there.readline()
        back.close()
        with contextlib.suppress(OSError):
            writer.write(answer)
            writer.close()

    async def release(self):
        self.parking = False
        parked, self.parked = self.parked, []
        self.arrived.clear()
        for line, writer in parked:
            await self.pass_on(line, writer)


async def at_controller(proxy, *fields):
    reader, writer = await asyncio.open_unix_connection(proxy.back)
    writer.write(f"{' '.join(fields)}\n".encode())
    answer = json.loads(await reader.readline())
    writer.close()
    return answer


async def second_client_installs(proxy, version):
    request = uuid4().hex
    answer = await at_controller(proxy, "install", request, "one", version)
    check(answer["ok"] is True, f"a second client starts {version} directly at the controller")
    return request


async def concluded(proxy, request):
    return (await at_controller(proxy, "result", request))["state"] not in ("open", "unknown")


async def held_rollback(home, proxy):
    proxy.lines.clear()
    proxy.parking = True
    task = asyncio.create_task(home.call("rollback"))
    async with asyncio.timeout(20):
        await proxy.arrived.wait()
    check(not task.done() and len(proxy.lines) == 1, "the rollback request is held at the proxy")
    return task


async def rollback_guard(home):
    lab = home.lab
    hass = home.hass
    async with Holding(lab) as proxy:
        await home.refused("nothing_to_roll_back_to", "rollback")
        async_expose_entity(hass, "conversation", ONE, True)
        await home.refused("exposed_to_assistant", "rollback")
        async_expose_entity(hass, "conversation", ONE, False)
        check(not proxy.lines, "a rollback without a target is refused in Home Assistant and never sent")

        await home.call("install", version="1.1")
        home.runs("1.1")
        check(home.state().attributes["rollback_version"] == "1.0", "the entity names 1.0 as the rollback target")
        before = len(await lab.attempts())
        await home.call("rollback")
        check(len(proxy.lines) == 1 and proxy.lines[0][2:] == ["one", "1.0"],
              f"the rollback request names the device and the expected version, got {proxy.lines}")
        home.runs("1.0")
        check(len(await lab.attempts()) == before + 1, "a rollback to the named target is one attempt")
        home.reports("ok")

        await home.call("install", version="1.1")
        home.runs("1.1")
        task = await held_rollback(home, proxy)
        direct = await second_client_installs(proxy, "1.2")
        await home.until(lambda: concluded(proxy, direct), "the second client's update to 1.2 is finished")
        before = len(await lab.attempts())
        await proxy.release()
        try:
            await task
        except HomeAssistantError as err:
            got = (err.translation_key, err.translation_placeholders["version"])
        else:
            got = None
        check(got == ("rollback_target_changed", "1.0"), f"the operator is told the target changed, got {got}")
        check(len(proxy.lines) == 1, "the held request was sent once and not repeated")
        check(len(await lab.attempts()) == before, "the refused rollback started no trial")
        home.runs("1.2")
        home.reports("ok")
        check(home.state().attributes["rollback_version"] == "1.1", "the entity now names 1.1")

        proxy.lines.clear()
        before = len(await lab.attempts())
        await home.call("rollback")
        check(len(proxy.lines) == 1 and proxy.lines[0][2:] == ["one", "1.1"], "a new request names the new target")
        home.runs("1.1")
        check(len(await lab.attempts()) == before + 1, "it is one attempt")

        proxy.old = True
        proxy.lines.clear()
        before = await lab.attempts()
        await home.fails("rollback_guard_unsupported", "rollback")
        check(len(proxy.lines) == 1 and len(proxy.lines[0]) == 4, "an old controller got one request and no unguarded repeat")
        check(await lab.attempts() == before, "and it started nothing")
        home.runs("1.1")
        proxy.old = False

        named = home.state().attributes["rollback_version"]
        before = len(await lab.attempts())
        task = await held_rollback(home, proxy)
        try:
            await task
        except HomeAssistantError as err:
            got = err.translation_key
        else:
            got = None
        check(got == "outcome_unknown", f"a request with no answer is reported as unknown, got {got}")
        home.reports("outcome_unknown", ("outcome_unknown", f"rollback {named}"))
        check(len(await lab.attempts()) == before, "the controller has not admitted it yet")
        await proxy.release()
        await home.until(lambda: home.issues() == [], "the late admission resolves the report")
        await home.until(lambda: home.state().attributes["installed_version"] == named
                         and not home.state().attributes["in_progress"], "the late rollback is carried out")
        home.runs(named)
        check(len(await lab.attempts()) == before + 1 and len(proxy.lines) == 1, "it ran once")


async def scenario(root, mode):
    guests = {"boot": exercise, "boot-ssh": exercise_ssh, "nand": nand_exercise, "ubi-update": ubi_update_exercise,
              "ubi-ssh": ubi_ssh_exercise, "ubi-ssh-rounds": ubi_ssh_rounds_exercise}
    if mode in guests:
        lab = Lab(root)
        await guests[mode](Home(lab), check, lab.config)
        return
    lab = Aside(Lab(root))
    real = mode in ("real", "real-rounds")
    await lab.prepare(real)
    try:
        home = Home(lab)
        for name in ("one",) if real else ("one", "two"):
            await lab.start(name)
        await home.start()
        check(__version__ == "2026.12.2", f"Home Assistant Core {__version__}")
        promoted, = await websocket(home, {"type": "http/config/promote"})
        check(promoted["success"], "the HTTP configuration is confirmed, so Home Assistant does not restart itself")
        result = await home.add_entry()
        check(result["errors"] == {"base": "cannot_connect"}, "the flow reports a missing controller")
        home.hass.config_entries.flow.async_abort(result["flow_id"])
        await lab.start("controller")
        await lab.serving()
        await asyncio.sleep(1)
        result = await home.add_entry()
        check(result["type"] == "create_entry" and not result["data"], "the entry stores nothing")
        await home.hass.async_block_till_done()
        home.runs("1.0")
        if real:
            if mode == "real-rounds":
                await real_rounds(home)
            else:
                await new_build(home)
                await real_files(home)
            await home.stop()
            return
        home.runs("1.0", TWO)
        if mode == "guard":
            await rollback_guard(home)
            await home.stop()
            return
        if mode == "fallback":
            await late_fallback(home)
        if mode == "unclear":
            await unclear(home)
        if mode in ("checks", "outages", "all"):
            if mode != "outages":
                await selection(home)
                await voice(home)
                await normal_use(home)
                await concurrency(home)
                await lost_answers(home)
                await failures(home)
                await unclear(home)
            await outages(home)
            target, before = await restarts(home)
            await home.stop()
            again = await asyncio.create_subprocess_exec(
                sys.executable, __file__, "resume", root, target, str(before), mode
            )
            if await again.wait():
                raise SystemExit("FAIL: after the restart of Home Assistant")
            return
        if mode in ("rounds", "all"):
            await rounds(home)
        await home.stop()
    finally:
        await lab.close()


async def resumed(root, target, before, mode):
    lab = Aside(Lab(root))
    home = Home(lab)
    try:
        stored = await stored_issues(lab)
        await home.start()
        await after_restart(home, target, int(before), stored)
        if mode == "all":
            await rounds(home)
        await home.stop()
    finally:
        await lab.close()


async def in_own_directory(mode):
    root = await asyncio.to_thread(tempfile.mkdtemp)
    try:
        await scenario(root, mode)
    finally:
        await asyncio.to_thread(shutil.rmtree, root)


def run(coroutine, word):
    logging.getLogger("homeassistant.util.loop").addHandler(Blocked())
    loop = runner.create_event_loop()
    try:
        loop.run_until_complete(coroutine)
        loop.run_until_complete(loop.shutdown_asyncgens())
        loop.run_until_complete(loop.shutdown_default_executor())
    finally:
        loop.close()
    check(not blocked, f"Home Assistant saw no blocking call in its event loop {blocked}")
    print(f"{word}: {checks} checks", flush=True)


def main():
    if sys.argv[1] == "resume":
        run(resumed(*sys.argv[2:]), "note: after the restart")
        return
    mode = sys.argv[1]
    if mode not in ("boot", "boot-ssh", "nand", "ubi-update", "ubi-ssh", "ubi-ssh-rounds", "checks", "guard", "fallback", "unclear", "outages", "rounds", "all", "real", "real-rounds"):
        raise SystemExit("mode: boot, boot-ssh, nand, ubi-update, ubi-ssh, ubi-ssh-rounds, checks, guard, fallback, unclear, outages, rounds, all, real or real-rounds")
    os.sched_setaffinity(0, {min(os.sched_getaffinity(0))})
    check_isolation()
    if mode == "all":
        subprocess.run([sys.executable, __file__, "boot"], check=True)
        subprocess.run([sys.executable, __file__, "fallback"], check=True)
        subprocess.run([sys.executable, __file__, "guard"], check=True)
    run(in_own_directory(mode), "PASS")


main()
