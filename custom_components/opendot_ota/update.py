import asyncio
from typing import Any, override

from homeassistant.components.homeassistant.exposed_entities import async_should_expose
from homeassistant.components.update import (
    UpdateDeviceClass,
    UpdateEntity,
    UpdateEntityFeature,
)
from homeassistant.core import HomeAssistant, callback
from homeassistant.exceptions import HomeAssistantError, ServiceValidationError
from homeassistant.helpers.chat_session import current_session
from homeassistant.helpers.device_registry import DeviceInfo
from homeassistant.helpers.entity_platform import AddConfigEntryEntitiesCallback
from homeassistant.helpers.script import script_stack_cv
from homeassistant.helpers.update_coordinator import CoordinatorEntity

from .client import Refused, Unavailable
from .const import DOMAIN, JOB_LIMIT
from .coordinator import OtaConfigEntry, OtaCoordinator

PARALLEL_UPDATES = 0

ASSISTANTS = ("conversation", "cloud.alexa", "cloud.google_assistant")
DIRECT_ACTION = "websocket_api."
REFUSALS = {
    "already_running",
    "attempt_open",
    "build_failed",
    "busy",
    "not_failed",
    "not_in_trial",
    "nothing_to_roll_back_to",
    "unknown_build",
    "unknown_device",
}
FAILURES = {"abandoned", "device_not_committed", "device_silent", "trial_failed"}


async def async_setup_entry(
    hass: HomeAssistant, entry: OtaConfigEntry, async_add_entities: AddConfigEntryEntitiesCallback
) -> None:
    coordinator = entry.runtime_data
    known: set[str] = set()

    @callback
    def add_new() -> None:
        new = set(coordinator.data) - known
        known.update(new)
        async_add_entities(OtaUpdateEntity(coordinator, device) for device in sorted(new))

    add_new()
    entry.async_on_unload(coordinator.async_add_listener(add_new))


def _failure(code: str, version: str) -> HomeAssistantError:
    key = code if code in REFUSALS | FAILURES else "job_failed"
    return HomeAssistantError(
        translation_domain=DOMAIN,
        translation_key=key,
        translation_placeholders={"version": version, "code": code},
    )


class OtaUpdateEntity(CoordinatorEntity[OtaCoordinator], UpdateEntity):
    _attr_has_entity_name = True
    _attr_name = None
    _attr_device_class = UpdateDeviceClass.FIRMWARE
    _attr_supported_features = (
        UpdateEntityFeature.INSTALL
        | UpdateEntityFeature.PROGRESS
        | UpdateEntityFeature.SPECIFIC_VERSION
    )

    def __init__(self, coordinator: OtaCoordinator, device: str) -> None:
        super().__init__(coordinator)
        self._device = device
        self._attr_unique_id = device
        self._attr_title = "OpenDot"
        self._attr_device_info = DeviceInfo(
            identifiers={(DOMAIN, device)}, manufacturer="OpenDot", name=device
        )

    @property
    def _status(self) -> dict[str, Any]:
        return self.coordinator.data[self._device]

    @property
    @override
    def available(self) -> bool:
        return super().available and self._device in self.coordinator.data

    @property
    @override
    def installed_version(self) -> str | None:
        if not self.available or (running := self._status["running"]) is None:
            return None
        return running["version"] or f"unregistered-{running['fit_sha256'][:12]}"

    @property
    @override
    def latest_version(self) -> str | None:
        return self._status["offer"] if self.available else None

    @override
    def version_is_newer(self, latest_version: str, installed_version: str) -> bool:
        return latest_version != installed_version

    @property
    @override
    def in_progress(self) -> bool:
        return self.available and self._status["job"] is not None

    @property
    @override
    def release_summary(self) -> str | None:
        if not self.available:
            return None
        status = self._status
        parts = []
        if status["evidence"] == "simulated":
            parts.append("Simulated device.")
        if status["reverted"]:
            parts.append("The last installed build fell back after its commit.")
        elif (last := status["last"]) and last["error"]:
            parts.append(f"Last {last['op']} of {last['version']} failed: {last['error']}.")
        if status["offer"] in status["blocked"]:
            parts.append(f"{status['offer']} failed a trial and is blocked.")
        if not status["reachable"]:
            parts.append("The device does not answer.")
        return " ".join(parts)[:255] or None

    @property
    @override
    def extra_state_attributes(self) -> dict[str, Any] | None:
        if not self.available:
            return None
        status = self._status
        running = status["running"] or {}
        job = status["job"]
        last = status["last"] or {}
        return {
            "evidence": status["evidence"],
            "reachable": status["reachable"],
            "slot": running.get("slot"),
            "boot_reason": running.get("reason"),
            "committed": running.get("committed"),
            "job": job and job["op"],
            "job_version": job and job["version"],
            "job_phase": job and ("trial" if job["trial"] else "preparing"),
            "rollback_version": status["previous"],
            "versions": status["versions"],
            "blocked_versions": status["blocked"],
            "last_operation": last.get("op"),
            "last_version": last.get("version"),
            "last_error": last.get("error"),
            "reverted": status["reverted"],
            "note": status["note"],
        }

    def _require_operator(self) -> None:
        if (
            self._context is None
            or self._context.user_id is None
            or current_session.get() is not None
            or any(not run.startswith(DIRECT_ACTION) for run in script_stack_cv.get() or ())
        ):
            raise ServiceValidationError(
                translation_domain=DOMAIN, translation_key="operator_only"
            )
        if any(async_should_expose(self.hass, name, self.entity_id) for name in ASSISTANTS):
            raise ServiceValidationError(
                translation_domain=DOMAIN, translation_key="exposed_to_assistant"
            )

    async def _request(self, operation: str, *fields: str, version: str) -> str:
        try:
            return await self.coordinator.client.send(operation, self._device, *fields)
        except Refused as err:
            raise _failure(err.code, version) from err
        except Unavailable as err:
            raise HomeAssistantError(
                translation_domain=DOMAIN, translation_key="request_unanswered"
            ) from err
        finally:
            await self.coordinator.async_refresh()

    async def _run(self, operation: str, *fields: str, version: str) -> None:
        self._require_operator()
        request = await self._request(operation, *fields, version=version)
        try:
            async with asyncio.timeout(JOB_LIMIT):
                error = await self.coordinator.client.finished(request)
        except TimeoutError as err:
            raise HomeAssistantError(
                translation_domain=DOMAIN, translation_key="still_open"
            ) from err
        finally:
            await self.coordinator.async_refresh()
        if error is not None:
            raise _failure(error, version)

    @override
    async def async_install(self, version: str | None, backup: bool, **kwargs: Any) -> None:
        version = version or self._status["offer"]
        await self._run("install", version, version=version)

    async def async_rollback(self) -> None:
        await self._run("rollback", version=self._status["previous"] or "-")

    async def async_allow_retry(self, version: str) -> None:
        self._require_operator()
        await self._request("allow-retry", version, version=version)

    async def async_abandon(self) -> None:
        self._require_operator()
        if (job := self._status["job"]) is None:
            raise _failure("not_in_trial", "-")
        await self._request("abandon", job["request"], version=job["version"])
