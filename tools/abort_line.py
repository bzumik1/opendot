import re

CUT_REASONS = ("muted", "the input closed")

ABORT = re.compile(r"voice: run (\d+) aborting, (.+), (\d+) frames sent")
RUN = re.compile(r"voice: run (\d+) (.+)")
END = re.compile(r"[a-z]+, .+, \d+ frames sent")


def abort_line(lines, mark, run, reasons=CUT_REASONS):
    for line in lines[mark:]:
        match = ABORT.fullmatch(line)
        if match and int(match[1]) == run and match[2] in reasons:
            return line
    return None


def frames_sent(line):
    return int(ABORT.fullmatch(line)[3])


def requested(lines, mark, run):
    return f"voice: run {run} requested" in (line.rstrip("\r\n") for line in lines[mark:])


def ended_unasked(lines, mark, run, reason):
    found = [match for line in lines[mark:] if (match := RUN.fullmatch(line.rstrip("\r\n")))]
    ends = [match[2] for match in found if END.fullmatch(match[2])]
    alone = all(int(match[1]) == run for match in found)
    return alone and not requested(lines, mark, run) and ends == [f"idle, {reason}, 0 frames sent"]
