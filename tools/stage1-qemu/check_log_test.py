import argparse
import collections
import hashlib
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import check_log
import flash_layout
import lab

Mutation = collections.namedtuple("Mutation", "label log status files rehash")
CHECKING = r"^opendot-stage1: checking \d+ bytes of "
BOOTING = "^opendot-stage1: booting "
EC_VID_OFFSET = 4
EC_DATA_OFFSET = 5
VID_LNUM = 6
VID_SQNUM = 13
VTBL_NAME_OFFSET = 16
ATTACH = check_log.UBI_ATTACH
USERDATA_MOUNT = r"^UBIFS \(ubi0:2\): UBIFS: mounted"
KERNEL_GUARD = "^ubi: opendot guard: writable volumes: "
WRITE_PROTECTED_LINE = "ubi0: MTD device 1 is write-protected, attach in read-only mode"
FELL_BACK_LINE = "opendot-stage1: ubi0 fell back to read-only on a writable partition"


def mutation(label, log=None, status=None, files=None, rehash=True):
    return Mutation(label, log, status, files, rehash)


def first_index(lines, pattern):
    for index, line in enumerate(lines):
        if re.search(pattern, check_log.body(line)):
            return index
    raise SystemExit(f"check_log_test: seed log has no line matching {pattern}")


def truncate_before(pattern):
    return lambda lines: lines[:first_index(lines, pattern)]


def drop_line(pattern):
    return lambda lines: [line for index, line in enumerate(lines) if index != first_index(lines, pattern)]


def replace_in_line(pattern, old, new):
    def edit(lines):
        index = first_index(lines, pattern)
        return lines[:index] + [lines[index].replace(old, new, 1)] + lines[index + 1:]
    return edit


def insert_after(pattern, text):
    def edit(lines):
        index = first_index(lines, pattern)
        return lines[:index + 1] + [f"[   1.000000] {text}"] + lines[index + 1:]
    return edit


def move_after(pattern, anchor):
    def edit(lines):
        index = first_index(lines, pattern)
        moved = lines[index]
        rest = lines[:index] + lines[index + 1:]
        position = first_index(rest, anchor)
        return rest[:position + 1] + [moved] + rest[position + 1:]
    return edit


def append_line(text):
    return lambda lines: lines + [text]


def set_status(**changes):
    def edit(status):
        status.update(changes)
        return status
    return edit


def corrupt_status(key):
    def edit(status):
        status[key] = flip_first_hex(status.get(key) or "0" * 64)
        return status
    return edit


def drop_status(key):
    def edit(status):
        status.pop(key, None)
        return status
    return edit


def shift_times(seconds):
    def edit(status):
        status["started"] -= seconds
        status["finished"] -= seconds
        return status
    return edit


def append_to_file(name, text):
    def edit(directory):
        with open(os.path.join(directory, name), "a") as handle:
            handle.write(text)
    return edit


def remove_file(name):
    return lambda directory: os.remove(os.path.join(directory, name))


def flip_first_hex(digest):
    return ("0" if digest[0] != "0" else "1") + digest[1:]


def evidence_mutations(scenario, expected):
    other = next(name for name in lab.FLASH_LAYOUTS if name != scenario.flash)
    keys = (
        ("kernel_sha256", "lab kernel"), ("flash_sha256_after", "flash image after the run"), ("initramfs_sha256", "initramfs"), ("flash_sha256", "flash image"),
        ("base_dts_sha256", "base device tree"), ("dts_sha256", "generated device tree source"),
        ("dtb_sha256", "generated device tree blob"),
    )
    variants = expected.provenance["lab_kernels"]
    wrong_variant = next(name for name in lab.KERNEL_VARIANTS if name != scenario.kernel)
    return [mutation(f"wrong {label} hash in the status", status=corrupt_status(key)) for key, label in keys] + [
        mutation("no kernel hash in the status", status=drop_status("kernel_sha256")),
        mutation(f"the hash of the {wrong_variant} kernel in the status", status=set_status(kernel_sha256=variants[wrong_variant]["sha256"])),
        mutation("no flash hash after the run in the status", status=drop_status("flash_sha256_after")),
        mutation("a flash attached the wrong way", status=set_status(flash_access="readonly" if scenario.ubi == "rw" else "snapshot")),
        mutation("no flash access in the status", status=drop_status("flash_access")),
        mutation("the hash of another flash image in the status", status=set_status(flash_sha256=expected.flash(other)[0])),
        mutation("lab.dts edited after the run", files=append_to_file("lab.dts", "x")),
        mutation("lab.dtb edited after the run", files=append_to_file("lab.dtb", "x")),
        mutation("lab.dts not kept", files=remove_file("lab.dts")),
        mutation("lab.dtb not kept", files=remove_file("lab.dtb")),
    ]


def common_mutations():
    return [
        mutation("kernel panic", insert_after(r"^Run /init as init process$", "Kernel panic - not syncing: lab")),
        mutation("another run's nonce", replace_in_line("^Kernel command line: ", f"{lab.RUN_KEY}=", f"{lab.RUN_KEY}=0")),
        mutation("log edited after the run", append_line("tampered"), rehash=False),
        mutation("log from before this matrix run", status=shift_times(10 ** 6)),
        mutation("VM timeout", status=set_status(outcome="timeout")),
    ]


def boot_mutations(scenario, info):
    other = "b" if scenario.slot == "a" else "a"
    sha = info["sqfs_sha256"]
    return [
        mutation("log missing its beginning", lambda lines: lines[5:]),
        mutation("log cut before the manifest match", truncate_before("matches the system manifest")),
        mutation("log cut before the new root starts", truncate_before(r"^Saving \d+ bits")),
        mutation("no syslogd evidence", drop_line(r"^Starting syslogd: OK$")),
        mutation("no seed evidence", drop_line(r"^Saving \d+ bits")),
        mutation("wrong slot in the booting line", replace_in_line(BOOTING, f"system_{scenario.slot}", f"system_{other}")),
        mutation("wrong slot in the match line", replace_in_line("matches the system manifest", f"system_{scenario.slot}", f"system_{other}")),
        mutation("wrong hash in the match line", replace_in_line("matches the system manifest", sha, flip_first_hex(sha))),
        mutation("no init start", drop_line(r"^Run /init as init process$")),
        mutation("BUG line", insert_after(r"^Run /init as init process$", "BUG: lab")),
        mutation("a reset after a good boot", append_line("[  10.000000] sysrq: Resetting")),
        mutation("VM exited by itself", status=set_status(outcome="exited", exit_status=0)),
        mutation("incomplete status", status=set_status(complete=False)),
    ]


def other_guard(scenario):
    return "cache" if scenario.guard != "cache" else "none"


def swapped_userdata(text):
    return text.removesuffix(lab.USERDATA_SUFFIX) if text.endswith(lab.USERDATA_SUFFIX) else text + lab.USERDATA_SUFFIX


def guard_mutations(scenario):
    guard = check_log.GUARD_ANY
    return [
        mutation("no write guard line", drop_line(guard)),
        mutation("another guard text", replace_in_line(guard, scenario.guard, other_guard(scenario))),
        mutation("the guard text of the other userdata build", replace_in_line(guard, scenario.guard, swapped_userdata(scenario.guard))),
        mutation("an empty guard text", replace_in_line(guard, scenario.guard, "")),
        mutation("the write guard line twice", lambda lines: insert_after(guard, lines[first_index(lines, guard)].split("] ", 1)[-1])(lines)),
        mutation("the write guard line only after the UBI attach", move_after(guard, ATTACH)),
        mutation("the write-protected line in a writable boot", insert_after(guard, WRITE_PROTECTED_LINE)),
        mutation("stage1's fallback line in a writable boot", insert_after(ATTACH, FELL_BACK_LINE)),
        mutation("a UBI error in a writable boot", insert_after(ATTACH, "ubi0 error: ubi_io_write: error -30")),
        mutation("a UBI warning in a writable boot", insert_after(ATTACH, "ubi0 warning: ubi_io_write: lab")),
        mutation("a UBI switch to read-only mode", insert_after(ATTACH, "ubi0: switching to read-only mode")),
    ]


def kernel_guard_mutations(scenario):
    other = "none" if lab.kernel_policy(scenario) != "none" else "cache"
    return [
        mutation("no kernel guard line", drop_line(KERNEL_GUARD)),
        mutation("another policy in the kernel guard line", replace_in_line(KERNEL_GUARD, lab.kernel_policy(scenario), other)),
        mutation("the kernel policy of the other userdata build", replace_in_line(KERNEL_GUARD, lab.kernel_policy(scenario), swapped_userdata(lab.kernel_policy(scenario)))),
        mutation("the kernel guard line twice", insert_after(KERNEL_GUARD, "ubi: opendot guard: writable volumes: " + lab.kernel_policy(scenario))),
    ]


def unguarded_kernel_mutations():
    return [mutation("a kernel guard line from an unguarded kernel", insert_after(r"^Run /init as init process$", "ubi: opendot guard: writable volumes: none"))]


def read_only_boot_mutations(scenario):
    return [
        mutation("no write-protected line in the read-only boot", drop_line(check_log.WRITE_PROTECTED)),
        mutation("a write guard line before the attach of the read-only boot", insert_after(r"^opendot-stage1: booting ", "opendot-stage1: mtd1 is writable; the write guard allows: cache")),
        mutation("a write guard line after the attach of the read-only boot", insert_after(ATTACH, "opendot-stage1: mtd1 is writable; the write guard allows: " + lab.kernel_policy(scenario))),
        mutation("the write-protected line only after the UBI attach", move_after(check_log.WRITE_PROTECTED, ATTACH)),
    ]


def userdata_mutations():
    return [
        mutation("userdata mounted read-write", replace_in_line(USERDATA_MOUNT, "R/O mode", "R/W mode")),
        mutation("an extra read-write userdata mount", insert_after(USERDATA_MOUNT, 'UBIFS (ubi0:2): UBIFS: mounted UBI device 0, volume 2, name "userdata", R/W mode')),
        mutation("no userdata mount", drop_line(USERDATA_MOUNT)),
    ]


def unattached_reject_mutations(scenario):
    return [
        mutation("a write guard line before the rejection", insert_after(r"^Run /init as init process$", "opendot-stage1: mtd1 is writable; the write guard allows: " + lab.kernel_policy(scenario))),
        mutation("a UBI attach before the rejection", insert_after(r"^Run /init as init process$", "ubi0: attached mtd1 (name \"ubi0\", size 60 MiB)")),
    ]


def reject_mutations(scenario):
    message = scenario.expect[len(lab.RESET_PREFIX):]
    return [
        mutation("no sysrq Resetting", drop_line(r"^sysrq: Resetting$")),
        mutation("log cut before the rejection", truncate_before("; resetting$")),
        mutation("another rejection message", replace_in_line("; resetting$", message, "something else")),
        mutation("a manifest match before the reset", insert_after(r"; resetting$", "opendot-stage1: system_a matches the system manifest, SHA-256 0")),
        mutation("sysrq b did not reset the board", insert_after(r"; resetting$", "opendot-stage1: sysrq b did not reset the board, ending init to panic the kernel")),
        mutation("new root output after the rejection", append_line("Starting syslogd: OK")),
        mutation("VM exit status 1", status=set_status(exit_status=1)),
        mutation("VM killed by the harness", status=set_status(outcome="stop_pattern", exit_status=None)),
    ]


def system_reject_mutations(scenario, info):
    slot = f"system_{scenario.slot}"
    other = "system_b" if scenario.slot == "a" else "system_a"
    size = str(info["sqfs_bytes"])
    return [
        mutation("no booting line before the rejection", drop_line(BOOTING)),
        mutation("the other slot in the booting line", replace_in_line(BOOTING, slot, other)),
        mutation("no checking line before the rejection", drop_line(CHECKING)),
        mutation("a wrong length in the checking line", replace_in_line(CHECKING, size, str(int(size) + 4096))),
        mutation("a length of zero in the checking line", replace_in_line(CHECKING, size, "0")),
        mutation("the other slot in the checking line", replace_in_line(CHECKING, slot, other)),
        mutation("the checking line only after the reset message", move_after(CHECKING, "; resetting$")),
        mutation("the booting line only after the checking line", move_after(BOOTING, CHECKING)),
    ]


def write_run(directory, seed, lines, status, rehash):
    os.makedirs(directory)
    text = "".join(line + "\n" for line in lines)
    if rehash:
        status["serial_sha256"] = hashlib.sha256(text.encode()).hexdigest()
        status["serial_lines"] = len(lines)
    with open(os.path.join(directory, "serial.log"), "w", encoding="utf-8", newline="") as handle:
        handle.write(text)
    with open(os.path.join(directory, "status.json"), "w", encoding="utf-8") as handle:
        json.dump(status, handle)
    for name in ("lab.dts", "lab.dtb"):
        shutil.copyfile(os.path.join(seed, name), os.path.join(directory, name))


def load_seed(run_dir):
    with open(os.path.join(run_dir, "serial.log"), encoding="utf-8", newline="") as handle:
        lines = handle.read().split("\n")[:-1]
    with open(os.path.join(run_dir, "status.json"), encoding="utf-8") as handle:
        return lines, json.load(handle)


def exercise(seed, mutations, scenario, expected, work):
    lines, status = load_seed(seed)
    failures = 0
    unchanged = check_log.check_run(seed, scenario, expected)
    print(f"{'PASS' if not unchanged else 'FAIL'} {scenario.name}: the unmodified seed is accepted")
    for problem in unchanged:
        print(f"  - {problem}")
    failures += bool(unchanged)
    for index, change in enumerate(mutations):
        directory = os.path.join(work, f"{scenario.name}-{index}")
        new_status = (change.status or (lambda value: value))(json.loads(json.dumps(status)))
        new_lines = change.log(list(lines)) if change.log else list(lines)
        write_run(directory, seed, new_lines, new_status, change.rehash)
        if change.files:
            change.files(directory)
        problems = check_log.check_run(directory, scenario, expected)
        print(f"{'PASS' if problems else 'FAIL'} {scenario.name}: {change.label} is rejected")
        failures += not problems
    return failures


def copy_harness(destination):
    os.makedirs(destination)
    for name in os.listdir(HERE):
        if name.endswith(lab.HARNESS_SUFFIXES) and os.path.isfile(os.path.join(HERE, name)):
            shutil.copy2(os.path.join(HERE, name), os.path.join(destination, name))
    return destination


def harness_cases(work, provenance):
    counter = iter(range(1000))

    def fresh():
        return copy_harness(os.path.join(work, f"harness-{next(counter)}"))

    def modified(name):
        root = fresh()
        with open(os.path.join(root, name), "a") as handle:
            handle.write("x")
        return root

    def with_generated_files():
        root = fresh()
        os.makedirs(os.path.join(root, "__pycache__"))
        for name in ("__pycache__/check_log.cpython-312.pyc", "lab.cpython-312.pyc", "README.md"):
            with open(os.path.join(root, name), "w") as handle:
                handle.write("generated")
        return root

    def without(name):
        root = fresh()
        os.remove(os.path.join(root, name))
        return root

    def with_extra_file():
        root = fresh()
        with open(os.path.join(root, "extra.py"), "w") as handle:
            handle.write("x = 1\n")
        return root

    wrong = {"harness": {**provenance["harness"], "check_log.py": flip_first_hex(provenance["harness"]["check_log.py"])}}
    yield "an unmodified copy of the harness", fresh(), provenance, True
    yield "a copy with generated files and a README", with_generated_files(), provenance, True
    for name in ("check_log.py", "check_log_test.py", "lab_test.py", "run-matrix.sh", "scenarios.tsv"):
        yield f"{name} changed after the inputs were verified", modified(name), provenance, False
    yield "lib.sh removed", without("lib.sh"), provenance, False
    yield "an extra script added", with_extra_file(), provenance, False
    yield "a wrong hash recorded for check_log.py", fresh(), wrong, False


def cli_cases(args, seed_name, work):
    def check(runs, *extra):
        result = subprocess.run(
            [sys.executable, "-I", os.path.join(HERE, "check_log.py"), "--scenarios", args.scenarios, "--runs", runs,
             "--inputs", args.inputs, "--nonces", args.nonces, "--flash", args.flash, "--dtb", args.dtb,
             "--not-before", str(args.not_before), *(["--guard-userdata"] if args.guard_userdata else []), *extra],
            capture_output=True, text=True, stdin=subprocess.DEVNULL, timeout=300)
        return result.returncode, result.stdout, result.stderr

    code, out, err = check(args.runs, "--only", seed_name)
    yield "--only on a passing run is partial", code == lab.EXIT_PARTIAL and "PARTIAL" in out and "of 1 selected scenarios passed" in out
    code, out, err = check(args.runs, "--only", "no-such-scenario")
    yield "--only with an unknown name fails", code == lab.EXIT_FAIL and "no scenario named" in err
    code, out, err = check(args.runs)
    count = len(lab.load_scenarios(args.scenarios, args.guard_userdata))
    yield "the full matrix passes only with every scenario", code == lab.EXIT_PASS and out.splitlines()[-1] == f"{count} of {count} scenarios passed" and "PARTIAL" not in out
    copied = os.path.join(work, "cli-runs")
    os.makedirs(copied)
    shutil.copytree(os.path.join(args.runs, seed_name), os.path.join(copied, seed_name))
    code, out, err = check(copied)
    yield "a run directory holding one scenario fails the full matrix", code == lab.EXIT_FAIL and out.splitlines()[-1:] == [f"1 of {count} scenarios passed"] and "PARTIAL" not in out
    with open(os.path.join(copied, seed_name, "serial.log"), "a") as handle:
        handle.write("tampered\n")
    code, out, err = check(copied, "--only", seed_name)
    yield "--only on a tampered copy fails and is not partial", code == lab.EXIT_FAIL and "PARTIAL" not in out and "0 of 1 selected scenarios passed" in out


def layout_cases(expected, flash_dir):
    images = {name: expected.load_flash(name) for name in lab.FLASH_LAYOUTS}
    records = {}
    for name in lab.FLASH_LAYOUTS:
        with open(os.path.join(flash_dir, f"{name}.img.json")) as handle:
            records[name] = json.load(handle)
    flash_a, flash_b, flash_c = lab.FLASH_LAYOUTS
    tables = {name: flash_layout.leb_table(image) for name, image in images.items()}
    ids = flash_layout.volume_ids(images[flash_a], tables[flash_a])

    def edited(name, offset, change):
        image = bytearray(images[name])
        image[offset] = change(image[offset])
        return bytes(image)

    def volume_offset(name, volume, position):
        size = tables[name][(ids[volume], 0)][1]
        return tables[name][(ids[volume], position // size)][0] + position % size

    def verdict(image, label, record):
        return not flash_layout.check_layout(image, label, expected.infos, record)[0]

    for name in lab.FLASH_LAYOUTS:
        yield f"{name} has the layout it is named for", verdict(images[name], name, records[name]), True
    yield "flashA labelled flashB", verdict(images[flash_a], flash_b, records[flash_a]), False
    yield "flashB labelled flashA", verdict(images[flash_b], flash_a, records[flash_b]), False
    yield "flashC labelled flashA", verdict(images[flash_c], flash_a, records[flash_c]), False
    yield "flashA labelled flashC", verdict(images[flash_a], flash_c, records[flash_a]), False
    yield "flashB labelled flashC", verdict(images[flash_b], flash_c, records[flash_b]), False
    image = edited(flash_a, volume_offset(flash_a, "system_a", 1000), lambda value: value ^ 1)
    yield "flashA with a bit of system_a flipped", verdict(image, flash_a, records[flash_a]), False
    image = edited(flash_a, volume_offset(flash_a, "system_b", 1000), lambda value: value ^ 1)
    yield "flashA with a bit of system_b flipped", verdict(image, flash_a, records[flash_a]), False
    image = edited(flash_c, volume_offset(flash_c, "system_a", lab.FLIP_OFFSET + 1), lambda value: value ^ 1)
    yield "flashC with a second bit flipped", verdict(image, flash_c, records[flash_c]), False
    image = edited(flash_a, 0, lambda value: 0)
    yield "flashA with a byte of the reserved region written", verdict(image, flash_a, records[flash_a]), False
    yield "flashA truncated by a byte", verdict(images[flash_a][:-1], flash_a, records[flash_a]), False
    swapped = dict(records[flash_a], system_a_sha256=records[flash_a]["system_b_sha256"])
    yield "flashA with another system hash in its build record", verdict(images[flash_a], flash_a, swapped), False
    flipped = dict(records[flash_a], bit_flipped_in_a_at=lab.FLIP_OFFSET)
    yield "flashA with a flip recorded that was not made", verdict(images[flash_a], flash_a, flipped), False
    unflipped = dict(records[flash_c], bit_flipped_in_a_at=None)
    yield "flashC with no flip recorded", verdict(images[flash_c], flash_c, unflipped), False

    scratch = bytearray(flash_layout.FLASH_BYTES)

    def mutated(name, patches):
        scratch[:] = images[name]
        for offset, data in patches:
            scratch[offset:offset + len(data)] = data
        return scratch

    def not_refused_for(patches, name, text):
        problems = flash_layout.check_layout(mutated(name, patches), name, expected.infos, records[name])[0]
        return not any(text in problem for problem in problems)

    def block_start(name, volume_id, number):
        offset, size = tables[name][(volume_id, number)]
        return offset + size - flash_layout.PEB_BYTES

    def unused_block(name):
        return next(start for start in range(flash_layout.RESERVED_BYTES, flash_layout.FLASH_BYTES, flash_layout.PEB_BYTES)
                    if flash_layout.erased(images[name][start:start + flash_layout.PEB_BYTES]))

    def sealed(fmt, fields):
        head = struct.pack(fmt, *fields[:-1], 0)[:-4]
        return head + struct.pack(">I", flash_layout.ubi_crc(head))

    def header(name, offset, fmt, changes):
        fields = list(struct.unpack(fmt, images[name][offset:offset + struct.calcsize(fmt)]))
        for index, value in changes.items():
            fields[index] = value
        return sealed(fmt, fields)

    def vid_offset(name, start):
        return struct.unpack(flash_layout.EC_FORMAT, images[name][start:start + flash_layout.EC_SIZE])[EC_VID_OFFSET]

    def copied_block(name, source, target, changes=None):
        at = vid_offset(name, source)
        return [(target, images[name][source:source + flash_layout.EC_SIZE]),
                (target + at, header(name, source + at, flash_layout.VID_FORMAT, changes or {}))]

    def table_record(name, record, edit):
        patches = []
        for number in (0, 1):
            start = tables[name][(flash_layout.VTBL_VOL_ID, number)][0] + flash_layout.VTBL_RECORD * record
            raw = bytearray(images[name][start:start + flash_layout.VTBL_RECORD])
            edit(raw)
            raw[-4:] = struct.pack(">I", flash_layout.ubi_crc(bytes(raw[:-4])))
            patches.append((start, bytes(raw)))
        return patches

    def rename(raw):
        raw[VTBL_NAME_OFFSET + len("system_")] = ord("x")

    def table_flip(name, record, position):
        offsets = [tables[name][(flash_layout.VTBL_VOL_ID, number)][0] + flash_layout.VTBL_RECORD * record + position for number in (0, 1)]
        return [(offset, bytes([images[name][offset] ^ 1])) for offset in offsets]

    source = block_start(flash_a, ids["system_a"], 3)
    free = unused_block(flash_a)
    yield "flashA with a volume block stored twice", not_refused_for(copied_block(flash_a, source, free), flash_a, "stored twice"), False
    yield "flashA with a newer copy of a volume block", not_refused_for(copied_block(flash_a, source, free, {VID_SQNUM: 1}), flash_a, "stored twice"), False
    for number in (flash_layout.PEB_COUNT, 0x7FFFFFFF):
        yield f"flashA with logical block {number}", not_refused_for(copied_block(flash_a, source, free, {VID_LNUM: number}), flash_a, "beyond the flash"), False
    short = flash_layout.PEB_BYTES - flash_layout.VTBL_RECORD
    patches = []
    for number in (0, 1):
        start = block_start(flash_a, flash_layout.VTBL_VOL_ID, number)
        patches.append((start, header(flash_a, start, flash_layout.EC_FORMAT, {EC_DATA_OFFSET: short})))
    yield "flashA with volume table copies shorter than the table", not_refused_for(patches, flash_a, "shorter than the volume table"), False
    yield "flashA with a volume table record edited", not_refused_for(table_flip(flash_a, ids["system_b"], 4), flash_a, "bad CRC"), False
    yield "flashA with an unused volume table record edited", not_refused_for(table_flip(flash_a, 100, 40), flash_a, "bad CRC"), False
    yield "flashA with an erase counter magic flipped", not_refused_for([(source, bytes([images[flash_a][source] ^ 1]))], flash_a, "no erase counter header"), False
    yield "flashA with a write in an unused block", not_refused_for([(free + 1000, b"\x00")], flash_a, "no erase counter header"), False
    magic_at = source + vid_offset(flash_a, source)
    yield "flashA with a volume header magic flipped", not_refused_for([(magic_at, bytes([images[flash_a][magic_at] ^ 1]))], flash_a, "no volume header"), False
    patches = copied_block(flash_a, source, free)[:1] + [(free + 1000, b"\x00")]
    yield "flashA with a write after the erase counter header of an unused block", not_refused_for(patches, flash_a, "no volume header"), False
    patches = table_record(flash_a, ids["system_a"], rename)
    wrong_names = sorted(["system_b", "system_x", "userdata"])
    yield "flashA with system_a renamed in the volume table", not_refused_for(patches, flash_a, f"the volumes are {wrong_names}"), False
    system_a = ids["system_a"]
    patches = [(block_start(flash_c, system_a, number), b"\xff" * flash_layout.PEB_BYTES)
               for volume, number in tables[flash_c] if volume == system_a and number >= 4]
    yield "flashC with a system_a shorter than the flipped byte", not_refused_for(patches, flash_c, "system_a is not the"), False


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
    args = parser.parse_args()
    try:
        return run(args)
    except (ValueError, OSError, KeyError) as error:
        print(f"FAIL {error}", file=sys.stderr)
        return 1


def run(args):
    scenarios = lab.load_scenarios(args.scenarios, args.guard_userdata)
    infos = check_log.load_inputs(args.inputs)
    provenance = check_log.load_provenance(args.inputs)
    expected = check_log.Expected(infos, provenance, check_log.load_nonces(args.nonces), args.not_before, args.flash, args.dtb)
    boots = [scenario for scenario in scenarios if scenario.expect == "boot"]
    boot = next(scenario for scenario in boots if scenario.ubi == "rw")
    read_only_boot = next(scenario for scenario in boots if scenario.ubi == "ro")
    system_rejects = [scenario for scenario in scenarios if scenario.expect.startswith(lab.SYSTEM_REJECT_PREFIX)]
    other_rejects = [scenario for scenario in scenarios if scenario.expect != "boot" and scenario not in system_rejects]
    failures = 0
    with tempfile.TemporaryDirectory() as work:
        plans = [(boot, boot_mutations(boot, infos[boot.snapshot]) + guard_mutations(boot) + userdata_mutations())]
        plans += [(read_only_boot, boot_mutations(read_only_boot, infos[read_only_boot.snapshot]) + read_only_boot_mutations(read_only_boot) + userdata_mutations())]
        plans += [(scenario, reject_mutations(scenario) + system_reject_mutations(scenario, infos[scenario.snapshot]) + guard_mutations(scenario)) for scenario in system_rejects]
        for scenario in other_rejects:
            extra = unattached_reject_mutations(scenario)
            plans += [(scenario, reject_mutations(scenario) + extra)]
        for scenario, mutations in plans:
            mutations = mutations + common_mutations() + evidence_mutations(scenario, expected)
            mutations += kernel_guard_mutations(scenario) if scenario.kernel == "guarded" else unguarded_kernel_mutations()
            failures += exercise(os.path.join(args.runs, scenario.name), mutations, scenario, expected, work)
        for label, root, recorded, accepted in harness_cases(work, provenance):
            problems = check_log.check_harness(root, recorded)
            good = (not problems) == accepted
            print(f"{'PASS' if good else 'FAIL'} harness recheck: {label} is {'accepted' if accepted else 'rejected'}")
            failures += not good
        for label, good in cli_cases(args, boot.name, work):
            print(f"{'PASS' if good else 'FAIL'} checker command line: {label}")
            failures += not good
    for label, good, accepted in layout_cases(expected, args.flash):
        print(f"{'PASS' if good == accepted else 'FAIL'} flash layout: {label} is {'accepted' if accepted else 'rejected'}")
        failures += good != accepted
    print(f"{failures} checker self-test failures")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
