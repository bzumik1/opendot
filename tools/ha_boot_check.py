import asyncio
import json
import os
import shutil
import socket
import struct
import zlib

from homeassistant.helpers import entity_registry as er

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey


class Device:
    def __init__(self):
        self.key = Ed25519PrivateKey.generate()
        self.pin = self.key.public_key().public_bytes_raw().hex()
        self.mode = "committed"
        self.last = None
        self.nonces = set()

    def reply(self, challenge):
        if self.mode == "replay":
            return self.last
        if self.mode == "silent":
            return b""
        seed = Ed25519PrivateKey.generate() if self.mode == "foreign" else self.key
        standing = {"other-slot": 0, "undecided": 2, "mismatch": 2}.get(self.mode, 1)
        header = bytearray(64)
        if self.mode != "undecided":
            struct.pack_into("<4sHHIBBB", header, 0, b"ODBR", 1, 64, 7 if standing == 0 else 8,
                             int(standing != 0), 7, 3)
            header[24:32] = b"a" * 8
            header[32:40] = (b"x" if self.mode == "mismatch" else b"b") * 8
            struct.pack_into("<I", header, 60, zlib.crc32(header[:60]))
        body = (seed.public_key().public_bytes_raw() + challenge + os.urandom(32)
                + bytes(range(1, 17)) + struct.pack("<BBBBII", 1, 1, 0, standing, 7, 4096)
                + b"f" * 32 + b"b" * 32 + bytes(4) + header)
        self.last = body + seed.sign(b"opendot boot observation 2\0" + body)
        return self.last

    async def serve(self, reader, writer):
        try:
            query = await reader.readexactly(40)
            assert query[:8] == b"ODREAD2\n" and await reader.read(1) == b""
            assert query[8:] not in self.nonces
            self.nonces.add(query[8:])
            writer.write(self.reply(query[8:]))
            await writer.drain()
        finally:
            writer.close()
            await writer.wait_closed()


def prepare(config):
    (config / "opendot_boot").mkdir(parents=True)
    shutil.copytree("/integration/opendot_boot", config / "custom_components" / "opendot_boot")
    (config / "configuration.yaml").write_text(
        "homeassistant:\n  name: Boot lab\n  time_zone: UTC\n  country: CZ\n  unit_system: metric\n"
    )


async def exercise(home, check, config):
    await asyncio.to_thread(prepare, config)
    device = Device()
    listener = await asyncio.start_server(device.serve, "localhost", 0, family=socket.AF_INET)
    socket_path = config / "opendot_boot" / "bench.sock"
    async def start_controller():
        proc = await asyncio.create_subprocess_exec(
            "/controller", "serve-boot", socket_path, device.pin,
            str(listener.sockets[0].getsockname()[1]), stdout=asyncio.subprocess.PIPE,
        )
        check(await asyncio.wait_for(proc.stdout.readline(), 5) == b"ready\n", "the observation socket is ready")
        return proc

    controller = await start_controller()
    try:
        await home.start()
        hass = home.hass
        flow = hass.config_entries.flow

        async def add(pin, name="bench"):
            form = await flow.async_init("opendot_boot", context={"source": "user"})
            return await flow.async_configure(form["flow_id"], {"name": name, "public_key": pin})

        malformed = await add("bad", "../bench")
        check(malformed["errors"] == {"name": "invalid_name", "public_key": "invalid_public_key"}
              and not device.nonces, "invalid config cannot select another socket")
        flow.async_abort(malformed["flow_id"])
        mismatch = await add(Device().pin)
        check(mismatch["type"] == "form" and mismatch["errors"] == {"base": "wrong_device"}, "a different pinned key is refused")
        flow.async_abort(mismatch["flow_id"])
        result = await add(device.pin)
        check(result["type"] == "create_entry", f"the signed boot sensor is configured ({result['type']})")
        await hass.async_block_till_done()
        entries = er.async_entries_for_config_entry(er.async_get(hass), result["result"].entry_id)
        sensors = [entry.entity_id for entry in entries if entry.domain == "sensor"]
        check(len(sensors) == 1, f"one boot sensor exists {sensors}")
        entity = sensors[0]
        check(len(entries) == 1, "a boot sensor cannot install an update")
        check(not hass.services.async_services().get("opendot_boot"), "no device actions are registered")

        duplicate = await add(device.pin, "second")
        check(duplicate.get("reason") == "already_configured", "a device key has one config entry")
        occupied = await add(Device().pin)
        check(occupied.get("errors") == {"name": "name_exists"}, "a socket has one config entry")
        flow.async_abort(occupied["flow_id"])

        async def refresh(mode, expected, seq=None):
            device.mode = mode
            before = len(device.nonces)
            await hass.services.async_call("homeassistant", "update_entity", {"entity_id": entity}, blocking=True)
            await hass.async_block_till_done()
            state = hass.states.get(entity)
            check(len(device.nonces) == before + 1, f"{mode} obtained a new challenge")
            check(state.state == expected, f"{mode} reports {state.state}, expected {expected}")
            if expected == "unavailable":
                check("boot_id" not in state.attributes and "current_seq" not in state.attributes,
                      f"{mode} clears the old sample")
            else:
                attrs = state.attributes
                check(attrs["boot_seq"] == 7 and attrs["current_seq"] == seq
                      and attrs["boot_id"] == bytes(range(1, 17)).hex() and attrs["slot"] == "b"
                      and attrs["reason"] == "trial" and attrs["fail_count"] == 0
                      and attrs["fit_sha256"] == "66" * 32 and attrs["system_bytes"] == 4096
                      and attrs["system_sha256"] == "62" * 32, f"{mode} preserves both sequences and identity")

        for mode, expected, seq in [
            ("other-slot", "other-slot", 7), ("undecided", "undecided", None),
            ("mismatch", "undecided", 8), ("committed", "committed", 8),
            ("replay", "unavailable", None), ("committed", "committed", 8),
            ("foreign", "unavailable", None), ("silent", "unavailable", None),
            ("other-slot", "other-slot", 7),
        ]:
            await refresh(mode, expected, seq)
        controller.terminate()
        await controller.wait()
        await hass.services.async_call("homeassistant", "update_entity", {"entity_id": entity}, blocking=True)
        state = hass.states.get(entity)
        check(state.state == "unavailable" and "boot_id" not in state.attributes,
              "loss of the local controller clears the sample")
        await asyncio.to_thread(socket_path.unlink)
        sample = dict(
            boot_id="12" * 16, slot="b", reason="normal", fail_count=0, boot_seq=8,
            current_seq=8, standing="committed",
            build=dict(fit_sha256="66" * 32, system_bytes=4096, system_sha256="62" * 32),
        )

        def encode(**changes):
            return json.dumps(dict(ok=True, device=device.pin, observation=sample | changes)).encode() + b"\n"

        delivered = 0

        async def broken(reader, writer):
            nonlocal delivered
            try:
                assert await reader.readline() == b"observe\n"
                delivered += 1
                writer.write(bad)
                await writer.drain()
            finally:
                writer.close()
                await writer.wait_closed()

        invalid_answers = (
            encode()[:-1], encode() * 2, b"x" * 4097, encode().replace(b'"ok":', b'"ok":true,"ok":'),
            encode(slot="c"), encode(boot_seq=True), encode(current_seq=None), encode(current_seq=0),
            encode(standing="ok"), encode(reason="no-record"), encode(fail_count=16), encode(build=None),
            encode(build=sample["build"] | {"fit_sha256": "00" * 32}), encode(unexpected=True),
        )
        async with await asyncio.start_unix_server(broken, path=socket_path):
            for bad in invalid_answers:
                await hass.services.async_call("homeassistant", "update_entity", {"entity_id": entity}, blocking=True)
                state = hass.states.get(entity)
                check(state.state == "unavailable" and "boot_id" not in state.attributes,
                      f"invalid local answer is refused ({len(bad)} bytes)")
        check(delivered == len(invalid_answers), "all malformed replies reached the client")
        controller = await start_controller()
        await refresh("committed", "committed", 8)
        port = listener.sockets[0].getsockname()[1]
        listener.close()
        await listener.wait_closed()
        before = len(device.nonces)
        await hass.services.async_call("homeassistant", "update_entity", {"entity_id": entity}, blocking=True)
        state = hass.states.get(entity)
        check(state.state == "unavailable" and not set(sample).intersection(state.attributes)
              and not set(sample["build"]).intersection(state.attributes),
              "a stopped observer clears all boot attributes while the adapter stays online")
        check(controller.returncode is None and len(device.nonces) == before,
              "an absent observer leaves the adapter running without a sample")
        listener = await asyncio.start_server(device.serve, "localhost", port, family=socket.AF_INET)
        await refresh("foreign", "unavailable")
        before = len(device.nonces)
        device.mode = "undecided"
        async with asyncio.timeout(75):
            while hass.states.get(entity).state != "undecided":
                await asyncio.sleep(0.25)
        check(len(device.nonces) == before + 1 and hass.states.get(entity).attributes["current_seq"] is None,
              "the scheduled poll reports a split record without a manual refresh")
        check(await hass.config_entries.async_unload(result["result"].entry_id), "sensor unloads cleanly")
    finally:
        if controller.returncode is None:
            controller.terminate()
        await controller.wait()
        listener.close()
        await listener.wait_closed()
        await home.stop()


async def exercise_ssh(home, check, config):
    await asyncio.to_thread(prepare, config)
    await asyncio.to_thread((config / "opendot_boot" / "bench.sock").symlink_to, "/bench.sock")
    try:
        await home.start()
        hass = home.hass
        flow = hass.config_entries.flow
        form = await flow.async_init("opendot_boot", context={"source": "user"})
        result = await flow.async_configure(form["flow_id"], {"name": "bench", "public_key": os.environ["BOOT_PIN"]})
        check(result["type"] == "create_entry", "Core accepted a signed observation over SSH")
        await hass.async_block_till_done()
        entry, = er.async_entries_for_config_entry(er.async_get(hass), result["result"].entry_id)
        for turn, expected in enumerate(("committed", "unavailable", "committed", "unavailable", "committed")):
            if turn:
                await hass.services.async_call("homeassistant", "update_entity", {"entity_id": entry.entity_id}, blocking=True)
                await hass.async_block_till_done()
            state = hass.states.get(entry.entity_id)
            check(state.state == expected, f"SSH refresh {turn} reports {expected}")
            if expected == "unavailable":
                check("boot_id" not in state.attributes and "current_seq" not in state.attributes,
                      "Core clears the previous observation")
            else:
                check(state.attributes["slot"] == "b" and state.attributes["current_seq"] == 8
                      and state.attributes["boot_id"] == bytes(range(1, 17)).hex(), "Core sees the signed boot identity")
        check(await hass.config_entries.async_unload(result["result"].entry_id), "SSH sensor unloads cleanly")
    finally:
        await home.stop()
