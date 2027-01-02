import asyncio
import pathlib
import sys

from aiohttp import web

ROOT = pathlib.Path(sys.argv[1])


async def paced(request):
    data = (ROOT / "chirp.mp3").read_bytes()
    begin, length = float(request.query["at"]), float(request.query["stop"])
    answer = web.StreamResponse(headers={"Content-Type": "audio/mpeg"})
    await answer.prepare(request)
    loop = asyncio.get_running_loop()
    since, sent, held, paused = loop.time(), 0, 0.0, False
    try:
        while sent < len(data):
            played = loop.time() - since - held
            if played >= begin and not paused:
                paused = True
                await asyncio.sleep(length)
                held = length
                continue
            due = int((played + 1) * 16000)
            if due > sent:
                await answer.write(data[sent:due])
                sent = due
            await asyncio.sleep(0.05)
    except ConnectionError:
        pass
    return answer


async def slow(request):
    data = (ROOT / "eighty.mp3").read_bytes()
    answer = web.StreamResponse(headers={"Content-Type": "audio/mpeg"})
    await answer.prepare(request)
    try:
        for at in range(0, len(data), 1600):
            await answer.write(data[at:at + 1600])
            await asyncio.sleep(0.1 if at > 32000 else 0)
    except ConnectionError:
        pass
    return answer


STATIONS = {}
SLOTS = {}


async def listener(request):
    data = (ROOT / "chirp.mp3").read_bytes()
    loop = asyncio.get_running_loop()
    name, drop, away = request.query["id"], float(request.query["drop"]), float(request.query["away"])
    slot = SLOTS.setdefault(name, {"begun": loop.time(), "busy": False, "left": -9.0})
    at = loop.time() - slot["begun"]
    wait = float(request.query.get("start", 0))
    if drop <= at < drop + away or not wait and (slot["busy"] or loop.time() - slot["left"] < 3):
        print("listener", name, "refused", round(at, 1), flush=True)
        return web.Response(status=403)
    slot["busy"] = True
    print("listener", name, "admitted", round(at, 1), flush=True)
    answer = web.StreamResponse(headers={"Content-Type": "audio/mpeg"})
    try:
        await answer.prepare(request)
        if at >= drop + away:
            await asyncio.sleep(wait)
        sent = max(0, int((loop.time() - BORN) * 16000) - 65536)
        while at >= drop + away or loop.time() - slot["begun"] < drop:
            due = int((loop.time() - BORN) * 16000)
            await answer.write(data[sent:due])
            sent = due
            await asyncio.sleep(0.05)
    except ConnectionError:
        pass
    finally:
        slot["busy"] = False
        slot["left"] = loop.time()
    return answer


async def station(request):
    data = (ROOT / "chirp.mp3").read_bytes()
    loop = asyncio.get_running_loop()
    name, drop, away = request.query["id"], float(request.query["drop"]), float(request.query["away"])
    back = STATIONS.get(name)
    if back is not None and loop.time() < back:
        return web.Response(status=503)
    answer = web.StreamResponse(headers={"Content-Type": "audio/mpeg"})
    await answer.prepare(request)
    since, sent = loop.time(), max(0, int((loop.time() - BORN) * 16000) - 65536)
    try:
        while True:
            if back is None and loop.time() - since >= drop:
                STATIONS[name] = loop.time() + away
                print("station", name, "drops", flush=True)
                if request.query["how"] == "reset":
                    request.transport.get_extra_info("socket").setsockopt(1, 13, b"\1\0\0\0\0\0\0\0")
                    request.transport.abort()
                return answer
            due = int((loop.time() - BORN) * 16000)
            await answer.write(data[sent:due])
            sent = due
            await asyncio.sleep(0.05)
    except ConnectionError:
        pass
    return answer


FAULTS = {}


async def live(request):
    kind, name, file = request.match_info["length"], request.match_info["name"], request.match_info["file"]
    length = int(kind) / 1000 if len(kind) > 3 else int(kind)
    how, drop = name.split("-")[1], float(name.split("-")[2])
    loop = asyncio.get_running_loop()
    begun = FAULTS.setdefault(name, {"begun": loop.time(), "asked": 0, "refused": 0})
    at = loop.time() - begun["begun"]
    begun["asked"] += 1
    down = at >= drop and (begun["refused"] == 0 and file == "live.m3u8" if how == "once" else at < drop + float(how))
    if down:
        begun["refused"] += 1
        print("live", name, file, "refused", round(at, 1), flush=True)
        return web.Response(status=503)
    if file != "live.m3u8" and ("mute" in name or "lag" in name):
        number = int(file.split(".")[0])
        if number not in (begun.get("last"), begun.get("last", -9) + 1):
            begun["session"] = begun.get("session", 0) + 1
            begun["since"] = loop.time()
            print("live", name, "session", begun["session"], "from", number, round(at, 1), flush=True)
        begun["last"] = number
        wait = 5 if "lag" in name and begun["session"] > 1 else 12 if "mute" in name and begun["session"] == 3 else 0
        if loop.time() - begun["since"] < wait:
            await asyncio.sleep(wait - loop.time() + begun["since"])
    if file != "live.m3u8":
        return web.Response(body=(ROOT / f"hls{kind}" / file).read_bytes(), content_type="video/mp2t")
    late = float((name.split("-") + ["0"])[3])
    since = loop.time() - BORN + 100
    edge = int(since / length)
    if since - edge * length < late * (edge * 7919 % 101) / 100:
        edge -= 1
    lines = ["#EXTM3U", "#EXT-X-VERSION:3", f"#EXT-X-TARGETDURATION:{-int(-length // 1)}", f"#EXT-X-MEDIA-SEQUENCE:{edge - 5}"]
    for number in range(edge - 5, edge):
        lines += [f"#EXTINF:{float(length)},", f"{number}.ts"]
    return web.Response(text="\n".join(lines) + "\n", content_type="application/vnd.apple.mpegurl")


def chunked(data, size=2048, extension=b"", upper=False):
    parts = []
    for start in range(0, len(data), size):
        part = data[start:start + size]
        head = f"{len(part):X}" if upper else f"{len(part):x}"
        parts.append(head.encode() + extension + b"\r\n" + part + b"\r\n")
    return b"".join(parts)


def odd(name):
    data = (ROOT / "tone.wav").read_bytes()
    kind = b"Content-Type: audio/wav\r\n"
    ok = b"HTTP/1.1 200 OK\r\n" + kind
    size = b"Content-Length: %d\r\n" % len(data)
    stream = ok + b"Transfer-Encoding: chunked\r\n"
    return {
        "plain": ok + size + b"\r\n" + data,
        "http10": b"HTTP/1.0 200 OK\r\n" + kind + b"\r\n" + data,
        "nolength": ok + b"Connection: close\r\n\r\n" + data,
        "short": ok + b"Content-Length: %d\r\n\r\n" % (len(data) + 50000) + data,
        "long": ok + b"Content-Length: %d\r\n\r\n" % (len(data) - 50000) + data,
        "extension": stream + b"\r\n" + chunked(data, extension=b";name=value") + b"0\r\n\r\n",
        "upper": stream + b"\r\n" + chunked(data, upper=True) + b"0\r\n\r\n",
        "tiny": stream + b"\r\n" + chunked(data, 7) + b"0\r\n\r\n",
        "trailer": stream + b"Trailer: X-End\r\n\r\n" + chunked(data) + b"0\r\nX-End: 1\r\n\r\n",
        "partial": b"HTTP/1.1 206 Partial Content\r\n" + kind + size + b"Content-Range: bytes 0-%d/%d\r\n\r\n" % (len(data) - 1, len(data)) + data,
        "redirect": b"HTTP/1.1 302 Found\r\nLocation: /odd/plain\r\nContent-Length: 0\r\n\r\n",
        "latin1": ok + size + "icy-name: R\u00e1dio".encode("latin-1") + b"\r\n\r\n" + data,
        "icy": b"ICY 200 OK\r\n" + kind + b"\r\n" + data,
        "gzip": ok + size + b"Content-Encoding: identity\r\n\r\n" + data,
        "fold": ok + size + b"X-Long: a\r\n b\r\n\r\n" + data,
        "early": stream + b"\r\n" + chunked(data),
        "lengthchunked": stream + size + b"\r\n" + chunked(data) + b"0\r\n\r\n",
        "empty": ok + b"Content-Length: 0\r\n\r\n",
        "continue": b"HTTP/1.1 103 Early Hints\r\nLink: </a>\r\n\r\n" + ok + size + b"\r\n" + data,
    }[name]


async def raw(reader, writer):
    try:
        head = await reader.readuntil(b"\r\n\r\n")
        writer.write(odd(head.split()[1].decode().rsplit("/", 1)[1]))
        await writer.drain()
        writer.close()
    except (ConnectionError, KeyError, asyncio.IncompleteReadError):
        writer.close()


async def begin(app):
    global BORN
    BORN = asyncio.get_running_loop().time() - 10
    if (ROOT / "tone.wav").exists():
        app["raw"] = await asyncio.start_server(raw, "0.0.0.0", 9001)


BORN = 0.0
app = web.Application()
app.on_startup.append(begin)
app.add_routes([web.get("/paced.mp3", paced), web.get("/station.mp3", station), web.get("/listener.mp3", listener), web.get("/slow.mp3", slow), web.get("/live/{length}/{name}/{file}", live), web.static("/", ROOT)])
async def pipe(reader, writer):
    try:
        while data := await reader.read(65536):
            writer.write(data)
            await writer.drain()
    except ConnectionError:
        pass


def cutter(length):
    async def relay(reader, writer):
        head = await reader.readuntil(b"\r\n\r\n")
        there, back = await asyncio.open_connection("198.18.0.2", 8123)
        back.write(head)
        task = asyncio.create_task(pipe(there, writer))
        await asyncio.wait([task], timeout=length)
        print("cutter cuts", length, flush=True)
        writer.close()
        back.close()

    return relay


async def cutters(app):
    for port, length in ((8201, 20), (8202, 45)):
        app[port] = await asyncio.start_server(cutter(length), "0.0.0.0", port)


app.on_startup.append(cutters)
web.run_app(app, host="0.0.0.0", port=9000, print=None)
