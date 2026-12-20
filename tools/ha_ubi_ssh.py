import asyncio
import shutil
from pathlib import Path

from homeassistant.exceptions import HomeAssistantError, Unauthorized

CONFIGURE_SECONDS = 60
OPERATION_SECONDS = 450


def prepare(config):
    if not Path("/bench/control.sock").is_socket() or any(
        Path(name).exists() for name in ("/controller", "/simulator", "/supervisor", "/private", "/identity")
    ):
        raise RuntimeError("expected the controller socket without lab binaries or SSH credentials")
    (config / "opendot_ota").mkdir(parents=True)
    (config / "opendot_ota" / "control.sock").symlink_to("/bench/control.sock")
    shutil.copytree("/integration/opendot_ota", config / "custom_components" / "opendot_ota")
    (config / "configuration.yaml").write_text(
        "homeassistant:\n  name: OTA SSH lab\n  time_zone: UTC\n  country: CZ\n  unit_system: metric\n"
    )


def settled(home, check, version, slot, previous, last):
    home.runs(version)
    attributes = home.state().attributes
    check(attributes["slot"] == slot, f"{version} runs in slot {slot} (got {attributes['slot']})")
    check(attributes["evidence"] == "simulated", "the entity says that the device is simulated")
    check(attributes["reachable"] and not attributes["reverted"] and not attributes["record_undecided"]
          and not attributes["recovery_required"] and not attributes["blocked_versions"],
          f"{version} is reachable without a fallback, an undecided record or a block")
    if previous is not None:
        check(attributes["rollback_version"] == previous,
              f"the retained version is {previous} (got {attributes['rollback_version']})")
    if last is not None:
        check(attributes["last_operation"] == last and attributes["last_error"] is None,
              f"the last operation is {last} without an error "
              f"(got {attributes['last_operation']}, {attributes['last_error']})")
    home.reports("ok")


async def refused(home, check, key, service, user):
    try:
        await home.call(service, user=user)
    except Unauthorized:
        got = "unauthorized"
    except HomeAssistantError as err:
        got = err.translation_key
    else:
        got = "accepted"
    check(got == key, f"{service} by {user or 'nobody'} is refused: {key} (got {got})")


async def operate(home, check, service, **data):
    problem = None
    try:
        async with asyncio.timeout(OPERATION_SECONDS):
            await home.call(service, **data)
    except TimeoutError:
        problem = f"not finished within {OPERATION_SECONDS} s"
    except HomeAssistantError as err:
        problem = f"{err.translation_key}: {err}"
    check(problem is None, f"the administrator's {service} {data or ''} succeeds ({problem or 'done'})")


def lost_receipt(home, check):
    settled(home, check, "1.0", "a", None, None)
    attributes = home.state().attributes
    check(attributes["last_operation"] == "install" and attributes["last_version"] == "1.1"
          and attributes["last_error"] == "transfer_unknown",
          "the lost receipt names install 1.1 with transfer_unknown "
          f"(got {attributes['last_operation']}, {attributes['last_version']}, {attributes['last_error']})")
    check(attributes["rollback_version"] is None and attributes["job"] is None,
          "an upload without a trial creates no rollback offer or pending job")
    summary = attributes["release_summary"]
    check("could not confirm the transfer of 1.1" in summary
          and "did not request a trial boot or retry" in summary,
          f"the operator reads that the interrupted transfer is unconfirmed: {summary}")


async def configure(home, check):
    await home.start()
    hass = home.hass
    async with asyncio.timeout(CONFIGURE_SECONDS):
        result = await home.add_entry()
        check(result["type"] == "create_entry" and not result["data"],
              f"Core configured the integration through the controller socket ({result['type']} {result.get('errors')})")
        await hass.async_block_till_done()
    entry = result["result"]
    return hass, entry


async def exercise(home, check, config):
    await asyncio.to_thread(prepare, config)
    try:
        hass, entry = await configure(home, check)
        state = home.state()
        check(state.state == "on" and state.attributes["latest_version"] == "1.1", "Core offers 1.1")
        lost_receipt(home, check)

        services = hass.services.async_services()["opendot_ota"]
        check(set(services) == {"rollback", "allow_retry", "abandon"}, "there is no service to commit or confirm")
        await refused(home, check, "unauthorized", "install", "guest")
        await refused(home, check, "unauthorized", "rollback", "guest")
        await refused(home, check, "operator_only", "install", None)
        await refused(home, check, "operator_only", "rollback", None)
        await home.fails("nothing_to_roll_back_to", "rollback")
        await hass.services.async_call(
            "homeassistant", "update_entity", {"entity_id": state.entity_id}, blocking=True
        )
        await hass.async_block_till_done()
        lost_receipt(home, check)

        async with asyncio.timeout(OPERATION_SECONDS):
            await home.fails("transfer_unknown", "install")
        settled(home, check, "1.0", "a", None, None)
        check(home.state().attributes["latest_version"] == "1.1", "1.1 is still offered after the interruption")

        async with asyncio.TaskGroup() as tasks:
            tasks.create_task(operate(home, check, "install", version="1.1"))
            await home.until(lambda: home.state().attributes.get("note") == "commit_unreachable",
                             "Core sees the failed reachability check", seconds=OPERATION_SECONDS)
            attributes = home.state().attributes
            summary = attributes["release_summary"]
            check(attributes["job"] == "install" and attributes["job_phase"] == "trial"
                  and "verify reachability for this trial boot" in summary
                  and "withholding confirmation" in summary and "transfer" not in summary,
                  "Core displays the trial reachability warning")
            await home.until(lambda: home.state().attributes.get("note") == "approval_not_available",
                             "Core sees that approval is unavailable during the install",
                             seconds=OPERATION_SECONDS)
            attributes = home.state().attributes
            summary = attributes["release_summary"]
            check(attributes["job"] == "install" and attributes["job_phase"] == "trial"
                  and "withholding confirmation" in summary
                  and "signed build list" in summary
                  and "verify reachability for this trial boot" not in summary,
                  "Core displays the changed approval warning during install")
        settled(home, check, "1.1", "b", "1.0", "install")
        check("withholding confirmation" not in home.state().attributes["release_summary"]
              and home.state().attributes["note"] != "commit_unreachable",
              "the reachability warning clears after confirmation")
        check("withholding confirmation" not in home.state().attributes["release_summary"]
              and home.state().attributes["note"] != "approval_not_available",
              "the approval warning and note clear after the install")

        async with asyncio.TaskGroup() as tasks:
            tasks.create_task(operate(home, check, "rollback"))
            await home.until(lambda: home.state().attributes.get("note") == "approval_not_available",
                             "Core sees that approval is unavailable")
            attributes = home.state().attributes
            check(attributes["job"] == "rollback" and attributes["job_phase"] == "trial"
                  and "withholding confirmation" in attributes["release_summary"]
                  and "signed build list" in attributes["release_summary"],
                  "Core displays the trial approval warning")
        settled(home, check, "1.0", "a", "1.1", "rollback")
        check("withholding confirmation" not in home.state().attributes["release_summary"],
              "the approval warning clears after rollback")

        check(await hass.config_entries.async_unload(entry.entry_id), "the integration unloads cleanly")
        check(True, "Core recovered the interrupted SSH install and rolled back")
    finally:
        if getattr(home, "hass", None) is not None:
            await home.stop()


async def exercise_rounds(home, check, config):
    await asyncio.to_thread(prepare, config)
    try:
        hass, entry = await configure(home, check)

        def confirm(version, slot, previous, last):
            settled(home, check, version, slot, previous, last)
            attributes = home.state().attributes
            check(attributes["last_version"] == version,
                  f"the last version is {version} (got {attributes['last_version']})")
            check(attributes["job"] is None, f"no job is pending (got {attributes['job']})")

        check(home.state().attributes["latest_version"] == "1.3", "Core offers 1.3")
        settled(home, check, "1.0", "a", None, None)
        check(home.state().attributes["job"] is None and home.state().attributes["last_error"] is None,
              "the device starts without a pending job or error")

        slot = "a"
        current = "1.0"
        installs = 0
        rollbacks = 0
        for number in range(1, 51):
            target = ("1.1", "1.2", "1.3", "1.2")[(number - 1) % 4]
            previous = current
            await operate(home, check, "install", version=target)
            installs += 1
            slot = "b" if slot == "a" else "a"
            confirm(target, slot, previous, "install")
            current = target
            line = f"round {number}: installed {target} in slot {slot}"
            if number % 2 == 0:
                await operate(home, check, "rollback")
                rollbacks += 1
                slot = "b" if slot == "a" else "a"
                confirm(previous, slot, target, "rollback")
                current = previous
                line += f", rolled back to {previous} in slot {slot}"
            print(line, flush=True)

        check(installs == 50 and rollbacks == 25,
              f"SSH rounds installs={installs} rollbacks={rollbacks}")
        check(await hass.config_entries.async_unload(entry.entry_id), "the integration unloads cleanly")
    finally:
        if getattr(home, "hass", None) is not None:
            await home.stop()
