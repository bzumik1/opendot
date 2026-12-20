import asyncio
import collections
import contextlib
import re
import socket

from homeassistant.helpers import entity_registry as er

from ha_boot_check import prepare

CONSOLE = "/relay/tty"
PIN = "ea4a6c63e29c520abef5507b132ec5f9954776aebebe7b92421eea691446d22c"
QUERY_HEADER = b"ODREAD2\n"
QUERY_BYTES = 40
READY = re.compile(rb"ODHA ready ([ab]) ([0-5])")
ANSWER = re.compile(rb"ODHA answer ([0-9a-f]{640})")
FAILURES = (b"LAB-FAIL", b"LAB FAILED", b"Kernel panic", b"panicked")
STEPS = [("other-slot", 2), ("undecided", None), ("committed", 3),
         ("other-slot", 2), ("unavailable", None), ("other-slot", 2)]
TURNS = [("a", 3)] + [(slot, step) for slot in "ab" for step in (3, 4, 5, 0, 1, 2)]
CONNECT_SECONDS = 30
BOOT_SECONDS = 300
REQUEST_SECONDS = 15
CONFIGURE_SECONDS = 60
BEFORE_POLL_SECONDS = 50
FINISH_SECONDS = 180


class GuestFault(Exception):
    pass


class Relay:
    def __init__(self, reader, writer):
        self.reader = reader
        self.writer = writer
        self.ready = [asyncio.Event() for _ in TURNS]
        self.seen = 0
        self.queries = []
        self.answers = 0
        self.refusals = 0
        self.answer = None
        self.passed = False
        self.powered_off = False
        self.tail = collections.deque(maxlen=60)
        self.fault = asyncio.get_running_loop().create_future()

    async def watch(self):
        await self.fault

    async def read_line(self):
        raw = await self.reader.readline()
        if raw:
            self.tail.append(raw.rstrip(b"\r\n"))
        return raw

    async def read_console(self):
        try:
            while not self.powered_off:
                if not await self.read_line():
                    raise GuestFault("the console closed before the guest powered off")
                await self.accept(self.tail[-1])
        except (GuestFault, OSError) as err:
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
            with contextlib.suppress(TimeoutError, OSError):
                async with asyncio.timeout(2):
                    while await self.read_line():
                        pass
            raise GuestFault(f"the guest failed: {line.decode(errors='replace')}")
        if match := READY.fullmatch(line):
            turn = self.seen
            found = match[1].decode(), int(match[2])
            if turn == len(TURNS) or self.answers != turn or found != TURNS[turn]:
                raise GuestFault(f"unexpected ready {found} after {turn} readies and {self.answers} answers")
            self.seen += 1
            self.ready[turn].set()
        elif (match := ANSWER.fullmatch(line)) or line == b"ODHA refused":
            if self.answer is None or self.answer.done():
                raise GuestFault(f"an answer without a query after {self.answers} answers")
            slot, step = TURNS[self.answers]
            refused = match is None
            if refused != (STEPS[step][0] == "unavailable"):
                raise GuestFault(f"unexpected response type for {slot} at step {step}")
            self.refusals += int(refused)
            self.answers += 1
            self.answer.set_result(b"" if refused else bytes.fromhex(match[1].decode()))
        elif b"ODHA" in line:
            raise GuestFault("a damaged marker line")
        elif line == b"LAB PASSED":
            if self.passed or self.answers != len(TURNS):
                raise GuestFault(f"the guest passed after {self.answers} answers")
            self.passed = True
        elif line.endswith(b"reboot: Power down"):
            if not self.passed:
                raise GuestFault("the guest powered off before it passed")
            self.powered_off = True

    async def ask(self, query):
        turn = len(self.queries)
        if turn == len(TURNS) or self.answers != turn:
            raise GuestFault(f"an unexpected query after {turn} queries and {self.answers} answers")
        if query in self.queries:
            raise GuestFault("a repeated challenge")
        self.queries.append(query)
        await self.ready[turn].wait()
        self.answer = asyncio.get_running_loop().create_future()
        self.writer.write(query.hex().encode() + b"\n")
        await self.writer.drain()
        return await self.answer

    async def serve(self, reader, writer):
        try:
            async with asyncio.timeout(REQUEST_SECONDS):
                query = await reader.readexactly(QUERY_BYTES)
                if not query.startswith(QUERY_HEADER) or await reader.read(1):
                    raise GuestFault("a malformed query from the controller")
                writer.write(await self.ask(query))
                await writer.drain()
        except (GuestFault, OSError, EOFError) as err:
            if not self.fault.done():
                self.fault.set_exception(
                    GuestFault(f"query {len(self.queries)} with {self.answers} answers failed: {err!r}")
                )
        finally:
            writer.close()
            with contextlib.suppress(OSError):
                await writer.wait_closed()


async def connect():
    async with asyncio.timeout(CONNECT_SECONDS):
        while True:
            try:
                return await asyncio.open_unix_connection(CONSOLE)
            except (FileNotFoundError, ConnectionRefusedError):
                await asyncio.sleep(0.2)


async def observe(home, check, relay):
    await home.start()
    hass = home.hass

    async def ready(turn, seconds):
        slot, step = TURNS[turn]
        with contextlib.suppress(TimeoutError):
            async with asyncio.timeout(seconds):
                await relay.ready[turn].wait()
        check(relay.ready[turn].is_set(), f"the guest is ready in slot {slot} at step {step} within {seconds} s")

    await ready(0, BOOT_SECONDS)
    check(not relay.queries, "nothing was asked before the configuration")
    flow = hass.config_entries.flow
    async with asyncio.timeout(CONFIGURE_SECONDS):
        form = await flow.async_init("opendot_boot", context={"source": "user"})
        result = await flow.async_configure(form["flow_id"], {"name": "bench", "public_key": PIN})
        check(result["type"] == "create_entry",
              f"the signed NAND boot sensor is configured ({result['type']} {result.get('errors')})")
        await hass.async_block_till_done()
    entry_id = result["result"].entry_id
    entries = er.async_entries_for_config_entry(er.async_get(hass), entry_id)
    check(len(entries) == 1 and entries[0].domain == "sensor", "one boot sensor exists")
    entity = entries[0].entity_id
    boot_id = None

    for turn in range(1, len(TURNS)):
        slot, step = TURNS[turn]
        if turn > 1:
            await ready(turn, BEFORE_POLL_SECONDS)
            check(len(relay.queries) == turn, f"no query ran before refresh {turn}")
            async with asyncio.timeout(CONFIGURE_SECONDS):
                await hass.services.async_call(
                    "homeassistant", "update_entity", {"entity_id": entity}, blocking=True
                )
                await hass.async_block_till_done()
        check(len(relay.queries) == relay.answers == turn + 1, f"refresh {turn} obtained one new answer")
        state = hass.states.get(entity)
        standing, current_seq = STEPS[step]
        check(state.state == standing, f"slot {slot} reports {state.state}, expected {standing}")
        expected = {
            "slot": slot,
            "reason": "trial",
            "fail_count": 0,
            "boot_seq": 2,
            "current_seq": current_seq,
            "fit_sha256": "00" * 31 + "01",
            "system_bytes": 4096,
            "system_sha256": "1" + "0" * 62 + "1",
        }
        if standing == "unavailable":
            stale = (set(expected) | {"boot_id", "standing"}).intersection(state.attributes)
            check(not stale, f"slot {slot} clears all previous boot attributes on refusal (remaining {sorted(stale)})")
            continue
        found = {name: state.attributes.get(name, "missing") for name in expected}
        check(found == expected, f"slot {slot} {standing} carries its boot, records and build {found}")
        boot_id = boot_id or state.attributes["boot_id"]
        check(int(boot_id, 16) != 0 and state.attributes["boot_id"] == boot_id,
              f"slot {slot} {standing} is from the same guest boot")

    check(await hass.config_entries.async_unload(entry_id), "the sensor unloads cleanly")


async def exercise(home, check, config):
    await asyncio.to_thread(prepare, config)
    controller = listener = writer = None
    try:
        reader, writer = await connect()
        relay = Relay(reader, writer)
        async with asyncio.TaskGroup() as group:
            console = group.create_task(relay.read_console())
            watch = group.create_task(relay.watch())
            listener = await asyncio.start_server(relay.serve, "localhost", 0, family=socket.AF_INET)
            controller = await asyncio.create_subprocess_exec(
                "/controller", "serve-boot", config / "opendot_boot" / "bench.sock", PIN,
                str(listener.sockets[0].getsockname()[1]), stdout=asyncio.subprocess.PIPE,
            )
            check(await asyncio.wait_for(controller.stdout.readline(), 5) == b"ready\n",
                  "the observation socket is ready")
            await observe(home, check, relay)
            await asyncio.wait({console}, timeout=FINISH_SECONDS)
            check(console.done(), f"the guest finished within {FINISH_SECONDS} s")
            watch.cancel()
        check(relay.passed and relay.powered_off, "the guest passed and powered off")
        check(len(set(relay.queries)) == relay.answers == len(TURNS) == 13 and relay.refusals == 2,
              "13 fresh challenges produced 11 signed answers and two refusals")
    except ExceptionGroup as group:
        if group.split(GuestFault)[1] is not None:
            raise
        raise SystemExit("FAIL: " + "; ".join(str(err) for err in group.exceptions)) from group
    finally:
        if controller is not None:
            if controller.returncode is None:
                controller.terminate()
            await controller.wait()
        if listener is not None:
            listener.close()
            await listener.wait_closed()
        if writer is not None:
            writer.close()
            with contextlib.suppress(OSError):
                await writer.wait_closed()
        if getattr(home, "hass", None) is not None:
            await home.stop()
