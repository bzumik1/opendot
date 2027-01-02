import asyncio
import collections
import pathlib
import statistics
import subprocess
import sys

import proxies
from lab import CORE, NAME, WORK, now, prepare, sh, until
from proxies import HOST, SITES, certificates, name, notes, play, sources

LABELS = {
    "base": ("base", {}), "ahead": ("read-ahead", {}), "proxy": ("proxy-pause", {}), "both": ("both", {}),
    "old": ("read-ahead", {}), "fill": ("fill-silence", {}),
    "ahead4": ("read-ahead", {"LAB_BLOCKS": "96"}), "ahead8": ("read-ahead", {"LAB_BLOCKS": "188"}), "ahead12": ("read-ahead", {"LAB_BLOCKS": "288"}), "ahead14": ("read-ahead", {"LAB_BLOCKS": "320"}), "ahead20": ("read-ahead", {"LAB_BLOCKS": "469"}),
}
TABLE = collections.defaultdict(lambda: collections.defaultdict(list))
SERIAL = [0]


def figures(values):
    values = [value for value in values if value is not None]
    if not values:
        return "none"
    if all(isinstance(value, bool) for value in values):
        return f"{sum(values)} of {len(values)}"
    ordered = sorted(values)
    return f"{statistics.median(ordered):.6g} ({ordered[0]:.6g}..{ordered[-1]:.6g}) n={len(ordered)}"


def note(lab, title, echo, **data):
    lab.result(title, echo=echo.number, label=echo.label, **data)
    for key, value in data.items():
        if not isinstance(value, (str, list)):
            TABLE[title][key, echo.label].append(value)


def report(title=None):
    for case in [title] if title else list(TABLE):
        print(f"\n== {case}", flush=True)
        for (key, label), values in TABLE[case].items():
            print(f"   {key:34} {label:9} {figures(values)}", flush=True)


def first(echo, since, low=300, high=2300, end=1e18):
    return next((max(at, since) for at, tone, _, span in echo.waves(since, end) if at + 0.001 >= since and low <= tone <= high), None)


def last(echo, since, end=1e18):
    found = [at + span for at, _, _, span in echo.waves(since, end)]
    return max(found) if found else None


def heard(echo, since, end, low=300, high=2300):
    return sum(span for _, tone, _, span in echo.waves(since, end) if low <= tone <= high)


def music(echo, since, end):
    return [wave for wave in echo.waves(since, end) if 300 <= wave[1] <= 2300]


def gaps(echo, since, end, over=0.05):
    waves = music(echo, since, end)
    return [after[0] - before[0] - before[3] for before, after in zip(waves, waves[1:]) if after[0] - before[0] - before[3] > over]


def moved(echo, since, end):
    spent, offsets = 0.0, []
    for _, tone, _, span in music(echo, since, end):
        if span > 0.05:
            offsets.append(tone - spent - span / 2)
        spent += span
    return statistics.median(offsets[-20:]) - statistics.median(offsets[:20]) if len(offsets) > 40 else None


def ms(end, begin):
    return None if end is None or begin is None else round((end - begin) * 1000, 1)


def on(echo, end):
    return heard(echo, end - 1, end) > 0.7


def url(kind, echo):
    SERIAL[0] += 1
    return {
        "file": f"{HOST}/chirp.mp3", "radio": f"{HOST}/station.mp3?id=s{SERIAL[0]}-{echo.number}&drop=99999&away=0&how=close",
        "hls6": f"{HOST}/live/6016/s{SERIAL[0]}-0-99999/live.m3u8", "hls10": f"{HOST}/live/10/s{SERIAL[0]}-0-99999/live.m3u8",
        "closes": f"{HOST}/station.mp3?id=s{SERIAL[0]}-{echo.number}&drop=90&away=20&how=close",
    }[kind]


class House(proxies.Home):
    def network(self):
        if self.secure:
            super(proxies.Home, self).network()
            proxies.SERVICES.append(subprocess.Popen([sys.executable, str(pathlib.Path(__file__).with_name("sources.py")), str(WORK / "media")]))
        else:
            super().network()

    async def home(self, shape):
        await self.url(f"https://{NAME}:8123" if self.secure else "http://127.0.0.1:8123" if shape == "http" else f"https://{name(shape)}")


async def opened(title, labels, sites=(), secure=False, voice="synthetic", env=None):
    lab = House(title, secure=secure)
    if not secure:
        certificates()
        lab.http = "  use_x_forwarded_for: true\n  trusted_proxies: [198.18.0.0/16]\n"
        lab.hosts = [f"{name(site)}:{address}" for site, address in SITES.items()]
        lab.extra = ["--announce-ca", str(proxies.FOLDER / "roots.pem"), *sources(*sites)] if sites else []
    await lab.open(len(labels), binary=lambda number: LABELS[labels[number - 1]][0], voice=voice, env=lambda number: {**LABELS[labels[number - 1]][1], **(env or {})})
    await lab.page()
    for echo, label in zip(lab.echoes, labels):
        echo.label = label
        await lab.call("media_player", "volume_set", echo.player, volume_level=0.5)
    return lab


async def start(lab, echo, kind, shape="http"):
    since = now()
    await play(lab, echo, url(kind, echo))
    echo.sounded = await until(lambda: first(echo, since), 40, f"{echo.space} {echo.label} {kind}: sound")
    if echo.sounded is None:
        print(notes(echo, since), flush=True)
    return ms(echo.sounded, since)


async def stop(lab, echo):
    await lab.call("media_player", "media_stop", echo.player)


def everyone(lab, work):
    return asyncio.gather(*(work(echo) for echo in lab.echoes))


def xruns(echo, since, end=1e18):
    return echo.count("lab: xrun", since, end)


async def losses(kind, scheme, lengths, rounds, labels, count):
    labels = [label for _ in range(int(count)) for label in labels.split(",")]
    lab = await opened(f"losses-{kind}-{scheme}", labels, sites=("nginx",) if scheme == "https" else ())
    await lab.home("nginx" if scheme == "https" else "http")
    for turn in range(int(rounds)):
        for length in map(float, lengths.split(",")):
            title = f"{kind}, {scheme}, link lost {length:g} s"

            async def lose(echo):
                began = await start(lab, echo, kind)
                await asyncio.sleep(15)
                since = now()
                echo.carrier(False)
                await asyncio.sleep(length)
                echo.carrier(True)
                await asyncio.sleep(max(25, 45 - length))
                end = now()
                quiet = gaps(echo, since, end)
                note(
                    lab, title, echo, **{
                        "goes on": on(echo, end), "silent s": round(sum(quiet), 2), "underruns": xruns(echo, since, end), "gaps filled": echo.count("of silence, playing on", since, end), "gaps": len(quiet), "start ms": began,
                        "asked again": bool(echo.count("asking again", since)), "notes": notes(echo, since),
                        **({"jump in the file s": round(moved(echo, since, end) or 0, 2)} if kind == "file" else {}),
                    },
                )
                await stop(lab, echo)

            await everyone(lab, lose)
            await asyncio.sleep(1)
    report()
    await lab.close()


async def listen(kinds, count, length, scheme="http", labels="base,ahead"):
    plan = [(kind, label) for kind in kinds.split(",") for label in labels.split(",") for _ in range(int(count))]
    lab = await opened(f"listen-{kinds}", [label for _, label in plan], sites=("nginx",) if scheme == "https" else ())
    await lab.home("nginx" if scheme == "https" else "http")
    for echo, (kind, _) in zip(lab.echoes, plan):
        echo.kind = kind
        await start(lab, echo, kind)
    await asyncio.sleep(20)
    since = now()
    for echo in lab.echoes:
        if echo.kind != "closes":
            echo.carrier(False)
    await asyncio.sleep(20)
    for echo in lab.echoes:
        echo.carrier(True)
    back = now()
    while now() < back + float(length):
        await asyncio.sleep(60)
        print(f"{now() - back:.0f} s after the loss, still sounds: {sum(on(echo, now() - 1) for echo in lab.echoes)} of {len(lab.echoes)}", flush=True)
    end = now()
    for echo in lab.echoes:
        begun = echo.sounded if echo.kind == "closes" else since
        quiet = gaps(echo, begun, end)
        later = gaps(echo, back + 60, end) if echo.kind != "closes" else gaps(echo, begun + 180, end)
        note(
            lab, f"{echo.kind}, {scheme}, loss of 20 s, then {float(length) / 60:g} min", echo,
            **{"still sounds": on(echo, end - 1), "silent s, all": round(sum(quiet), 2), "silent s, from 60 s after": round(sum(later), 2), "gaps, from 60 s after": len(later), "underruns, from 60 s after": xruns(echo, back + 60, end)},
        )
        print(echo.number, echo.kind, echo.label, [line[7:90] for line in notes(echo, since)][-8:], flush=True)
    report()
    await lab.close()


def plays(lab, echo, since, state):
    return lab.shown(echo.player, since, lambda shown: shown["state"] == state)


def shift(before, after):
    spent, offsets = 0.0, ([], [])
    for side, waves in enumerate((before, after)):
        for _, tone, _, span in waves:
            offsets[side].append(tone - spent - span / 2)
            spent += span
    return round(statistics.median(offsets[1]) - statistics.median(offsets[0]), 2) if all(offsets) else None


def strange(echo, since, usual):
    return next((max(at, since) for at, tone, _, span in echo.waves(since) if at >= since and abs(tone - usual) > 40), None)


async def steer(labels, count, rounds, scheme):
    labels = [label for _ in range(int(count)) for label in labels.split(",")]
    lab = await opened("steer", labels, sites=("nginx",) if scheme == "https" else (), voice="simulated-ul9", env={"LAB_WINDOW": "1920"})
    await lab.home("nginx" if scheme == "https" else "http")
    for echo in lab.echoes:
        await echo.until("signalling verified")
        echo.button = next(entity for entity in sorted(echo.known) if entity.startswith("button."))
        echo.device = await lab.core(f"""
from homeassistant.helpers import device_registry
return device_registry.async_entries_for_config_entry(device_registry.async_get(hass), "{echo.entry}")[0].id
""")
    print("buttons:", lab.echoes[0].button, sorted(lab.echoes[0].known), flush=True)
    await prefer_spoken(lab, 1)

    async def one(echo, kind, turn):
        case = f"steering, {scheme}, {kind}"
        await asyncio.sleep(0.37 * lab.echoes.index(echo))
        seen = {}
        seen["order to sound ms"] = await start(lab, echo, kind)
        await asyncio.sleep(14)
        since = now()
        await lab.call("media_player", "volume_set", echo.player, volume_level=0.25)
        await asyncio.sleep(1.5)
        waves = music(echo, since, now())
        steady = next((at for at, _, peak, _ in waves if at >= since and abs(peak - waves[-1][2]) <= max(4, waves[-1][2] * 0.1)), None)
        seen["volume to heard ms"] = ms(steady, since)
        await lab.call("media_player", "volume_set", echo.player, volume_level=0.5)
        await asyncio.sleep(1)
        since = now()
        await lab.call("media_player", "volume_mute", echo.player, is_volume_muted=True)
        await asyncio.sleep(1)
        seen["mute to silence ms"] = ms(last(echo, since, since + 0.9), since)
        since = now()
        await lab.call("media_player", "volume_mute", echo.player, is_volume_muted=False)
        seen["unmute to sound ms"] = ms(await until(lambda: first(echo, since), 10, "unmute"), since)
        await asyncio.sleep(1)
        since = now()
        await lab.call("media_player", "media_pause", echo.player)
        await asyncio.sleep(1.5)
        seen["pause to silence ms"] = ms(last(echo, since, since + 1.4), since)
        before = music(echo, since - 2, now())
        since = now()
        await lab.call("media_player", "media_play", echo.player)
        seen["resume to sound ms"] = ms(await until(lambda: first(echo, since), 15, "resume"), since)
        await asyncio.sleep(2)
        after = music(echo, since, now())
        usual = after[-1][1] if after else 0
        if kind == "file":
            seen["lost or repeated at a pause s"] = shift(before, after)
        since = now()
        await lab.call("media_player", "play_media", echo.player, media_content_id=f"{HOST}/tone3.mp3", media_content_type="music", announce=True)
        seen["announcement: music silent ms"] = ms(last(echo, since, strange(echo, since, usual) or since), since)
        await until(lambda: first(echo, since, 2900, 3100), 15, "announcement")
        seen["announcement: first other sound ms"] = ms(strange(echo, since, usual), since)
        seen["announcement: its own sound ms"] = ms(first(echo, since, 2900, 3100), since)
        await asyncio.sleep(3.5)
        done = [wave for wave in echo.waves(since, now()) if 2900 <= wave[1] <= 3100]
        ended = done[-1][0] + done[-1][3] if done else None
        seen["announcement ends, music back ms"] = ms(first(echo, ended), ended) if done else None
        await asyncio.sleep(1)
        since = now()
        echo.say("panel tap action")
        await echo.until("streaming", since, 5)
        seen["button to listening ms"] = ms(echo.at("streaming", since), since)
        await asyncio.sleep(0.4)
        echo.say("say 1")
        await until(lambda: first(echo, since, 2900, 3100), 15, "answer")
        await asyncio.sleep(3)
        done = [wave for wave in echo.waves(since, now()) if 2900 <= wave[1] <= 3100]
        ended = done[-1][0] + done[-1][3] if done else None
        seen["answer ends, music back ms"] = ms(first(echo, ended), ended) if done else None
        await asyncio.sleep(1)
        waves = music(echo, now() - 1, now())
        usual = waves[-1][1] if waves else 0
        since = now()
        await lab.core(f"""
from homeassistant.helpers import intent
await intent.async_handle(hass, "journey", "HassStartTimer", {{"seconds": {{"value": 4}}}}, device_id="{echo.device}")
""")
        ring = await until(lambda: strange(echo, since + 3.5, usual), 12, f"{echo.space} {echo.label} the alarm")
        seen["timer of 4 s to its alarm ms"] = ms(ring, since)
        await asyncio.sleep(1)
        since = now()
        await lab.call("button", "press", echo.button)
        await asyncio.sleep(3)
        seen["alarm dismissed, music back ms"] = ms(next((at for at, tone, _, _ in echo.waves(since) if at > since and abs(tone - usual) < 20), None), since)
        since = now()
        await lab.call("media_player", "play_media", echo.player, media_content_id=f"{HOST}/other.mp3", media_content_type="music")
        seen["next item to its sound ms"] = ms(await until(lambda: first(echo, since, 2550, 2650), 15, "next"), since)
        seen["next item: old sound ends ms"] = ms(last(echo, since, (first(echo, since, 2550, 2650) or since + 2) - 0.02), since)
        await asyncio.sleep(1)
        since = now()
        await stop(lab, echo)
        await asyncio.sleep(1)
        seen["stop to silence ms"] = ms(last(echo, since, since + 0.9), since)
        note(lab, case, echo, **{key: value for key, value in seen.items()})
        if turn == 0:
            print(echo.number, echo.label, seen, [line[:80] for at, line in echo.lines if "imer" in line][-3:], flush=True)

    for turn in range(int(rounds)):
        for kind in ("file", "radio"):
            await asyncio.gather(*(one(echo, kind, turn) for echo in lab.echoes))
            await asyncio.sleep(1)
    report()
    await lab.close()


async def prefer_spoken(lab, seconds):
    await lab.core("""
from homeassistant.components.assist_pipeline import async_get_pipelines
from homeassistant.components.assist_pipeline.const import DOMAIN
store = hass.data[DOMAIN].pipeline_store
[item] = [item for item in store.async_items() if item.tts_engine == "tts.opendot_test_tts"]
store.async_set_preferred_item(item.id)
""")
    await lab.core(f'hass.data["journey_tts"] = {{"seconds": {seconds}}}')


def status(echo):
    found = pathlib.Path(f"/proc/{echo.pid()}/status").read_text()
    read = {line.split(":")[0]: line.split()[1] for line in found.splitlines() if line.startswith(("VmRSS", "VmHWM", "RssAnon", "Threads"))}
    times = pathlib.Path(f"/proc/{echo.pid()}/stat").read_text().rsplit(")", 1)[1].split()
    return {key: int(value) for key, value in read.items()} | {"cpu": (int(times[11]) + int(times[12])) * 10}


async def memory(labels, count):
    labels = [label for _ in range(int(count)) for label in labels.split(",")]
    lab = await opened("memory", labels)
    await lab.home("http")

    def look(title, since=None):
        for echo in lab.echoes:
            seen = status(echo)
            note(lab, title, echo, **{"RssAnon kB": seen["RssAnon"], "VmRSS kB": seen["VmRSS"], "peak kB": seen["VmHWM"], "threads": seen["Threads"], **({"CPU ms": seen["cpu"] - echo.before} if since else {})})
            echo.before = seen["cpu"]

    look("1 idle, before any sound")
    await asyncio.sleep(30)
    look("2 idle for 30 s", True)
    await everyone(lab, lambda echo: start(lab, echo, "file"))
    await asyncio.sleep(10)
    look("3 file, first 10 s", True)
    await asyncio.sleep(60)
    look("4 file, the next 60 s", True)
    for echo in lab.echoes:
        await lab.call("media_player", "media_pause", echo.player)
    await asyncio.sleep(60)
    look("5 paused for 60 s", True)
    for turn in range(20):
        await everyone(lab, lambda echo: start(lab, echo, "file"))
        await asyncio.sleep(2)
    look("6 the 21st item", True)
    for turn in range(3):
        for echo in lab.echoes:
            await lab.call("media_player", "play_media", echo.player, media_content_id=f"{HOST}/other.mp3", media_content_type="music", enqueue="add")
    await asyncio.sleep(20)
    look("7 and one more waits in the queue", True)
    await everyone(lab, lambda echo: stop(lab, echo))
    await asyncio.sleep(10)
    look("8 stopped for 10 s", True)
    await everyone(lab, lambda echo: start(lab, echo, "radio"))
    await asyncio.sleep(60)
    look("9 radio, 60 s", True)
    await everyone(lab, lambda echo: stop(lab, echo))
    await asyncio.sleep(10)
    look("10 stopped for 10 s", True)
    report()
    await lab.close()


async def twenty(rate, rounds):
    labels = ["base", "ahead"] * 20
    lab = await opened(f"twenty-{rate}", labels)
    await lab.home("http")
    pid = sh("docker", "inspect", "-f", "{{.State.Pid}}", "jnet")
    container = sh("docker", "inspect", "-f", "{{.Id}}", "jcore")
    [usage] = [path for path in pathlib.Path("/sys/fs/cgroup").rglob("cpu.stat") if container in str(path) and path.parent.name.endswith(f"{container}.scope")]
    spent = lambda: int(usage.read_text().split()[1]) / 1000
    if int(rate):
        sh("nsenter", "-t", pid, "-n", "tc", "qdisc", "replace", "dev", "eth0", "root", "tbf", "rate", f"{rate}mbit", "burst", "64kb", "latency", "50ms")
    sent = lambda: next(int(line.split(":")[1].split()[8]) for line in pathlib.Path(f"/proc/{pid}/net/dev").read_text().splitlines() if line.strip().startswith("eth0:"))
    for turn in range(int(rounds)):
        for label in ("base", "ahead") if turn % 2 else ("ahead", "base"):
            echoes = [echo for echo in lab.echoes if echo.label == label]
            slow, done = [], asyncio.Event()

            async def probe():
                while not done.is_set():
                    begun = now()
                    await lab.core("return 1")
                    slow.append(ms(now(), begun))
                    await asyncio.sleep(0.02)

            task = asyncio.create_task(probe())
            await asyncio.sleep(1)
            before, bytes_before, begun = spent(), sent(), now()
            came = await asyncio.gather(*(start(lab, echo, "file") for echo in echoes))
            await asyncio.sleep(max(0, begun + 5 - now()))
            middle, bytes_middle = spent(), sent()
            await asyncio.sleep(max(0, begun + 30 - now()))
            after, bytes_after = spent(), sent()
            done.set()
            await task
            title = f"20 at once, {rate} Mbit/s for all" if int(rate) else "20 at once, no limit"
            for echo, at in zip(echoes, came):
                note(lab, title, echo, **{"order to sound ms": at, "underruns in 30 s": xruns(echo, begun), "silent s in 30 s": round(sum(gaps(echo, begun, begun + 30)), 2)})
            note(lab, title, echoes[0], **{"slowest start ms": max(at or 1e9 for at in came), "Core and ffmpeg CPU ms, 5 s": middle - before, "Core and ffmpeg CPU ms, 30 s": after - before, "MB sent, 5 s": (bytes_middle - bytes_before) / 1e6, "MB sent, 30 s": (bytes_after - bytes_before) / 1e6, "slowest answer of Core ms": max(slow), "answer of Core, 95 % ms": sorted(slow)[int(len(slow) * 0.95)]})
            await asyncio.gather(*(stop(lab, echo) for echo in echoes))
            await asyncio.sleep(3)
    report()
    await lab.close()


def cells(shapes, counts):
    found = []
    for shape in shapes.split(","):
        for word in counts.split(","):
            label, count = word.split("=")
            found += [(shape, label)] * int(count)
    return found


async def placed(lab, plan, work):
    for shape in dict.fromkeys(shape for shape, _ in plan):
        await lab.home(shape)
        await asyncio.gather(*(work(echo) for echo in lab.echoes if echo.shape == shape))


async def household(title, plan, voice="synthetic"):
    sites = [shape for shape in dict.fromkeys(shape for shape, _ in plan) if shape not in ("http", "https")]
    lab = await opened(title, [label for _, label in plan], sites=sites, secure=plan[0][0] == "https", voice=voice)
    for echo, (shape, _) in zip(lab.echoes, plan):
        echo.shape = shape
    return lab


def after_rest(lab, echo, title, kind, since, end):
    quiet = gaps(echo, since, end)
    found = notes(echo, since)
    note(
        lab, title, echo, **{
            f"{echo.shape}: goes on": on(echo, end), f"{echo.shape}: to sound ms": ms(first(echo, since), since), f"{echo.shape}: longest gap s": round(max(quiet, default=0), 2),
            f"{echo.shape}: asked again": bool(echo.count("asking again", since)), "notes": found,
            **({f"{echo.shape}: jump in the file s": round(moved(echo, since, end) or 0, 2)} if kind == "file" else {}),
        },
    )


async def pauses(kind, lengths, rounds, shapes, counts):
    plan = cells(shapes, counts)
    lab = await household(f"pauses-{kind}-{lengths}", plan)
    for turn in range(int(rounds)):
        for length in map(float, lengths.split(",")):
            await placed(lab, plan, lambda echo: start(lab, echo, kind))
            await asyncio.sleep(12)
            stopped = now()
            await everyone(lab, lambda echo: lab.call("media_player", "media_pause", echo.player))
            while (left := stopped + length - now()) > 0:
                await asyncio.sleep(min(left, 300))
                if length > 400:
                    print(f"{now() - stopped:.0f} s paused", flush=True)

            async def again(echo):
                echo.resumed = now()
                await lab.call("media_player", "media_play", echo.player)

            await everyone(lab, again)
            await asyncio.sleep(61)
            for echo in lab.echoes:
                after_rest(lab, echo, f"{kind}, pause of {length:g} s", kind, echo.resumed, echo.resumed + 60)
            await everyone(lab, lambda echo: stop(lab, echo))
            await asyncio.sleep(2)
    report()
    for echo in lab.echoes[:: max(1, len(lab.echoes) // 12)]:
        print(echo.number, echo.shape, echo.label, [line[7:110] for line in notes(echo, 0)][-5:], flush=True)
    await lab.close()


async def holds(lengths, rounds, shapes, counts, with_voice):
    plan = cells(shapes, counts)
    lab = await household(f"holds-{with_voice}", plan, voice="simulated-ul9" if with_voice == "voice" else "synthetic")
    if with_voice == "voice":
        for echo in lab.echoes:
            await echo.until("signalling verified")
    for turn in range(int(rounds)):
        for length in map(int, lengths.split(",")):
            if with_voice == "voice":
                await prefer_spoken(lab, length)
            tone = WORK / f"media/long{length}.mp3"
            if not tone.exists():
                sh("ffmpeg", "-loglevel", "error", "-t", length, "-i", WORK / "media/long3.mp3", "-c", "copy", tone)
            await placed(lab, plan, lambda echo: start(lab, echo, "file"))
            await asyncio.sleep(10)
            since = now()

            async def hold(echo):
                if with_voice == "voice":
                    echo.say("panel tap action")
                    await echo.until("streaming", since, 8)
                    await asyncio.sleep(0.4)
                    echo.say("say 1")
                else:
                    await lab.call("media_player", "play_media", echo.player, media_content_id=f"{HOST}/long{length}.mp3", media_content_type="music", announce=True)
                echo.held = await until(lambda: first(echo, since, 2900, 3100), 40, f"{echo.space} {echo.shape} the hold")

            await placed(lab, plan, hold)
            await asyncio.sleep(length + 65)
            for echo in lab.echoes:
                tones = [wave for wave in echo.waves(since, now()) if 2900 <= wave[1] <= 3100]
                ended = tones[-1][0] + tones[-1][3] if tones else now()
                after_rest(lab, echo, f"file, held by {'an answer' if with_voice == 'voice' else 'an announcement'} of {length} s", "file", ended, ended + 55)
                note(lab, f"file, held by {'an answer' if with_voice == 'voice' else 'an announcement'} of {length} s", echo, **{f"{echo.shape}: speech heard s": round(sum(wave[3] for wave in tones), 1)})
            await everyone(lab, lambda echo: stop(lab, echo))
            await asyncio.sleep(2)
    report()
    await lab.close()


async def mixed(shapes, counts, rounds, kind):
    plan = cells(shapes, counts)
    lab = await household(f"mixed-{kind}", plan)

    async def rest(echo, length, before=None, during=None, after=None):
        if before:
            echo.carrier(False)
            await asyncio.sleep(before)
        await lab.call("media_player", "media_pause", echo.player)
        begun = now()
        if before:
            echo.carrier(True)
        if during:
            await asyncio.sleep(during[0])
            echo.carrier(False)
            await asyncio.sleep(during[1])
            echo.carrier(True)
        await asyncio.sleep(max(0, begun + length - now()))
        echo.resumed = now()
        await lab.call("media_player", "media_play", echo.player)
        if after:
            await asyncio.sleep(after[0])
            echo.carrier(False)
            await asyncio.sleep(after[1])
            echo.carrier(True)

    cases = {
        "link lost 8 s, 2 s after a pause of 75 s": dict(after=(2, 8)),
        "link lost 8 s, 20 s after a pause of 75 s": dict(after=(20, 8)),
        "link lost 20 s in a pause of 75 s": dict(during=(30, 20)),
        "link gone for 4 s, then a pause of 75 s": dict(before=4),
    }
    for turn in range(int(rounds)):
        for case, words in cases.items():
            await placed(lab, plan, lambda echo: start(lab, echo, kind))
            await asyncio.sleep(12)
            await everyone(lab, lambda echo: rest(echo, 75, **words))
            await asyncio.sleep(max(0, max(echo.resumed for echo in lab.echoes) + 71 - now()))
            for echo in lab.echoes:
                after_rest(lab, echo, f"{kind}: {case}", kind, echo.resumed, echo.resumed + 70)
                note(lab, f"{kind}: {case}", echo, **{f"{echo.shape}: silent s": round(sum(gaps(echo, echo.resumed, echo.resumed + 70)), 2)})
            await everyone(lab, lambda echo: stop(lab, echo))
            await asyncio.sleep(2)
            report(f"{kind}: {case}")
    await lab.close()


async def cuts(counts):
    plan = cells("http", counts)
    lab = await household("cuts", plan)
    for port, title, pause in ((8201, "every connection cut after 20 s, no pause", 0), (8202, "every connection cut after 45 s, pause of 75 s", 75), (8202, "every connection cut after 45 s, no pause", 0)):
        for turn in range(1):
            for echo in lab.echoes:
                echo.inside("iptables", "-t", "nat", "-F", "OUTPUT")
                echo.inside("iptables", "-t", "nat", "-A", "OUTPUT", "-d", "127.0.0.1", "-p", "tcp", "--dport", "8123", "-j", "DNAT", "--to-destination", f"198.18.0.1:{port}")
            await placed(lab, plan, lambda echo: start(lab, echo, "file"))
            begun = now()
            if pause:
                await asyncio.sleep(10)
                await everyone(lab, lambda echo: lab.call("media_player", "media_pause", echo.player))
                await asyncio.sleep(pause)
                await everyone(lab, lambda echo: lab.call("media_player", "media_play", echo.player))
            await asyncio.sleep(85)
            for echo in lab.echoes:
                note(lab, title, echo, **{"has ended": plays(lab, echo, begun, "idle") is not None, "heard s": round(heard(echo, begun, now()), 1), "requests": 1 + echo.count("asking again", begun), "notes": notes(echo, begun)})
            await everyone(lab, lambda echo: stop(lab, echo))
            await asyncio.sleep(1)
        report(title)
    for echo in lab.echoes:
        echo.inside("iptables", "-t", "nat", "-F", "OUTPUT")
        echo.inside("iptables", "-t", "nat", "-A", "OUTPUT", "-d", "127.0.0.1", "-p", "tcp", "--dport", "8123", "-j", "DNAT", "--to-destination", f"{CORE}:8123")
    await lab.close()


async def ends(shapes, counts, rounds):
    plan = cells(shapes, counts)
    lab = await household("ends", plan)
    for turn in range(int(rounds)):
        for pause in (0, 75):
            title = f"a file of 45 s{', pause of 75 s after 10 s' if pause else ''}"

            async def one(echo):
                since = now()
                await play(lab, echo, f"{HOST}/short.mp3")
                echo.sounded = await until(lambda: first(echo, since), 40, "sound")

            await placed(lab, plan, one)
            await asyncio.sleep(10)
            if pause:
                await everyone(lab, lambda echo: lab.call("media_player", "media_pause", echo.player))
                await asyncio.sleep(pause)
                await everyone(lab, lambda echo: lab.call("media_player", "media_play", echo.player))
            await asyncio.sleep(60)
            for echo in lab.echoes:
                end = last(echo, echo.sounded)
                note(lab, title, echo, **{f"{echo.shape}: heard s of 45": round(heard(echo, echo.sounded, now()), 1), f"{echo.shape}: last sound to idle ms": ms(plays(lab, echo, end - 1, "idle"), end), f"{echo.shape}: requests again": echo.count("asking again", echo.sounded), "notes": notes(echo, echo.sounded)})
            await everyone(lab, lambda echo: stop(lab, echo))
            await asyncio.sleep(1)
    report()
    await lab.close()


async def limit(shapes, counts, rounds):
    plan = cells(shapes, counts)
    lab = await household("limit", plan)
    for turn in range(int(rounds)):
        for pause in (5, 75):
            await placed(lab, plan, lambda echo: start(lab, echo, "file"))
            await asyncio.sleep(12)
            await everyone(lab, lambda echo: lab.call("media_player", "media_pause", echo.player))
            await asyncio.sleep(pause)
            await placed(lab, plan, lambda echo: lab.call("media_player", "play_media", echo.player, media_content_id=f"{HOST}/tone3.mp3", media_content_type="music", announce=True))
            await asyncio.sleep(6)

            async def again(echo):
                echo.resumed = now()
                await lab.call("media_player", "media_play", echo.player)

            await everyone(lab, again)
            await asyncio.sleep(41)
            for echo in lab.echoes:
                after_rest(lab, echo, f"file, pause of {pause} s, then an announcement, then play", "file", echo.resumed, echo.resumed + 40)
            await everyone(lab, lambda echo: stop(lab, echo))
            await asyncio.sleep(2)
    report()
    for echo in lab.echoes:
        print(echo.number, echo.shape, echo.label, [line[7:110] for line in notes(echo, 0)][-5:], flush=True)
    await lab.close()


JOBS = {"limit": limit, "losses": losses, "listen": listen, "steer": steer, "memory": memory, "twenty": twenty, "pauses": pauses, "holds": holds, "mixed": mixed, "cuts": cuts, "ends": ends}

if __name__ == "__main__":
    prepare()
    try:
        asyncio.run(JOBS[sys.argv[1]](*sys.argv[2:]))
    finally:
        report()
        for process in proxies.SERVICES:
            process.kill()
