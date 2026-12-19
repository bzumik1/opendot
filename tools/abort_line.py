import re

CUT_REASONS = ("muted", "the input closed")

ABORT = re.compile(r"voice: run (\d+) aborting, (.+), (\d+) frames sent")


def abort_line(lines, mark, run, reasons=CUT_REASONS):
    for line in lines[mark:]:
        match = ABORT.fullmatch(line)
        if match and int(match[1]) == run and match[2] in reasons:
            return line
    return None


def frames_sent(line):
    return int(ABORT.fullmatch(line)[3])
