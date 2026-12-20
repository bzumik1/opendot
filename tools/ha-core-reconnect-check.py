import argparse
import asyncio
import importlib.util
import pathlib

spec = importlib.util.spec_from_file_location("stall", pathlib.Path(__file__).with_name("ha-core-stall-check.py"))
stall = importlib.util.module_from_spec(spec)
spec.loader.exec_module(stall)
base = stall.base
check, say, until = base.check, base.say, base.until


async def scenario(hass, binary, key_file, key, wrong_key):
    port = base.free_port()
    proxy = stall.Proxy(port)
    agent = base.Agent(binary, port, str(key_file))
    try:
        await base.add_speech(hass)
        await agent.wait_for(0, "serving")
        entry = await base.add_device(hass, proxy.port, key, wrong_key)
        satellite, _ = await base.check_entities(hass, entry)
        await agent.wait_for(0, "voice: client subscribed")
        await agent.command("mute off")
        lab = stall.Lab(hass, agent, satellite, proxy)
        await lab.full_run("first run")

        label = "reconnect mid-sentence"
        call = await lab.speak(label)
        mark = agent.mark()
        proxy.cut()
        await agent.wait_for(mark, "voice: client gone")
        check(agent.since(mark, "idle, "), f"{label}: the agent drops the run")
        check(" idle, " in await agent.command("status"), f"{label}: idle during the immediate reconnect")
        await agent.wait_for(mark, "client subscribed", 90)

        if call.outcome != "listening":
            raise SystemExit(f"FAIL: inconclusive: {label}: the old STT call finished before the new subscription")
        check(call.outcome == "listening", f"{label}: the old STT call is still listening at the new subscription")

        count, runs, size = len(lab.calls), base.pipeline_runs(hass), len(call.audio)
        answer = await agent.command("start")
        check(
            answer == "voice: refused, waiting for the previous pipeline",
            f"{label}: a start right after the replacement subscription is refused",
        )
        await base.notice(hass, base.CANCELLED, f"{label}, after refused start")
        await asyncio.sleep(0.5)
        check(
            len(lab.calls) == count and len(call.audio) == size,
            f"{label}: the refused start makes no STT call and sends no audio",
        )
        check(not base.new_runs(hass, runs), f"{label}: the refused start runs no new pipeline")

        await until(lambda: call.outcome != "listening", f"{label}: the old STT call ends")
        await agent.wait_for(mark, "voice: previous pipeline ended after reconnect")
        check(not agent.since(mark, "requested"), f"{label}: the agent starts nothing by itself")
        check(
            base.synthetic(stall.FRAMES).startswith(bytes(call.audio)),
            f"{label}: the old STT has only the agent's frames",
        )
        stages = lab.stages()
        check(len(stages) == 1, f"{label}: Home Assistant ran one pipeline")
        executed = any("intent-start" in names for names in stages)
        say(
            f"note: {label}: the old STT call ended as '{call.outcome}'; "
            f"stock Home Assistant started intent processing: {executed}"
        )

        await lab.reconnect_idle("second loss after the old run ended", base.CANCELLED)
        await lab.full_run("run after the reconnect")
        await lab.reconnect_idle("idle loss after success", "none")
        await lab.lose_stop(patched=False)
    finally:
        proxy.flowing.set()
        await agent.kill()
    log = "".join(base.Agent.log)
    check(key not in log and wrong_key not in log, "no key in the agent's log")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    arguments = parser.parse_args()
    base.run(arguments.agent, scenario)
