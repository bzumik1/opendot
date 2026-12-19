import asyncio
import base64
import os
import pathlib
import re
import sys
import tempfile

from ha_bench_relay import bridge


async def connect(reader, writer):
    await bridge(reader, writer, lambda: asyncio.open_connection("127.0.0.1", 26053))


async def stop(child):
    if child.returncode is None:
        child.terminate()
        try:
            await asyncio.wait_for(child.wait(), 6)
        except TimeoutError:
            child.kill()
            await child.wait()


async def trial(agent, lab, key):
    lines = []

    async def console():
        while line := await agent.stderr.readline():
            if key in line:
                raise RuntimeError("key in agent output")
            if line.startswith((b"wake: heard", b"input: the capture ran")):
                print(line.decode().strip(), flush=True)
            if line.startswith((b"serving ", b"voice: ", b"wake: ", b"input: ")):
                lines.append(line)
                lab.stdin.write(line)
                await lab.stdin.drain()

    async def idle():
        mark = len(lines)
        agent.stdin.write(b"status\n")
        await agent.stdin.drain()
        async with asyncio.timeout(3):
            while True:
                data = b"".join(lines[mark:])
                frame = re.search(rb"blocks of .* at frame (\d+)", data)
                if frame and b" idle," in data:
                    print(frame[0].decode(), flush=True)
                    return int(frame[1])
                await asyncio.sleep(0.02)

    lab.stdin.write(key + b"\n")
    await lab.stdin.drain()
    stream = asyncio.create_task(console())
    try:
        number = 1
        passed = False
        while raw := await lab.stdout.readline():
            if key in raw:
                raise RuntimeError("key in lab output")
            line = raw.strip()
            if line.startswith(b"FAIL:"):
                raise RuntimeError(line.decode())
            if line.startswith(b"BENCH "):
                if number > 4 or line != f"BENCH say {number}".encode():
                    raise RuntimeError("unexpected command")
                frame = await idle()
                ends = re.findall(rb"speaking from frame \d+ to frame (\d+)", b"".join(lines))
                if len(ends) != number - 1 or (ends and int(ends[-1]) >= frame):
                    raise RuntimeError("previous clip incomplete")
                agent.stdin.write(f"say {number}\n".encode())
                await agent.stdin.drain()
                number += 1
            elif line.startswith((b"ok: ", b"PASS:", b"FAIL:", b"best candidate ", b"stages ")):
                print(line.decode(), flush=True)
                passed |= line.startswith(b"PASS:")
        if await lab.wait() or not passed or number != 5:
            raise RuntimeError("incomplete voice check")
        if stream.done():
            await stream
            raise RuntimeError("agent stopped early")
    finally:
        stream.cancel()
        await asyncio.gather(stream, return_exceptions=True)


async def main():
    key = base64.b64encode(os.urandom(32))
    with tempfile.TemporaryDirectory() as work:
        path = pathlib.Path(work, "key")
        path.touch(0o600)
        path.write_bytes(b"02:00:00:00:00:01 " + key + b"\n")
        command = ["/qemu", "/agent", "serve", "--mac", "02:00:00:00:00:01",
                   "--listen", "127.0.0.1:26053", "--voice", "simulated-ul9", "--wake-word", "/model"]
        for name in ("one", "two", "three", "four"):
            command.extend(("--simulated-speech", f"/clips/{name}.pcm"))
        command.extend(("--encryption-key-file", str(path)))
        pipe = asyncio.subprocess.PIPE
        async with await asyncio.start_unix_server(connect, "/relay/agent.sock"):
            agent = await asyncio.create_subprocess_exec(*command, stdin=pipe, stderr=pipe)
            try:
                lab = await asyncio.create_subprocess_exec(sys.executable, "/tools/ha-core-bench-wake.py",
                                                           stdin=pipe, stdout=pipe, stderr=asyncio.subprocess.STDOUT)
                try:
                    async with asyncio.timeout(85):
                        await trial(agent, lab, key)
                finally:
                    await stop(lab)
            finally:
                await stop(agent)
            if agent.returncode:
                raise RuntimeError("agent failed to stop cleanly")
            print("rehearsal complete", flush=True)


if __name__ == "__main__":
    asyncio.run(main())
