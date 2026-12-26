import argparse
import asyncio
import json
import subprocess
import sys

from aioesphomeapi import APIClient, ReconnectLogic, SensorInfo, SensorState

MAC = "02:00:00:00:00:01"
NAME = "opendot-000001"


def start_agent(binary, port):
    return subprocess.Popen(
        [*binary, "serve", "--listen", f"127.0.0.1:{port}", "--mac", MAC],
        stderr=subprocess.PIPE,
        text=True,
    )


async def wait_listening(agent):
    line = await asyncio.wait_for(asyncio.to_thread(agent.stderr.readline), 10)
    if "serving" not in line:
        raise SystemExit(f"agent did not start: {line!r}")
    asyncio.get_running_loop().run_in_executor(None, drain, agent)


def drain(agent):
    for line in agent.stderr:
        print(f"  agent: {line.rstrip()}")


def check(condition, message):
    if not condition:
        raise SystemExit(f"FAIL: {message}")
    print(f"ok: {message}")


async def session(port, expect_uptime):
    client = APIClient("127.0.0.1", port, None, client_info="opendot-check")
    await client.connect(login=True)
    info = await client.device_info()
    check(info.name == NAME, f"device name {info.name}")
    check(info.mac_address == MAC.upper(), "device MAC is the configured one")
    check(not info.uses_password, "no password")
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
    return uptime.key


async def reconnect_after_restart(binary, port):
    agent = start_agent(binary, port)
    await wait_listening(agent)
    client = APIClient("127.0.0.1", port, None, client_info="opendot-check")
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
    check(True, "ReconnectLogic connected")
    connected.clear()
    agent.kill()
    agent.wait()
    await asyncio.wait_for(disconnected.wait(), 15)
    check(True, "client noticed the agent was killed")
    await asyncio.sleep(1)
    agent = start_agent(binary, port)
    await wait_listening(agent)
    await asyncio.wait_for(connected.wait(), 60)
    check(True, "ReconnectLogic reconnected to the restarted agent")
    info = await client.device_info()
    check(info.mac_address == MAC.upper(), "same identity after restart")
    await logic.stop()
    await client.disconnect()
    agent.kill()
    agent.wait()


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
    refused = subprocess.run(
        [*binary, "serve", "--listen", "0.0.0.0:6053", "--mac", MAC], capture_output=True, text=True
    )
    check(refused.returncode == 1 and "loopback only" in refused.stderr, "non-loopback listen refused")

    agent = start_agent(binary, args.port)
    try:
        await wait_listening(agent)
        first = await session(args.port, args.expect_uptime)
        second = await session(args.port, args.expect_uptime)
        check(first == second, "second session after disconnect, same entity key")
    finally:
        agent.kill()
        agent.wait()
    await reconnect_after_restart(binary, args.port)
    print("PASS")


if __name__ == "__main__":
    sys.exit(asyncio.run(main()))
