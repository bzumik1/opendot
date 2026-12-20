import asyncio
import collections
import contextlib
import json
import re
import shutil

from homeassistant.exceptions import HomeAssistantError

from ha_nand_check import FAILURES, GuestFault, connect

ANSWER = re.compile(rb"ODOTA answer ((?:[0-9a-f]{2})+)")
ECHO = re.compile(rb"[0-9a-f]+")
REQUEST = re.compile(
    rb"status|result [0-9a-f]{32}|install [0-9a-f]{32} [!-~]+ [!-~]+|rollback [0-9a-f]{32} [!-~]+"
)
REQUEST_LIMIT = 1024
READ_SECONDS = 5
READY_SECONDS = 180
CONFIGURE_SECONDS = 60
OPERATION_SECONDS = 450
ANSWER_SECONDS = 120
FINISH_SECONDS = 120
INSTALLS = 50
ROLLBACK = ("rollback", "one")


class Relay:
    def __init__(self, reader, writer):
        self.reader = reader
        self.writer = writer
        self.ready = asyncio.Event()
        self.turn = asyncio.Lock()
        self.request = None
        self.answer = None
        self.passed = False
        self.powered_off = False
        self.sent = []
        self.clients = set()
        self.tail = collections.deque(maxlen=60)
        self.fault = asyncio.get_running_loop().create_future()

    async def watch(self):
        await self.fault

    async def read_line(self):
        raw = await self.reader.readline()
        line = raw.rstrip(b"\r\n")
        if line and not ECHO.fullmatch(line) and not ANSWER.fullmatch(line):
            self.tail.append(line)
        return raw, line

    async def read_console(self):
        try:
            while not self.powered_off:
                raw, line = await self.read_line()
                if not raw:
                    raise GuestFault("the console closed before the guest powered off")
                await self.accept(line)
        except (GuestFault, OSError, ValueError) as err:
            print("note: last console lines", flush=True)
            for line in self.tail:
                print(f"  {line.decode(errors='replace')}", flush=True)
            if isinstance(err, GuestFault):
                raise
            raise GuestFault(f"the console failed: {err!r}") from err

    async def accept(self, line):
        if line.startswith(b"LAB"):
            print(line.decode(errors="replace"), flush=True)
        if any(word in line for word in FAILURES):
            with contextlib.suppress(TimeoutError, OSError, ValueError):
                async with asyncio.timeout(2):
                    while (await self.read_line())[0]:
                        pass
            raise GuestFault(f"the guest failed: {line.decode(errors='replace')}")
        if line == b"ODOTA ready":
            if self.ready.is_set():
                raise GuestFault("the guest became ready twice")
            self.ready.set()
        elif match := ANSWER.fullmatch(line):
            if self.answer is None or self.answer.done():
                raise GuestFault("an answer without a request")
            self.answer.set_result(self.decoded(bytes.fromhex(match[1].decode())))
        elif b"ODOTA" in line:
            raise GuestFault("a damaged marker line")
        elif line == b"LAB PASSED":
            if self.passed or self.request != b"finish" or not self.answer.done():
                raise GuestFault("the guest passed before it was told to finish")
            self.passed = True
        elif line.endswith(b"reboot: Power down"):
            if not self.passed:
                raise GuestFault("the guest powered off before it passed")
            self.powered_off = True

    def decoded(self, answer):
        try:
            valid = b"\n" not in answer and isinstance(json.loads(answer.decode()), dict)
        except ValueError:
            valid = False
        if not valid:
            raise GuestFault(f"an unreadable answer: {answer[:200]!r}")
        return answer

    async def ask(self, request):
        async with self.turn:
            if not self.ready.is_set() or self.request == b"finish":
                raise GuestFault(f"{request!r} was asked outside the life of the guest controller")
            self.request = request
            self.answer = asyncio.get_running_loop().create_future()
            self.writer.write(request.hex().encode() + b"\n")
            await self.writer.drain()
            try:
                async with asyncio.timeout(ANSWER_SECONDS):
                    return await self.answer
            except TimeoutError:
                raise GuestFault(f"no answer to {request!r} within {ANSWER_SECONDS} s") from None

    async def serve(self, reader, writer):
        task = asyncio.current_task()
        self.clients.add(task)
        try:
            async with asyncio.timeout(READ_SECONDS):
                line = await reader.readline()
            if not line:
                return
            request = line.removesuffix(b"\n")
            if request == line or not REQUEST.fullmatch(request):
                raise GuestFault(f"an unexpected request from Home Assistant: {line!r}")
            if request.startswith((b"install ", b"rollback ")):
                self.sent.append(request.decode())
            answer = await self.ask(request)
            with contextlib.suppress(OSError):
                writer.write(answer + b"\n")
                await writer.drain()
        except (GuestFault, OSError, ValueError) as err:
            if not self.fault.done():
                self.fault.set_exception(GuestFault(f"a relayed request failed: {err!r}"))
        finally:
            self.clients.discard(task)
            writer.close()
            with contextlib.suppress(OSError):
                await writer.wait_closed()

    def operations(self):
        fields = [request.split(" ") for request in dict.fromkeys(self.sent)]
        return [(operation, *rest) for operation, _, *rest in fields]


def prepare(config):
    (config / "opendot_ota").mkdir(parents=True)
    shutil.copytree("/integration/opendot_ota", config / "custom_components" / "opendot_ota")
    (config / "configuration.yaml").write_text(
        "homeassistant:\n  name: OTA lab\n  time_zone: UTC\n  country: CZ\n  unit_system: metric\n"
    )


async def command(relay, check, request, expected):
    answer = None
    with contextlib.suppress(TimeoutError):
        async with asyncio.timeout(FINISH_SECONDS):
            answer = json.loads(await relay.ask(request.encode()))
    check(answer == expected, f"the guest answers {request} with {expected} (got {answer})")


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


def settled(home, check, relay, version, slot, last, operations):
    home.runs(version)
    attributes = home.state().attributes
    check(attributes["slot"] == slot, f"{version} runs in slot {slot} (got {attributes['slot']})")
    check(attributes["evidence"] == "simulated", "the entity says that the device is simulated")
    check(attributes["reachable"] and not attributes["reverted"] and not attributes["record_undecided"]
          and not attributes["recovery_required"] and not attributes["blocked_versions"],
          f"{version} is reachable without a fallback, an undecided record or a block")
    check(attributes["last_error"] is None and attributes["last_operation"] == last,
          f"the last operation is {last} without an error "
          f"(got {attributes['last_operation']}, {attributes['last_error']})")
    home.reports("ok")
    found = relay.operations()
    check(found == operations, f"Home Assistant requested {len(operations)} operations in order")


async def update(home, check, relay):
    await home.start()
    hass = home.hass
    async with asyncio.timeout(CONFIGURE_SECONDS):
        result = await home.add_entry()
        check(result["type"] == "create_entry",
              f"the integration is configured ({result['type']} {result.get('errors')})")
        await hass.async_block_till_done()
    entry = result["result"]
    settled(home, check, relay, "1.0", "a", None, [])

    operations = []
    seq = 2
    slot = "a"
    current = "1.0"
    for number in range(1, INSTALLS + 1):
        target = "1.1" if current == "1.0" else "1.0"
        steps = [("install", target, {"version": target})]
        if number % 2 == 0:
            steps.append(("rollback", current, {}))
        for service, version, data in steps:
            await operate(home, check, service, **data)
            operations.append(("install", "one", target) if data else ROLLBACK)
            slot = "b" if slot == "a" else "a"
            seq += 3 if data else 1
            settled(home, check, relay, version, slot, service, operations)
            previous = home.state().attributes["rollback_version"]
            check(previous == current, f"the retained version is {current} (got {previous})")
            await command(relay, check, f"checkpoint {service}", {"ok": True, "slot": slot, "seq": seq})
            await entry.runtime_data.async_refresh()
            check(home.state().state != "unavailable" and entry.runtime_data.last_update_success,
                  f"the entity is available after checkpoint {seq}")
            current = version
    check(await hass.config_entries.async_unload(entry.entry_id), "the integration unloads cleanly")


async def exercise(home, check, config):
    await asyncio.to_thread(prepare, config)
    listener = relay = writer = None
    try:
        reader, writer = await connect()
        relay = Relay(reader, writer)
        async with asyncio.TaskGroup() as group:
            console = group.create_task(relay.read_console())
            watch = group.create_task(relay.watch())
            with contextlib.suppress(TimeoutError):
                async with asyncio.timeout(READY_SECONDS):
                    await relay.ready.wait()
            check(relay.ready.is_set(), f"the guest is ready within {READY_SECONDS} s")
            listener = await asyncio.start_unix_server(
                relay.serve, config / "opendot_ota" / "control.sock", limit=REQUEST_LIMIT
            )
            await update(home, check, relay)
            await command(relay, check, "finish", {"ok": True})
            await asyncio.wait({console}, timeout=FINISH_SECONDS)
            check(console.done(), f"the guest powered off within {FINISH_SECONDS} s")
            watch.cancel()
        check(relay.passed and relay.powered_off, "the guest passed and powered off")
        steps = collections.Counter(op[0] for op in relay.operations())
        check(steps == {"install": 50, "rollback": 25}, "50 installs and 25 rollbacks reached the guest")
    except ExceptionGroup as group:
        if group.split(GuestFault)[1] is not None:
            raise
        raise SystemExit("FAIL: " + "; ".join(str(err) for err in group.exceptions)) from group
    finally:
        if listener is not None:
            listener.close()
            clients = list(relay.clients)
            for client in clients:
                client.cancel()
            await asyncio.gather(*clients, return_exceptions=True)
            await listener.wait_closed()
        if writer is not None:
            writer.close()
            with contextlib.suppress(OSError):
                await writer.wait_closed()
        if getattr(home, "hass", None) is not None:
            await home.stop()
