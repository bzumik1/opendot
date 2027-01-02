import asyncio
import functools
import json
import logging
import os
import pathlib
import textwrap
import time
import traceback

from aiohttp import web

from homeassistant.const import EVENT_HOMEASSISTANT_START, EVENT_HOMEASSISTANT_STARTED, EVENT_HOMEASSISTANT_STOP
from homeassistant.core import callback
from homeassistant.helpers import entity_registry

SOCKET = pathlib.Path("/lab/journey.sock")
JOURNAL = pathlib.Path("/lab/journal.jsonl")


def process_start():
    ticks = int(pathlib.Path("/proc/self/stat").read_text().rsplit(")", 1)[1].split()[19])
    behind = time.clock_gettime(time.CLOCK_BOOTTIME) - ticks / os.sysconf("SC_CLK_TCK")
    return time.monotonic() - behind


class Records(logging.Handler):
    def __init__(self, note):
        super().__init__()
        self.note = note

    def emit(self, record):
        self.note("log", name=record.name.rsplit(".", 1)[-1], text=record.getMessage()[:200])


def watch_speech(note):
    from homeassistant.components.esphome.assist_satellite import EsphomeAssistSatellite as Satellite

    names = ("handle_pipeline_start", "handle_pipeline_stop", "handle_announcement_finished", "async_announce")
    for name in names:
        original = getattr(Satellite, name)

        def wrap(original, name):
            @functools.wraps(original)
            async def timed(self, *args, **kwargs):
                note(name)
                return await original(self, *args, **kwargs)

            return timed

        setattr(Satellite, name, wrap(original, name))
    audio, event = Satellite.handle_audio, Satellite.on_pipeline_event
    start = Satellite.handle_pipeline_start

    async def begun(self, *args, **kwargs):
        self.journey_frames = 0
        return await start(self, *args, **kwargs)

    async def handle_audio(self, data, *rest):
        self.journey_frames = getattr(self, "journey_frames", 0) + 1
        if self.journey_frames in (1, 20, 60):
            note("audio", frame=self.journey_frames, size=len(data))
        return await audio(self, data, *rest)

    def on_pipeline_event(self, item):
        note("pipeline", event=str(item.type))
        return event(self, item)

    Satellite.handle_pipeline_start = begun
    Satellite.handle_audio = handle_audio
    Satellite.on_pipeline_event = on_pipeline_event


def watch_views(note):
    serve = web.Application._handle

    async def handle(self, request):
        name = next((part for part in ("tts_proxy", "ffmpeg_proxy", "connection_test") if part in request.path), None)
        if name:
            request["journey"] = name
            note("get", view=name, client=str(request.remote))
        return await serve(self, request)

    web.Application._handle = handle
    write = web.StreamResponse.write
    seen = set()

    async def first(self, data):
        request = getattr(self, "_req", None)
        name = request.get("journey") if request is not None else None
        if name and id(self) not in seen:
            seen.add(id(self))
            note("first-byte", view=name, client=str(request.remote))
        return await write(self, data)

    web.StreamResponse.write = first
    spawn = asyncio.create_subprocess_exec

    async def create(program, *args, **kwargs):
        note("spawn", program=str(program).rsplit("/", 1)[-1], args=[str(arg)[:60] for arg in args][:20])
        process = await spawn(program, *args, **kwargs)
        note("spawned")
        return process

    asyncio.create_subprocess_exec = create


async def async_setup(hass, config):
    journal = open(JOURNAL, "a", buffering=1)

    def note(kind, **data):
        if not journal.closed:
            journal.write(json.dumps({"t": time.monotonic(), "k": kind, **data}, default=str) + "\n")

    hass.data["journey_note"] = note
    note("process", start=process_start())
    note("setup")
    for name in ("aioesphomeapi.reconnect_logic", "homeassistant.components.esphome.manager"):
        logger = logging.getLogger(name)
        logger.addHandler(Records(note))
    registry = entity_registry.async_get(hass)

    @callback
    def changed(event):
        entity = event.data["entity_id"]
        item = registry.async_get(entity)
        if item is None or item.platform != "esphome":
            return
        new, old = event.data["new_state"], event.data["old_state"]
        volume = new.attributes.get("volume_level") if new else None
        muted = new.attributes.get("is_volume_muted") if new else None
        note(
            "state", entity=entity, entry=item.config_entry_id, old=old.state if old else None,
            new=new.state if new else None, volume=volume, muted=muted,
        )

    hass.bus.async_listen("state_changed", changed)
    offset = time.time() - time.monotonic()
    for state in hass.states.async_all():
        item = registry.async_get(state.entity_id)
        if item is not None and item.platform == "esphome":
            note(
                "state", entity=state.entity_id, entry=item.config_entry_id, old=None, new=state.state,
                volume=None, muted=None, early=state.last_changed_timestamp - offset,
            )
    for name in (EVENT_HOMEASSISTANT_START, EVENT_HOMEASSISTANT_STARTED, EVENT_HOMEASSISTANT_STOP):
        hass.bus.async_listen_once(name, callback(lambda event, name=name: note(name)))
    await hass.async_add_import_executor_job(watch_speech, note)
    await hass.async_add_import_executor_job(watch_views, note)

    async def handle(reader, writer):
        code = json.loads(await reader.readline())
        scope = {}
        try:
            exec("async def run(hass, note):\n" + textwrap.indent(code, "    "), scope)
            answer = {"ok": await scope["run"](hass, note)}
        except Exception:
            answer = {"error": traceback.format_exc()}
        writer.write(json.dumps(answer, default=str).encode() + b"\n")
        await writer.drain()
        writer.close()

    async def flows():
        seen = set()
        while True:
            for flow in hass.config_entries.flow.async_progress_by_handler("esphome"):
                if flow["flow_id"] not in seen and flow.get("step_id"):
                    seen.add(flow["flow_id"])
                    note("flow", flow=flow["flow_id"], step=flow["step_id"], mac=str(flow["context"].get("unique_id")))
            await asyncio.sleep(0.01)

    hass.async_create_background_task(flows(), "journey flows")
    SOCKET.unlink(missing_ok=True)
    await asyncio.start_unix_server(handle, str(SOCKET), limit=1 << 20)
    note("ready")
    return True
