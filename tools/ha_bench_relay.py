import asyncio


async def pump(reader, writer):
    while data := await reader.read(16384):
        writer.write(data)
        await writer.drain()


async def bridge(reader, writer, connect):
    other = None
    tasks = set()
    try:
        upstream, other = await connect()
        tasks = {asyncio.create_task(pump(reader, other)), asyncio.create_task(pump(upstream, writer))}
        await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
    finally:
        for task in tasks:
            task.cancel()
        writer.close()
        if other:
            other.close()
        await asyncio.gather(*tasks, return_exceptions=True)


async def open_relay():
    async with asyncio.timeout(6):
        while True:
            try:
                return await asyncio.open_unix_connection("/relay/agent.sock")
            except (FileNotFoundError, ConnectionRefusedError):
                await asyncio.sleep(0.05)


async def to_agent(reader, writer):
    await bridge(reader, writer, open_relay)
