import collections
import csv
import hashlib
import os

import mkdtb

FIELDS = ("name", "flash", "snapshot", "slot", "trial", "reason", "suffix", "ubi", "kernel", "guard", "expect")
MATRIX_SHA256 = "18baec4236353ee525865a3f6062fa850344a74ef98bbaab656da75abcb92368"
KERNEL_VARIANTS = ("guarded", "unguarded")
NO_GUARD_LINE = "-"
GUARD_TEXTS = ("none", "cache", "cache boot_a system_a", "cache boot_b system_b")
COMMITTED_REASONS = ("normal", "trial-failed", "trial-load-failed")
USERDATA_SUFFIX = " userdata"
GUARD_MARK = b"opendot_guard"
PIN_REFUSAL = "differ from the pinned scenario table"
Scenario = collections.namedtuple("Scenario", FIELDS + ("committed_suffix",), defaults=("",))

BASE_CMDLINE = "console=ttyAMA0 loglevel=8 ignore_loglevel panic=5 rdinit=/init"
RUN_KEY = "opendot.lab_run"
BOOT_STOP = "Starting syslogd: OK"
RESET_PREFIX = "reject:"
SYSTEM_REJECT_PREFIX = RESET_PREFIX + "system_"

EXIT_PASS = 0
EXIT_FAIL = 1
EXIT_PARTIAL = 3

HARNESS_SUFFIXES = (".py", ".sh", ".tsv", ".fragment")
FLIP_OFFSET = 1048576
FLASH_LAYOUTS = {
    "flashA": ("default", "observer", None),
    "flashB": ("observer", "default", None),
    "flashC-bitflip-system_a": ("default", "observer", FLIP_OFFSET),
}


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for block in iter(lambda: handle.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def harness_hashes(root):
    return {name: sha256_file(os.path.join(root, name)) for name in sorted(os.listdir(root))
            if name.endswith(HARNESS_SUFFIXES) and os.path.isfile(os.path.join(root, name))}


def with_userdata(scenario):
    slot_guard = scenario.guard not in (NO_GUARD_LINE, "none", "cache")
    guard = scenario.guard + USERDATA_SUFFIX if slot_guard else scenario.guard
    return scenario._replace(guard=guard, committed_suffix=USERDATA_SUFFIX)


def load_scenarios(path, userdata=False):
    with open(path, "rb") as handle:
        raw = handle.read()
    rows = list(csv.reader(raw.decode().splitlines(keepends=True), delimiter="\t"))
    if not rows or tuple(rows[0]) != FIELDS:
        raise ValueError(f"{path} does not start with the header {FIELDS}")
    if any(len(row) != len(FIELDS) or "" in row for row in rows):
        raise ValueError(f"{path} has a row that is not {len(FIELDS)} non-empty fields")
    scenarios = [Scenario(*row) for row in rows[1:]]
    names = [scenario.name for scenario in scenarios]
    if len(set(names)) != len(names):
        raise ValueError(f"{path} repeats a scenario name")
    for scenario in scenarios:
        if scenario.expect != "boot" and not scenario.expect.startswith(RESET_PREFIX):
            raise ValueError(f"{scenario.name}: expect is neither boot nor {RESET_PREFIX}MESSAGE")
        if scenario.kernel not in KERNEL_VARIANTS:
            raise ValueError(f"{scenario.name}: kernel is not one of {KERNEL_VARIANTS}")
        if scenario.ubi not in ("ro", "rw"):
            raise ValueError(f"{scenario.name}: ubi is neither ro nor rw")
        if scenario.reason not in mkdtb.REASONS:
            raise ValueError(f"{scenario.name}: reason is not one of {mkdtb.REASONS}")
        if scenario.guard != NO_GUARD_LINE and (scenario.guard not in GUARD_TEXTS or scenario.ubi != "rw"):
            raise ValueError(f"{scenario.name}: guard is neither {NO_GUARD_LINE} nor a guard text of a writable ubi0")
    digest = hashlib.sha256(raw).hexdigest()
    if digest != MATRIX_SHA256:
        raise ValueError(f"{path}: the table bytes {PIN_REFUSAL} ({len(scenarios)} rows, sha256 {digest}, pinned {MATRIX_SHA256}); "
                         "the pin covers the table bytes only, not the code that interprets them")
    return [with_userdata(scenario) for scenario in scenarios] if userdata else scenarios


def find_scenario(path, name):
    for scenario in load_scenarios(path):
        if scenario.name == name:
            return scenario
    raise ValueError(f"no scenario named {name}")


def kernel_policy(scenario):
    if scenario.slot == "none":
        return "none"
    if scenario.trial == "0" and scenario.reason in COMMITTED_REASONS:
        other = "b" if scenario.slot == "a" else "a"
        return f"cache boot_{other} system_{other}{scenario.committed_suffix}"
    return "cache"


def cmdline(scenario, nonce):
    parts = [BASE_CMDLINE]
    if scenario.suffix != "none":
        parts.append(f"androidboot.slot_suffix={scenario.suffix}")
    parts.append(f"{RUN_KEY}={nonce}")
    return " ".join(parts)
