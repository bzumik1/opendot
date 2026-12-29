import argparse
import asyncio
import base64
import contextlib
import importlib.util
import ipaddress
import json
import os
import pathlib
import subprocess
import time

from aioesphomeapi import APIClient
from homeassistant.components.http.config import async_get_and_load_store
from homeassistant.config_entries import ConfigEntryState
from homeassistant.helpers import entity_registry

spec = importlib.util.spec_from_file_location("ha_core_check", pathlib.Path(__file__).with_name("ha-core-check.py"))
base = importlib.util.module_from_spec(spec)
spec.loader.exec_module(base)
check, until, say = base.check, base.until, base.say

NAME = "opendot-000001"
PORT = 6053
HOME_ASSISTANT = "192.0.2.2/24"
SERVICE = "/etc/init.d/S60opendot-agent"
SUPERVISE = "/usr/sbin/opendot-agent-supervise"
KEY = "/etc/opendot/api.key"
MESSAGES = "/var/log/messages"
LOST = 240
PLAIN_HELLO = b"\x00\x00\x01"
SSH = r"""#!/bin/sh
shift
printf '%s' "$1" | sed 's#/proc/mounts#/run/bench/mounts#' > /run/bench/remote.sh
exec sh /run/bench/remote.sh
"""
MOUNTS = "overlay / overlay rw,lowerdir=/mnt/lower,upperdir=/mnt/overlay/upper,workdir=/mnt/overlay/work 0 0\n"
NO_START = f"""#!/bin/sh
[ $# -gt 0 ] || exit 1
exec {SUPERVISE} "$@"
"""


class Echo:
    def __init__(self, path):
        self.path = path
        self.secrets = []

    async def exchange(self, request, timeout):
        async with asyncio.timeout(timeout + 10):
            while True:
                try:
                    reader, writer = await asyncio.open_unix_connection(self.path)
                    break
                except (FileNotFoundError, ConnectionRefusedError):
                    await asyncio.sleep(0.1)
            writer.write(json.dumps(request).encode() + b"\n")
            await writer.drain()
            answer = json.loads(await reader.readline())
            writer.close()
            await writer.wait_closed()
        return answer["status"], answer["output"]

    async def run(self, command, timeout=40):
        return await self.exchange({"command": command, "timeout": timeout}, timeout)

    async def hold(self, port):
        status, output = await self.exchange({"hold": port}, 10)
        check(status == 0, f"the test holds port {port} ({output})")

    async def release(self):
        await self.exchange({"release": True}, 10)

    async def ok(self, command, timeout=40):
        status, output = await self.run(command, timeout)
        if status != 0:
            raise SystemExit(f"FAIL: {command}: {status}: {self.safe(output)}")
        return output.strip()

    def safe(self, text):
        for secret in self.secrets:
            text = text.replace(secret, "<key>")
        return text

    async def write(self, path, text, mode="600"):
        encoded = base64.b64encode(text.encode()).decode()
        await self.ok(f"rm -rf {path}; umask 077; echo {encoded} | base64 -d > {path} && chmod {mode} {path}")

    async def agents(self):
        return (await self.ok("pidof opendot-agent || true")).split()

    async def agent(self):
        found = await self.agents()
        check(len(found) == 1, f"one agent runs on the Echo ({len(found)})")
        return found[0]

    async def address(self):
        return (await self.ok("ip -4 -o addr show dev wlan0")).split()[3]

    async def install_ram(self, key, setup=""):
        self.secrets.append(key)
        await self.write("/run/bench/echo.key", f"{base.MAC} {key}\n")
        status, output = await self.run(
            f"{setup} OPENDOT_SSH=/run/bench/ssh sh /tools/opendot-api-key.sh install-ram /run/bench/echo.key root@echo.invalid"
        )
        check(not any(secret in output for secret in self.secrets), "install-ram prints no key")
        say("".join(f"  install-ram: {line}\n" for line in output.splitlines()) + f"  install-ram: status {status}")
        return status, output


def new_key():
    return base64.b64encode(os.urandom(32)).decode()


async def probe(host):
    try:
        async with asyncio.timeout(5):
            reader, writer = await asyncio.open_connection(host, PORT)
    except OSError:
        return None
    with contextlib.suppress(OSError):
        writer.write(PLAIN_HELLO)
        await writer.drain()
    try:
        async with asyncio.timeout(5):
            return await reader.read(256)
    except OSError:
        return b""
    finally:
        writer.close()
        with contextlib.suppress(OSError):
            await writer.wait_closed()


async def closed_outside(echo, host, label, seconds):
    deadline = time.monotonic() + seconds
    probes = 0
    while time.monotonic() < deadline:
        answer = await probe(host)
        if answer is not None:
            raise SystemExit(f"FAIL: {label}: port {PORT} answers on the network with {answer[:16]!r}")
        probes += 1
        await asyncio.sleep(0.05)
    check(probes > 10, f"{label}: {probes} connections from outside are refused in {seconds} s")
    log = await echo.ok(f"cat {MESSAGES}")
    check("with plaintext" not in log.split("starting with the key")[-1] or "starting with the key" not in log,
          f"{label}: no plaintext after the key file was seen")


def discoveries(hass):
    return [flow for flow in hass.config_entries.flow.async_progress() if flow["handler"] == "esphome"]


async def without_key(hass, echo, host):
    check((await echo.run(f"{SERVICE} start"))[0] == 0, "the service starts without a key")
    check("loopback only" in await echo.ok(f"{SERVICE} check"), "it serves on loopback only")
    check((await echo.run(f"{SERVICE} check encrypted"))[0] == 1, "that does not pass for encrypted")
    await closed_outside(echo, host, "without a key", 3)
    command = (await echo.ok(f"tr '\\0' ' ' < /proc/{await echo.agent()}/cmdline")).strip()
    check(command == "/usr/bin/opendot-agent serve --interface wlan0 --listen 127.0.0.1:6053 --name-file /etc/opendot/name", "the agent gets no voice and no mDNS option")
    check(not discoveries(hass), "Home Assistant discovers nothing")


async def bad_keys(hass, echo, host):
    good = new_key()
    echo.secrets.append(good)
    cases = {
        "no key in the file": ("not a key\n", "600"),
        "an empty file": ("", "600"),
        "a readable file": (f"{base.MAC} {good}\n", "644"),
        "another device's key": (f"02:00:00:00:00:09 {good}\n", "600"),
        "a short key": (f"{base.MAC} {good[:20]}\n", "600"),
        "the zero key": (f"{base.MAC} {base64.b64encode(bytes(32)).decode()}\n", "600"),
        "a dangling link": None,
        "a directory": None,
    }
    for label, content in cases.items():
        if content:
            await echo.write(KEY, *content)
        elif label == "a directory":
            await echo.ok(f"rm -rf {KEY}; mkdir {KEY}")
        else:
            await echo.ok(f"rm -rf {KEY}; ln -s /run/nowhere {KEY}")
        check((await echo.run(f"{SERVICE} restart"))[0] == 0, f"{label}: the service restarts")
        await closed_outside(echo, host, label, 3)
        check((await echo.run(f"{SERVICE} check encrypted"))[0] == 1, f"{label}: the check fails")
    check(not discoveries(hass), "none of them is advertised to Home Assistant")
    await echo.ok(f"{SERVICE} stop; rm -rf {KEY}")


async def discovered(hass, echo, host, key):
    status, output = await echo.install_ram(key)
    check(status == 0 and "\nactivated: " in output, "install-ram activates the key")
    await until(lambda: discoveries(hass), "Home Assistant discovers the agent over mDNS", 30)
    flow = discoveries(hass)[0]
    check(flow["context"]["source"] == "zeroconf" and flow["context"]["unique_id"] == base.MAC.lower(),
          "the discovery carries the device's MAC address")
    manager = hass.config_entries.flow
    result = await manager.async_configure(flow["flow_id"], {})
    check(result.get("step_id") == "encryption_key", "adding it asks for the encryption key")
    result = await manager.async_configure(flow["flow_id"], {"noise_psk": new_key()})
    check(result.get("errors") == {"base": "invalid_psk"}, "a wrong key is refused")
    result = await manager.async_configure(flow["flow_id"], {"noise_psk": key})
    check(result["type"] == "create_entry", "the right key adds the device")
    entry = result["result"]
    check(entry.data["host"] == host, "the entry has the discovered address")
    await until(lambda: entry.state is ConfigEntryState.LOADED, "the entry is loaded")
    return entry


async def only_uptime(hass, echo, entry, key, host):
    registry = entity_registry.async_get(hass)
    await until(lambda: entity_registry.async_entries_for_config_entry(registry, entry.entry_id), "an entity appears")
    await hass.async_block_till_done()
    items = entity_registry.async_entries_for_config_entry(registry, entry.entry_id)
    check([item.domain for item in items] == ["sensor"], "the uptime sensor is the only entity, there is no satellite")
    client = APIClient(host, PORT, None, noise_psk=key)
    await client.connect(login=True)
    info = await client.device_info()
    await client.disconnect()
    check(info.voice_assistant_feature_flags == 0, "the agent advertises no voice feature")
    await no_devices(echo)
    return items[0].entity_id


async def no_devices(echo):
    agent = await echo.agent()
    links = (await echo.ok(f"for fd in /proc/{agent}/fd/*; do readlink $fd; done")).splitlines()
    check(links and all(link in ("/dev/null", "/dev/urandom") or link.startswith(("socket:", "pipe:")) for link in links),
          f"the agent has no hardware device open ({', '.join(sorted({link.split(':')[0] for link in links}))})")


async def plaintext_refused(echo, host):
    answer = await probe(host)
    check(answer is not None and NAME.encode() not in answer and b"opendot-agent" not in answer,
          f"a plaintext client from outside gets no session ({answer!r})")


def online(hass, sensor):
    return hass.states.get(sensor).state not in ("unavailable", "unknown")


def reconnections(hass, sensor):
    seen, lost = [], []

    def changed(event):
        if event.data["entity_id"] != sensor:
            return
        if not online(hass, sensor):
            lost.append(event)
        elif lost:
            seen.append(event)

    hass.bus.async_listen("state_changed", changed)
    return seen


async def back(hass, sensor, label, seen=None):
    started = time.monotonic()
    await until(lambda: online(hass, sensor) and (seen is None or seen), f"{label}: Home Assistant is connected again", LOST)
    say(f"  {label}: after {time.monotonic() - started:.1f} s")


async def gone(hass, sensor, label):
    started = time.monotonic()
    await until(lambda: not online(hass, sensor), f"{label}: Home Assistant marks it unavailable", LOST)
    say(f"  {label}: after {time.monotonic() - started:.1f} s")


async def new_address(hass, echo, entry, sensor, host):
    agent = await echo.agent()
    old = ipaddress.ip_interface(await echo.address())
    new = ipaddress.ip_interface(f"{old.network.network_address + 200}/{old.network.prefixlen}")
    await echo.ok(f"ip addr del {old} dev wlan0 && ip addr add {new} brd + dev wlan0")
    await gone(hass, sensor, "new address")
    await back(hass, sensor, "new address")
    check(entry.data["host"] == str(new.ip) != host, "the entry follows the announced address")
    check(await echo.agent() == agent, "the same agent process serves it")
    return str(new.ip)


async def link_loss(hass, echo, sensor):
    agent = await echo.agent()
    await echo.ok("ip link set wlan0 down")
    await gone(hass, sensor, "link down")
    await echo.ok("ip link set wlan0 up")
    await back(hass, sensor, "link up")
    check(await echo.agent() == agent, "the agent outlives the lost link")


async def restarts(hass, echo, sensor):
    for action in ("restart", "reload"):
        seen = reconnections(hass, sensor)
        agent = await echo.agent()
        check((await echo.run(f"{SERVICE} {action}"))[0] == 0, f"{action} succeeds")
        check("encrypted" in await echo.ok(f"{SERVICE} check encrypted"), f"{action}: the new agent serves encrypted")
        check(await echo.agent() != agent, f"{action} replaces the agent")
        await back(hass, sensor, action, seen)


async def repeated_terms(hass, echo, sensor):
    for label, setup, limit in (
        ("5 stops at once", f"for i in 1 2 3 4 5; do {SUPERVISE} stop & done; wait", 5),
        ("30 TERMs to the supervisor and the agent", "i=0; while [ $i -lt 30 ]; do kill $s $a 2>/dev/null; i=$((i+1)); sleep 0.02; done", 5),
    ):
        await back(hass, sensor, label)
        agent = await echo.agent()
        started = time.monotonic()
        await echo.run(
            f"s=$(cat /run/opendot-agent.pid); a={agent}; {setup}; "
            "while [ -d /proc/$s ] || [ -d /proc/$a ]; do sleep 0.05; done"
        )
        elapsed = time.monotonic() - started
        check(elapsed < limit, f"{label}: supervisor and agent end in {elapsed:.2f} s, less than {limit} s")
        check(not await echo.agents() and not await echo.ok("ls /run | grep opendot-agent | grep -v lock || true"),
              f"{label}: no agent and no PID file is left")
        check((await echo.run(f"{SERVICE} start && {SERVICE} check encrypted"))[0] == 0, f"{label}: the service starts again")


async def stuck_agent(hass, echo, sensor, key, second):
    await back(hass, sensor, "before the stuck agent")
    agent = await echo.agent()
    await echo.ok(f"kill -STOP {agent}")
    started = time.monotonic()
    status, output = await echo.install_ram(second)
    elapsed = time.monotonic() - started
    check(status == 4 and "NOT ACTIVATED" in output and "\nactivated" not in output, f"a stop that fails: stored, not activated ({elapsed:.1f} s)")
    check(second in await echo.ok(f"cat {KEY}"), "the new key is stored")
    check(await echo.agent() == agent, "the old agent is still there")
    status, output = await echo.run(f"{SERVICE} start")
    check(status == 1 and "still stopping" in output, "start does not hide it")
    await echo.ok(f"kill -CONT {agent}; while [ -d /proc/{agent} ]; do sleep 0.05; done")
    check((await echo.run(f"{SERVICE} restart && {SERVICE} check encrypted"))[0] == 0, "the advised restart activates the stored key")


async def new_key_asked(hass, echo, entry, sensor, second):
    await until(
        lambda: any(flow["context"]["source"] == "reauth" for flow in discoveries(hass)),
        "Home Assistant asks for the new key", LOST,
    )
    check(not online(hass, sensor), "the old key no longer works")
    flow = next(flow for flow in discoveries(hass) if flow["context"]["source"] == "reauth")
    result = await hass.config_entries.flow.async_configure(flow["flow_id"], {"noise_psk": second})
    check(result.get("reason") == "reauth_successful", "Home Assistant takes the new key")
    await until(lambda: entry.state is ConfigEntryState.LOADED, "the entry is loaded again", 60)
    await back(hass, sensor, "new key")


async def failed_starts(hass, echo, key):
    await echo.write("/run/bench/no-start", NO_START, "700")
    status, output = await echo.install_ram(key, "OPENDOT_SUPERVISE=/run/bench/no-start")
    check(status == 4 and "NOT ACTIVATED" in output and "\nactivated" not in output, "a start that fails: stored, not activated")
    check(not await echo.agents(), "no agent runs then")
    await echo.hold(PORT)
    try:
        status, output = await echo.install_ram(key)
        check(status == 5 and "NOT ACTIVATED" in output and "\nactivated" not in output, "a port held by another process: stored, not activated")
    finally:
        await echo.release()
    status, output = await echo.install_ram(key)
    check(status == 0 and "\nactivated" in output, "the same key is activated once nothing is in the way")


async def revoked(hass, echo, sensor, host):
    await echo.ok(f"rm -f {KEY}")
    check((await echo.run(f"{SERVICE} restart"))[0] == 0, "the service restarts without the key")
    await closed_outside_after_revoke(echo, host)
    await gone(hass, sensor, "key removed")


async def closed_outside_after_revoke(echo, host):
    check("loopback only" in await echo.ok(f"{SERVICE} check"), "without the key it is back on loopback")
    for _ in range(40):
        if await probe(host) is not None:
            raise SystemExit("FAIL: the port answers on the network without a key")
        await asyncio.sleep(0.05)
    check(True, "key removed: 40 connections from outside are refused")


async def finished(echo):
    check((await echo.run(f"{SERVICE} stop"))[0] == 0 and not await echo.agents(), "the service stops")
    left = await echo.ok("ps -o args | grep -e opendot-agent -e 'logger -t' | grep -v grep || true")
    check(not left, f"no process of the service is left ({left})")
    log = await echo.ok(f"cat {MESSAGES}")
    check("serving the ESPHome native API" in log, "the agent's log is in the system log")
    check(not any(secret in log for secret in echo.secrets), "no key is in the system log")
    check("panicked at" not in log, "the agent never panicked")
    check("voice" not in log, "the system log never mentions voice")


async def scenario(hass, control, key_file, key, second):
    echo = Echo(control)
    echo.secrets += [key, second]
    await (await async_get_and_load_store(hass)).async_promote_pending()
    await echo.ok("mkdir -p /run/bench")
    await echo.write("/run/bench/ssh", SSH, "700")
    await echo.write("/run/bench/mounts", MOUNTS)
    host = (await echo.address()).split("/")[0]
    await without_key(hass, echo, host)
    await bad_keys(hass, echo, host)
    entry = await discovered(hass, echo, host, key)
    sensor = await only_uptime(hass, echo, entry, key, host)
    await plaintext_refused(echo, host)
    await restarts(hass, echo, sensor)
    await link_loss(hass, echo, sensor)
    host = await new_address(hass, echo, entry, sensor, host)
    await repeated_terms(hass, echo, sensor)
    await stuck_agent(hass, echo, sensor, key, second)
    await new_key_asked(hass, echo, entry, sensor, second)
    await failed_starts(hass, echo, second)
    await back(hass, sensor, "after the failed starts")
    await no_devices(echo)
    await revoked(hass, echo, sensor, host)
    await finished(echo)


async def attach(control):
    echo = Echo(control)
    await echo.ok(f"ip link set veth0 netns {os.getpid()}")
    for command in (
        "ip link set veth0 name eth0",
        f"ip addr add {HOME_ASSISTANT} brd + dev eth0",
        "ip link set eth0 up",
        "ip route add 224.0.0.0/4 dev eth0",
    ):
        subprocess.run(command.split(), check=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("control")
    control = parser.parse_args().control
    asyncio.run(attach(control))
    base.CONFIGURATION += "zeroconf:\n"
    base.run(control, scenario)
