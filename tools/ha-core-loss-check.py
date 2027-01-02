import argparse
import asyncio
import importlib.util
import logging
import pathlib
import re

spec = importlib.util.spec_from_file_location("stall", pathlib.Path(__file__).with_name("ha-core-stall-check.py"))
stall = importlib.util.module_from_spec(spec)
spec.loader.exec_module(stall)
base = stall.base
check, say = base.check, base.say


async def scenario(hass, binary, key_file, key, wrong_key):
    logging.getLogger("homeassistant").addHandler(base.check_run.LoopErrors(logging.ERROR))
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
        satellite, uptime = await base.check_entities(hass, entry)
        await agent.wait_for(0, "voice: client subscribed")
        await agent.command("mute off")
        lab = stall.Lab(hass, agent, satellite, proxy)

        async def interrupted(label, operation):
            runs = base.pipeline_runs(hass)
            count = len(lab.calls)
            result = await operation
            stages = [base.event_names(run) for run in base.new_runs(hass, runs)]
            check(len(stages) == 1 and "stt-start" in stages[0], f"{label}: one speech pipeline")
            check(len(lab.calls) == count + 1 and lab.calls[-1].audio, f"{label}: one nonempty STT call")
            check(lab.calls[-1].outcome == "CancelledError", f"{label}: speech recognition was cancelled")
            check("stt-end" not in stages[0] and "intent-start" not in stages[0], f"{label}: no stt-end or intent-start events")
            return result

        await lab.full_run("first run")
        mark = agent.mark()
        await interrupted("immediate reconnect", lab.lose("lost, reconnect at once", 0))
        async with asyncio.timeout(3):
            while "waiting for the previous pipeline" in await agent.command("status"):
                await asyncio.sleep(0.05)
        check(not agent.since(mark, "previous pipeline ended after reconnect"),
              "Core did not forward an obsolete run-end to the replacement connection")
        check(len([line for line in agent.lines[mark:] if re.fullmatch(r"voice: run \d+ requested", line)]) == 1,
              "nothing was started while waiting for the old pipeline")
        await lab.full_run("run after the reconnect")
        await interrupted("offline", lab.lose("lost, offline for 5 s", 5))
        await lab.full_run("run after 5 s offline")
        await lab.lose_stop(patched=True)

        await interrupted("entry disabled", base.drop_by_home_assistant(hass, lab.agent, satellite, entry))
        await lab.full_run("run after enabling")

        lab.agent = await interrupted("agent killed", base.restart_agent(hass, lab.agent, satellite, uptime, make_agent))
        await lab.full_run("run after the restart")

        say(f"note: cut sentences with intent processing started after a lost connection: {sum(lab.lost)} of {len(lab.lost)}")
    finally:
        proxy.flowing.set()
        for agent in agents:
            await agent.kill()
    log = "".join(base.Agent.log)
    check(key not in log and wrong_key not in log, "no key in the agent's log")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("agent")
    arguments = parser.parse_args()
    base.run(arguments.agent, scenario)
