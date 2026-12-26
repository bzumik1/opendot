import argparse
import asyncio
import importlib.util
import pathlib
import re

from homeassistant.config_entries import ConfigEntryDisabler


def load(name):
    path = pathlib.Path(__file__).with_name(f"{name}.py")
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


core = load("ha-core-check")
chain = load("ha-voice-input-check")
aborts = load("abort_line")
check = chain.check = core.check
say = core.say
CLOCKS = {
    "simulated-ul9": "real",
    "simulated-ul9:stepped": "stepped",
    "simulated-ul9:age50": "real",
    "simulated-ul9:age50:stepped": "stepped",
}
GAP_REASONS = {"simulated-ul9:age50": ["unsynced", "rate-unqualified"]}


def retained(source):
    age = 50 if "age50" in source.split(":") else chain.READING_AGE_MS
    return chain.retained(chain.ASSUMED_LATENCY_MS, age)


async def logged(agent, mark, pattern, seconds=20):
    def found():
        return next((match for line in agent.lines[mark:] if (match := re.search(pattern, line))), None)

    await core.until(found, f"agent logs '{pattern}'", seconds)
    return [int(group) if group.isdecimal() else group for group in found().groups()]


async def until_open(agent):
    def is_open():
        states = [line for line in agent.lines if re.match(r"input: (open|closed|rearming)", line)]
        return states and states[-1].startswith("input: open at")

    await core.until(is_open, "the gate is open")


class Content:
    def __init__(self):
        self.microphones = chain.Microphones()
        self.not_before = 0

    async def locate(self, audio, started, label):
        samples, newest = await asyncio.to_thread(self.microphones.locate, [audio], started)
        oldest = newest[0] - chain.TAPS + 1
        check(
            oldest >= started >= self.not_before,
            f"{label}: the STT has nothing captured before the start ({chain.milliseconds(oldest - started):.1f} ms after it)",
        )
        return samples, newest

    async def whole(self, agent, mark, audio, frames, label):
        size = frames * core.FRAME_BYTES
        check(len(audio) == size - size % core.CHUNK_BYTES, f"{label}: the STT gets the whole run ({len(audio)} bytes)")
        [started] = await logged(agent, mark, r"input: started at frame (\d+)")
        await self.locate(audio, started, label)


async def check_profile(agent, source):
    profile = await logged(
        agent, 0,
        r"input: gate profile=(\w+) latency_ms=(\d+) retention_frames=(\d+) reference_offset=(\d+) max_rate_error_ppm=(\d+) proof=(\w+)",
    )
    retention = retained(source)
    expected = ["synthetic", chain.ASSUMED_LATENCY_MS, retention, retention // chain.FACTOR, chain.RATE_ERROR_PPM, "none"]
    check(profile == expected, f"the gate runs the synthetic profile without a proof: {profile}")
    await logged(agent, 0, f"input: clock=({CLOCKS[source]})$")


async def run(hass, agent, satellite, content, label, frames=core.FRAMES):
    await until_open(agent)
    await core.full_run(hass, agent, satellite, frames, label, content.whole)


async def begin(hass, agent, label):
    await until_open(agent)
    check(" idle" in await agent.command("status"), f"{label}: the agent has no run")
    mark = agent.mark()
    call = await core.streaming(hass, agent, label)
    [number] = await logged(agent, mark, r"voice: run (\d+) requested")
    [started] = await logged(agent, mark, r"input: started at frame (\d+)")
    return call, started, number


async def cut(hass, agent, satellite, call, mark, number, label):
    await core.until(
        lambda: aborts.abort_line(agent.lines, mark, number),
        f"agent reports 'run {number} aborting' for {' or '.join(repr(reason) for reason in aborts.CUT_REASONS)}",
    )
    line = aborts.abort_line(agent.lines, mark, number)
    await core.until(lambda: call.outcome != "listening", f"{label}: the STT call ends")
    sent = aborts.frames_sent(line) * core.FRAME_BYTES
    check(call.outcome != "finished", f"{label}: the STT gives no transcript ({call.outcome})")
    check(0 < len(call.audio) <= sent < core.LONG * core.FRAME_BYTES, f"{label}: the STT has {len(call.audio)} of {sent} bytes sent before the cut")
    await core.until(lambda: satellite.state == "idle", f"{label}: the satellite is idle")
    check("stt-end" not in core.event_names(core.pipeline_runs(hass)[-1]), f"{label}: the pipeline stops before a transcript")


async def press(hass, agent, satellite, content, latency, while_muted=None):
    label = f"mute reported after {latency} ms"
    call, started, number = await begin(hass, agent, label)
    mark = agent.mark()
    await agent.command(f"press {latency}")
    pressed, _ = await logged(agent, mark, r"pressed at frame (\d+), reported at frame (\d+)")
    _, reason = await logged(agent, mark, r"input: closed at frame (\d+), (\S+),")
    check(reason == "muted", f"{label}: the press closes the gate")
    await cut(hass, agent, satellite, call, mark, number, label)
    content.microphones.presses.append((pressed, chain.OPEN))
    samples, newest = await content.locate(bytes(call.audio), started, label)
    late = sum(frame >= pressed for frame in newest)
    distance = chain.milliseconds(newest[-1] - pressed)
    say(f"   {label}: {len(samples)} samples at the STT, {late} captured after the press, the newest {distance:+.1f} ms from it")
    if latency <= chain.ASSUMED_LATENCY_MS:
        check(not late, f"{label}: the STT has nothing captured after the press")
    else:
        slack = chain.milliseconds(latency * chain.RATE // 1000 - retained(agent.source))
        check(late, f"{label}: positive control, the leak is found at the STT")
        check(distance < slack, f"{label}: positive control, the leak stays below latency - retention ({slack:.1f} ms)")
    answer = await agent.command("start 5")
    check(answer == "voice: refused, muted", f"{label}: a start is refused ({answer})")
    await core.quiet(hass, agent, label)
    if while_muted:
        await while_muted()
    mark = agent.mark()
    await agent.command("release")
    [released] = await logged(agent, mark, r"released at frame (\d+)")
    content.microphones.presses[-1] = (pressed, released)
    [opened] = await logged(agent, mark, r"input: open at frame (\d+)")
    check(opened - released >= chain.HOLD, f"{label}: open again {chain.milliseconds(opened - released):.0f} ms after the release")
    await core.quiet(hass, agent, f"after {label} and the release")
    content.not_before = opened
    await run(hass, agent, satellite, content, f"new start after {label}")


async def doubt(hass, agent, satellite, content, command, reasons):
    label = f"simulated {command}"
    call, started, number = await begin(hass, agent, label)
    mark = agent.mark()
    calls = len(hass.data["opendot_test"])
    runs = core.pipeline_runs(hass)
    await agent.command("status")
    await agent.command(command)
    [boundary] = await logged(agent, mark, r"input: \d+ blocks of .* at frame (\d+)")
    closed, reason = await logged(agent, mark, r"input: closed at frame (\d+), (\S+),")
    check(reason in reasons, f"{label}: the gate closes, {reason}")
    check(started <= boundary <= closed, f"{label}: the capture position precedes the cut")
    resume = closed
    if command == "unplug":
        [resume] = await logged(agent, mark, r"input: closed at frame (\d+), verifying,")
        check(resume > closed, f"{label}: the switch is verified again after reconnecting")
    if command.startswith("pulse "):
        [boundary] = await logged(agent, mark, r"pressed at frame (\d+)")
        [resume] = await logged(agent, mark, r"released at frame (\d+)")
        check(resume - boundary == int(command.split()[1]) * chain.RATE // 1000, f"{label}: both switch edges are scheduled")
        content.microphones.presses.append((boundary, resume))
    await cut(hass, agent, satellite, call, mark, number, label)
    _, newest = await content.locate(bytes(call.audio), started, label)
    check(newest[-1] < boundary, f"{label}: the STT has no audio from the fault onwards")
    [opened] = await logged(agent, mark, r"input: open at frame (\d+)")
    check(opened - resume >= chain.HOLD, f"{label}: open again {chain.milliseconds(opened - resume):.0f} ms later")
    await core.quiet(hass, agent, f"after {label}")
    check(
        len(hass.data["opendot_test"]) == calls and not core.new_runs(hass, runs) and not agent.since(mark, "requested"),
        f"{label}: recovery starts no run before the next explicit start",
    )
    content.not_before = opened
    await run(hass, agent, satellite, content, f"new start after {label}")


async def reconnect(hass, agent, satellite, content, entry, while_disabled=None):
    label = "entry disabled"
    call, started, _ = await begin(hass, agent, label)
    mark = agent.mark()
    await hass.config_entries.async_set_disabled_by(entry.entry_id, ConfigEntryDisabler.USER)
    await agent.wait_for(mark, "voice: client gone")
    await core.until(lambda: call.outcome != "listening", f"{label}: the STT call ends")
    await content.locate(bytes(call.audio), started, label)
    core.note_lost_run(hass, call, label)
    [opened] = await logged(agent, mark, r"input: open at frame (\d+)")
    answer = await agent.command("start 5")
    check(answer.endswith("no Assist client is subscribed"), f"{label}: a start is refused ({answer})")
    if while_disabled:
        await while_disabled()
    mark = agent.mark()
    await hass.config_entries.async_set_disabled_by(entry.entry_id, None)
    await agent.wait_for(mark, "voice: client subscribed")
    await core.until(lambda: satellite.state == "idle", f"{label}: the satellite is back after enabling")
    await core.quiet(hass, agent, "entry enabled again")
    await core.notice(hass, core.CANCELLED, "entry enabled again after lost speech")
    content.not_before = opened
    await run(hass, agent, satellite, content, "new start after enabling")
    await core.notice(hass, "none", "fresh UL9 request after enabling")


async def scenario(hass, binary, key_file, key, wrong_key):
    port = core.free_port()
    agent = None
    content = Content()
    try:
        await core.add_speech(hass)
        agent = core.Agent(binary, port, str(key_file))
        await agent.wait_for(0, "serving")
        await check_profile(agent, agent.source)
        entry = await core.add_device(hass, port, key, wrong_key)
        satellite, _ = await core.check_entities(hass, entry)
        await agent.wait_for(0, "voice: client subscribed")
        check((await agent.command("mute off")).startswith("voice: refused"), "the console cannot unmute")
        await until_open(agent)
        await core.quiet_start(hass, agent)
        await run(hass, agent, satellite, content, "first run")
        await run(hass, agent, satellite, content, "run with a partial chunk", 94)
        for latency in (100, chain.ASSUMED_LATENCY_MS):
            await press(hass, agent, satellite, content, latency)
        await doubt(hass, agent, satellite, content, "xrun", ["xrun"])
        await doubt(hass, agent, satellite, content, "gap", GAP_REASONS.get(agent.source, ["unsynced"]))
        await doubt(hass, agent, satellite, content, "events", ["events-lost"])
        await doubt(hass, agent, satellite, content, "unplug", ["query-failed:Uncategorized", "open-failed:NotFound"])
        await doubt(hass, agent, satellite, content, "pulse 30", ["muted", "changed"])
        await reconnect(hass, agent, satellite, content, entry)
        await press(hass, agent, satellite, content, 600)
    finally:
        if agent:
            await agent.kill()
    log = "".join(core.Agent.log)
    check(key not in log and wrong_key not in log, "no key in the agent's log")
    check(core.TRANSCRIPT not in log and "http://" not in log, "no transcript or URL in the agent's log")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    parser.add_argument("--source", choices=CLOCKS, default="simulated-ul9:stepped")
    arguments = parser.parse_args()
    core.Agent.source = arguments.source
    core.run(arguments.agent, scenario)
