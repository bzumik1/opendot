import itertools
import re

INITIAL_BRIGHTNESS = {"lp5036": 0, "is31fl3246": 255}
MODULES = 12
OWNED_BRIGHTNESS = 255
FAILED = "panel: ring not "
PREFIX = "panel: ring "
MENTION = re.compile(r"panel:\s*ring", re.IGNORECASE)
SCENE = re.compile(r"panel: ring (?:ready|waiting|volume|idle) \S.*")
FAILURE = re.compile(r"panel: ring not (?:written|verified), \S.*")
FAULT = re.compile(r"panel: ring not (?:(?:written|verified|released), \S.*|confirmed in time)")
COMMAND = re.compile(r"panel (?:take|give) ([0-9]+)")
WRITES = r", ([1-9][0-9]*) writes"


def ready_line(ready):
    return re.compile(re.escape(ready) + WRITES)


class Ring:
    def __init__(self, chip):
        if chip is not None and chip not in INITIAL_BRIGHTNESS:
            raise KeyError(chip)
        self.chip = chip
        self.adopted = set()

    def act(self, command):
        found = COMMAND.fullmatch(command.strip())
        if found is None:
            return
        index = int(found[1])
        if self.chip is None or index >= MODULES:
            raise ValueError(command)
        self.adopted.add(index)

    @property
    def baseline(self):
        levels = [OWNED_BRIGHTNESS if i in self.adopted else INITIAL_BRIGHTNESS[self.chip] for i in range(MODULES)]
        return ", ".join(f"{len(list(run))} modules {level} x [0 0 0]" for level, run in itertools.groupby(levels))

    @property
    def release(self):
        return re.compile(re.escape(f"panel: ring released {self.baseline}") + WRITES)

    def is_release(self, line):
        return self.release.fullmatch(line.rstrip("\r\n")) is not None

    def kind(self, line):
        if not MENTION.search(line):
            return None
        text = line.rstrip("\r\n")
        if self.chip is None or not text.startswith(PREFIX):
            return "unsafe"
        if self.release.fullmatch(text):
            return "release"
        if FAILURE.fullmatch(text):
            return "failure"
        if SCENE.fullmatch(text):
            return "scene"
        return "unsafe"

    def kinds(self, lines, since, until=None):
        window = list(enumerate(lines))[since:until]
        return [(i, kind) for i, line in window if (kind := self.kind(line))]

    def state(self, lines, since, until=None):
        touched = lit = False
        for _, kind in self.kinds(lines, since, until):
            if kind == "release":
                lit = False
            else:
                touched = lit = True
        return "lit" if lit else "released" if touched else "dark"

    def unlit(self, lines, since, until=None):
        return self.state(lines, since, until) != "lit"

    def mentions(self, lines, since, until=None):
        return [kind for _, kind in self.kinds(lines, since, until)]

    def ends_released(self, lines, since, until=None):
        return self.mentions(lines, since, until)[-1:] == ["release"]

    def scenes(self, lines, since, until=None):
        return [i for i, kind in self.kinds(lines, since, until) if kind == "scene"]

    def recovered(self, lines, since, anchor, verified):
        kinds = self.kinds(lines, since)
        if not kinds:
            return False
        last, kind = kinds[-1]
        return kind == "release" and anchor <= last < verified and not any(found == "scene" for _, found in kinds)

    def failure(self, lines, since, until=None):
        for i, line in list(enumerate(lines))[since:until]:
            if line.startswith(PREFIX) and FAULT.fullmatch(line.rstrip("\r\n")):
                return i
        return None

    def verdict(self, lines, since, ready):
        released, started = self.release, ready_line(ready)
        starts = [i for i, line in enumerate(lines) if i >= since and started.fullmatch(line.rstrip("\r\n"))]
        mentions = self.kinds(lines, starts[-1] + 1) if starts else []
        if not mentions:
            return "waiting"
        text = lines[mentions[-1][0]].rstrip("\r\n")
        if released.fullmatch(text):
            return "released"
        return "failed" if text.startswith(FAILED) else "waiting"


def released_line(chip):
    return Ring(chip).release


def is_release(line, chip):
    return Ring(chip).is_release(line)


def unlit(lines, since, chip):
    return Ring(chip).unlit(lines, since)


def mentions(lines, since, chip):
    return Ring(chip).mentions(lines, since)


def ends_released(lines, since, chip):
    return Ring(chip).ends_released(lines, since)


def verdict(lines, since, ready, chip):
    return Ring(chip).verdict(lines, since, ready)
