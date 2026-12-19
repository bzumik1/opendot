import math

RATE = 96_000
CHANNELS = 2
FRAME_BYTES = 4
SOURCE_AMPLITUDE = 6000
UNITY = 1 << 16
RAMP_S = 0.02

DURATION_S = 0.005
EDGE_S = 0.010
PITCH = 0.001
AMPLITUDE = 0.015
RESIDUAL = 0.04
WINDOW = 0.03
MUTED_PEAK = 2
RAMP_SLACK_S = 0.006


def gain(percent, muted=False):
    return 0 if muted else percent * UNITY // 100 / UNITY


def level(percent, muted=False):
    return SOURCE_AMPLITUDE * gain(percent, muted) / math.sqrt(2)


def split(samples):
    if len(samples) % 2:
        return None
    return samples[0::2], samples[1::2]


def rms(samples):
    return math.sqrt(sum(value * value for value in samples) / len(samples)) if len(samples) else 0.0


def audible_end(samples):
    end = len(samples)
    while end and abs(samples[end - 1]) <= MUTED_PEAK:
        end -= 1
    return end


def pitch(samples, rate=RATE):
    samples = samples[: audible_end(samples)]
    times = []
    for index in range(1, len(samples)):
        before, after = samples[index - 1], samples[index]
        if before < 0 <= after:
            times.append(index - 1 - before / (after - before))
    if len(times) < 3:
        return None
    return (len(times) - 1) * rate / (times[-1] - times[0])


def fit(samples, frequency, rate=RATE):
    step = 2 * math.pi * frequency / rate
    cc = ss = cs = xc = xs = xx = 0.0
    for index, value in enumerate(samples):
        cosine, sine = math.cos(step * index), math.sin(step * index)
        cc += cosine * cosine
        ss += sine * sine
        cs += cosine * sine
        xc += value * cosine
        xs += value * sine
        xx += value * value
    determinant = cc * ss - cs * cs
    a = (xc * ss - xs * cs) / determinant
    b = (xs * cc - xc * cs) / determinant
    amplitude = math.hypot(a, b)
    error = max(xx - a * xc - b * xs, 0.0)
    return amplitude, math.sqrt(error / len(samples)) / (amplitude / math.sqrt(2)) if amplitude else math.inf


def envelope(samples, size):
    return [rms(samples[start : start + size]) for start in range(0, len(samples) - size + 1, size)]


def transition(env, first, last, tolerance):
    start = next((index for index, value in enumerate(env) if abs(value - first) > tolerance), None)
    if start is None:
        return None
    off = [index for index, value in enumerate(env) if abs(value - last) > tolerance]
    return start, off[-1] + 1 if off else 0


def edges(left, threshold):
    audible = [index for index, value in enumerate(left) if abs(value) > threshold]
    return (audible[0], len(left) - 1 - audible[-1]) if audible else None


def frames(samples):
    sides = split(samples)
    if sides is None:
        return None, [(False, "a whole number of frames")]
    left, right = sides
    return left, [(left == right, "the two channels are identical")]


def tone_results(left, frequency, expected, tail):
    skip, end = round(EDGE_S * RATE), round(tail * RATE)
    inner = left[skip : len(left) - end]
    size = round(RATE / frequency)
    if len(inner) < 8 * size:
        return [(False, f"{len(left)} frames are too few to measure")]
    measured = pitch(inner)
    amplitude, residual = fit(inner, frequency)
    target = expected * math.sqrt(2)
    worst = max(abs(value / expected - 1) for value in envelope(inner, size))
    return [
        (
            measured is not None and abs(measured / frequency - 1) <= PITCH,
            f"pitch {measured or 0:.2f} Hz, {frequency:g} Hz expected, within {PITCH * 100:g} %",
        ),
        (
            abs(amplitude / target - 1) <= AMPLITUDE,
            f"amplitude {amplitude:.0f}, {target:.0f} expected, within {AMPLITUDE * 100:g} %",
        ),
        (residual <= RESIDUAL, f"{residual * 100:.1f} % off a pure tone, at most {RESIDUAL * 100:g} %"),
        (worst <= WINDOW, f"every period of the tone within {WINDOW * 100:g} % of its level, worst {worst * 100:.1f} %"),
    ]


def judge_tone(samples, seconds, frequency, percent, muted=False):
    left, results = frames(samples)
    if left is None:
        return results
    seen = len(left)
    results.append(
        (
            abs(seen - round(seconds * RATE)) <= round(DURATION_S * RATE),
            f"{seen / RATE:.3f} s of audio for {seconds:g} s of speech, within {DURATION_S * 1000:g} ms",
        )
    )
    if gain(percent, muted) == 0:
        peak = max(map(abs, left), default=0)
        return results + [(peak <= MUTED_PEAK, f"silent, peak {peak}")]
    found = edges(left, 0.1 * level(percent) * math.sqrt(2))
    limit = round(DURATION_S * RATE)
    results.append(
        (
            found is not None and max(found) <= limit,
            f"the tone starts and ends within {DURATION_S * 1000:g} ms of the audio's edges",
        )
    )
    return results + tone_results(left, frequency, level(percent), EDGE_S)


def judge_part(samples, frequency, percent):
    left, results = frames(samples)
    if left is None:
        return results
    return results + tone_results(left, frequency, level(percent), 2 * RAMP_S)


def judge_change(samples, seconds, frequency, before, after, issued):
    left, results = frames(samples)
    if left is None:
        return results
    seen = len(left)
    results.append(
        (
            abs(seen - round(seconds * RATE)) <= round(DURATION_S * RATE),
            f"{seen / RATE:.3f} s of audio for {seconds:g} s of speech, within {DURATION_S * 1000:g} ms",
        )
    )
    skip = round(EDGE_S * RATE)
    inner = left[skip : seen - skip]
    size = round(RATE / frequency)
    if len(inner) < 8 * size:
        return results + [(False, f"{seen} frames are too few to measure")]
    measured = pitch(inner)
    results.append(
        (
            measured is not None and abs(measured / frequency - 1) <= PITCH,
            f"pitch {measured or 0:.2f} Hz through the change, {frequency:g} Hz expected, within {PITCH * 100:g} %",
        )
    )
    old, new = level(*before), level(*after)
    env = envelope(inner, size)
    found = transition(env, old, new, max(WINDOW * max(old, new), MUTED_PEAK))
    results.append((found is not None, "the level changes"))
    if found is None:
        return results
    start, settled = found
    ramp = (settled - start) * size / RATE
    results += [
        (settled < len(env), "the new level is reached and kept to the end"),
        (skip + start * size >= issued - size, "the level changes after the command"),
        (ramp <= RAMP_S + RAMP_SLACK_S, f"the change takes {ramp * 1000:.1f} ms, at most {(RAMP_S + RAMP_SLACK_S) * 1000:g} ms"),
    ]
    return results
