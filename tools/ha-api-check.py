import argparse
import asyncio
import base64
import importlib.util
import json
import os
import pathlib
import shutil
import socket
import struct
import subprocess
import sys
import tempfile

from aioesphomeapi import (
    APIClient,
    APIConnectionError,
    InvalidEncryptionKeyAPIError,
    ReconnectLogic,
    RequiresEncryptionAPIError,
    SensorInfo,
    SensorState,
)
from zeroconf import DNSAddress, DNSIncoming, DNSPointer, DNSService, DNSText

if "check_run" not in sys.modules:
    run_spec = importlib.util.spec_from_file_location("check_run", pathlib.Path(__file__).with_name("check_run.py"))
    sys.modules["check_run"] = importlib.util.module_from_spec(run_spec)
    run_spec.loader.exec_module(sys.modules["check_run"])
check_run = sys.modules["check_run"]
check = check_run.check

MAC = "02:00:00:00:00:01"
COMPACT_MAC = MAC.replace(":", "")
NAME = "opendot-000001"
MAX_CLIENTS = 4
AGENT_LOG = []
OPENED = (": connected",)
ENDED = (": closed (", ": rejected, ")


def start_agent(binary, port, key_file=None, options=()):
    extra = [*(["--encryption-key-file", key_file] if key_file else []), *options]
    return check_run.Process(
        [*binary, "serve", "--listen", f"127.0.0.1:{port}", "--mac", MAC, *extra], AGENT_LOG.append
    )


async def wait_listening(agent, mode, since):
    def serving():
        return [line for line in AGENT_LOG[since:] if "serving" in line]

    async with asyncio.timeout(10):
        while not serving() and agent.reader.is_alive():
            await asyncio.sleep(0.005)
    if not serving():
        raise SystemExit("FAIL: the agent did not start, no line of its log says that it serves")
    line = serving()[0]
    check(line.rstrip().endswith(f"with {mode}"), f"agent serves with {mode}")


def logged(*events):
    return sum(any(event in line for event in events) for line in list(AGENT_LOG))


async def wait_logged(count, *events):
    async with asyncio.timeout(10):
        while logged(*events) < count:
            await asyncio.sleep(0.01)


def make_client(port, psk):
    return APIClient(
        "127.0.0.1",
        port,
        None,
        client_info="opendot-check",
        noise_psk=psk,
        expected_name=NAME if psk else None,
        expected_mac=COMPACT_MAC if psk else None,
    )


async def session(port, expect_uptime, psk=None):
    ended = logged(*ENDED)
    client = make_client(port, psk)
    await asyncio.wait_for(client.connect(login=True), 10)
    info = await client.device_info()
    check(info.name == NAME, f"device name {info.name}")
    check(info.mac_address == MAC.upper(), "device MAC is the configured one")
    check(not info.uses_password, "no password")
    check(not info.api_encryption_supported, "no key provisioning offered")
    check(info.project_name == "opendot.agent", f"project {info.project_name} {info.project_version}")
    entities, services = await client.list_entities_services()
    sensors = [e for e in entities if isinstance(e, SensorInfo)]
    check(len(entities) == 1 and len(sensors) == 1 and not services, "exactly one entity, a sensor")
    uptime = sensors[0]
    check(
        uptime.object_id == "uptime"
        and uptime.unit_of_measurement == "s"
        and uptime.device_class == "duration",
        "uptime sensor metadata",
    )
    states = asyncio.Queue()
    client.subscribe_states(lambda state: states.put_nowait(state))
    state = await asyncio.wait_for(states.get(), 5)
    check(isinstance(state, SensorState) and state.key == uptime.key, "uptime state arrives")
    if expect_uptime:
        check(not state.missing_state and state.state > 0, f"uptime {state.state:.0f} s")
    else:
        check(state.missing_state, "uptime reported as missing without /proc")
    await client.disconnect()
    await wait_logged(ended + 1, *ENDED)
    return uptime.key


async def refused(port, psk, error, message):
    ended = logged(*ENDED)
    client = make_client(port, psk)
    try:
        await asyncio.wait_for(client.connect(login=True), 10)
    except error:
        await wait_logged(ended + 1, *ENDED)
        check(True, message)
    else:
        await client.disconnect()
        raise SystemExit(f"FAIL: {message}: the connection succeeded")


async def reconnect_after_restart(binary, port, key_file=None, psk=None):
    mode = "Noise encryption" if psk else "plaintext"
    since = len(AGENT_LOG)
    agent = start_agent(binary, port, key_file)
    await wait_listening(agent, mode, since)
    client = make_client(port, psk)
    connected = asyncio.Event()
    disconnected = asyncio.Event()

    async def on_connect():
        connected.set()

    async def on_disconnect(expected):
        disconnected.set()

    logic = ReconnectLogic(
        client=client,
        on_connect=on_connect,
        on_disconnect=on_disconnect,
        name=NAME,
        zeroconf_wake=False,
    )
    await logic.start()
    await asyncio.wait_for(connected.wait(), 15)
    check(True, f"ReconnectLogic connected ({mode})")
    connected.clear()
    agent.stop()
    await asyncio.wait_for(disconnected.wait(), 15)
    check(True, "client noticed the agent was killed")
    await asyncio.sleep(1)
    since = len(AGENT_LOG)
    agent = start_agent(binary, port, key_file)
    await wait_listening(agent, mode, since)
    await asyncio.wait_for(connected.wait(), 60)
    check(True, f"ReconnectLogic reconnected to the restarted agent ({mode})")
    info = await client.device_info()
    check(info.mac_address == MAC.upper(), "same identity after restart")
    await logic.stop()
    await client.disconnect()
    agent.stop()


async def concurrent_clients(port, psk):
    clients = [make_client(port, psk) for _ in range(MAX_CLIENTS)]
    await asyncio.wait_for(asyncio.gather(*(c.connect(login=True) for c in clients)), 20)
    infos = await asyncio.gather(*(c.device_info() for c in clients))
    check(all(i.name == NAME for i in infos), f"{MAX_CLIENTS} encrypted clients at once")
    await refused(port, psk, APIConnectionError, f"client {MAX_CLIENTS + 1} is turned away")
    ended = logged(*ENDED)
    await asyncio.gather(*(c.disconnect() for c in clients))
    await wait_logged(ended + MAX_CLIENTS, *ENDED)


async def unauthenticated_holders(port, psk, expect_uptime):
    loop = asyncio.get_running_loop()
    opened = loop.time()
    connected = logged(*OPENED)
    holders = []
    for _ in range(MAX_CLIENTS):
        reader, writer = await asyncio.open_connection("127.0.0.1", port)
        writer.write(b"\x01\x00\x00")
        await writer.drain()
        holders.append((reader, writer))
    await wait_logged(connected + MAX_CLIENTS, *OPENED)
    await refused(port, psk, APIConnectionError, f"{MAX_CLIENTS} clients without the key hold every slot")
    ended = logged(*ENDED)
    for reader, writer in holders:
        await asyncio.wait_for(reader.read(), 15)
        writer.close()
    elapsed = loop.time() - opened
    check(4 <= elapsed < 8, f"the agent closed them after {elapsed:.1f} s, at the 5 s handshake deadline")
    await wait_logged(ended + MAX_CLIENTS, *ENDED)
    await session(port, expect_uptime, psk)


def write_key_file(directory, name, mac, key, mode=0o600):
    path = os.path.join(directory, name)
    with open(path, "w") as file:
        file.write(f"{mac} {key}\n")
    os.chmod(path, mode)
    return path


def refused_key_file(binary, key_file, reason, message, key):
    result = subprocess.run(
        [*binary, "serve", "--listen", "127.0.0.1:0", "--mac", MAC, "--encryption-key-file", key_file],
        capture_output=True,
        text=True,
        timeout=30,
    )
    AGENT_LOG.append(result.stderr)
    check(result.returncode == 1 and reason in result.stderr, message)
    check(key not in result.stdout + result.stderr, "the key is not printed")


async def noise_suite(binary, port, expect_uptime):
    directory = tempfile.mkdtemp(prefix="opendot-noise-")
    try:
        key = base64.b64encode(os.urandom(32)).decode()
        wrong = base64.b64encode(os.urandom(32)).decode()
        key_file = write_key_file(directory, "api.key", MAC, key)
        refused_key_file(binary, os.path.join(directory, "missing.key"), "cannot read key file", "missing key file refused", key)
        refused_key_file(binary, write_key_file(directory, "open.key", MAC, key, 0o644), "chmod 600", "group-readable key file refused", key)
        refused_key_file(binary, write_key_file(directory, "other.key", "02:00:00:00:00:02", key), "different device", "key of another device refused", key)
        refused_key_file(binary, write_key_file(directory, "short.key", MAC, key[:20]), "32 bytes", "short key refused", key)

        since = len(AGENT_LOG)
        agent = start_agent(binary, port, key_file)
        try:
            await wait_listening(agent, "Noise encryption", since)
            first = await session(port, expect_uptime, key)
            second = await session(port, expect_uptime, key)
            check(first == second, "second encrypted session after disconnect, same entity key")
            await refused(port, wrong, InvalidEncryptionKeyAPIError, "wrong key refused as an invalid key")
            await refused(port, None, RequiresEncryptionAPIError, "plaintext client refused, no fallback")
            await concurrent_clients(port, key)
            await unauthenticated_holders(port, key, expect_uptime)
            await session(port, expect_uptime, key)
        finally:
            agent.stop()
        await reconnect_after_restart(binary, port, key_file, key)
        await mdns_suite(binary, port, key_file, expect_uptime)
        log = "".join(AGENT_LOG)
        check(key not in log and wrong not in log, "neither key appears in the agent log")
    finally:
        shutil.rmtree(directory)


def loopback_interface():
    names = {name for _, name in socket.if_nameindex()}
    return next(name for name in ("lo", "lo0") if name in names)


def mdns_query(port, name, kind):
    question = b"".join(bytes([len(label)]) + label.encode() for label in name.split(".")) + b"\0"
    packet = struct.pack("!6H", 0x4F44, 0, 1, 0, 0, 0) + question + struct.pack("!2H", kind, 1)
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
        sock.bind(("127.0.0.1", 0))
        sock.settimeout(3)
        sock.sendto(packet, ("127.0.0.1", port))
        data, _ = sock.recvfrom(9000)
    incoming = DNSIncoming(data)
    answers = incoming.answers() if callable(incoming.answers) else incoming.answers
    return incoming, list(answers)


def txt_properties(text):
    properties = {}
    at = 0
    while at < len(text):
        entry = text[at + 1 : at + 1 + text[at]].decode()
        at += 1 + text[at]
        key, _, value = entry.partition("=")
        properties[key] = value
    return properties


async def mdns_suite(binary, port, key_file, expect_uptime):
    mdns_port = port + 1
    interface = loopback_interface()
    unkeyed = subprocess.run(
        [*binary, "serve", "--mac", MAC, "--mdns", interface, "--mdns-listen", f"127.0.0.1:{mdns_port}"],
        capture_output=True,
        text=True,
        timeout=30,
    )
    check(unkeyed.returncode == 1 and "needs --encryption-key-file" in unkeyed.stderr, "mDNS refused without a key")
    exposed = subprocess.run(
        [*binary, "serve", "--mac", MAC, "--encryption-key-file", key_file, "--mdns", interface],
        capture_output=True,
        text=True,
        timeout=30,
    )
    check(exposed.returncode == 1 and "only this host can reach" in exposed.stderr, "mDNS refused for a loopback-only API")

    since = len(AGENT_LOG)
    agent = start_agent(binary, port, key_file, ["--mdns", interface, "--mdns-listen", f"127.0.0.1:{mdns_port}"])
    try:
        await wait_listening(agent, "Noise encryption", since)
        check(
            any(f"advertising {NAME}._esphomelib._tcp.local" in line for line in AGENT_LOG[since:]),
            "mDNS advertising starts",
        )
        await asyncio.sleep(1.5)
        instance = f"{NAME}._esphomelib._tcp.local."
        incoming, answers = await asyncio.to_thread(mdns_query, mdns_port, "_esphomelib._tcp.local", 12)
        check(incoming.id == 0x4F44 and not incoming.is_query(), "zeroconf parses the legacy unicast answer")
        pointers = [a for a in answers if isinstance(a, DNSPointer)]
        services = [a for a in answers if isinstance(a, DNSService)]
        texts = [a for a in answers if isinstance(a, DNSText)]
        addresses = [a for a in answers if isinstance(a, DNSAddress)]
        check([p.alias for p in pointers] == [instance], "browsing returns the instance")
        check(
            len(services) == 1 and services[0].port == port and services[0].server == f"{NAME}.local.",
            "SRV names the API port and host",
        )
        check([socket.inet_ntoa(a.address) for a in addresses] == ["127.0.0.1"], "A record carries the interface address")
        properties = txt_properties(texts[0].text) if texts else {}
        check(properties.get("mac") == COMPACT_MAC, "TXT mac is what Home Assistant keys the entry on")
        check(properties.get("api_encryption") == "Noise_NNpsk0_25519_ChaChaPoly_SHA256", "TXT tells Home Assistant to ask for the key")
        check(properties.get("friendly_name") == NAME, "TXT friendly name")
        _, host_answers = await asyncio.to_thread(mdns_query, mdns_port, f"{NAME}.local", 1)
        check(
            [socket.inet_ntoa(a.address) for a in host_answers if isinstance(a, DNSAddress)] == ["127.0.0.1"],
            "the host name resolves",
        )
        with open(key_file) as file:
            key = file.read().split()[1]
        await session(port, expect_uptime, key)
    finally:
        agent.stop()


async def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary")
    parser.add_argument("--port", type=int, default=16053)
    parser.add_argument("--expect-uptime", action="store_true")
    parser.add_argument("--runner")
    args = parser.parse_args()
    binary = [args.runner, args.binary] if args.runner else [args.binary]

    status = json.loads(subprocess.run([*binary, "status"], capture_output=True, check=True).stdout)
    check(status["version"] and "uptime_s" in status, "status CLI unchanged")
    refused_lan = subprocess.run(
        [*binary, "serve", "--listen", "0.0.0.0:6053", "--mac", MAC], capture_output=True, text=True
    )
    check(refused_lan.returncode == 1 and "loopback only" in refused_lan.stderr, "non-loopback listen refused without a key")

    since = len(AGENT_LOG)
    agent = start_agent(binary, args.port)
    try:
        await wait_listening(agent, "plaintext", since)
        first = await session(args.port, args.expect_uptime)
        second = await session(args.port, args.expect_uptime)
        check(first == second, "second session after disconnect, same entity key")
        await refused(args.port, base64.b64encode(os.urandom(32)).decode(), APIConnectionError, "encrypted client does not connect to a plaintext agent")
    finally:
        agent.stop()
    await reconnect_after_restart(binary, args.port)
    await noise_suite(binary, args.port, args.expect_uptime)


if __name__ == "__main__":
    check_run.run(main)
