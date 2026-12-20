import argparse
import asyncio
import importlib.util
import pathlib
import signal

spec = importlib.util.spec_from_file_location("stall", pathlib.Path(__file__).with_name("ha-core-stall-check.py"))
stall = importlib.util.module_from_spec(spec)
spec.loader.exec_module(stall)
base = stall.base
check, until, say = base.check, base.until, base.say

TERM, INT = signal.SIGTERM, signal.SIGINT
SERVICE_SECONDS = 5
SUPERVISOR_PAUSE = 0.1
PROMPT = 1.5
STUCK = 3.5
FRAMES = stall.FRAMES
LONG = base.LONG
OPEN_END = "is complete and stays with the client, its end is open"
NOT_ACKNOWLEDGED = "is cut, the stop was sent and not acknowledged"
REACHED = "is cut, the stop reached the client's host, no answer"


class StopLab(stall.Lab):
    def __init__(self, hass, make_agent, satellite, proxy):
        super().__init__(hass, None, satellite, proxy)
        self.make_agent = make_agent

    async def connect(self):
        self.agent = self.make_agent()
        await self.agent.wait_for(0, "voice: client subscribed", 90)
        await until(lambda: self.satellite.state == "idle", "Home Assistant is connected, the satellite is idle")
        await self.agent.command("mute off")

    async def end(self, *numbers):
        self.old = self.agent
        self.code, self.elapsed = await asyncio.to_thread(
            self.agent.process.end, numbers or (TERM,), SERVICE_SECONDS, SUPERVISOR_PAUSE
        )
        self.agent = None

    def check_ended(self, label, limit):
        check(self.code == 0, f"{label}: the agent ends with status 0 ({self.code})")
        check(self.elapsed < limit, f"{label}: it takes {self.elapsed:.2f} s, less than {limit} s")
        check(self.old.lines.count("stopped") == 1, f"{label}: it logs 'stopped' once")
        check(len(self.old.since(0, "stopping on ")) == 1, f"{label}: it stops once")

    async def settle(self, call, label):
        await self.connect()
        await until(lambda: call.outcome != "listening", f"{label}: the STT call ends")
        await asyncio.sleep(stall.RECOGNITION_SECONDS + 0.5)
        stages = self.stages()
        executed = sum(run.count("intent-start") for run in stages)
        say(f"note: {label}: the STT call ended as '{call.outcome}'; intent processing starts: {executed}")
        check(len(stages) == 1, f"{label}: Home Assistant ran one pipeline")
        check(not self.agent.since(0, "requested"), f"{label}: the new agent starts nothing")
        check(base.synthetic(LONG).startswith(bytes(call.audio)), f"{label}: the STT has only the agent's frames")
        return executed

    async def check_cut(self, call, label, limit=PROMPT):
        executed = await self.settle(call, label)
        check(call.outcome == "CancelledError" and not executed, f"{label}: intent processing does not start for the cut sentence")
        check(len(call.audio) < FRAMES * base.FRAME_BYTES - base.CHUNK_BYTES, f"{label}: the sentence is cut")
        aborts = [line for line in self.old.since(self.mark, "aborting, ") if line.startswith("voice: run ")]
        check(len(aborts) == 1, f"{label}: the agent aborts once")
        self.check_ended(label, limit)

    def check_complete(self, label, verdict):
        check(not self.old.since(self.mark, "aborting"), f"{label}: the agent does not abort it")
        check(not self.old.since(self.mark, "is cut"), f"{label}: the agent does not call it cut")
        self.check_verdict(label, verdict)
        self.check_ended(label, STUCK)

    def check_verdict(self, label, verdict):
        check(len(self.old.since(self.mark, verdict)) == 1, f"{label}: the agent says '{verdict}'")


async def idle(lab):
    runs = base.pipeline_runs(lab.hass)
    await lab.end()
    await lab.connect()
    check(not base.new_runs(lab.hass, runs), "idle: no pipeline runs")
    lab.check_ended("idle", PROMPT)


async def middle(lab):
    for number in range(1, arguments.repeat + 1):
        label = f"middle {number}"
        call = await lab.speak(label)
        await lab.end(TERM)
        await lab.check_cut(call, label)


async def interrupt(lab):
    call = await lab.speak("SIGINT")
    await lab.end(INT)
    await lab.check_cut(call, "SIGINT")


async def repeated(lab):
    call = await lab.speak("repeated")
    for _ in range(3):
        lab.agent.process.process.send_signal(TERM)
    await lab.end(TERM, INT)
    await lab.check_cut(call, "repeated")


async def before_first_frame(lab):
    label = "before the first frame"
    count, lab.runs, mark = len(lab.calls), base.pipeline_runs(lab.hass), lab.agent.mark()
    lab.recognition(stall.RECOGNITION_SECONDS)
    lab.proxy.flowing.clear()
    try:
        await lab.agent.command(f"start {FRAMES}")
        await lab.agent.wait_for(mark, "requested")
        ending = asyncio.create_task(lab.end())
        await asyncio.sleep(0.5)
    finally:
        lab.proxy.flowing.set()
    await ending
    await lab.connect()
    await asyncio.sleep(stall.RECOGNITION_SECONDS + 0.5)
    check(not any(call.audio for call in lab.calls[count:]), f"{label}: the STT gets no audio")
    check(not any("intent-start" in run for run in lab.stages()), f"{label}: intent processing does not start")
    check(lab.old.since(mark, "aborting, the agent stops, 0 frames sent"), f"{label}: the request is aborted")
    lab.check_ended(label, STUCK)


async def whole_command(lab):
    label = "whole command"
    call = await lab.speak(label)
    await lab.agent.wait_for(lab.mark, "the source is empty")
    await lab.end()
    executed = await lab.settle(call, label)
    check(call.outcome == "finished" and executed == 1, f"{label}: intent processing starts once")
    lab.check_complete(label, "idle, ended by the client")


async def slow_recognition(lab):
    label = "whole command, slow STT"
    call = await lab.speak(label)
    lab.recognition(4)
    await lab.agent.wait_for(lab.mark, "the source is empty")
    await lab.end()
    executed = await lab.settle(call, label)
    check(call.outcome == "finished" and executed <= 1, f"{label}: the STT gets all of it, intent processing starts at most once")
    lab.check_complete(label, OPEN_END)


async def after_stop_or_mute(lab):
    for command, reason in (("stop", "stopped"), ("mute on", "muted")):
        for wait in (True, False):
            label = f"{command}, then SIGTERM {'after the abort' if wait else 'at once'}"
            call = await lab.speak(label)
            lab.agent.process.send(command)
            if wait:
                await lab.agent.wait_for(lab.mark, f"aborting, {reason}")
            await lab.end()
            await lab.check_cut(call, label)


async def recovering(lab):
    label = "stall that ends in time"
    call = await lab.speak(label)
    lab.proxy.flowing.clear()
    try:
        ending = asyncio.create_task(lab.end())
        await asyncio.sleep(1)
        old = lab.old
        check(old.process.process.poll() is None, f"{label}: the agent still tries to deliver the stop")
        old.process.send("start")
        await old.wait_for(lab.mark, "voice: refused, the agent stops")
    finally:
        lab.proxy.flowing.set()
    await ending
    await lab.check_cut(call, label, STUCK)


async def stuck_client(lab):
    label = "stuck client"
    call = await lab.speak(label)
    lab.proxy.flowing.clear()
    try:
        await lab.end()
    finally:
        lab.proxy.flowing.set()
    await lab.check_cut(call, label, STUCK)
    lab.check_verdict(label, REACHED)


async def unanswered(lab, label, dies):
    call = await lab.speak(label, LONG)
    lab.proxy.flowing.clear()
    try:
        await lab.agent.wait_for(lab.mark, "aborting, the client does not answer")
        await lab.end()
        if dies:
            lab.proxy.cut()
    finally:
        lab.proxy.flowing.set()
    if dies:
        await lab.settle(call, label)
        lab.check_ended(label, STUCK)
    else:
        await lab.check_cut(call, label, STUCK)
    lab.check_verdict(label, NOT_ACKNOWLEDGED)


async def late_delivery(lab):
    await unanswered(lab, "stop delivered after the end", False)


async def dead_connection(lab):
    await unanswered(lab, "connection that dies with the stop", True)


async def lost(lab):
    label = "lost connection"
    call = await lab.speak(label)
    lab.proxy.cut()
    await lab.agent.wait_for(lab.mark, "voice: client gone")
    await lab.end()
    await lab.settle(call, label)
    check(not lab.old.since(lab.mark, "is cut, the client took"), f"{label}: the agent claims no delivered stop")
    lab.check_ended(label, PROMPT)


SCENARIOS = {
    "idle": idle,
    "middle": middle,
    "interrupt": interrupt,
    "repeated": repeated,
    "before-first-frame": before_first_frame,
    "whole-command": whole_command,
    "slow-recognition": slow_recognition,
    "after-stop-or-mute": after_stop_or_mute,
    "recovering": recovering,
    "stuck-client": stuck_client,
    "late-delivery": late_delivery,
    "dead-connection": dead_connection,
    "lost": lost,
}


async def scenario(hass, binary, key_file, key, wrong_key):
    port = base.free_port()
    proxy = stall.Proxy(port)
    agents = []

    def make_agent():
        agents.append(base.Agent(binary, port, str(key_file)))
        return agents[-1]

    try:
        await base.add_speech(hass)
        agent = make_agent()
        await agent.wait_for(0, "serving")
        entry = await base.add_device(hass, proxy.port, key, wrong_key)
        satellite, _ = await base.check_entities(hass, entry)
        await agent.wait_for(0, "voice: client subscribed")
        await agent.command("mute off")
        lab = StopLab(hass, make_agent, satellite, proxy)
        lab.agent = agent
        for name in arguments.only or SCENARIOS:
            say(f"scenario: {name}")
            await SCENARIOS[name](lab)
        await lab.full_run("run after the stops")
    finally:
        proxy.flowing.set()
        for agent in agents:
            await agent.kill()
    log = "".join(base.Agent.log)
    check(key not in log and wrong_key not in log, "no key in the agent's log")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    parser.add_argument("--repeat", type=int, default=5)
    parser.add_argument("--only", action="append", choices=SCENARIOS)
    arguments = parser.parse_args()
    base.run(arguments.agent, scenario)
