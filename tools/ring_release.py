RELEASED = "panel: ring released"
FAILED = "panel: ring not "
PREFIX = "panel: ring "


def verdict(lines, since, ready):
    rings = [line.strip() for line in lines[since:] if line.startswith(PREFIX)]
    starts = [i for i, line in enumerate(rings) if line.startswith(ready)]
    if not starts:
        return "waiting"
    after = rings[starts[-1] + 1:]
    if not after:
        return "waiting"
    if after[-1].startswith(RELEASED):
        return "released"
    if after[-1].startswith(FAILED):
        return "failed"
    return "waiting"
