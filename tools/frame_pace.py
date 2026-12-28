import asyncio
import contextlib
import time

FRAME_SECONDS = 512 / 16000
JITTER_SECONDS = 0.25
BEAT_SECONDS = 0.005


class Receiver:
    def __init__(self):
        self.stalled = 0.0

    async def beat(self):
        before = time.monotonic()
        while True:
            await asyncio.sleep(BEAT_SECONDS)
            now = time.monotonic()
            late = now - before - BEAT_SECONDS
            if late > FRAME_SECONDS / 2:
                self.stalled += late
            before = now

    async def __aenter__(self):
        self.task = asyncio.create_task(self.beat())
        return self

    async def __aexit__(self, *_):
        self.task.cancel()
        with contextlib.suppress(asyncio.CancelledError):
            await self.task


def pace_fault(times, stalled=0.0):
    gaps = [after - before for before, after in zip(times, times[1:])]
    nominal = len(gaps) * FRAME_SECONDS
    span = sum(gaps)
    if stalled > nominal / 2 + JITTER_SECONDS:
        return f"the receiver itself stood still for {stalled:.2f} s, too long to judge the pace"
    if not nominal * 0.95 <= span <= nominal * 1.1 + JITTER_SECONDS + stalled:
        return f"{len(times)} frames took {span:.2f} s instead of {nominal:.2f} s"
    short = sum(gap < FRAME_SECONDS / 2 for gap in gaps)
    if short > len(gaps) * 0.2 + stalled / FRAME_SECONDS:
        return f"{short} of {len(gaps)} frames came less than half a frame after the one before"
    return None


def timeline(frames, batch=1, speed=1.0):
    return [index // batch * batch * FRAME_SECONDS / speed for index in range(frames)]


def held_up(times, start, seconds):
    return [max(at, start + seconds) if at >= start else at for at in times]


def self_test():
    good = {
        "steady frames": (timeline(94),),
        "a stall of 0.3 s that is caught up": (held_up(timeline(94), 1.0, 0.3),),
        "a receiver that stood still for 1 s": (held_up(timeline(94), 1.0, 1.0), 1.0),
    }
    bad = {
        "batches of 10": (timeline(94, batch=10),),
        "batches of 10 and a receiver that stood still for 1 s": (timeline(94, batch=10), 1.0),
        "batches of 2": (timeline(94, batch=2),),
        "all frames at once": (timeline(94, batch=94),),
        "double speed": (timeline(94, speed=2),),
        "10 % too fast": (timeline(94, speed=1.1),),
        "half speed": (timeline(94, speed=0.5),),
        "a break of 1 s": ([at + (at >= 1.0) for at in timeline(94)],),
        "28 frames held for 0.9 s with a receiver that never stood still": (held_up(timeline(60), 0.064, 0.9),),
        "a receiver that stood still for 2 s": (timeline(94), 2.0),
    }
    yield from ((name, pace_fault(*case) is None) for name, case in good.items())
    yield from ((f"{name} rejected", pace_fault(*case) is not None) for name, case in bad.items())
