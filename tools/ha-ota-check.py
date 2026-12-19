import asyncio
import contextlib
import os
import pathlib
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time

import aiohttp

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
from homeassistant.helpers.chat_session import async_get_chat_session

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
ROUNDS = 50
TRIAL_LIMIT_MS = "4000"

checks = 0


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
        self.config = self.root / "config"
        self.socket = self.config / "opendot_ota" / "control.sock"
        self.processes = {}

    def prepare(self):
        self.state.mkdir()
        self.socket.parent.mkdir(parents=True)
        shutil.copytree("/integration", self.config / "custom_components")
        (self.config / "configuration.yaml").write_text(CONFIGURATION)
        key = subprocess.run(
            ["/controller", "init", self.state], check=True, capture_output=True, text=True
        ).stdout.strip()
        registry = subprocess.run(
            ["/simulator", "create", self.root, key, "1.1", "one,two", *BUILDS],
            check=True, capture_output=True, text=True,
        ).stdout
        (self.state / "registry").write_text(registry)

    def start(self, name):
        if name == "controller":
            command = ["/controller", "serve", self.state, self.socket, "--simulation",
                       "--idle-ms", "300", "--step-ms", "50", "--link-timeout-ms", "3000",
                       "--prepare-limit-ms", "30000"]
        else:
            command = ["/simulator", "run", self.root, name, TRIAL_LIMIT_MS]
        self.processes[name] = subprocess.Popen(command)

    def kill(self, name):
        process = self.processes.pop(name)
        process.send_signal(signal.SIGKILL)
        process.wait()

    def fault(self, name, text):
        (self.root / name / "fault").write_text(text)

    def heal(self, name):
        (self.root / name / "fault").unlink(missing_ok=True)

    def attempts(self):
        lines = (self.state / "ledger").read_text().splitlines()
        return [line for line in lines if line.startswith(("started", "committed", "failed", "retry"))]

    def committed(self):
        return sum(line.startswith("committed") for line in self.attempts())

    def close(self):
        for name in list(self.processes):
            self.kill(name)


class Proxy:
    def __init__(self, lab):
        self.front = lab.socket
        self.back = lab.socket.with_name("real.sock")
        self.drop = 0
        self.seen = []

    async def __aenter__(self):
        self.front.rename(self.back)
        self.server = await asyncio.start_unix_server(self.serve, self.front)
        return self

    async def __aexit__(self, *_):
        self.server.close()
        self.front.unlink(missing_ok=True)
        self.back.rename(self.front)

    async def serve(self, reader, writer):
        line = await reader.readline()
        there, back = await asyncio.open_unix_connection(self.back)
        back.write(line)
        answer = await there.readline()
        back.close()
        operation = line.split()[0].decode()
        if operation in ("install", "rollback"):
            self.seen.append((line, answer))
            if self.drop:
                self.drop -= 1
                answer = b""
        writer.write(answer)
        writer.close()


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
        before = self.lab.attempts()
        try:
            await self.call(service, entity, user, **data)
        except Unauthorized:
            got = "unauthorized"
        except HomeAssistantError as err:
            got = err.translation_key
        else:
            got = "accepted"
        check(got == key, f"{service} {data or ''} by {user or 'nobody'} is refused: {key} (got {got})")
        check(self.lab.attempts() == before, "and no attempt was added or changed")

    async def fails(self, key, service, entity=ONE, **data):
        try:
            await self.call(service, entity, **data)
        except HomeAssistantError as err:
            check(err.translation_key == key, f"{service} {data} fails with {key} (got {err.translation_key})")
            check("{" not in str(err) and len(str(err)) > 12, f"the operator reads: {err}")
        else:
            raise SystemExit(f"FAIL: {service} {data} did not fail with {key}")

    async def until(self, condition, message, seconds=40):
        try:
            async with asyncio.timeout(seconds):
                while not condition():
                    await asyncio.sleep(0.05)
        except TimeoutError:
            state = self.state()
            raise SystemExit(f"FAIL: timeout: {message}: {state and state.as_dict()}") from None
        check(True, message)

    def runs(self, version, entity=ONE):
        state = self.state(entity)
        a = state.attributes
        right = a["installed_version"] == version and a["committed"] is True and not a["in_progress"]
        check(right, f"{entity} runs committed {version} in slot {a['slot']}")


async def websocket(home, *messages):
    auth = home.hass.auth
    refresh = await auth.async_create_refresh_token(home.admin, "http://127.0.0.1:8123/")
    access = auth.async_create_access_token(refresh)
    answers = []
    async with aiohttp.ClientSession() as session:
        async with session.ws_connect("http://127.0.0.1:8123/api/websocket") as ws:
            await ws.receive_json()
            await ws.send_json({"type": "auth", "access_token": access})
            check((await ws.receive_json())["type"] == "auth_ok", "an administrator signs in over the websocket")
            for number, message in enumerate(messages, 1):
                await ws.send_json({"id": number, **message})
                answers.append(await ws.receive_json())
    auth.async_remove_refresh_token(refresh)
    return answers


async def background(coroutine):
    task = asyncio.create_task(coroutine)
    await asyncio.sleep(0)
    return task


async def selection(home):
    lab = home.lab
    for version in ["9.9", "../1.1", "/etc/passwd", "1.1;reboot", "1.1 1.2", "1.1\nstatus"]:
        key = "job_failed" if any(c.isspace() for c in version) else "unknown_build"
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
    check(not lab.attempts(), "no refusal reached the ledger")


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
    check(not home.lab.attempts() and not home.state().attributes["in_progress"], "voice starts no update")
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
    check(not home.lab.attempts(), "an automation starts no update")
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
    home.lab.fault("one", "lose-request install 40")
    first = await background(home.call("install", version="1.1"))
    await home.until(lambda: home.state().attributes["in_progress"], "the entity shows the job")
    check(home.state().attributes["job_phase"] == "preparing", "the phase is preparing")
    await home.refused("update_in_progress", "install", version="1.1")
    await home.refused("busy", "rollback")
    await home.call("install", TWO, version="1.2")
    home.runs("1.2", TWO)
    home.lab.heal("one")
    await first
    home.runs("1.1")
    before = len(home.lab.attempts())
    together = await asyncio.gather(
        *(home.call("install", version="1.2") for _ in range(4)), return_exceptions=True
    )
    keys = sorted(getattr(r, "translation_key", "done") for r in together)
    check(keys.count("done") == 1 and len(home.lab.attempts()) == before + 1,
          f"of four simultaneous installs one runs: {keys}")
    home.runs("1.2")


async def lost_answers(home):
    async with Proxy(home.lab) as proxy:
        before = len(home.lab.attempts())
        proxy.drop = 2
        await home.call("rollback")
        requests = {line for line, _ in proxy.seen}
        check(len(proxy.seen) == 3 and len(requests) == 1, "a lost answer repeats the same request")
        check(len(home.lab.attempts()) == before + 1, "and the controller runs it once")
        home.runs("1.1")
        proxy.seen.clear()
        proxy.drop = 5
        await home.fails("request_unanswered", "install", version="1.2")
        await home.until(lambda: home.state().attributes["installed_version"] == "1.2",
                         "an update whose every answer was lost is still shown")
        await home.until(lambda: not home.state().attributes["in_progress"], "and ends")
    home.lab.fault("one", "lose-reply try 1")
    await home.call("rollback")
    home.runs("1.1")
    home.lab.fault("one", "lose-reply confirm 1")
    await home.call("rollback")
    home.runs("1.2")


async def failures(home):
    lab = home.lab
    for version in ("sick", "crash"):
        committed = lab.committed()
        await home.fails("trial_failed", "install", version=version)
        await home.until(lambda: home.state().attributes["installed_version"] == "1.2",
                         "the device is back in its committed build")
        home.runs("1.2")
        attributes = home.state().attributes
        check(attributes["last_error"] == "trial_failed" and version in attributes["release_summary"],
              f"the entity shows the failure: {attributes['release_summary']}")
        check(lab.committed() == committed, "nothing was committed")
        await home.refused("build_failed", "install", version=version)
        await home.refused("build_failed", "install", TWO, version=version)
    check(home.state().attributes["blocked_versions"] == ["sick", "crash"], "both builds are shown as blocked")
    await home.refused("unauthorized", "allow_retry", user="guest", version="sick")
    await home.call("allow_retry", version="sick")
    check(home.state().attributes["blocked_versions"] == ["crash"], "a retry is allowed for one build")
    await home.fails("trial_failed", "install", version="sick")

    committed = lab.committed()
    lab.fault("one", "lose-request confirm 100000")
    await home.fails("trial_failed", "install", version="1.1")
    check(lab.committed() == committed, "a healthy, reachable trial without the signed confirmation is not committed")
    lab.heal("one")
    await home.until(lambda: home.state().attributes["installed_version"] == "1.2", "it fell back")
    home.runs("1.2")
    await home.call("allow_retry", version="1.1")

    lab.kill("one")
    await home.fails("device_silent", "install", version="1.1")
    check(home.state().attributes["reachable"] is False, "a silent device is shown as such")
    lab.start("one")
    await home.until(lambda: home.state().attributes["reachable"], "the device is back")

    lab.fault("one", "lose-request confirm 100000")
    waiting = await background(home.fails("abandoned", "install", version="1.1"))
    await home.until(lambda: home.state().attributes["job_phase"] == "trial", "a trial is shown")
    lab.kill("one")
    await home.refused("busy", "rollback")
    await home.call("abandon")
    await waiting
    lab.heal("one")
    lab.start("one")
    await home.until(lambda: home.state().attributes["reachable"], "the abandoned device is back")
    home.runs("1.2")
    await home.call("allow_retry", version="1.1")


async def restarts(home):
    lab = home.lab
    for fault in ("install", "confirm"):
        target = "1.1" if home.state().attributes["installed_version"] == "1.2" else "1.2"
        before = len(lab.attempts())
        lab.fault("one", f"lose-request {fault} 12")
        running = await background(home.call("install", version=target))
        await home.until(lambda: home.state().attributes["in_progress"], f"a job is open ({fault} is lost)")
        lab.kill("controller")
        await home.until(lambda: home.state().state == "unavailable", "without a controller the entity is unavailable")
        lab.start("controller")
        await running
        home.runs(target)
        check(len(lab.attempts()) == before + 1, "the killed controller finished the same single attempt")

    target = "1.1" if home.state().attributes["installed_version"] == "1.2" else "1.2"
    lab.fault("one", "lose-request install 100000")
    running = await background(home.call("install", version=target))
    await home.until(lambda: home.state().attributes["in_progress"], "a job is open")
    running.cancel()
    with contextlib.suppress(asyncio.CancelledError):
        await running
    before = len(lab.attempts())
    return target, before


async def after_restart(home, target, before):
    check(home.state() is not None, "the entity is back after a restart of Home Assistant")
    lab = home.lab
    attributes = home.state().attributes
    check(attributes["in_progress"] and attributes["job_version"] == target, "and shows the job that is still open")
    await home.refused("update_in_progress", "install", version=target)
    lab.heal("one")
    await home.until(lambda: home.state().attributes["installed_version"] == target
                     and not home.state().attributes["in_progress"], "the job went on and is shown")
    home.runs(target)
    check(len(lab.attempts()) == before + 1, "and it was one attempt")


async def rounds(home):
    lab = home.lab
    start = time.monotonic()
    if home.state().attributes["installed_version"] != "1.0":
        await home.call("install", version="1.0")
    before, committed = len(lab.attempts()), lab.committed()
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
    trials = len(lab.attempts()) - before
    check(installs == ROUNDS and rollbacks == ROUNDS // 2, f"{installs} updates and {rollbacks} rollbacks called in Home Assistant")
    check(trials == installs + rollbacks and lab.committed() - committed == trials, f"{trials} trials, all committed")
    check({slots.count("a"), slots.count("b")} <= {trials // 2, trials // 2 + 1}, "the slots alternated")
    print(f"note: {time.monotonic() - start:.0f} s; simulated devices over files, not a hardware test of #21", flush=True)


async def scenario(root, mode):
    lab = Lab(root)
    lab.prepare()
    try:
        home = Home(lab)
        for name in ("one", "two"):
            lab.start(name)
        await home.start()
        check(__version__ == "2026.12.2", f"Home Assistant Core {__version__}")
        result = await home.add_entry()
        check(result["errors"] == {"base": "cannot_connect"}, "the flow reports a missing controller")
        home.hass.config_entries.flow.async_abort(result["flow_id"])
        lab.start("controller")
        while not lab.socket.exists():
            await asyncio.sleep(0.05)
        await asyncio.sleep(1)
        result = await home.add_entry()
        check(result["type"] == "create_entry" and not result["data"], "the entry stores nothing")
        await home.hass.async_block_till_done()
        home.runs("1.0")
        home.runs("1.0", TWO)
        if mode in ("checks", "all"):
            await selection(home)
            await voice(home)
            await normal_use(home)
            await concurrency(home)
            await lost_answers(home)
            await failures(home)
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
        lab.close()


async def resumed(root, target, before, mode):
    home = Home(Lab(root))
    await home.start()
    await after_restart(home, target, int(before))
    if mode == "all":
        await rounds(home)
    await home.stop()


def run(coroutine):
    loop = runner.create_event_loop()
    try:
        loop.run_until_complete(coroutine)
    finally:
        loop.close()
    print(f"PASS: {checks} checks", flush=True)


def main():
    if sys.argv[1] == "resume":
        run(resumed(*sys.argv[2:]))
        return
    mode = sys.argv[1]
    if mode not in ("checks", "rounds", "all"):
        raise SystemExit("mode: checks, rounds or all")
    os.sched_setaffinity(0, {min(os.sched_getaffinity(0))})
    check_isolation()
    with tempfile.TemporaryDirectory() as root:
        run(scenario(root, mode))


main()
