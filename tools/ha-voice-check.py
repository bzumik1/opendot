import argparse
import asyncio
import base64
import importlib.util
import os
import pathlib
import shutil
import struct
import subprocess
import tempfile
import threading
import time
from importlib.metadata import version

from aioesphomeapi import (
    ReconnectLogic,
    VoiceAssistantEventType,
    VoiceAssistantFeature,
)

spec = importlib.util.spec_from_file_location("ha_api_check", pathlib.Path(__file__).with_name("ha-api-check.py"))
api = importlib.util.module_from_spec(spec)
spec.loader.exec_module(api)
check_run = api.check_run
check = check_run.check
say = check_run.say
pace_spec = importlib.util.spec_from_file_location("frame_pace", pathlib.Path(__file__).with_name("frame_pace.py"))
pace = importlib.util.module_from_spec(pace_spec)
pace_spec.loader.exec_module(pace)

FRAME_SAMPLES = 512
FRAME_BYTES = FRAME_SAMPLES * 2
FRAME_SECONDS = pace.FRAME_SECONDS
SECRET = "open the secret door"
PROBE_SECONDS = 0.5 + 1


def synthetic(frames):
    state = 1
    samples = []
    for _ in range(frames * FRAME_SAMPLES):
        state = (state * 1664525 + 1013904223) % 2**32
        samples.append((state - 2**32 if state >= 2**31 else state) >> 19)
    return struct.pack(f"<{len(samples)}h", *samples)


class Agent:
    def __init__(self, binary, port, key_file, source="synthetic", *options):
        extra = [*(["--voice", source] if source else []), *options]
        self.lines = asyncio.Queue()
        self.loop = asyncio.get_running_loop()
        self.process = check_run.Process(
            [*binary, "serve", "--listen", f"127.0.0.1:{port}", "--mac", api.MAC, "--encryption-key-file", key_file, *extra],
            self.heard,
            stdin=subprocess.PIPE,
        )
        self.send = self.process.send
        self.stop = self.process.stop

    def heard(self, line):
        api.AGENT_LOG.append(line)
        self.loop.call_soon_threadsafe(self.lines.put_nowait, line.strip())

    def close_console(self):
        self.process.process.stdin.close()

    async def wait_for(self, text):
        async with asyncio.timeout(15):
            while text not in (line := await self.lines.get()):
                pass
        return line

    async def command(self, line):
        while not self.lines.empty():
            self.lines.get_nowait()
        self.send(line)
        async with asyncio.timeout(10):
            while True:
                answer = await self.lines.get()
                if answer.startswith(("voice: mute ", "voice: refused")):
                    return answer

    async def idle(self):
        async with asyncio.timeout(10):
            while " idle," not in await self.command("status"):
                await asyncio.sleep(0.05)


class Assist:
    def __init__(self, client):
        self.client = client
        self.port = 0
        self.report_start = True
        self.delay = 0
        self.reset()
        self.unsubscribe = client.subscribe_voice_assistant(
            handle_start=self.start,
            handle_stop=self.stopped,
            handle_audio=self.audio,
            handle_announcement_finished=self.response_finished,
        )

    def reset(self):
        self.started = asyncio.Event()
        self.ended = asyncio.Event()
        self.request = None
        self.frames = []
        self.times = []
        self.stops = []
        self.finished = []

    async def start(self, conversation_id, flags, audio_settings, wake_word_phrase):
        self.request = (conversation_id, flags, audio_settings, wake_word_phrase)
        self.started.set()
        if self.port == 0 and self.report_start:
            self.event("VOICE_ASSISTANT_RUN_START")
            self.event("VOICE_ASSISTANT_STT_START")
        port = self.port
        await asyncio.sleep(self.delay)
        return port

    async def stopped(self, abort):
        self.stops.append(abort)
        self.ended.set()

    async def audio(self, data, data2=None):
        assert not data2
        self.frames.append(bytes(data))
        self.times.append(time.monotonic())

    async def response_finished(self, message):
        self.finished.append(message.success)

    def event(self, name, data=None):
        self.client.send_voice_assistant_event(VoiceAssistantEventType[name], data)

    def finish(self):
        self.event("VOICE_ASSISTANT_STT_END", {"text": SECRET})
        self.event("VOICE_ASSISTANT_INTENT_START")
        self.event("VOICE_ASSISTANT_INTENT_END", {"conversation_id": SECRET})
        self.event("VOICE_ASSISTANT_TTS_START", {"text": SECRET})
        self.event("VOICE_ASSISTANT_TTS_END", {"url": SECRET})
        self.event("VOICE_ASSISTANT_RUN_END")

    async def received(self, count):
        async with asyncio.timeout(15):
            while len(self.frames) < count:
                await asyncio.sleep(0.005)


async def connect(port, key):
    client = api.make_client(port, key)
    await asyncio.wait_for(client.connect(login=True), 10)
    return client


def features(info, client):
    return info.voice_assistant_feature_flags_compat(client.api_version)


async def settled(agent, assist):
    await assist.client.device_info()
    await agent.idle()
    await assist.client.device_info()


async def full_run(agent, assist, frames):
    assist.reset()
    answer = await agent.command(f"start {frames}")
    check(answer.startswith("voice: mute off"), f"manual trigger starts a run of {frames} frames")
    await asyncio.wait_for(assist.started.wait(), 10)
    async with pace.Receiver() as receiver:
        await asyncio.wait_for(assist.ended.wait(), frames * FRAME_SECONDS + 15)
    check(assist.request[1] == 1 and not assist.request[3], "the request asks for VAD and names no wake word")
    check(assist.request[2].volume_multiplier == 1.0, "the request leaves the volume alone")
    check([len(f) for f in assist.frames] == [FRAME_BYTES] * frames, f"{frames} frames of {FRAME_BYTES} bytes")
    check(b"".join(assist.frames) == synthetic(frames), "the PCM is the expected one, byte for byte and in order")
    check(assist.stops == [False], "the end of the source ends the stream without an abort")
    fault = pace.pace_fault(assist.times, receiver.stalled)
    check(not fault, fault or f"paced as 16 kHz audio, one frame at a time ({assist.times[-1] - assist.times[0]:.2f} s, receiver stood still {receiver.stalled:.2f} s)")
    assist.finish()
    await settled(agent, assist)
    check(len(assist.frames) == frames and assist.stops == [False], "RUN_END leaves the satellite idle")
    await assist.client.device_info()
    check(assist.finished == [False], "the answer is reported finished once, as not played")


async def cut_run(agent, assist, line):
    assist.reset()
    await agent.command("start 900")
    await assist.received(10)
    answer = await agent.command(line)
    sent = int(answer.rsplit(", ", 1)[1].split()[0])
    await asyncio.wait_for(assist.ended.wait(), 10)
    await assist.client.device_info()
    check(len(assist.frames) == sent, f"{line!r}: the client has the {sent} frames sent before it")
    await asyncio.sleep(0.5)
    await assist.client.device_info()
    check(len(assist.frames) == sent, f"{line!r}: no frame in the next 0.5 s")
    check(b"".join(assist.frames) == synthetic(sent), f"{line!r}: the frames before it are complete and in order")
    check(assist.stops == [True], f"{line!r}: the client is told to abort")
    assist.event("VOICE_ASSISTANT_RUN_END")
    await settled(agent, assist)


async def events_cut_run(agent, assist, name, stops):
    assist.reset()
    await agent.command("start 900")
    await assist.received(5)
    assist.event(name, {"code": SECRET, "message": SECRET})
    await assist.client.device_info()
    count = len(assist.frames)
    await asyncio.sleep(0.3)
    await assist.client.device_info()
    check(len(assist.frames) == count and assist.stops == stops, f"{name} stops the audio")
    assist.event("VOICE_ASSISTANT_RUN_END")
    await settled(agent, assist)


def blocked_command(agent, line):
    mark = len(api.AGENT_LOG)
    agent.send(line)
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        for answer in api.AGENT_LOG[mark:]:
            if answer.startswith("voice: mute "):
                return int(answer.strip().rsplit(", ", 1)[1].split()[0])
        time.sleep(0.005)
    raise SystemExit(f"FAIL: no answer to {line!r}")


async def blocked_run(agent, assist, seconds, line):
    assist.reset()
    await agent.command("start 900")
    await assist.received(10)
    taken = len(assist.frames)
    time.sleep(seconds)
    sent = blocked_command(agent, line)
    time.sleep(0.5)
    check(len(assist.frames) == taken, f"{line!r}: the client is blocked after {taken} frames")
    await asyncio.wait_for(assist.ended.wait(), 10)
    await assist.client.device_info()
    await asyncio.sleep(0.5)
    await assist.client.device_info()
    check(len(assist.frames) == sent and assist.stops == [True], f"{line!r}: then it gets the {sent} frames sent and the abort")
    check(b"".join(assist.frames) == synthetic(sent), f"{line!r}: no later sample is among them")
    assist.event("VOICE_ASSISTANT_RUN_END")
    await settled(agent, assist)
    return sent - taken


async def blocked_client(agent, assist):
    late = await blocked_run(agent, assist, 4, "status")
    allowed = int((PROBE_SECONDS + 0.5) / FRAME_SECONDS)
    check(late <= allowed, f"a client blocked for 4 s is sent {late} more frames, at most {allowed}")
    check(any("the client does not answer" in line for line in api.AGENT_LOG), "the agent names the reason")
    late = await blocked_run(agent, assist, 0.5, "mute on")
    check(late > 5, f"mute cannot take back the {late} frames already in the socket")
    await agent.command("mute off")
    await full_run(agent, assist, 94)


async def second_client(agent, assist, port, key):
    assist.reset()
    await agent.command("start 94")
    await assist.received(5)
    others = []
    for _ in range(3):
        client = await connect(port, key)
        others.append(Assist(client))
        await client.device_info()
        await agent.wait_for("subscription refused")
    await others.pop().client.disconnect()
    await asyncio.wait_for(assist.ended.wait(), 15)
    check(b"".join(assist.frames) == synthetic(94), "other clients that subscribe take nothing from a run")
    assist.finish()
    await settled(agent, assist)
    await full_run(agent, assist, 10)
    for other in others:
        await other.client.device_info()
        check(not other.started.is_set() and not other.frames, "a refused client gets no request and no audio")
        await other.client.disconnect()
    await full_run(agent, assist, 10)


async def previous_pipeline(agent, assist, *, deliver_end):
    waiting = "waiting for the previous pipeline"
    answer = await agent.command("start 10")
    check(answer == f"voice: refused, {waiting}", "a new subscription cannot overlap unfinished speech")
    if deliver_end:
        assist.event("VOICE_ASSISTANT_RUN_END")
        await agent.wait_for("voice: previous pipeline ended after reconnect")
    async with asyncio.timeout(4):
        while waiting in (status := await agent.command("status")):
            await asyncio.sleep(0.05)
    await assist.client.device_info()
    check(", client yes," in status and " idle," in status and not assist.started.is_set()
          and not assist.frames and not assist.stops, f"the refused start is never replayed, end delivered={deliver_end}")


async def dead_client(agent, port, key):
    subscribed, hung, over = asyncio.Event(), asyncio.Event(), threading.Event()
    notify = asyncio.get_running_loop().call_soon_threadsafe

    async def hang():
        dead = Assist(await connect(port, key))
        await dead.client.device_info()
        notify(subscribed.set)
        await dead.received(5)
        notify(hung.set)
        over.wait()

    thread = threading.Thread(target=lambda: asyncio.run(hang()), daemon=True)
    thread.start()
    await asyncio.wait_for(subscribed.wait(), 10)
    await agent.command("start 900")
    await asyncio.wait_for(hung.wait(), 10)
    client = await connect(port, key)
    new = Assist(client)
    await client.device_info()
    async with asyncio.timeout(15):
        await agent.wait_for("the waiting client is subscribed")
    check(" idle, " in await agent.command("status"), "a dead client loses the subscription and its run is over")
    await asyncio.sleep(0.5)
    await client.device_info()
    check(not new.started.is_set() and not new.frames, "the run does not move to the waiting client")
    await previous_pipeline(agent, new, deliver_end=False)
    await full_run(agent, new, 10)
    over.set()
    await asyncio.to_thread(thread.join)
    return client, new


async def late_answer(agent, port, key):
    client = api.make_client(port, key)
    gone = asyncio.Event()

    async def on_stop(expected):
        gone.set()

    await asyncio.wait_for(client.connect(on_stop=on_stop, login=True), 10)
    assist = Assist(client)
    assist.delay = 4
    await client.device_info()
    await agent.command("start 900")
    await asyncio.wait_for(assist.started.wait(), 10)
    await agent.command("stop")
    await asyncio.wait_for(gone.wait(), 3.5)
    check(not assist.frames and assist.stops == [True], "no answer within 2 s of the stop: the connection is closed")
    await agent.wait_for("voice: client gone")
    check("no Assist client" in await agent.command("start"), "the answer that comes later finds no run")
    client = await connect(port, key)
    assist = Assist(client)
    await client.device_info()
    await full_run(agent, assist, 10)
    return client, assist


def refused_start(binary, arguments, reason, message):
    result = subprocess.run(
        [*binary, "serve", "--listen", "127.0.0.1:0", "--mac", api.MAC, *arguments],
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=30,
    )
    check(result.returncode == 1 and reason in result.stderr, message)


async def reconnection(binary, port, key, key_file, agent, assist):
    assist.reset()
    await agent.command("start 900")
    await assist.received(5)
    await assist.client.disconnect(force=True)
    await agent.wait_for("client gone")
    check("no Assist client" in await agent.command("start"), "no run without a client")

    client = api.make_client(port, key)
    connected = asyncio.Event()
    disconnected = asyncio.Event()
    sessions = []

    async def on_connect():
        sessions.append(Assist(client))
        connected.set()

    async def on_disconnect(expected):
        disconnected.set()

    logic = ReconnectLogic(
        client=client, on_connect=on_connect, on_disconnect=on_disconnect, name=api.NAME, zeroconf_wake=False
    )
    await logic.start()
    await asyncio.wait_for(connected.wait(), 15)
    await client.device_info()
    await asyncio.sleep(0.3)
    check(not sessions[-1].started.is_set() and not sessions[-1].frames, "the lost run does not resume")
    await previous_pipeline(agent, sessions[-1], deliver_end=True)
    await full_run(agent, sessions[-1], 10)

    sessions[-1].reset()
    await agent.command("start 900")
    await sessions[-1].received(5)
    connected.clear()
    disconnected.clear()
    agent.stop()
    await asyncio.wait_for(disconnected.wait(), 15)
    await asyncio.sleep(1)
    agent = Agent(binary, port, key_file)
    await agent.wait_for("commands on stdin")
    await asyncio.wait_for(connected.wait(), 60)
    await client.device_info()
    check("mute state is unknown" in await agent.command("start"), "after an agent restart the mute state is unknown again")
    await agent.command("mute off")
    await full_run(agent, sessions[-1], 10)

    sessions[-1].reset()
    await agent.command("start 900")
    await sessions[-1].received(5)
    agent.close_console()
    await agent.wait_for("console closed")
    await client.device_info()
    count = len(sessions[-1].frames)
    await asyncio.sleep(0.3)
    await client.device_info()
    check(len(sessions[-1].frames) == count, "losing the console stops the audio")
    await logic.stop()
    await client.disconnect()
    agent.stop()


async def suite(binary, port, directory):
    key = base64.b64encode(os.urandom(32)).decode()
    key_file = api.write_key_file(directory, "api.key", api.MAC, key)
    refused_start(binary, ["--voice", "synthetic"], "without --encryption-key-file", "voice refused without encryption")
    refused_start(binary, ["--voice", "mic", "--encryption-key-file", key_file], "unknown voice source", "only the synthetic source exists")

    agent = Agent(binary, port, key_file, source=None)
    await agent.wait_for("serving")
    client = await connect(port, key)
    check(features(await client.device_info(), client) == 0, "voice is off by default")
    await client.disconnect()
    agent.stop()

    agent = Agent(binary, port, key_file)
    try:
        await agent.wait_for("commands on stdin")
        client = await connect(port, key)
        wanted = VoiceAssistantFeature.VOICE_ASSISTANT | VoiceAssistantFeature.API_AUDIO
        check(features(await client.device_info(), client) == wanted, "advertised: voice assistant and API audio, nothing else")
        config = await client.get_voice_assistant_configuration(5)
        check(not config.available_wake_words and config.max_active_wake_words == 0, "no wake words")
        check("mute state is unknown" in await agent.command("start"), "start refused while the mute state is unknown")
        await agent.command("mute on")
        check("refused, muted" in await agent.command("start"), "start refused while muted")
        await agent.command("mute off")
        check("no Assist client" in await agent.command("start"), "start refused without a subscription")
        assist = Assist(client)
        await client.device_info()

        await full_run(agent, assist, 94)
        for line in ("stop", "mute on", "mute unknown"):
            await cut_run(agent, assist, line)
            await agent.command("mute off")
        await events_cut_run(agent, assist, "VOICE_ASSISTANT_STT_VAD_END", [])
        await events_cut_run(agent, assist, "VOICE_ASSISTANT_ERROR", [True])

        await blocked_client(agent, assist)
        await second_client(agent, assist, port, key)

        for answer, stops in ((None, []), (4242, [True])):
            assist.reset()
            assist.port = answer
            await agent.command("start 20")
            await asyncio.wait_for(assist.started.wait(), 10)
            await asyncio.sleep(0.3)
            await client.device_info()
            check(not assist.frames and assist.stops == stops, f"client answer {answer}: no audio")
            assist.event("VOICE_ASSISTANT_RUN_END")
            await settled(agent, assist)
        assist.port = 0

        assist.unsubscribe()
        await client.device_info()
        check("no Assist client" in await agent.command("start"), "unsubscribing is honoured")
        await client.disconnect()
        client, assist = await late_answer(agent, port, key)
        await client.disconnect()
        client, assist = await dead_client(agent, port, key)
        await reconnection(binary, port, key, key_file, agent, assist)
    finally:
        agent.stop()
    log = "".join(api.AGENT_LOG)
    check(key not in log, "the key is not in the agent log")
    check(SECRET not in log, "event texts are not in the agent log")


async def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary")
    parser.add_argument("--port", type=int, default=16054)
    parser.add_argument("--runner")
    args = parser.parse_args()
    binary = [args.runner, args.binary] if args.runner else [args.binary]
    say(f"aioesphomeapi {version('aioesphomeapi')}")
    for name, passed in pace.self_test():
        check(passed, f"pace check: {name}")
    directory = tempfile.mkdtemp(prefix="opendot-voice-")
    try:
        await suite(binary, args.port, directory)
    finally:
        shutil.rmtree(directory)


if __name__ == "__main__":
    check_run.run(main)
