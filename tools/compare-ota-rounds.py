import hashlib
import re
import sys
from pathlib import Path

SUMMARY = (r"LAB rounds ok installs=50 rollbacks=25 trials_confirmed=75 "
           r"identical_rewrites=49 bad_blocks=0 seconds=\d+")
TRAILER = ("LAB physical power cuts: 0", "LAB PASSED", "reboot: Power down")
TRAILER_MARKERS = ("LAB rounds ok", "LAB physical power cuts", "LAB PASSED", "reboot: Power down")
KERNEL_FAULT = re.compile(r"\b(?:BUG|Oops|WARNING):")


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def compare_inputs(approvals, inputs):
    builds = (approvals / "approved").read_text().splitlines()
    pairs = (inputs / "approved").read_text().splitlines()
    require(len(builds) >= 4 and builds[:2] == ["opendot-ota-approved 2", "sequence 2"], "wrong approval")
    require(len(pairs) == 3 and pairs[0] == "opendot-ota-approved 1", "wrong guest list")
    for index, name in enumerate(("old", "new")):
        row = pairs[index + 1]
        require(re.fullmatch(rf"build {name}( [0-9]+ [0-9a-f]{{64}}){{2}}", row), "invalid pair")
        require(row.replace(name, f"1.{index}", 1) == builds[index + 2], "pair mismatch")
        _, _, fit_size, fit, system_size, system = row.split()
        for size, digest, suffix in ((fit_size, fit, "itb"), (system_size, system, "sqfs")):
            for root in (approvals, inputs):
                path = root / "builds" / f"{digest}.{suffix}"
                require(path.stat().st_size == int(size), "size mismatch")
                with path.open("rb") as stream:
                    require(hashlib.file_digest(stream, "sha256").hexdigest() == digest, "hash mismatch")


def validate_trailer(guest):
    require(not KERNEL_FAULT.search(guest), "guest kernel fault")
    lines = guest.splitlines()
    require(len(lines) >= 4 and re.fullmatch(SUMMARY, lines[-4]) and tuple(lines[-3:]) == TRAILER,
            "guest trailer")
    require(all(guest.count(marker) == 1 for marker in TRAILER_MARKERS), "guest trailer markers")


def compare_logs(ha, guest):
    require(ha.splitlines().count("PASS: 177 checks") == 1 and "FAIL:" not in ha, "Home Assistant failed")
    require("ok: 75 supervised trials ended committed" in ha, "missing supervisor check")
    require("ok: both restarts preserved the approval, records, slots and ledger without another trial" in ha,
            "missing restart check")
    require(guest.splitlines().count("LAB PASSED") == 1 and not re.search("LAB FAILED|panic", guest), "guest failed")
    validate_trailer(guest)
    steps = [line for line in ha.splitlines() if line.startswith("ok: install ")]
    events = [line for line in guest.splitlines()
              if line.startswith(("LAB rounds install ", "LAB controller trial "))]
    require(len(steps) == 75 and len(events) == 125, "wrong operation count")
    slot, previous, rollbacks = "a", "b", 0
    for index in range(1, 51):
        for op in (["install", "rollback"] if index % 2 == 0 else ["install"]):
            slot, previous = previous, slot
            version = "1.1" if slot == "b" else "1.0"
            rollbacks += int(op == "rollback")
            expected = (f"ok: install {index}, rollback {rollbacks}: {op} of {version} into slot {slot}, "
                        f"both pairs are the approved files, slot {previous} is untouched, "
                        "one committed attempt (wrong: [])")
            require(steps.pop(0) == expected, f"Home Assistant round {index} {op}")
            before = index + rollbacks - 1
            trial_seq = 2 + 3 * index + rollbacks - 1
            expected = (f"LAB controller trial slot={slot} seq={trial_seq} "
                        f"before={before} reboot=committed")
            require(events.pop(0) == expected, f"guest trial {index} {op}")
        build = "new" if slot == "b" else "old"
        seq = 2 + 3 * index + rollbacks
        expected = f"LAB rounds install {index} rollbacks {rollbacks}: runs {build} from slot {slot}, seq {seq}"
        require(re.fullmatch(re.escape(expected) + r", \d+ s", events.pop(0)), f"guest round {index}")
    print("50/50 round endpoints and 75/75 trial slots agree, final slot B, sequence 177")


if __name__ == "__main__":
    if len(sys.argv) != 5:
        raise SystemExit("usage: compare-ota-rounds.py SECOND_APPROVAL GUEST_INPUTS HA_LOG GUEST_LOG")
    approvals, inputs, ha, guest = map(Path, sys.argv[1:])
    compare_inputs(approvals, inputs)
    compare_logs(ha.read_text(), guest.read_text())
