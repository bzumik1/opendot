import re
from typing import Any

from homeassistant.components.diagnostics import REDACTED, async_redact_data
from homeassistant.config_entries import ConfigEntryState
from homeassistant.core import HomeAssistant

from . import reports
from .client import DeviceStatus
from .coordinator import OtaConfigEntry

TO_REDACT = {"request"}
CODES = {
    "abandoned",
    "already_running",
    "approval_not_available",
    "build_failed",
    "build_not_available",
    "commit_undecided",
    "commit_unreachable",
    "committed_slot_not_running",
    "device_not_committed",
    "device_silent",
    "device_undecided",
    "record_undecided",
    "transfer_unknown",
    "trial_failed",
    "trial_not_started",
    "unknown_build",
}
STEP = re.compile(r"(?:trial|approval|commit|reboot|run)_")
DETAILED = re.compile(
    r"((?:(?:trial|approval|commit|reboot|run)_)?"
    r"(?:device_refused|outcome_uncertain|statement_refused)):(.*)",
    re.DOTALL,
)
PLAIN_DETAIL = re.compile(r"[A-Za-z-]+(?:\([A-Za-z-]+\))?")


def _code(code: str | None) -> str | None:
    if code is None or code in CODES or STEP.sub("", code, count=1) in CODES:
        return code
    if (detailed := DETAILED.fullmatch(code)) is None:
        return REDACTED
    if PLAIN_DETAIL.fullmatch(detailed[2]):
        return code
    return f"{detailed[1]}:{REDACTED}"


def _device(status: DeviceStatus) -> dict[str, Any]:
    last = status["last"]
    return {
        "evidence": status["evidence"],
        "reachable": status["reachable"],
        "running": status["running"],
        "offer": status["offer"],
        "versions": status["versions"],
        "blocked": status["blocked"],
        "previous": status["previous"],
        "job": status["job"],
        "last": last and {**last, "error": _code(last["error"])},
        "reverted": status["reverted"],
        "last_trial_refusal": _code(status["last_trial_refusal"]),
        "note": _code(status["note"]),
    }


async def async_get_config_entry_diagnostics(
    hass: HomeAssistant, entry: OtaConfigEntry
) -> dict[str, Any]:
    found: dict[str, Any] = {
        "entry": {"state": entry.state.value, "version": entry.version},
        "open_reports": reports.async_count(hass),
    }
    if entry.state is ConfigEntryState.LOADED:
        coordinator = entry.runtime_data
        interval = coordinator.update_interval
        found["controller"] = {
            "last_update_success": coordinator.last_update_success,
            "update_interval": interval and interval.total_seconds(),
        }
        found["devices"] = {
            f"device_{number}": _device(coordinator.data[device])
            for number, device in enumerate(sorted(coordinator.data), 1)
        }
    return async_redact_data(found, TO_REDACT)
