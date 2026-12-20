import argparse
import asyncio
import importlib.util
import pathlib
import socket
import threading

spec = importlib.util.spec_from_file_location("base", pathlib.Path(__file__).with_name("ha-core-check.py"))
base = importlib.util.module_from_spec(spec)
spec.loader.exec_module(base)
check, say, until = base.check, base.say, base.until

STALL_SECONDS = 6
RECOGNITION_SECONDS = 1.5
FRAMES = 60
CUT = 10


class Proxy:
    def __init__(self, target):
        self.target = target
        self.flowing = threading.Event()
        self.flowing.set()
        self.accepting = True
        self.accepted = 0
        self.pairs = []
        self.listener = socket.create_server(("127.0.0.1", 0))
        self.port = self.listener.getsockname()[1]
        threading.Thread(target=self.serve, daemon=True).start()

    def serve(self):
        while True:
            client, _ = self.listener.accept()
            if not self.accepting:
                client.close()
                continue
            agent = socket.socket()
            agent.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 2048)
            try:
                agent.connect(("127.0.0.1", self.target))
            except OSError:
                client.close()
                continue
            for end in (client, agent):
                end.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            self.accepted += 1
            self.pairs.append((client, agent))
            for source, sink in ((client, agent), (agent, client)):
                threading.Thread(target=self.pump, args=(source, sink), daemon=True).start()

    def pump(self, source, sink):
        try:
            while True:
                self.flowing.wait()
                data = source.recv(2048)
                self.flowing.wait()
                if not data:
                    break
                sink.sendall(data)
        except OSError:
            pass
        for end in (source, sink):
            self.shut(end)

    @staticmethod
    def shut(end):
        try:
            end.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass

    def cut(self):
        for pair in self.pairs:
            for end in pair:
                self.shut(end)
        self.pairs.clear()


class Lab:
    def __init__(self, hass, agent, satellite, proxy):
        self.hass, self.agent, self.satellite, self.proxy = hass, agent, satellite, proxy
        self.calls = hass.data["opendot_test"]
        self.lost = []

    def recognition(self, seconds):
        self.hass.data["opendot_test_delay"] = seconds

    async def full_run(self, label):
        self.recognition(0)
        await base.full_run(self.hass, self.agent, self.satellite, FRAMES, label)
        await base.notice(self.hass, "none", label)

    async def reconnect_idle(self, label, expected):
        await until(lambda: self.satellite.state == "idle", f"{label}: idle before disconnect")
        await base.notice(self.hass, expected, f"{label}, before disconnect")
        mark = self.agent.mark()
        count, runs = len(self.calls), base.pipeline_runs(self.hass)
        self.proxy.accepting = False
        try:
            self.proxy.cut()
            await self.agent.wait_for(mark, "voice: client gone")
            await base.notice(self.hass, "unavailable", f"{label}, offline")
        finally:
            self.proxy.accepting = True
        await self.agent.wait_for(mark, "client subscribed", 90)
        await until(lambda: self.satellite.state == "idle", f"{label}: idle after reconnect")
        await base.notice(self.hass, expected, f"{label}, new subscription")
        check(len(self.calls) == count and not base.new_runs(self.hass, runs)
              and not self.agent.since(mark, "requested"), f"{label}: reconnect started no speech")

    async def speak(self, label, frames=FRAMES):
        self.recognition(RECOGNITION_SECONDS)
        await until(lambda: self.satellite.state == "idle", f"{label}: the satellite is idle before the start")
        self.count, self.accepted = len(self.calls), self.proxy.accepted
        self.runs, self.mark = base.pipeline_runs(self.hass), self.agent.mark()
        await self.agent.command(f"start {frames}")
        await until(
            lambda: len(self.calls) == self.count + 1 and len(self.calls[-1].audio) > CUT * base.FRAME_BYTES,
            f"{label}: audio reaches the test STT",
        )
        return self.calls[-1]

    def stages(self):
        runs = base.new_runs(self.hass, self.runs)
        return [base.event_names(run) for run in runs]

    async def check_aborted(self, call, label):
        await until(lambda: call.outcome != "listening", f"{label}: the STT call ends")
        await self.agent.wait_for(self.mark, "idle, ended by the client")
        await asyncio.sleep(RECOGNITION_SECONDS + 0.5)
        check(call.outcome == "CancelledError", f"{label}: the STT gives no transcript ({call.outcome})")
        check(len(call.audio) < FRAMES * base.FRAME_BYTES - base.CHUNK_BYTES, f"{label}: the sentence is cut")
        check(base.synthetic(FRAMES).startswith(bytes(call.audio)), f"{label}: the STT has only the agent's frames")
        stages = self.stages()
        check(len(stages) == 1, f"{label}: Home Assistant ran one pipeline")
        check(
            "stt-end" not in stages[0] and "intent-start" not in stages[0],
            f"{label}: no intent processing starts ({stages[0][-1]})",
        )
        check(self.proxy.accepted == self.accepted, f"{label}: the connection stays open")
        await base.notice(self.hass, base.CANCELLED, label)
        check(not self.agent.since(self.mark, "client gone"), f"{label}: the subscription stays")
        await until(lambda: self.satellite.state == "idle", f"{label}: the satellite is idle")

    async def stall(self, label, command=None, reason="the client does not answer"):
        call = await self.speak(label)
        self.proxy.flowing.clear()
        loop = asyncio.get_running_loop()
        started = loop.time()
        try:
            if command:
                await self.agent.command(command)
            await self.agent.wait_for(self.mark, f"aborting, {reason}", 4)
            sent = self.agent.since(self.mark, "aborting")[0]
            await self.agent.command("mute off")
            answer = await self.agent.command("start")
            check(answer.startswith("voice: refused"), f"{label}: a start while the network stands still is refused")
            await asyncio.sleep(started + STALL_SECONDS - loop.time())
            check("draining" in await self.agent.command("status"), f"{label}: the agent waits for Home Assistant")
        finally:
            self.proxy.flowing.set()
        await self.check_aborted(call, label)
        ended = self.agent.since(self.mark, "idle, ended by the client")[0]
        check(sent.split(", ")[-1] == ended.split(", ")[-1], f"{label}: no frame follows the stop")

    async def cut_by(self, command, reason):
        call = await self.speak(command)
        await self.agent.command(command)
        await self.agent.wait_for(self.mark, f"aborting, {reason}")
        await self.check_aborted(call, command)
        await self.agent.command("mute off")

    async def whole_command(self):
        label = "stall after the whole command"
        call = await self.speak(label)
        await self.agent.wait_for(self.mark, "the source is empty")
        await asyncio.sleep(0.5)
        self.proxy.flowing.clear()
        await asyncio.sleep(STALL_SECONDS)
        self.proxy.flowing.set()
        await self.agent.wait_for(self.mark, "idle, ended by the client")
        check(call.outcome == "finished", f"{label}: the STT gets the whole sentence")
        check(self.stages()[0].count("intent-start") == 1, f"{label}: intent processing starts once")
        check(self.proxy.accepted == self.accepted, f"{label}: the connection stays open")

    async def lose_stop(self, *, patched):
        label = "mute with a lost stop"
        call = await self.speak(label)
        mark = self.agent.mark()
        self.proxy.flowing.clear()
        try:
            await self.agent.command("mute on")
            abort = await self.agent.wait_for(mark, "aborting, muted")
            async with asyncio.timeout(2):
                while " draining, " not in await self.agent.command("status"):
                    await asyncio.sleep(0.01)
            check(call.outcome == "listening", f"{label}: Core is still listening after the local abort")
            self.proxy.cut()
        finally:
            self.proxy.flowing.set()
        await self.agent.wait_for(mark, "voice: client gone")
        await self.agent.wait_for(mark, "client subscribed", 90)
        await base.notice(self.hass, base.CANCELLED, f"{label}, still muted")
        check("voice: mute on" in await self.agent.command("status"), f"{label}: mute survives reconnection")
        await until(lambda: call.outcome != "listening", f"{label}: recognition ends")
        await until(lambda: self.satellite.state == "idle", f"{label}: the satellite is idle")
        async with asyncio.timeout(4):
            while "waiting for the previous pipeline" in await self.agent.command("status"):
                await asyncio.sleep(0.05)
        check(await self.agent.command("start") == "voice: refused, muted", f"{label}: still muted after recovery")
        await base.quiet(self.hass, self.agent, label)
        sent = int(abort.split(" frames sent")[0].split(", ")[-1])
        check(0 < len(call.audio) <= sent * base.FRAME_BYTES < FRAMES * base.FRAME_BYTES
              and base.synthetic(FRAMES).startswith(bytes(call.audio)), f"{label}: only pre-mute audio arrived")
        stages = self.stages()
        check(len(stages) == 1 and "stt-start" in stages[0], f"{label}: one interrupted pipeline")
        executed = "intent-start" in stages[0]
        if patched:
            check(call.outcome == "CancelledError" and "stt-end" not in stages[0] and not executed,
                  f"{label}: Core cancelled recognition without an intent")
        else:
            check(call.outcome in ("CancelledError", "finished"), f"{label}: known recognition outcome")
        self.lost.append(executed)
        say(f"note: {label}: recognition={call.outcome} intent processing started={executed}")
        check(len(self.calls) == self.count + 1 and not self.agent.since(mark, "requested"),
              f"{label}: no automatic retry")
        await self.agent.command("mute off")
        await base.notice(self.hass, base.CANCELLED, f"{label}, reconnected and unmuted")
        await base.quiet(self.hass, self.agent, f"{label}, unmuted")
        await self.full_run("new command after a lost stop")

    async def lose(self, label, offline):
        call = await self.speak(label)
        self.proxy.accepting = not offline
        mark = self.agent.mark()
        self.proxy.cut()
        await self.agent.wait_for(mark, "voice: client gone")
        check(self.agent.since(mark, "idle, "), f"{label}: the agent drops the run")
        if offline:
            check((await self.agent.command("start")).startswith("voice: refused"), f"{label}: a start is refused")
        else:
            check(" idle, " in await self.agent.command("status"), f"{label}: idle during immediate reconnect")
        if offline:
            await base.notice(self.hass, "unavailable", f"{label}, offline")
        await asyncio.sleep(offline)
        self.proxy.accepting = True
        await self.agent.wait_for(mark, "client subscribed", 90)
        recognising = call.outcome == "listening"
        status = await self.agent.command("status")
        check(" idle, " in status, f"{label}: no run continues after the reconnect")
        await until(lambda: call.outcome != "listening", f"{label}: the old STT call ends")
        await asyncio.sleep(1)
        check(not self.agent.since(mark, "requested"), f"{label}: the agent starts nothing by itself")
        check(base.synthetic(FRAMES).startswith(bytes(call.audio)), f"{label}: the STT has only the agent's frames")
        await base.notice(self.hass, base.CANCELLED, f"{label}, after the old pipeline")
        executed = any("intent-start" in run for run in self.stages())
        self.lost.append(executed)
        say(
            f"note: {label}: reconnected while the old STT call was running: {recognising}; "
            f"it ended as '{call.outcome}'; intent processing started: {executed}"
        )


async def scenario(hass, binary, key_file, key, wrong_key):
    port = base.free_port()
    proxy = Proxy(port)
    agent = base.Agent(binary, port, str(key_file))
    try:
        await base.add_speech(hass)
        await agent.wait_for(0, "serving")
        entry = await base.add_device(hass, proxy.port, key, wrong_key)
        satellite, _ = await base.check_entities(hass, entry)
        await agent.wait_for(0, "voice: client subscribed")
        await agent.command("mute off")
        lab = Lab(hass, agent, satellite, proxy)
        await lab.full_run("first run")
        for number in range(1, arguments.repeat + 1):
            await lab.stall(f"stall {number}")
            await lab.full_run(f"run after stall {number}")
        await lab.stall("stop in the stall", "stop", "stopped")
        await lab.stall("mute in the stall", "mute on", "muted")
        await lab.full_run("run after stop and mute in the stall")
        await lab.cut_by("stop", "stopped")
        await lab.cut_by("mute on", "muted")
        await lab.full_run("run after stop and mute")
        await lab.whole_command()
        await lab.lose("lost, reconnect at once", 0)
        await lab.full_run("run after the reconnect")
        await lab.lose("lost, offline for 5 s", 5)
        await lab.full_run("run after 5 s offline")
        say(f"note: cut sentences with intent processing started after a lost connection: {sum(lab.lost)} of {len(lab.lost)}")
    finally:
        proxy.flowing.set()
        await agent.kill()
    log = "".join(base.Agent.log)
    check(key not in log and wrong_key not in log, "no key in the agent's log")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    parser.add_argument("--repeat", type=int, default=20)
    arguments = parser.parse_args()
    base.run(arguments.agent, scenario)
