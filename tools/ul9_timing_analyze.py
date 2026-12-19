import re
import sys
from fractions import Fraction

MAX_BYTES = 16384
MAX_PERIOD = 4800
MAX_READS = 16
PERIODS = 4
RATE = 96000
CARD = "mt-snd-card"
DEVICE = "hw:0,9"
INT63 = 2**63 - 1
INT64 = 2**63
NS_PER_S = 10**9
EXCURSION_NS = 5_000_000

UINT = r"(?:0|[1-9][0-9]{0,18})"
SINT = r"(?:0|-?[1-9][0-9]{0,18})"

HEADER = "ul9-timing 1"
GEOMETRY = re.compile(
    r"geometry card=([^ ]+) device=([^ ]+) format=S32_LE access=interleaved channels=6 rate=96000 "
    r"period_frames=(" + UINT + r") periods=(" + UINT + r") buffer_frames=(" + UINT + r") tstamp=monotonic"
)
START = re.compile(r"start before_ns=(" + UINT + r") after_ns=(" + UINT + r")")
PERIOD = re.compile(
    r"period index=(" + UINT + r") before_ns=(" + UINT + r") status_ns=(" + UINT + r") after_ns=(" + UINT + r") "
    r"trigger_ns=(" + UINT + r") avail=(" + UINT + r") avail_max=(" + UINT + r") delay=(" + SINT + r")"
)
COMPLETE = re.compile(r"complete reads=(" + UINT + r")")


class ReportError(Exception):
    pass


def reject(message):
    raise ReportError(message)


def ns_value(text, name, positive=False):
    value = int(text)
    if value > INT63 or (positive and value == 0):
        reject("%s out of range" % name)
    return value


def decode(data):
    if len(data) > MAX_BYTES:
        reject("report larger than %d bytes" % MAX_BYTES)
    if not data:
        reject("empty input")
    try:
        text = data.decode("ascii")
    except UnicodeDecodeError:
        reject("input is not ASCII")
    if any(ch != "\n" and not " " <= ch <= "~" for ch in text):
        reject("input holds a control character")
    if not text.endswith("\n"):
        reject("last line has no newline")
    return text[:-1].split("\n")


def parse(data):
    lines = decode(data)
    if lines[0] != HEADER:
        reject("first line is not '%s'" % HEADER)
    if len(lines) < 2:
        reject("geometry line missing")
    match = GEOMETRY.fullmatch(lines[1])
    if not match:
        reject("geometry line does not match the grammar")
    card, device = match[1], match[2]
    if card != CARD or device != DEVICE:
        reject("identity is not card=%s device=%s" % (CARD, DEVICE))
    period = int(match[3])
    periods = int(match[4])
    buffer = int(match[5])
    if not 1 <= period <= MAX_PERIOD:
        reject("period_frames out of range")
    if periods != PERIODS:
        reject("periods is not %d" % PERIODS)
    if buffer != period * PERIODS:
        reject("buffer_frames is not periods times period_frames")
    if len(lines) < 3:
        reject("start line missing")
    match = START.fullmatch(lines[2])
    if not match:
        reject("start line does not match the grammar")
    start_before = ns_value(match[1], "start before_ns")
    start_after = ns_value(match[2], "start after_ns")
    if start_after < start_before:
        reject("start bracket goes backwards")
    samples = []
    complete = None
    for number, line in enumerate(lines[3:], start=4):
        if complete is not None:
            reject("line %d follows the complete line" % number)
        match = PERIOD.fullmatch(line)
        if match:
            samples.append(parse_period(match, len(samples), buffer, number))
            continue
        match = COMPLETE.fullmatch(line)
        if match:
            complete = int(match[1])
            continue
        reject("line %d does not match the grammar" % number)
    if complete is None:
        reject("complete line missing, the report is not a result")
    if not 1 <= complete <= MAX_READS:
        reject("complete reads out of range")
    if complete != len(samples):
        reject("complete reads=%d but %d period lines" % (complete, len(samples)))
    check_order(samples, start_before, start_after)
    return {
        "period": period,
        "buffer": buffer,
        "start_before": start_before,
        "start_after": start_after,
        "samples": samples,
    }


def parse_period(match, expected, buffer, number):
    index = int(match[1])
    if index != expected:
        reject("line %d has index %d, expected %d" % (number, index, expected))
    sample = {
        "index": index,
        "before": ns_value(match[2], "before_ns"),
        "status": ns_value(match[3], "status_ns", True),
        "after": ns_value(match[4], "after_ns"),
        "trigger": ns_value(match[5], "trigger_ns", True),
        "avail": int(match[6]),
        "avail_max": int(match[7]),
        "delay": int(match[8]),
    }
    if sample["avail"] > buffer or sample["avail_max"] > buffer:
        reject("line %d: avail exceeds the buffer" % number)
    if not -INT64 <= sample["delay"] <= INT63:
        reject("line %d: delay out of range" % number)
    if sample["after"] < sample["before"]:
        reject("line %d: bracket goes backwards" % number)
    return sample


def check_order(samples, start_before, start_after):
    trigger = samples[0]["trigger"]
    previous_after = start_after
    previous_status = 0
    for sample in samples:
        if sample["trigger"] != trigger:
            reject("trigger_ns differs at index %d" % sample["index"])
        if sample["before"] < previous_after:
            reject("before_ns at index %d precedes the earlier bracket" % sample["index"])
        if sample["status"] < previous_status:
            reject("status_ns goes backwards at index %d" % sample["index"])
        previous_after = sample["after"]
        previous_status = sample["status"]


def frames_ns(frames):
    return Fraction(frames * NS_PER_S, RATE)


def round_ns(value):
    return (2 * value.numerator + value.denominator) // (2 * value.denominator)


def analyze(report):
    period = report["period"]
    period_ns = frames_ns(period)
    samples = report["samples"]
    trigger = samples[0]["trigger"]
    flags = []
    rows = []
    previous = None
    repeats = 0
    repeats_same_pointer = 0
    excursions = {"residual": 0, "naive": 0, "step": 0}
    if not report["start_before"] <= trigger <= report["start_after"]:
        flags.append(("report", "trigger-outside-start-bracket"))
    for sample in samples:
        index = sample["index"]
        pointer = index * period + sample["avail"]
        naive = (index + 1) * period
        elapsed = sample["status"] - trigger
        residual = elapsed - frames_ns(pointer)
        naive_residual = elapsed - frames_ns(naive)
        age = sample["before"] - sample["status"]
        bracket = sample["after"] - sample["before"]
        scope = "index=%d" % index
        if abs(residual) > EXCURSION_NS:
            excursions["residual"] += 1
        if abs(naive_residual) > EXCURSION_NS:
            excursions["naive"] += 1
        if sample["status"] > sample["after"]:
            flags.append((scope, "status-after-bracket"))
        if elapsed < 0:
            flags.append((scope, "status-before-trigger"))
        if sample["avail_max"] < sample["avail"]:
            flags.append((scope, "avail-max-below-avail"))
        if abs(residual) > period_ns:
            flags.append((scope, "residual-exceeds-nominal-period"))
        if previous is not None:
            same_status = sample["status"] == previous["status"]
            same_pointer = pointer == previous["pointer"]
            if same_status:
                repeats += 1
                if same_pointer:
                    repeats_same_pointer += 1
                else:
                    flags.append((scope, "repeated-status-with-pointer-change"))
            elif same_pointer:
                flags.append((scope, "status-advanced-without-pointer"))
            if pointer < previous["pointer"]:
                flags.append((scope, "pointer-went-backwards"))
            step = (sample["status"] - previous["status"]) - frames_ns(pointer - previous["pointer"])
            if abs(step) > EXCURSION_NS:
                excursions["step"] += 1
            if abs(step) > period_ns:
                flags.append((scope, "step-deviates-from-pointer-by-more-than-nominal-period"))
        row = {
            "index": index,
            "pointer": pointer,
            "age": age,
            "bracket": bracket,
            "residual": residual,
            "naive_residual": naive_residual,
            "status": sample["status"],
        }
        rows.append(row)
        previous = row
    worst = max(abs(row["residual"]) for row in rows)
    naive_worst = max(abs(row["naive_residual"]) for row in rows)
    if worst < naive_worst:
        closer = "pointer"
    elif naive_worst < worst:
        closer = "naive"
    else:
        closer = "tie"
    return {
        "period": period,
        "period_ns": period_ns,
        "reads": len(rows),
        "rows": rows,
        "flags": flags,
        "excursions": excursions,
        "repeats": repeats,
        "repeats_same_pointer": repeats_same_pointer,
        "max_bracket": max(row["bracket"] for row in rows),
        "min_age": min(row["age"] for row in rows),
        "max_age": max(row["age"] for row in rows),
        "residual_min": min(row["residual"] for row in rows),
        "residual_max": max(row["residual"] for row in rows),
        "naive_min": min(row["naive_residual"] for row in rows),
        "naive_max": max(row["naive_residual"] for row in rows),
        "closer": closer,
        "worst": worst,
        "naive_worst": naive_worst,
    }


def render(result):
    out = ["ul9-timing-analysis 1"]
    out.append("identity card=%s device=%s" % (CARD, DEVICE))
    out.append(
        "geometry period_frames=%d buffer_frames=%d period_ns=%d reads=%d"
        % (result["period"], result["period"] * PERIODS, round_ns(result["period_ns"]), result["reads"])
    )
    out.append("status_age_vs_before_ns min=%d max=%d" % (result["min_age"], result["max_age"]))
    out.append("bracket_ns max=%d" % result["max_bracket"])
    out.append("status_repeats count=%d same_pointer=%d" % (result["repeats"], result["repeats_same_pointer"]))
    out.append(
        "residual_ns pointer=index*period+avail min=%d max=%d"
        % (round_ns(result["residual_min"]), round_ns(result["residual_max"]))
    )
    out.append(
        "residual_ns naive=(index+1)*period min=%d max=%d"
        % (round_ns(result["naive_min"]), round_ns(result["naive_max"]))
    )
    out.append(
        "smaller_worst_residual=%s pointer_worst_ns=%d naive_worst_ns=%d"
        % (result["closer"], round_ns(result["worst"]), round_ns(result["naive_worst"]))
    )
    out.append(
        "excursions_over_%dns pointer_residual=%d naive_residual=%d pointer_step_error=%d"
        % (
            EXCURSION_NS,
            result["excursions"]["residual"],
            result["excursions"]["naive"],
            result["excursions"]["step"],
        )
    )
    for row in result["rows"]:
        out.append(
            "row index=%d pointer=%d age_ns=%d bracket_ns=%d residual_ns=%d naive_residual_ns=%d"
            % (
                row["index"],
                row["pointer"],
                row["age"],
                row["bracket"],
                round_ns(row["residual"]),
                round_ns(row["naive_residual"]),
            )
        )
    for scope, code in result["flags"]:
        out.append("flag %s %s" % (scope, code))
    out.append("flags=%d" % len(result["flags"]))
    out.append("observation only: no capture time, mute, gate or safety conclusion follows from this output")
    return "\n".join(out) + "\n"


def main(argv, stdin, stdout, stderr):
    if len(argv) != 1:
        stderr.write("usage: ul9_timing_analyze.py < report\n")
        return 2
    try:
        result = analyze(parse(stdin.read(MAX_BYTES + 1)))
    except ReportError as error:
        stderr.write("ul9-timing-analysis: rejected: %s\n" % error)
        return 1
    stdout.write(render(result))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv, sys.stdin.buffer, sys.stdout, sys.stderr))
