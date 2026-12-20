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


async def exercise(home, check, config):
    await asyncio.to_thread(prepare, config)
    try:
        await home.start()
        hass = home.hass
        async with asyncio.timeout(CONFIGURE_SECONDS):
            result = await home.add_entry()
            check(result["type"] == "create_entry" and not result["data"],
                  f"Core configured the integration through the controller socket ({result['type']} {result.get('errors')})")
            await hass.async_block_till_done()
        entry = result["result"]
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

        await operate(home, check, "install", version="1.1")
        settled(home, check, "1.1", "b", "1.0", "install")

        await operate(home, check, "rollback")
        settled(home, check, "1.0", "a", "1.1", "rollback")

        check(await hass.config_entries.async_unload(entry.entry_id), "the integration unloads cleanly")
        check(True, "Core recovered the interrupted SSH install and rolled back")
    finally:
        if getattr(home, "hass", None) is not None:
            await home.stop()
