import asyncio
from typing import Any, override
from uuid import uuid4

from homeassistant.components.homeassistant.exposed_entities import async_should_expose
from homeassistant.components.update import (
    UpdateDeviceClass,
    UpdateEntity,
    UpdateEntityFeature,
)
from homeassistant.const import EVENT_HOMEASSISTANT_STOP
from homeassistant.core import Event, HomeAssistant, callback
from homeassistant.exceptions import HomeAssistantError, ServiceValidationError
from homeassistant.helpers.entity_platform import AddConfigEntryEntitiesCallback
from homeassistant.helpers.update_coordinator import CoordinatorEntity

from . import reports
from .client import (
    DeviceStatus,
    Last,
    NotAsked,
    OutcomeUnknown,
    Refused,
    UbootStatus,
    Unavailable,
)
from .const import DOMAIN, JOB_LIMIT, UBOOT_JOB_LIMIT
from .coordinator import OtaConfigEntry, OtaCoordinator, device_info, uboot_unique_id
from .services import is_direct_operator

PARALLEL_UPDATES = 0
SUMMARY_LIMIT = 255
OPERATIONS = ("install", "rollback")

ASSISTANTS = ("conversation", "cloud.alexa", "cloud.google_assistant")
REFUSALS = {
    "already_running",
    "attempt_open",
    "build_failed",
    "busy",
    "not_failed",
    "not_in_trial",
    "nothing_to_roll_back_to",
    "rollback_target_changed",
    "unknown_build",
    "unknown_device",
}
FAILURES = {
    "abandoned",
    "approval_not_available",
    "build_not_available",
    "device_not_committed",
    "device_silent",
    "device_undecided",
    "transfer_unknown",
    "trial_failed",
    "trial_not_started",
    "rollback_not_started",
    "rollback_guard_unsupported",
    "another_loader_running",
    "running_loader_unknown",
    "stage_failed",
    "sync_failed",
    "trial_unknown",
}


async def async_setup_entry(
    hass: HomeAssistant, entry: OtaConfigEntry, async_add_entities: AddConfigEntryEntitiesCallback
) -> None:
    coordinator = entry.runtime_data
    coordinator.async_add_for_each_device(
        lambda devices: async_add_entities(
            OtaUpdateEntity(coordinator, device) for device in devices
        )
    )
    coordinator.async_add_for_each_device(
        lambda devices: async_add_entities(
            UbootUpdateEntity(coordinator, device) for device in devices
        ),
        lambda device: device["uboot"] is not None,
    )


def _failure(code: str, version: str) -> HomeAssistantError:
    key = code if code in REFUSALS | FAILURES else "job_failed"
    return HomeAssistantError(
        translation_domain=DOMAIN,
        translation_key=key,
        translation_placeholders={"version": version, "code": code},
    )


class ControllerUpdateEntity(CoordinatorEntity[OtaCoordinator], UpdateEntity):
    _attr_has_entity_name = True
    _attr_device_class = UpdateDeviceClass.FIRMWARE
    _attr_supported_features = (
        UpdateEntityFeature.INSTALL
        | UpdateEntityFeature.PROGRESS
        | UpdateEntityFeature.SPECIFIC_VERSION
    )
    _job_limit = JOB_LIMIT

    def __init__(self, coordinator: OtaCoordinator, device: str) -> None:
        super().__init__(coordinator)
        self._device = device
        self._attr_device_info = device_info(device)

    @property
    def _status(self) -> DeviceStatus | UbootStatus:
        raise NotImplementedError

    @property
    @override
    def available(self) -> bool:
        return super().available and self._device in self.coordinator.data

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

    def _message(self, key: str, **placeholders: str) -> str:
        return self.coordinator.messages.get(key, key).format(**placeholders)

    def _require_operator(self) -> None:
        if not is_direct_operator(self._context):
            raise ServiceValidationError(translation_domain=DOMAIN, translation_key="operator_only")
        if any(async_should_expose(self.hass, name, self.entity_id) for name in ASSISTANTS):
            raise ServiceValidationError(
                translation_domain=DOMAIN, translation_key="exposed_to_assistant"
            )

    async def _request(self, operation: str, *fields: str, version: str) -> str:
        request = uuid4().hex
        if self.hass.is_stopping:
            raise self._not_sent(operation, version, request)

        @callback
        def unanswered(_: Event) -> None:
            self._unknown(operation, version, request)

        earlier = reports.async_not_sent(self.hass, self._device)
        forget = self.hass.bus.async_listen(EVENT_HOMEASSISTANT_STOP, unanswered)
        try:
            await self.coordinator.client.send(operation, self._device, *fields, request=request)
        except asyncio.CancelledError:
            self._unknown(operation, version, request)
            raise
        except NotAsked as err:
            raise ServiceValidationError(
                translation_domain=DOMAIN, translation_key="malformed"
            ) from err
        except Refused as err:
            reports.async_answered(self.hass, self._device, request, earlier)
            code = err.code
            if operation == "rollback" and code == "malformed":
                code = "rollback_guard_unsupported"
            raise _failure(code, version) from err
        except OutcomeUnknown as err:
            raise self._unknown(operation, version, request) from err
        except Unavailable as err:
            raise self._not_sent(operation, version, request) from err
        else:
            reports.async_answered(self.hass, self._device, request, earlier)
        finally:
            forget()
            await self.coordinator.async_refresh()
        return request

    def _not_sent(self, operation: str, version: str, request: str) -> HomeAssistantError:
        reports.async_report_not_sent(
            self.hass,
            self.coordinator.config_entry.entry_id,
            self._device,
            operation,
            version,
            request,
        )
        return HomeAssistantError(translation_domain=DOMAIN, translation_key=reports.NOT_SENT)

    def _unknown(self, operation: str, version: str, request: str) -> HomeAssistantError:
        reports.async_report_unknown(
            self.hass,
            self.coordinator.config_entry.entry_id,
            self._device,
            operation,
            version,
            request,
        )
        return HomeAssistantError(
            translation_domain=DOMAIN, translation_key=reports.OUTCOME_UNKNOWN
        )

    async def _run(self, operation: str, *fields: str, version: str) -> None:
        self._require_operator()
        request = await self._request(operation, *fields, version=version)
        try:
            async with asyncio.timeout(self._job_limit):
                error = await self.coordinator.client.finished(request)
        except OutcomeUnknown as err:
            raise self._unknown(operation, version, request) from err
        except TimeoutError as err:
            raise HomeAssistantError(
                translation_domain=DOMAIN, translation_key="still_open"
            ) from err
        finally:
            await self.coordinator.async_refresh()
        if error is not None:
            if operation == "rollback" and error == "trial_not_started":
                raise _failure("rollback_not_started", version)
            raise _failure(error, version)


class OtaUpdateEntity(ControllerUpdateEntity):
    _attr_name = None

    def __init__(self, coordinator: OtaCoordinator, device: str) -> None:
        super().__init__(coordinator, device)
        self._attr_unique_id = device
        self._attr_title = "OpenDot"

    @property
    @override
    def _status(self) -> DeviceStatus:
        return self.coordinator.data[self._device]

    @property
    @override
    def installed_version(self) -> str | None:
        if not self.available or (running := self._status["running"]) is None:
            return None
        return running["version"] or f"unregistered-{running['fit_sha256'][:12]}"

    @property
    def _recovery_required(self) -> bool | None:
        running = self._status["running"]
        if running is None or not self._status["reachable"]:
            return None
        return not running["committed"] and running["reason"] in {
            "fallback",
            "both-failing",
            "no-record",
        }

    def _outcome(self, outcome: str, last: Last, **placeholders: str) -> str:
        operation = last["op"] if last["op"] in OPERATIONS else "request"
        return self._message(
            f"{operation}_{outcome}",
            operation=last["op"],
            version=last["version"],
            **placeholders,
        )

    def _abandoned_summary(self, last: Last) -> str:
        status = self._status
        running = status["running"]
        outcome = self._outcome("abandoned", last)
        if status["job"] or running is None or not status["reachable"]:
            return outcome
        if not running["committed"]:
            return f"{outcome} {self._message('report_not_committed')}"
        if running["version"] == last["version"]:
            return f"{outcome} {self._message('report_committed')}"
        return outcome

    @property
    @override
    def release_summary(self) -> str | None:
        if not self.available:
            return None
        status = self._status
        parts = []
        if status["evidence"] == "simulated":
            parts.append(self._message("simulated_device"))
        if self._recovery_required:
            parts.append(self._message("recovery_required"))
        if status["job"] and status["note"] == "approval_not_available":
            parts.append(self._message("trial_approval_unavailable"))
        elif status["job"] and status["job"]["trial"] and status["note"] == "commit_unreachable":
            parts.append(self._message("trial_unreachable"))
        elif status["reverted"]:
            parts.append(self._message("reverted"))
        elif (last := status["last"]) and last["error"]:
            if last["error"] == "approval_not_available":
                parts.append(self._message("approval_unverified", version=last["version"]))
            elif last["error"] == "abandoned":
                parts.append(self._abandoned_summary(last))
            elif last["op"] == "install" and last["error"] == "transfer_unknown":
                parts.append(self._message("transfer_unknown", version=last["version"]))
            else:
                parts.append(self._outcome("failed", last, code=last["error"]))
        offline = [] if status["reachable"] else [self._message("device_silent")]
        if status["offer"] in status["blocked"]:
            for blocked in (
                self._message("offer_blocked", version=status["offer"]),
                self._message("offer_blocked_short"),
            ):
                if len(" ".join([*parts, blocked, *offline])) <= SUMMARY_LIMIT:
                    parts.append(blocked)
                    break
        return " ".join([*parts, *offline])[:SUMMARY_LIMIT] or None

    @property
    @override
    def extra_state_attributes(self) -> dict[str, Any] | None:
        if not self.available:
            return None
        status = self._status
        running = status["running"]
        job = status["job"]
        last = status["last"]
        return {
            "evidence": status["evidence"],
            "reachable": status["reachable"],
            "slot": running and running["slot"],
            "boot_reason": running and running["reason"],
            "committed": running and running["committed"],
            "record_undecided": running and running["undecided"],
            "job": job and job["op"],
            "job_version": job and job["version"],
            "job_phase": job and ("trial" if job["trial"] else "preparing"),
            "rollback_version": status["previous"],
            "versions": status["versions"],
            "blocked_versions": status["blocked"],
            "last_operation": last and last["op"],
            "last_version": last and last["version"],
            "last_error": last and last["error"],
            "last_trial_refusal": status["last_trial_refusal"],
            "reverted": status["reverted"],
            "recovery_required": self._recovery_required,
            "note": status["note"],
        }

    @override
    async def async_install(self, version: str | None, backup: bool, **kwargs: Any) -> None:
        version = version or self._status["offer"]
        await self._run("install", version, version=version)

    async def async_rollback(self) -> None:
        self._require_operator()
        if (expected := self._status["previous"]) is None:
            raise _failure("busy" if self._status["job"] else "nothing_to_roll_back_to", "-")
        await self._run("rollback", expected, version=expected)

    async def async_allow_retry(self, version: str) -> None:
        self._require_operator()
        await self._request("allow-retry", version, version=version)

    async def async_abandon(self) -> None:
        self._require_operator()
        if (job := self._status["job"]) is None:
            raise _failure("not_in_trial", "-")
        await self._request("abandon", job["request"], version=job["version"])


class UbootUpdateEntity(ControllerUpdateEntity):
    _attr_translation_key = "uboot"
    _job_limit = UBOOT_JOB_LIMIT

    def __init__(self, coordinator: OtaCoordinator, device: str) -> None:
        super().__init__(coordinator, device)
        self._attr_unique_id = uboot_unique_id(device)
        self._attr_title = "OpenDot U-Boot"

    @property
    @override
    def _status(self) -> UbootStatus:
        if (status := self.coordinator.data[self._device]["uboot"]) is None:
            raise _failure("unknown_device", "-")
        return status

    @property
    @override
    def available(self) -> bool:
        return super().available and self.coordinator.data[self._device]["uboot"] is not None

    @property
    @override
    def installed_version(self) -> str | None:
        return self._status["running"] if self.available else None

    @property
    @override
    def release_summary(self) -> str | None:
        if not self.available:
            return None
        status = self._status
        parts = []
        if (job := status["job"]) and job["trial"] and status["note"] == "commit_unreachable":
            parts.append(self._message("uboot_trial_unreachable"))
        elif not job and (last := status["last"]) and last["error"]:
            parts.append(self._message("uboot_failed", version=last["version"], code=last["error"]))
        if status["note"] == "running_loader_unknown":
            parts.append(self._message("uboot_bundle_missing"))
        if (offer := status["offer"]) and offer in status["blocked"]:
            parts.append(self._message("offer_blocked", version=offer))
        return " ".join(parts)[:SUMMARY_LIMIT] or None

    @property
    @override
    def extra_state_attributes(self) -> dict[str, Any] | None:
        if not self.available:
            return None
        status = self._status
        job = status["job"]
        last = status["last"]
        return {
            "slot": status["slot"],
            "loader_state": status["state"],
            "job_version": job and job["version"],
            "job_phase": job and ("trial" if job["trial"] else "preparing"),
            "versions": status["versions"],
            "blocked_versions": status["blocked"],
            "last_version": last and last["version"],
            "last_error": last and last["error"],
            "note": status["note"],
        }

    @override
    async def async_install(self, version: str | None, backup: bool, **kwargs: Any) -> None:
        if (version := version or self._status["offer"]) is None:
            raise _failure("unknown_build", "-")
        await self._run("uboot-install", version, version=version)

    async def async_allow_retry(self, version: str) -> None:
        self._require_operator()
        await self._request("uboot-allow-retry", version, version=version)

    async def async_rollback(self) -> None:
        raise self._unsupported()

    async def async_abandon(self) -> None:
        raise self._unsupported()

    @staticmethod
    def _unsupported() -> ServiceValidationError:
        return ServiceValidationError(
            translation_domain=DOMAIN, translation_key="uboot_unsupported"
        )
