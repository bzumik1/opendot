import argparse
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import flash_layout
import lab
import mkdtb

TIMESTAMP = re.compile(r"^\[\s*\d+\.\d+\] ")
STAGE1 = "opendot-stage1: "
FATAL = re.compile(
    r"Kernel panic|not syncing|\bBUG:|\bOops\b|Unable to handle|Call trace:|\bWARNING:|Internal error|"
    r"sysrq b did not reset the board|^/init: |: not found$|: Permission denied$"
)
ROOTFS_EVIDENCE = re.compile(r"^(Saving \d+ bits of creditable seed for next boot|Starting syslogd: OK)$")
SLACK_SECONDS = 30
WRITE_PROTECTED = r"^ubi0: MTD device 1 is write-protected, attach in read-only mode$"
UBI_ATTACH = r"^ubi0: attached mtd1 "
GUARD_ANY = "^" + re.escape(f"{STAGE1}mtd1 is writable; the write guard allows") + ": "
FELL_BACK = r"fell back to read-only"
UBI_TROUBLE = (
    r"^(ubi\d+ (error|warning): |UBI error: |ubi: .*(error|failed|refusing|already attached)|"
    r"ubi\d+: .*(switching to read-only|read-only mode))"
)
USERDATA_RW = r"^UBIFS \(ubi0:\d+\): UBIFS: mounted UBI device 0, volume \d+, name \"[^\"]*\", R/W mode$"
KERNEL_GUARD = "^" + re.escape("ubi: opendot guard: writable volumes: ")
SOURCES = {"0": "committed or fallback boot", "1": "trial boot"}


def body(line):
    match = TIMESTAMP.match(line)
    return line[match.end():] if match else line


def sha256_text(text):
    return hashlib.sha256(text.encode()).hexdigest()


def find_lines(lines, pattern):
    return [index for index, line in enumerate(lines) if re.search(pattern, body(line))]


def ordered(lines, steps, problems):
    position = 0
    for label, pattern in steps:
        hits = [index for index in find_lines(lines, pattern) if index >= position]
        if not hits:
            problems.append(f"missing or out of order: {label}")
            return
        position = hits[0] + 1


def exactly_one(lines, pattern, label, problems):
    count = len(find_lines(lines, pattern))
    if count != 1:
        problems.append(f"{label}: found {count} times, expected once")


class Expected:
    def __init__(self, infos, provenance, nonces, not_before, flash_dir, dtb_dir, load_flash=None):
        self.infos = infos
        self.provenance = provenance
        self.nonces = nonces
        self.not_before = not_before
        self.flash_dir = flash_dir
        self.base_dts = os.path.join(dtb_dir, "base.dts")
        self.load_flash = load_flash or self.read_flash
        self.flash_cache = {}
        self.tree_cache = {}
        self.base_sha256 = None

    def read_flash(self, name):
        with open(os.path.join(self.flash_dir, f"{name}.img"), "rb") as handle:
            return handle.read()

    def flash(self, name):
        if name not in self.flash_cache:
            with open(os.path.join(self.flash_dir, f"{name}.img.json")) as handle:
                record = json.load(handle)
            image = self.load_flash(name)
            problems, written = flash_layout.check_layout(image, name, self.infos, record)
            self.flash_cache[name] = (flash_layout.sha256(image), problems, written)
        return self.flash_cache[name]

    def base_device_tree_sha256(self):
        if self.base_sha256 is None:
            self.base_sha256 = lab.sha256_file(self.base_dts)
        return self.base_sha256

    def device_tree(self, scenario):
        key = (scenario.slot, scenario.trial, scenario.reason, scenario.ubi)
        if key not in self.tree_cache:
            with open(self.base_dts) as handle:
                text = mkdtb.patch(handle.read(), scenario.slot, scenario.trial, scenario.reason, scenario.ubi == "rw")
            with tempfile.TemporaryDirectory() as work:
                source, blob = os.path.join(work, "lab.dts"), os.path.join(work, "lab.dtb")
                with open(source, "w") as handle:
                    handle.write(text)
                subprocess.run(["dtc", "-I", "dts", "-O", "dtb", "-o", blob, source], check=True, stderr=subprocess.DEVNULL)
                self.tree_cache[key] = (sha256_text(text), lab.sha256_file(blob))
        return self.tree_cache[key]


def check_status(status, serial_text, lines, scenario, nonce, not_before, problems):
    if status.get("complete") is not True:
        problems.append("status is not marked complete")
    if status.get("name") != scenario.name:
        problems.append("status belongs to another scenario")
    if status.get("nonce") != nonce:
        problems.append("status carries another run nonce")
    started, finished, timeout = (status.get(key) for key in ("started", "finished", "timeout"))
    if not all(isinstance(value, (int, float)) for value in (started, finished, timeout)):
        problems.append("status has no usable timing")
    else:
        if started < not_before:
            problems.append("the run started before this matrix run, the log is stale")
        if finished < started or finished - started > timeout + SLACK_SECONDS:
            problems.append("status timing is inconsistent with the timeout")
    if status.get("serial_sha256") != sha256_text(serial_text) or status.get("serial_lines") != len(lines):
        problems.append("serial.log differs from what the runner recorded")
    outcome = status.get("outcome")
    if outcome == "timeout":
        problems.append("the VM timed out")
    elif scenario.expect == "boot" and outcome != "stop_pattern":
        problems.append(f"the VM ended with {outcome}, expected the harness to stop it at the boot evidence")
    elif scenario.expect != "boot" and (outcome != "exited" or status.get("exit_status") != 0):
        problems.append(f"the VM ended with {outcome} status {status.get('exit_status')}, expected a clean exit after the reset")


def check_inputs(run_dir, status, scenario, expected, problems):
    flash_sha256, flash_problems, written = expected.flash(scenario.flash)
    dts_sha256, dtb_sha256 = expected.device_tree(scenario)
    info = expected.infos[scenario.snapshot]
    wanted = (
        ("kernel_sha256", expected.provenance["lab_kernels"][scenario.kernel]["sha256"], f"{scenario.kernel} lab kernel"),
        ("flash_sha256_after", flash_sha256, "flash image after the run"),
        ("initramfs_sha256", info["initramfs_sha256"], "initramfs"),
        ("flash_sha256", flash_sha256, "flash image"),
        ("base_dts_sha256", expected.base_device_tree_sha256(), "base device tree"),
        ("dts_sha256", dts_sha256, "generated device tree source"),
        ("dtb_sha256", dtb_sha256, "generated device tree blob"),
    )
    for key, digest, label in wanted:
        if status.get(key) != digest:
            problems.append(f"{label}: the VM recorded {status.get(key)}, expected {digest}")
    if status.get("flash_access") != ("snapshot" if scenario.ubi == "rw" else "readonly"):
        problems.append(f"the flash was attached as {status.get('flash_access')}, not as the scenario's ubi0 mode needs")
    for name, key in (("lab.dts", "dts_sha256"), ("lab.dtb", "dtb_sha256")):
        try:
            kept = lab.sha256_file(os.path.join(run_dir, name))
        except OSError:
            problems.append(f"{name} was not kept with the run")
            continue
        if kept != status.get(key):
            problems.append(f"{name} differs from what the VM recorded")
    problems.extend(f"flash {scenario.flash}: {problem}" for problem in flash_problems)
    slot_matches = written.get(f"system_{scenario.slot}") == info["sqfs_sha256"]
    if scenario.expect == "boot" and written and not slot_matches:
        problems.append(f"the flash holds another system in system_{scenario.slot}, a boot cannot be expected")
    if scenario.expect.startswith(lab.SYSTEM_REJECT_PREFIX) and written and slot_matches:
        problems.append(f"the flash holds the matching system in system_{scenario.slot}, a rejection cannot be expected")


def check_common(lines, scenario, nonce, problems):
    exactly_one(lines, r"^Linux version 6\.12\.120-stage1lab ", "kernel banner", problems)
    if not re.search(r"^Booting Linux on physical CPU ", body(lines[0])):
        problems.append("the log does not start with the kernel's first boot line")
    expected = f"Kernel command line: {lab.cmdline(scenario, nonce)}"
    if not find_lines(lines, "^" + re.escape(expected) + "$"):
        problems.append("the kernel command line does not carry this run's command line and nonce")
    for index in find_lines(lines, FATAL.pattern):
        problems.append(f"fatal line: {lines[index]}")
    policy = lab.kernel_policy(scenario)
    if scenario.guard != lab.NO_GUARD_LINE and scenario.guard != policy:
        problems.append(f"the table expects the guard text '{scenario.guard}', the device tree gives '{policy}'")
    if scenario.kernel == "guarded":
        exactly_one(lines, KERNEL_GUARD + re.escape(policy) + "$", f"kernel guard line with '{policy}'", problems)
        exactly_one(lines, KERNEL_GUARD, "kernel guard line", problems)
    elif find_lines(lines, "opendot guard"):
        problems.append("the unguarded kernel logged a write guard line")


def guard_line(scenario):
    return "^" + re.escape(f"{STAGE1}mtd1 is writable; the write guard allows: {scenario.guard}") + "$"


def attaches(scenario):
    return scenario.guard != lab.NO_GUARD_LINE or scenario.ubi == "ro"


def attach_steps(scenario):
    if scenario.ubi == "ro":
        return [("read-only UBI mode", WRITE_PROTECTED), ("UBI attach", UBI_ATTACH)]
    return [("the write guard line", guard_line(scenario)), ("UBI attach", UBI_ATTACH)]


def check_ubi_mode(lines, scenario, problems):
    if scenario.ubi == "ro":
        if find_lines(lines, GUARD_ANY):
            problems.append("a read-only ubi0 logged a write guard line")
        return
    if not attaches(scenario):
        for pattern, label in ((GUARD_ANY, "a write guard line"), (UBI_ATTACH, "a UBI attach")):
            if find_lines(lines, pattern):
                problems.append(f"unexpected before the rejection of a writable ubi0: {label}")
        return
    exactly_one(lines, guard_line(scenario), f"write guard line '{scenario.guard}'", problems)
    exactly_one(lines, GUARD_ANY, "write guard line", problems)
    exactly_one(lines, UBI_ATTACH, "UBI attach", problems)
    for pattern, label in (
        (WRITE_PROTECTED, "the write-protected attach line"),
        (FELL_BACK, "stage1's read-only fallback line"),
        (UBI_TROUBLE, "a UBI error, warning or read-only message"),
    ):
        for index in find_lines(lines, pattern):
            problems.append(f"unexpected in a writable boot: {label}: {lines[index]}")


def booting_line(scenario):
    return "^" + re.escape(f"{STAGE1}booting system_{scenario.slot} ({SOURCES[scenario.trial]})") + "$"


def check_boot(lines, scenario, info, problems):
    slot = f"system_{scenario.slot}"
    source = SOURCES[scenario.trial]
    sha, size = info["sqfs_sha256"], info["sqfs_bytes"]
    exactly_one(lines, "^" + re.escape(f"{STAGE1}booting ") + r"system_\w+ ", "booting line", problems)
    exactly_one(lines, booting_line(scenario), f"booting {slot} ({source})", problems)
    exactly_one(lines, "^" + re.escape(f"{STAGE1}system_") + r"\w+ matches the system manifest", "manifest match line", problems)
    steps = [
        ("kernel command line", "^Kernel command line: "),
        ("init start", r"^Run /init as init process$"),
        ("booting the expected slot", booting_line(scenario)),
        *attach_steps(scenario),
        ("hash start", "^" + re.escape(f"{STAGE1}checking {size} bytes of {slot}") + "$"),
        ("manifest match", "^" + re.escape(f"{STAGE1}{slot} matches the system manifest, SHA-256 {sha}") + "$"),
        ("userdata read-only mount", r'^UBIFS \(ubi0:2\): UBIFS: mounted UBI device 0, volume 2, name "userdata", R/O mode$'),
        ("synthetic Wi-Fi copy", "^" + re.escape(f"{STAGE1}copied /mnt/data/techo5-linux/wpa_supplicant.conf") + "$"),
        ("synthetic key copy", "^" + re.escape(f"{STAGE1}copied /mnt/data/techo5-linux/authorized_keys") + "$"),
        ("userdata unmount before switch_root", r"^UBIFS \(ubi0:2\): un-mount UBI device 0$"),
        ("new root init: seed", r"^Saving \d+ bits of creditable seed for next boot$"),
        ("new root init: syslogd", "^" + re.escape(lab.BOOT_STOP) + "$"),
    ]
    ordered(lines, steps, problems)
    check_ubi_mode(lines, scenario, problems)
    for pattern, label in (
        (r"; resetting$", "stage1 reset message"),
        (r"^sysrq: Resetting$", "sysrq reset"),
        (r"userdata did not mount", "userdata mount failure"),
        (r"was not published", "identity publish failure"),
        (USERDATA_RW, "a read-write userdata mount"),
    ):
        if find_lines(lines, pattern):
            problems.append(f"unexpected on a good boot: {label}")
    if not lines or body(lines[-1]) != lab.BOOT_STOP:
        problems.append("the log does not end at the new root's first evidence line")


def check_reject(lines, scenario, info, problems):
    message = scenario.expect[len(lab.RESET_PREFIX):]
    reset_line = "^" + re.escape(f"{STAGE1}{message}; resetting") + "$"
    exactly_one(lines, r"; resetting$", "stage1 reset message", problems)
    steps = [
        ("kernel command line", "^Kernel command line: "),
        ("init start", r"^Run /init as init process$"),
    ]
    if scenario.expect.startswith(lab.SYSTEM_REJECT_PREFIX):
        slot = f"system_{scenario.slot}"
        if not message.startswith(f"{slot} "):
            problems.append(f"the table expects a rejection of another slot than {slot}")
        checking = "^" + re.escape(f"{STAGE1}checking {info['sqfs_bytes']} bytes of {slot}") + "$"
        exactly_one(lines, "^" + re.escape(f"{STAGE1}booting ") + r"system_\w+ ", "booting line", problems)
        exactly_one(lines, booting_line(scenario), f"booting {slot}", problems)
        exactly_one(lines, "^" + re.escape(f"{STAGE1}checking ") + r"\d+ bytes of ", "checking line", problems)
        exactly_one(lines, checking, f"checking {info['sqfs_bytes']} bytes of {slot}", problems)
        steps += [("booting the expected slot", booting_line(scenario)), *attach_steps(scenario),
                  ("checking the expected length of the slot", checking)]
    steps += [
        ("the expected rejection", reset_line),
        ("the actual sysrq reset", r"^sysrq: Resetting$"),
    ]
    ordered(lines, steps, problems)
    check_ubi_mode(lines, scenario, problems)
    exactly_one(lines, r"^sysrq: Resetting$", "sysrq reset", problems)
    for pattern, label in (
        (r"matches the system manifest", "a manifest match"),
        (ROOTFS_EVIDENCE.pattern, "output of the new root"),
        (r"^UBIFS \(ubi0:2\): UBIFS: mounted", "a userdata mount"),
    ):
        if find_lines(lines, pattern):
            problems.append(f"unexpected on a rejection: {label}")
    if not lines or body(lines[-1]) != "sysrq: Resetting":
        problems.append("the log does not end at the sysrq reset")


def check_run(run_dir, scenario, expected):
    problems = []
    try:
        with open(os.path.join(run_dir, "serial.log"), encoding="utf-8", newline="") as handle:
            serial_text = handle.read()
        with open(os.path.join(run_dir, "status.json"), encoding="utf-8") as handle:
            status = json.load(handle)
    except (OSError, ValueError) as error:
        return [f"the run left no usable log or status: {error}"]
    lines = serial_text.split("\n")
    if lines and lines[-1] == "":
        lines.pop()
    if not lines:
        return ["serial.log is empty"]
    nonce = expected.nonces.get(scenario.name, "")
    info = expected.infos[scenario.snapshot]
    check_status(status, serial_text, lines, scenario, nonce, expected.not_before, problems)
    check_inputs(run_dir, status, scenario, expected, problems)
    check_common(lines, scenario, nonce, problems)
    if scenario.expect == "boot":
        check_boot(lines, scenario, info, problems)
    else:
        check_reject(lines, scenario, info, problems)
    return problems


def check_harness(root, provenance):
    recorded = provenance["harness"]
    current = lab.harness_hashes(root)
    problems = []
    for name in sorted(set(current) | set(recorded)):
        if name not in recorded:
            problems.append(f"{name} was not part of the verified harness")
        elif name not in current:
            problems.append(f"{name} is gone since the inputs were verified")
        elif current[name] != recorded[name]:
            problems.append(f"{name} changed since the inputs were verified")
    return problems


def load_inputs(path):
    infos = {}
    for name in os.listdir(path):
        if name.endswith(".json") and name != "provenance.json":
            with open(os.path.join(path, name)) as handle:
                info = json.load(handle)
            infos[info["label"]] = info
    return infos


def load_provenance(path):
    with open(os.path.join(path, "provenance.json")) as handle:
        provenance = json.load(handle)
    kernels = provenance.get("lab_kernels")
    if not isinstance(provenance.get("harness"), dict) or not isinstance(kernels, dict) or not all(
            isinstance(kernels.get(variant, {}).get("sha256"), str) for variant in lab.KERNEL_VARIANTS):
        raise ValueError("provenance.json lacks the harness hashes or a lab kernel hash")
    return provenance


def load_nonces(path):
    with open(path) as handle:
        return dict(line.rstrip("\n").split("\t") for line in handle if line.strip())


def judge(scenarios, only, runs, expected):
    selected = [scenario for scenario in scenarios if scenario.name == only] if only else scenarios
    if not selected:
        print(f"FAIL no scenario named {only}", file=sys.stderr)
        return lab.EXIT_FAIL
    failed = 0
    for scenario in selected:
        problems = check_run(os.path.join(runs, scenario.name), scenario, expected)
        verdict = "PASS" if not problems else "FAIL"
        reason = "boot of system_" + scenario.slot if scenario.expect == "boot" else "rejection: " + scenario.expect[len(lab.RESET_PREFIX):]
        print(f"{verdict} {scenario.name} ({reason})")
        for problem in problems:
            print(f"  - {problem}")
        failed += bool(problems)
    passed = len(selected) - failed
    if not only:
        print(f"{passed} of {len(selected)} scenarios passed")
        return lab.EXIT_FAIL if failed else lab.EXIT_PASS
    print(f"{passed} of {len(selected)} selected scenarios passed, {len(scenarios) - len(selected)} not selected")
    if failed:
        return lab.EXIT_FAIL
    print(f"PARTIAL: only {only} was checked, this does not verify the matrix")
    return lab.EXIT_PARTIAL


def run(args):
    provenance = load_provenance(args.inputs)
    problems = check_harness(HERE, provenance)
    for problem in problems:
        print(f"FAIL harness: {problem}")
    if problems:
        return lab.EXIT_FAIL
    print(f"PASS harness: {len(provenance['harness'])} files match the hashes recorded when the inputs were verified")
    if args.harness_only:
        return lab.EXIT_PASS
    scenarios = lab.load_scenarios(args.scenarios, args.guard_userdata)
    expected = Expected(load_inputs(args.inputs), provenance, load_nonces(args.nonces), args.not_before, args.flash, args.dtb)
    return judge(scenarios, args.only, args.runs, expected)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--scenarios", required=True)
    parser.add_argument("--runs", required=True)
    parser.add_argument("--inputs", required=True)
    parser.add_argument("--nonces", required=True)
    parser.add_argument("--flash", required=True)
    parser.add_argument("--dtb", required=True)
    parser.add_argument("--not-before", type=float, required=True)
    parser.add_argument("--guard-userdata", action="store_true")
    parser.add_argument("--only")
    parser.add_argument("--harness-only", action="store_true")
    args = parser.parse_args()
    try:
        return run(args)
    except (ValueError, OSError, KeyError, subprocess.CalledProcessError) as error:
        print(f"FAIL {error}", file=sys.stderr)
        return lab.EXIT_FAIL


if __name__ == "__main__":
    sys.exit(main())
