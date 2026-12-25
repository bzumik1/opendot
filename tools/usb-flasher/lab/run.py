#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import runpy
import shutil
import struct
import subprocess
import sys
import time

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
entry = runpy.run_path(str(REPO / "tools/check-ram-audio-fit.py"))["entry"]
RAM = 0x40000000
RAMOOPS, RAMOOPS_SIZE = 0x44410000, 0xE0000
CONSOLE, CONSOLE_SIZE = 0x4449F000, 0x40000
NAND_MEMORY = 1088
PHASE_LIMIT = 2400
AGAIN = 75
PHASES = """prepare provision_early provision_late slot_b cut_cache record_b forward_a uboot_first uboot_cut uboot_second
pair_cut pair_undo pair_again pair_torn pair_back pair_write bench_save raw_add raw_copy raw_break raw_restore raw_first raw_table
rollback_cut rollback_cache rollback_swap rollback_end no_files no_files_end rollback_again
factory_prepare factory_access_cut factory_access_late factory_forward
factory_back_cut factory_loader_b factory_loader_a factory_back factory_undo""".split()
SAVE_BEFORE, RESTORE_BEFORE = "rollback_cache", "rollback_again"


def require(condition, reason):
    if not condition:
        sys.exit(f"lab: FAILED: {reason}")


def archive(init, files):
    parts = [entry(1, 0o100755, "init", init)]
    seen = set()
    for name, data in sorted(files.items()):
        for parent in reversed(Path(name).parents):
            if str(parent) != "." and parent not in seen:
                seen.add(parent)
                parts.append(entry(len(parts) + 1, 0o040700, str(parent)))
        parts.append(entry(len(parts) + 1, 0o100700, name, data))
    parts.append(entry(0, 0, "TRAILER!!!"))
    return b"".join(parts)


def tree(directory, prefix):
    return {f"{prefix}/{path.relative_to(directory)}": path.read_bytes()
            for path in directory.rglob("*") if path.is_file()}


def qemu(memory_file, size, arguments, log, limit):
    command = ["qemu-system-aarch64", "-cpu", "cortex-a55", "-smp", "1", "-m", f"{size}M",
               "-object", f"memory-backend-file,id=ram,size={size}M,mem-path={memory_file},share=on",
               "-nodefaults", "-no-user-config", "-nic", "none", "-display", "none", "-monitor", "none",
               "-no-reboot", *arguments]
    with open(log, "wb") as output:
        try:
            subprocess.run(command, stdin=subprocess.DEVNULL, stdout=output, stderr=subprocess.STDOUT,
                           timeout=limit, check=False)
            return True
        except subprocess.TimeoutExpired:
            return False


def board(work):
    blob = str(work / "virt.dtb")
    subprocess.run(["qemu-system-aarch64", "-M", f"virt,gic-version=3,virtualization=on,dumpdtb={blob}", "-cpu", "cortex-a55",
                    "-m", "512M", "-display", "none"], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    node = f"/reserved-memory/ramoops@{RAMOOPS:x}"

    def put(*arguments):
        subprocess.run(["fdtput", *arguments], check=True)
    put("-p", "-c", blob, node)
    put("-t", "x", blob, "/reserved-memory", "#address-cells", "2")
    put("-t", "x", blob, "/reserved-memory", "#size-cells", "2")
    put(blob, "/reserved-memory", "ranges")
    put(blob, node, "no-map")
    put("-t", "s", blob, node, "compatible", "ramoops")
    put("-t", "x", blob, node, "reg", "0", f"{RAMOOPS:x}", "0", f"{RAMOOPS_SIZE:x}")
    for name, value in (("console-size", 0x40000), ("pmsg-size", 0x10000), ("record-size", 0x1000), ("ftrace-size", 0x1000)):
        put("-t", "x", blob, node, name, f"{value:x}")
    return blob


def real_boot(work, blob, name, extra, limit):
    memory = work / "real.mem"
    memory.unlink(missing_ok=True)
    initrd = work / "real.cpio"
    initrd.write_bytes((work / "parts/overlay.cpio").read_bytes() + extra)
    ended = qemu(memory, 512, ["-M", "virt,gic-version=3,virtualization=on,memory-backend=ram", "-dtb", blob, "-serial", "none",
                               "-kernel", str(work / "parts/Image"), "-initrd", str(initrd)],
                 work / f"{name}.qemu", limit)
    with open(memory, "rb") as file:
        file.seek(CONSOLE - RAM)
        data = file.read(CONSOLE_SIZE)
    memory.unlink()
    magic, start, size = struct.unpack_from("<III", data)
    require(magic == 0x43474244 and size <= CONSOLE_SIZE - 12, f"{name}: no console in RAM")
    text = data[12:12 + size]
    text = (text[start:] + text[:start]).decode("utf-8", "replace").replace("\0", "")
    (work / f"{name}.txt").write_text(text)
    return ended, text


def real(work):
    blob = board(work)
    ended, text = real_boot(work, blob, "real-init", b"", 60)
    require(not ended, "the flasher restarted by itself")
    for line in ("opendot-ramtest: up", "opendot-ramtest: no deadman, the watchdog is fed until a reset",
                 "opendot-ramtest: version Linux version 6.12.120", "opendot-ramtest: cpus online 0 processors 1"):
        require(line in text, f"the flasher did not log: {line}")
    for line in ("deadman reset", "Kernel panic", "Oops", "run ': > /keepalive'"):
        require(line not in text, f"the flasher logged: {line}")
    print("PASSED the flasher's kernel and init start, no deadman, still running after 60 s")
    init = (HERE / "guest-tools.sh").read_bytes()
    for word in ("try-a", "try-b", "bootloader"):
        ended, text = real_boot(work, blob, f"real-{word}", archive(init, {"kit/word": word.encode() + b"\n"}), 120)
        require("KIT TOOLS PASSED" in text and "KIT FAILED" not in text, f"tools, see real-{word}.txt")
        require(ended and text.rstrip().endswith(f"reboot: Restarting system with command '{word}'"),
                f"reboot_arg {word} did not restart with its word")
        print(f"PASSED every tool runs on the flasher's kernel; reboot_arg {word} restarts with '{word}'")


def resume(work, digest):
    new = {"digest": digest, "passed": [], "memory": None}
    try:
        old = json.loads((work / "nand.json").read_text())
        same = old["digest"] == digest and old["passed"] == PHASES[:len(old["passed"])] and (work / old["memory"]).exists()
        return {key: old[key] for key in new} if same and (work / "saved").is_dir() else new
    except (OSError, ValueError, KeyError, TypeError):
        return new


def keep(path, value):
    fresh = path.with_suffix(".new")
    fresh.write_text(json.dumps(value))
    os.replace(fresh, path)


def times(path):
    try:
        return {phase: float(value) for phase, value in json.loads(path.read_text()).items()}
    except (OSError, ValueError, TypeError, AttributeError):
        return {}


def nand(work, sqfs, oracle, budget):
    started = time.monotonic()
    kit, saved = work / "kit", work / "saved"
    shutil.rmtree(kit, ignore_errors=True)
    subprocess.run([HERE / "make_fixtures.py", sqfs, kit], check=True)
    shutil.copy(oracle, kit / "oracle")
    fixtures = tree(kit, "kit")
    init = (HERE / "guest-nand.sh").read_bytes()
    base = b"".join((work / "parts" / name).read_bytes() for name in ("base.cpio", "overlay.cpio"))
    kernel = work / "kernel/out/arch/arm64/boot/Image"
    trial, copy = work / "nand.trial", work / "nand.copy"
    digest = hashlib.sha256(b"".join(hashlib.sha256(part).digest() for part in (
        kernel.read_bytes(), base, archive(init, fixtures), Path(__file__).read_bytes()))).hexdigest()
    state = resume(work, digest)
    passed = state["passed"]
    took = times(work / "nand-times.json")
    if passed:
        print(f"CONTINUES after {passed[-1]}, {len(passed)} of {len(PHASES)} phases passed before with the same files")
    else:
        for path in (*work.glob("nand-*.mem"), trial, copy, work / "nand.json"):
            path.unlink(missing_ok=True)
        shutil.rmtree(saved, ignore_errors=True)
        saved.mkdir()
    first = len(passed)
    for phase in PHASES[first:]:
        begun = time.monotonic()
        expected = took.get(phase, max(took.values(), default=0))
        if budget and len(passed) > first and begun - started + 1.25 * expected + 60 > budget:
            print(f"lab: {len(passed)} of {len(PHASES)} phases passed, the time is used up; run the same command again")
            sys.exit(AGAIN)
        old = work / state["memory"] if passed else None
        if phase == SAVE_BEFORE:
            shutil.copyfile(old, copy)
        trial.unlink(missing_ok=True)
        if old:
            shutil.copyfile(copy if phase == RESTORE_BEFORE else old, trial)
        initrd = work / "nand.cpio"
        initrd.write_bytes(base + archive(init, {**fixtures, **tree(saved, "kit/saved")}))
        log = work / f"nand-{phase}.txt"
        ended = qemu(trial, NAND_MEMORY,
                     ["-M", "virt,gic-version=3,memory-backend=ram", "-serial", "stdio",
                      "-kernel", str(kernel), "-initrd", str(initrd), "-append",
                      f"console=ttyAMA0 loglevel=4 panic=1 mem=512M synthnand.phys=0x60000000 kit.phase={phase}"],
                     log, PHASE_LIMIT)
        text = log.read_text(errors="replace").replace("\r", "")
        log.write_text(text)
        lines = text.splitlines()
        require(ended and lines.count("KIT PHASE PASSED") == 1 and "FAILED:" not in
                "\n".join(line for line in lines if line.startswith("KIT")), f"{phase}, see {log}")
        require("Kernel panic" not in text, f"{phase} panicked")
        name = None
        for line in lines:
            if line == "EXPORT END":
                (saved / name).write_bytes(base64.b64decode("".join(body), validate=True))
                name = None
            elif line.startswith("EXPORT "):
                name, body = line.split()[1], []
            elif name:
                body.append(line)
        counts = [sum(line.startswith(word) for line in lines) for word in ("RUN ", "REFUSE ", "FAIL ", "CUT ")]
        print(f"PASSED {phase}: {counts[0]} commands, {counts[1]} refusals, {counts[2]} expected failures, {counts[3]} power cuts, "
              f"{time.monotonic() - begun:.0f} s", flush=True)
        state["memory"] = f"nand-{phase}.mem"
        os.replace(trial, work / state["memory"])
        passed.append(phase)
        keep(work / "nand.json", state)
        took[phase] = round(time.monotonic() - begun)
        keep(work / "nand-times.json", took)
        if old:
            old.unlink()
    print(f"PASSED all {len(PHASES)} phases")
    for path in (work / state["memory"], copy, work / "nand.json", work / "nand.cpio"):
        path.unlink()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("work", type=Path)
    parser.add_argument("sqfs", type=Path)
    parser.add_argument("oracle", type=Path)
    parser.add_argument("--only", choices=("real", "nand"))
    parser.add_argument("--seconds", type=int, default=0)
    args = parser.parse_args()
    if args.only != "nand":
        real(args.work)
    if args.only != "real":
        nand(args.work, args.sqfs, args.oracle, args.seconds)


if __name__ == "__main__":
    main()
