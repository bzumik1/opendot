import asyncio
import json
import pathlib
import shutil
import socket
import tempfile

from homeassistant import bootstrap, runner
from homeassistant.auth.const import GROUP_ID_ADMIN, GROUP_ID_USER
from homeassistant.components.homeassistant.exposed_entities import async_expose_entity
from homeassistant.core import Context
from homeassistant.exceptions import HomeAssistantError, Unauthorized
from homeassistant.helpers import entity_registry as er, issue_registry as ir

CONFIGURATION = """\
homeassistant:
  name: U-Boot OTA test
  time_zone: UTC
http:
  server_host: 127.0.0.1
  server_port: 8123
conversation:
repairs:
logger:
  default: warning
"""
SYSTEM = "update.one"
UBOOT = "update.one_u_boot"
OLD = "2026.10-1"
NEW = "2026.10-2"

checks = 0


def check(condition, message):
    global checks
    if not condition:
        raise SystemExit(f"FAIL: {message}")
    checks += 1
    print(f"ok: {message}", flush=True)


def loader(**changes):
    return {
        "running": OLD, "slot": "a", "state": "stable a", "offer": NEW, "versions": [OLD, NEW],
        "blocked": [], "job": None, "last": None, "note": None,
    } | changes


class Controller:
    def __init__(self, path):
        self.path = path
        self.received = []
        self.refuse = None
        self.outcome = {"ok": True, "state": "open", "error": None}
        self.uboot = {"one": None}
        self.old = {"two"}

    async def start(self):
        self.server = await asyncio.start_unix_server(self.serve, self.path)

    async def stop(self):
        self.server.close()
        await asyncio.to_thread(self.path.unlink, missing_ok=True)

    def device(self, name):
        status = {
            "id": name, "evidence": "simulated", "reachable": True,
            "running": {"version": "1.0", "fit_sha256": "0" * 64, "slot": "a", "reason": "normal",
                        "committed": True, "undecided": False},
            "offer": "1.0", "versions": ["1.0"], "blocked": [], "previous": None, "job": None,
            "last": None, "reverted": False, "last_trial_refusal": None, "note": None,
        }
        return status if name in self.old else status | {"uboot": self.uboot[name]}

    async def serve(self, reader, writer):
        line = (await reader.readline()).decode().split()
        if line == ["status"]:
            answer = {"ok": True, "devices": [self.device("one"), self.device("two")]}
        elif line[0] == "result":
            answer = self.outcome
        else:
            self.received.append([line[0], *line[2:]])
            answer = {"ok": False, "error": self.refuse} if self.refuse else {"ok": True}
        writer.write(json.dumps(answer).encode() + b"\n")
        writer.close()


class Home:
    def __init__(self, hass, controller):
        self.hass = hass
        self.controller = controller

    async def users(self):
        create = self.hass.auth.async_create_user
        self.admin = await create("Operator", group_ids=[GROUP_ID_ADMIN])
        self.guest = await create("Guest", group_ids=[GROUP_ID_USER])

    async def shows(self, **changes):
        self.controller.uboot["one"] = loader(**changes)
        await self.refresh()
        return self.hass.states.get(UBOOT)

    async def refresh(self):
        await self.hass.config_entries.async_entries("opendot_ota")[0].runtime_data.async_refresh()
        await self.hass.async_block_till_done()

    async def call(self, service, user="admin", **data):
        await self.hass.services.async_call(
            "update" if service == "install" else "opendot_ota", service,
            {"entity_id": UBOOT, **data}, blocking=True,
            context=Context(user_id=getattr(self, user).id if user else None),
        )

    async def fails(self, key, service, sent, user="admin", **data):
        before = len(self.controller.received)
        try:
            await self.call(service, user, **data)
        except Unauthorized:
            got = "unauthorized"
        except HomeAssistantError as err:
            got = err.translation_key
            check("{" not in str(err) and len(str(err)) > 12, f"the operator reads: {err}")
        else:
            got = "accepted"
        check(got == key, f"{service} by {user or 'nobody'} is answered with {key} (got {got})")
        check(self.controller.received[before:] == sent, f"the controller received {sent}")


async def entities(home):
    registry = er.async_get(home.hass)
    check(home.hass.states.get(SYSTEM).state == "off" and home.hass.states.get(UBOOT) is None,
          "a device without a U-Boot report has only its system entity")
    state = await home.shows()
    check(state.state == "on" and state.attributes["installed_version"] == OLD
          and state.attributes["latest_version"] == NEW and state.attributes["slot"] == "a",
          "the U-Boot entity appears with the first report")
    check(registry.async_get(UBOOT).unique_id == "one/uboot"
          and registry.async_get(UBOOT).device_id == registry.async_get(SYSTEM).device_id,
          "it belongs to the same device and its identifier cannot be a device name")
    check(home.hass.states.get("update.two_u_boot") is None
          and home.hass.states.get("update.two").state == "off",
          "a controller without U-Boot updates keeps working")
    state = await home.shows(running=NEW, slot="b")
    check(state.state == "off", "the offered build is running")
    home.controller.uboot["one"] = None
    await home.refresh()
    check(home.hass.states.get(UBOOT).state == "unavailable"
          and home.hass.states.get(SYSTEM).state == "off",
          "a missing report makes only the U-Boot entity unavailable")


async def summaries(home):
    job = {"request": "0" * 32, "version": NEW, "trial": True}
    state = await home.shows(job=job, note="commit_unreachable")
    check(state.attributes["in_progress"] and state.attributes["job_phase"] == "trial"
          and "returns to its proven U-Boot" in state.attributes["release_summary"],
          "an unreachable trial is explained")
    last = {"request": "0" * 32, "version": NEW, "error": "trial_failed"}
    state = await home.shows(last=last, blocked=[NEW])
    check(state.attributes["release_summary"]
          == f"Last U-Boot update to {NEW} failed: trial_failed. {NEW} is blocked on all devices.",
          "a failed trial and its block are shown")
    state = await home.shows(note="running_loader_unknown")
    check("Add a signed bundle of that build" in state.attributes["release_summary"],
          "a missing bundle of the running U-Boot is explained")


async def requests(home):
    await home.shows()
    sent = [["uboot-install", "one", NEW]]
    home.controller.outcome = {"ok": True, "state": "done", "error": None}
    await home.fails("accepted", "install", sent)
    await home.fails("accepted", "install", [["uboot-install", "one", OLD]], version=OLD)
    for error in ("trial_failed", "sync_failed", "running_loader_unknown", "stage_failed",
                  "another_loader_running", "trial_unknown", "build_not_available", "device_silent"):
        home.controller.outcome = {"ok": True, "state": "failed", "error": error}
        await home.fails(error, "install", sent)
    home.controller.outcome = {"ok": True, "state": "failed", "error": "device_refused:foreign-loader"}
    await home.fails("job_failed", "install", sent)
    for refusal in ("build_failed", "busy", "already_running", "attempt_open"):
        home.controller.refuse = refusal
        await home.fails(refusal, "install", sent)
    home.controller.refuse = None
    await home.fails("accepted", "allow_retry", [["uboot-allow-retry", "one", NEW]], version=NEW)
    await home.fails("uboot_unsupported", "rollback", [])
    await home.fails("uboot_unsupported", "abandon", [])


async def operators(home):
    for user, key in (("guest", "unauthorized"), (None, "operator_only")):
        await home.fails(key, "install", [], user)
        await home.fails(key, "allow_retry", [], user, version=NEW)
    async_expose_entity(home.hass, "conversation", UBOOT, True)
    await home.fails("exposed_to_assistant", "install", [])
    async_expose_entity(home.hass, "conversation", UBOOT, False)


async def reports(home):
    home.controller.uboot["one"] = None
    await home.refresh()
    await home.fails("request_not_sent", "allow_retry", [], version=NEW)
    shown = [i.translation_placeholders for i in ir.async_get(home.hass).issues.values()
             if i.domain == "opendot_ota"]
    check(shown == [{"device": "one", "request": f"uboot-allow_retry {NEW}"}],
          "a request that was not sent is reported for the device and names U-Boot")


async def scenario(root):
    config = root / "config"
    (config / "opendot_ota").mkdir(parents=True)
    shutil.copytree("/integration", config / "custom_components")
    (config / "configuration.yaml").write_text(CONFIGURATION)
    controller = Controller(config / "opendot_ota" / "control.sock")
    await controller.start()
    hass = await bootstrap.async_setup_hass(
        runner.RuntimeConfig(config_dir=str(config), skip_pip=True)
    )
    check(hass is not None and not hass.config.recovery_mode, "Home Assistant is set up")
    await hass.async_start()
    home = Home(hass, controller)
    await home.users()
    flow = hass.config_entries.flow
    form = await flow.async_init("opendot_ota", context={"source": "user"})
    await flow.async_configure(form["flow_id"], {})
    await hass.async_block_till_done()
    for part in (entities, summaries, requests, operators, reports):
        await part(home)
    await hass.async_stop(force=True)
    await controller.stop()


def main():
    check([name for _, name in socket.if_nameindex()] == ["lo"], "the container has no network")
    root = pathlib.Path(tempfile.mkdtemp())
    loop = runner.create_event_loop()
    try:
        loop.run_until_complete(scenario(root))
    finally:
        loop.close()
        shutil.rmtree(root)
    print(f"PASS: {checks} checks", flush=True)


main()
