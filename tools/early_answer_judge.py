import argparse
import array
import bisect
import math
import random
import statistics
from dataclasses import dataclass

FIRST_SOUND_MS = 150
EARLIER_MS = 4500
SILENCE_S = 0.1
FINISHED_S = 1.0
MARK_SLACK_S = 0.05
MEMORY_MIB = 1.0
GROWTH_MIB = 0.25
EARLY_SILENCE_S = 0.1
REFILL_S = 0.3
RESUME_TOLERANCE_S = 0.15


def common(a, i, b, j):
    limit, length, step = min(len(a) - i, len(b) - j), 0, 4096
    while step:
        while length + step <= limit and a[i + length : i + length + step] == b[j + length : j + length + step]:
            length += step
        step //= 4
    return length


def resync(heard, i, raw, j, rate):
    k, window, misses = i, 32, 0
    while k + window <= len(heard) and misses < 8 * (rate // 100):
        piece = heard[k : k + window]
        if 0 in piece:
            k += window - piece[::-1].index(0)
            continue
        needle = piece.tobytes()
        low, high = max(0, j - rate) * 2, (j + 30 * rate) * 2
        at = raw.find(needle, low, high)
        while at >= 0 and at % 2:
            at = raw.find(needle, at + 1, high)
        if at >= 0:
            return k, at // 2
        k, misses = k + 1, misses + 1
    return None


def longest_silence(heard, start, end):
    best, index = (0, end, end), start
    while index < end:
        if heard[index]:
            index += 1
            continue
        stop = index + 1
        while stop < end and not heard[stop]:
            stop += 1
        if stop - index > best[0]:
            best = (stop - index, index, stop)
        index = stop
    return best


def falls(heard, wanted):
    if len(heard) != len(wanted) or len(heard) < 4:
        return False
    if any(h * w < 0 or abs(h) > abs(w) for h, w in zip(heard, wanted)):
        return False
    quarter = len(heard) // 4
    levels = [
        sum(map(abs, heard[n * quarter : (n + 1) * quarter]))
        / max(1, sum(map(abs, wanted[n * quarter : (n + 1) * quarter])))
        for n in range(4)
    ]
    return levels[0] > levels[1] > levels[2] > levels[3] and levels[0] >= 0.6 and levels[3] <= 0.4


def rises(heard, wanted):
    return falls(heard[::-1], wanted[::-1])


@dataclass
class Heard:
    lost: float = 0
    tail: float = 0
    doubled: float = 0
    misshapen: int = 0
    gaps: tuple = ()


def compare(heard, wanted, rate):
    raw, fade, result, gaps = wanted.tobytes(), rate // 100, Heard(), []
    i = j = 0
    while True:
        length = common(heard, i, wanted, j)
        i, j = i + length, j + length
        if i >= len(heard):
            break
        found = resync(heard, i, raw, j, rate)
        if not found:
            sound = [index for index in range(i, len(heard)) if heard[index]]
            if len(sound) > fade:
                result.doubled += len(sound) / rate
            elif sound:
                end = sound[-1] + 1
                result.misshapen += not falls(heard[i:end], wanted[j : j + end - i])
                j = min(len(wanted), j + end - i)
            break
        k, at = found
        quiet, start, end = longest_silence(heard, i, k)
        if quiet < rate // 1000:
            quiet = 0
            start = end = min(i + fade, k)
        original = at - j
        if original < 0:
            result.doubled += -original / rate
            original = 0
        copied = k - i - quiet
        result.lost += max(0, original - copied) / rate
        result.doubled += max(0, copied - original) / rate
        down = heard[i:start]
        source = at - (k - end)
        up = heard[end : end + fade]
        result.misshapen += not (3 * fade // 4 <= len(down) <= fade and falls(down, wanted[j : j + len(down)]))
        result.misshapen += not (
            source >= 0
            and rises(up, wanted[source : source + len(up)])
            and heard[end + fade : k] == wanted[source + fade : at]
        )
        gaps.append((j, i, end))
        i, j = k, at
    result.tail = (len(wanted) - j) / rate
    result.gaps = tuple(gaps)
    return result


def delivered_at(yields, sample):
    index = bisect.bisect_right([count for _, count in yields], sample)
    return yields[index][0] if index < len(yields) else math.inf


def judge_begins(gaps, yields, total, fade):
    early = [
        began for position, began, _ in gaps
        if delivered_at(yields, min(position + fade, total - 1)) < began - EARLY_SILENCE_S
    ]
    return not early, f"silence begins only where the engine had nothing ({len(early)} of {len(gaps)} began with data there)"


def judge_ends(gaps, yields):
    waits = [
        ended - next((at for at, _ in yields if at > began), yields[-1][0])
        for _, began, ended in gaps
    ]
    limit = REFILL_S + RESUME_TOLERANCE_S
    silence = sum(ended - began for _, began, ended in gaps)
    worst = f"{max(waits) * 1000:.0f} ms" if waits else "none"
    return all(wait <= limit for wait in waits), (
        f"sound is back within {limit * 1000:.0f} ms of the engine going on"
        f" (latest {worst}, {silence:.2f} s of silence)"
    )


def judge_rate(played, rate):
    heard = "nothing" if played is None else f"{played[0]} Hz, {played[1]} ch"
    return played == (rate, 1), f"played at the engine's rate of {rate} Hz mono ({heard})"


def judge_series(values, repeat, limit, unit, statistic=statistics.median, least=False):
    bound = f"{'at least' if least else 'at most'} {limit} {unit}"
    if len(values) != repeat:
        return False, f"{len(values)} results of {repeat}, {bound}"
    value = statistic(values)
    return (value >= limit if least else value <= limit), f"{statistic.__name__} {value:.2f} {unit}, {bound}"


def judge_growth(samples, seconds):
    span = samples[-1][0] - samples[0][0] if samples else 0
    if span < seconds - 1:
        return False, f"memory followed for {span:.0f} s of {seconds:.0f} s"
    first = max(value for at, value in samples if at <= samples[0][0] + 60)
    last = max(value for at, value in samples if at >= samples[-1][0] - 60)
    return last - first <= GROWTH_MIB, (
        f"no growth over {span:.0f} s: last minute's peak {last - first:+.2f} MiB to the first's, at most {GROWTH_MIB}"
    )


def judge_finished(reported, since):
    if reported is None or since is None:
        return False, "finished message after the last sound, stop or failure (one of them is missing)"
    delay = reported - since
    return -MARK_SLACK_S <= delay <= FINISHED_S, (
        f"finished message within {FINISHED_S:.0f} s after the last sound, stop or failure ({delay * 1000:.0f} ms)"
    )


def judge_stop(when, stopped, last_sound, reported):
    late = None if last_sound is None else last_sound - stopped
    answered = None if reported is None else reported - stopped
    limit = f"{SILENCE_S * 1000:.0f} ms"
    if when == "before":
        return late is None, "nothing is heard after a stop before the first sound"
    if late is None:
        return False, f"silent within {limit} of the stop (no sound at all)"
    if when == "pause":
        shown = "none" if answered is None else f"{answered * 1000:.0f} ms"
        return late <= SILENCE_S and answered is not None and answered <= SILENCE_S, (
            f"a stop in a pause is answered within {limit} by the finished message ({shown})"
        )
    return late <= SILENCE_S, f"silent within {limit} of the stop ({late * 1000:.0f} ms)"


def fading(piece, rising):
    total = len(piece)
    return array.array("h", (
        int(sample * (index + 1 if rising else total - index - 1) / total) for index, sample in enumerate(piece)
    ))


def self_test():
    rate, fade, pause, lost = 48000, 480, 24000, 912
    noise = random.Random(1)
    wanted = array.array("h", (
        round(6000 * math.sin(2 * math.pi * 800 * index / rate + 0.01)) + noise.randrange(-64, 64)
        for index in range(rate)
    ))
    silence = array.array("h", [0]) * 9600
    before, after = wanted[: pause - fade], wanted[pause - fade : pause]

    def faded(skip=0, up=True, down=True):
        resumed = wanted[pause + skip : pause + skip + fade]
        return (
            before + (fading(after, False) if down else after) + silence
            + (fading(resumed, True) if up else resumed) + wanted[pause + skip + fade :]
        )

    def shaped(heard):
        result = compare(heard, wanted, rate)
        return result.lost < 0.001 and result.doubled < 0.001 and result.tail < 0.001 and not result.misshapen

    halved = (
        before + array.array("h", (sample // 2 for sample in after)) + silence
        + array.array("h", (sample // 2 for sample in wanted[pause : pause + fade])) + wanted[pause + fade :]
    )
    yields = [(10.0, pause), (13.0, rate)]

    def series(values, limit, **options):
        return judge_series(values, 20, limit, "", **options)[0]

    def steady(extra):
        return [(float(at), 2.0 + extra * at / 295) for at in range(296)]

    cases = [
        (1, "no sound in any run", False, series([], FIRST_SOUND_MS)),
        (1, "one run of 20 without sound", False, series([40.0] * 19, FIRST_SOUND_MS)),
        (1, "E1 median 200 ms", False, series([200.0] * 20, FIRST_SOUND_MS)),
        (1, "E1 median 40 ms", True, series([40.0] * 20, FIRST_SOUND_MS)),
        (1, "E3 only as early as the old way", False, series([-3.0] * 20, EARLIER_MS, least=True)),
        (1, "E3 4.7 s earlier", True, series([4700.0] * 20, EARLIER_MS, least=True)),
        (1, "E6 one stop of 20 at 400 ms", False, series([5.0] * 19 + [400.0], SILENCE_S * 1000, statistic=max)),
        (1, "E6 every stop at 5 ms", True, series([5.0] * 20, SILENCE_S * 1000, statistic=max)),
        (1, "E8 2 MiB more", False, series([2.0] * 20, MEMORY_MIB, statistic=max)),
        (1, "E8 0.2 MiB more", True, series([0.2] * 20, MEMORY_MIB, statistic=max)),
        (1, "E8 grows by 0.6 MiB in 5 minutes", False, judge_growth(steady(0.6), 295)[0]),
        (1, "E8 steady", True, judge_growth(steady(0), 295)[0]),
        (1, "E8 followed for a part only", False, judge_growth(steady(0)[:100], 295)[0]),
        (2, "silent for 3 s after the engine went on", False, judge_ends([(pause, 10.5, 16.0)], yields)[0]),
        (2, "back 300 ms after the engine went on", True, judge_ends([(pause, 10.5, 13.32)], yields)[0]),
        (2, "silent while the engine had data", False, judge_begins([(pause, 13.5, 13.8)], yields, rate, fade)[0]),
        (2, "silent once the engine had nothing", True, judge_begins([(pause, 10.5, 13.3)], yields, rate, fade)[0]),
        (3, "finished message 6 s after the last sound", False, judge_finished(16.0, 10.0)[0]),
        (3, "no finished message", False, judge_finished(None, 10.0)[0]),
        (3, "finished message before the last sound", False, judge_finished(9.0, 10.0)[0]),
        (3, "finished message 80 ms after the last sound", True, judge_finished(10.08, 10.0)[0]),
        (4, "stop in a pause ignored until it ends", False, judge_stop("pause", 10.0, 9.6, 17.0)[0]),
        (4, "stop in a pause answered in 40 ms", True, judge_stop("pause", 10.0, 9.6, 10.04)[0]),
        (4, "sound 500 ms after a stop", False, judge_stop("answer", 10.0, 10.5, 10.55)[0]),
        (4, "sound 12 ms after a stop", True, judge_stop("answer", 10.0, 10.012, 10.07)[0]),
        (4, "sound after a stop before the first sound", False, judge_stop("before", 10.0, 12.0, 10.05)[0]),
        (4, "quiet after a stop before the first sound", True, judge_stop("before", 10.0, None, 10.05)[0]),
        (5, "no fades, 19 ms lost at the pause", False, shaped(wanted[:pause] + silence + wanted[pause + lost :])),
        (5, "no fades, nothing lost", False, shaped(wanted[:pause] + silence + wanted[pause:])),
        (5, "fades, 19 ms lost", False, shaped(faded(skip=lost))),
        (5, "fade out only", False, shaped(faded(up=False))),
        (5, "fade in only", False, shaped(faded(down=False))),
        (5, "half level in place of fades", False, shaped(halved)),
        (5, "one sample changed", False, shaped(wanted[:100] + array.array("h", [0]) + wanted[101:])),
        (5, "fade out, silence, fade in", True, shaped(faded())),
        (5, "no pause at all", True, shaped(wanted[:])),
        (6, "24000 Hz asked for as 48000 Hz", False, judge_rate((48000, 1), 24000)[0]),
        (6, "24000 Hz played as it is", True, judge_rate((24000, 1), 24000)[0]),
    ]
    wrong = 0
    for finding, name, right, accepted in cases:
        wrong += accepted != right
        print(f"{'ok' if accepted == right else 'WRONG'}: finding {finding}, {name}: {'accepted' if accepted else 'refused'}")
    print(f"self test: {len(cases) - wrong} of {len(cases)} as expected")
    return wrong


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--self-test", action="store_true", required=True)
    parser.parse_args()
    raise SystemExit(1 if self_test() else 0)
