#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
import argparse
import contextlib
import hashlib
import json
from pathlib import Path
import re
import secrets
import shutil
import signal
import stat
import subprocess
import sys
import time

from make_fixtures import LEB, container, fit, misc, noise, packed, pairs, stage, system, userdata
from make_record import build_id, image, record
from run import archive
from run_transfer import INIT, MEMORY, MIB, NAND_AT, TOOL, Flasher, entry, require
import transfer

HERE = Path(__file__).resolve().parent
PHASES = ("prepare", "cut", "save", "forward", "restore")
SAVED = ("boot_a", "boot_b", "system_a", "system_b", "cache")
LOADERS = ("uboot_a", "uboot_b")
VOLUMES = {"uboot_a": (0, 4), "uboot_b": (1, 4), "tee1": (2, 3), "tee2": (3, 3), "idme_nand": (4, 1), "persist": (5, 20),
           "misc": (6, 1), "boot_a": (7, 53), "boot_b": (8, 53), "system_a": (9, 508), "system_b": (10, 508), "cache": (11, 20),
           "userdata": (12, 791), "mcupm_a": (13, 2), "mcupm_b": (14, 2), "scp_a": (15, 5), "scp_b": (16, 5)}
PINNED = ("tee1", "tee2", "idme_nand", "persist", "misc", "mcupm_a", "mcupm_b", "scp_a", "scp_b")
CUT_AT = 8 * MIB
PIECE = 8 * MIB
MOUNT_DEV = b"mount -t devtmpfs devtmpfs /dev\n"
PREPARE = """#!/bin/sh
export PATH=/usr/sbin:/sbin:/bin LC_ALL=C
mount -t proc proc /proc
mount -t sysfs sysfs /sys
mount -t devtmpfs devtmpfs /dev 2> /dev/null

bad() {
	echo "LAB FAILED: $*"
	busybox poweroff -f
	sleep 60
}

node() {
	for volume in /sys/class/ubi/ubi0_*; do
		[ "$(cat "$volume/name")" != "$1" ] || echo "/dev/${volume##*/}"
	done
}

echo "format cache 11 20 1 0 1 0 -1 2048" > /proc/synthnand || bad format
ubiattach -m 7 -d 0 > /dev/null || bad ubiattach
for name in uboot_a uboot_b misc boot_a boot_b system_a system_b cache; do
	ubiupdatevol "$(node "$name")" "/lab/$name" || bad "writing $name"
	rm "/lab/$name"
done
ubiupdatevol -t "$(node userdata)" || bad "emptying userdata"
busybox mkdir -p /mnt/data
busybox mount -t ubifs ubi0:userdata /mnt/data || bad "formatting userdata"
busybox tar -xpf /lab/userdata.tar -C /mnt/data || bad "filling userdata"
busybox umount /mnt/data || bad "unmounting userdata"
for name in """ + " ".join(PINNED) + """; do
	echo "LAB SUM $name $(busybox sha256sum < "$(node "$name")" | busybox cut -c1-64)"
done
ubidetach -d 0 || bad ubidetach
busybox sync
echo "LAB PREPARED"
busybox poweroff -f
sleep 60
"""


class Virtio(Flasher):
    image = None

    def __enter__(self):
        memory, initrd = self.work / "ram", self.work / "initrd"
        wait = MOUNT_DEV + b"until [ -c /dev/hvc0 ]; do busybox sleep 1; done\n"
        init = INIT.replace(MOUNT_DEV, wait).replace(b"ttyAMA0", b"hvc0")
        own = entry(1, 0o100755, "lab-init", init) + entry(0, 0, "TRAILER!!!")
        initrd.write_bytes(b"".join((self.lab / "parts" / name).read_bytes() for name in ("base.cpio", "overlay.cpio")) + own)
        self.log = open(self.work / "qemu.log", "w+", encoding="utf-8")
        self.process = subprocess.Popen(
            ["qemu-system-aarch64", "-M", "virt,gic-version=3,memory-backend=ram", "-cpu", "cortex-a55", "-smp", "1", "-m", f"{MEMORY}M",
             "-object", f"memory-backend-file,id=ram,size={MEMORY}M,mem-path={memory},share=on",
             "-nodefaults", "-no-user-config", "-nic", "none", "-display", "none", "-monitor", "none", "-no-reboot", "-serial", "null",
             "-device", "virtio-serial-device,max_ports=1", "-chardev", "pty,id=link", "-device", "virtconsole,chardev=link",
             "-kernel", str(self.image), "-initrd", str(initrd), "-append",
             "loglevel=1 panic=1 mem=512M synthnand.phys=0x60000000 rdinit=/lab-init"],
            stdin=subprocess.DEVNULL, stdout=self.log, stderr=subprocess.STDOUT)
        for _ in range(100):
            self.log.seek(0)
            found = re.search(r"redirected to (/dev/\S+)", self.log.read())
            if found:
                self.port = found[1]
                return self
            time.sleep(0.1)
        self.__exit__()
        sys.exit("lab: FAILED: QEMU gave no serial port")


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def flasher_for(lab, work):
    return Virtio(lab, work) if Virtio.image else Flasher(lab, work)


def original():
    zero = {"a": bytes(8), "b": bytes(8)}
    loader = packed(container("uboot-old"))
    return {
        "uboot_a": loader, "uboot_b": loader, "misc": misc(),
        "boot_a": fit("fit-old", 5697536), "boot_b": fit("save-boot-b", 6000000),
        "system_a": system("save-system-a", VOLUMES["system_a"][1] * LEB),
        "system_b": system("system-old-b", 3 * LEB + 4096),
        "cache": image(record(7, "a", "ab", zero)) + noise("cache", 18 * LEB),
    }


def changed():
    files = {
        "boot_a": fit("fit-a", 6100000), "boot_b": fit("fit-b", 6200001),
        "system_a": system("save-new-a", 7 * LEB + 4096), "system_b": system("system-b", 9 * LEB + 8192),
    }
    ids = {slot: build_id(files[f"system_{slot}"]) for slot in "ab"}
    files["record_b"] = image(record(8, "b", "b", {"b": ids["b"]}))
    files["record_ab"] = image(record(10, "b", "ab", ids))
    loaders = pairs()
    files.update({"pair-a": loaders["pair-a"], "pair-b": loaders["pair-b"]})
    return files


def full(name, data):
    return data.ljust(VOLUMES[name][1] * LEB, b"\xff")


def listing(folder):
    return {str(path.relative_to(folder)): (path.stat().st_size, path.stat().st_mtime_ns)
            for path in sorted(folder.rglob("*")) if path.is_file()}


def nand_digest(work):
    found = hashlib.sha256()
    with open(work / "ram", "rb") as file:
        file.seek(NAND_AT * MIB)
        for block in iter(lambda: file.read(MIB), b""):
            found.update(block)
    return found.hexdigest()


@contextlib.contextmanager
def console(port):
    echo = transfer.Echo(port)
    echo.connect()
    try:
        yield echo
    finally:
        echo.close()


def run(echo, command, timeout=900, status=0, show=False):
    mark = secrets.token_hex(4)
    echo.type(f"{command} 2>&1;echo LAB''{mark}.$?.")
    deadline, lines = time.monotonic() + timeout, []
    while True:
        line = echo.line.next(deadline)
        text, found, code = line.partition(f"LAB{mark}.")
        if "LAB''" not in line:
            lines.append(text if found else line)
        if found:
            break
    output = "\n".join(line for line in lines if line)
    if show:
        print(f"RUN {command}\n{output}", flush=True)
    require(code == f"{status}.", f"'{command}' returned {code} instead of {status}:\n{output}")
    return output


def counters(echo):
    return {name: int(value) for name, value in
            re.findall(r"^(overwrites|log|ec|vid|data|erase|read) (\d+)$", run(echo, "busybox cat /proc/synthnand"), re.M)}


def settle(echo):
    for _ in range(30):
        run(echo, "echo logreset >/proc/synthnand")
        time.sleep(3)
        state = counters(echo)
        if not state["log"]:
            run(echo, "echo logreset >/proc/synthnand")
            return state
    require(False, "the NAND does not come to rest")


def volume_hash(echo, name):
    return run(echo, f"busybox sha256sum /dev/ubi0_{VOLUMES[name][0]}").split()[0]


def kit_file(flasher, path, name):
    flasher.tool("put", path, name)
    return f"/run/kit/{name}"


def put_in_pieces(flasher, path, work):
    folder, name, target = work / "pieces", f"{path.stem}.pieces", f"/run/kit/{path.name}"
    shutil.rmtree(folder, ignore_errors=True)
    folder.mkdir()
    with open(path, "rb") as file:
        for number, block in enumerate(iter(lambda: file.read(PIECE), b"")):
            (folder / f"{number:02d}").write_bytes(block)
    flasher.tool("put", folder, name)
    shutil.rmtree(folder)
    with console(flasher.port) as echo:
        run(echo, f"for p in /run/kit/{name}/*;do busybox cat $p >>{target}&&busybox rm $p||break;done")
        run(echo, f'[ -z "$(busybox ls /run/kit/{name})" ]&&busybox rm -r /run/kit/{name}')
    return target


def begin_save(port, folder, log):
    with open(log, "wb") as output:
        return subprocess.Popen([sys.executable, "-B", TOOL, "--port", port, "save", folder], stdout=output,
                                stderr=subprocess.STDOUT, preexec_fn=lambda: signal.signal(signal.SIGINT, signal.SIG_DFL))


def wait_for_part(process, part, log):
    deadline = time.monotonic() + 900
    while not (part.exists() and part.stat().st_size >= CUT_AT):
        require(process.poll() is None, f"save ended before {part.name} had {CUT_AT} bytes:\n{log.read_text(errors='replace')}")
        require(time.monotonic() < deadline, f"{part.name} did not reach {CUT_AT} bytes")
        time.sleep(0.2)


def prepare(lab, work):
    for name in ("cut", "volumes", "bench", "forward"):
        shutil.rmtree(work / name, ignore_errors=True)
    for name in ("opendot.tar", "record-old-a"):
        (work / name).unlink(missing_ok=True)
    memory = work / "ram"
    memory.unlink(missing_ok=True)
    with open(memory, "wb") as file:
        file.truncate(MEMORY * MIB)
    userdata(work / "userdata.tar")
    files = {f"lab/{name}": data for name, data in original().items()}
    files["lab/userdata.tar"] = (work / "userdata.tar").read_bytes()
    initrd = work / "initrd"
    initrd.write_bytes(b"".join((lab / "parts" / name).read_bytes() for name in ("base.cpio", "overlay.cpio")) +
                       archive(PREPARE.encode(), files))
    done = subprocess.run(
        ["qemu-system-aarch64", "-M", "virt,gic-version=3,memory-backend=ram", "-cpu", "cortex-a55", "-smp", "1", "-m", f"{MEMORY}M",
         "-object", f"memory-backend-file,id=ram,size={MEMORY}M,mem-path={memory},share=on",
         "-nodefaults", "-no-user-config", "-nic", "none", "-display", "none", "-monitor", "none", "-no-reboot", "-serial", "stdio",
         "-kernel", str(lab / "kernel/out/arch/arm64/boot/Image"), "-initrd", str(initrd), "-append",
         "console=ttyAMA0 loglevel=4 panic=1 mem=512M synthnand.phys=0x60000000"],
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=1100, check=False)
    text = done.stdout.decode("utf-8", "replace").replace("\r", "")
    (work / "prepare.txt").write_text(text)
    require("\nLAB PREPARED\n" in text and "LAB FAILED" not in text, f"prepare, see {work / 'prepare.txt'}")
    pinned = dict(re.findall(r"^LAB SUM (\S+) ([0-9a-f]{64})$", text, re.M))
    require(set(pinned) == set(PINNED), "prepare did not report every pinned volume")
    (work / "pinned.json").write_text(json.dumps(pinned))


def cut(lab, work, unit):
    folder, log = work / "cut", work / "cut.txt"
    shutil.rmtree(folder, ignore_errors=True)
    with flasher_for(lab, work) as flasher:
        print(flasher.tool("check"), end="")
        with console(flasher.port) as echo:
            run(echo, f"opendot-flash attach {unit}", show=False)
        process = begin_save(flasher.port, folder, log)
        try:
            wait_for_part(process, folder / "system_a.bin.part", log)
            flasher.process.kill()
            flasher.process.wait()
            process.wait(timeout=600)
        finally:
            process.kill()
    text = log.read_text(errors="replace")
    print(text[-1500:])
    require(process.returncode not in (0, None), "save did not fail when the Echo was gone")
    require(not (folder / "SHA256SUMS").exists(), "the cut save looks finished")
    print(f"PASSED the Echo was cut in the middle of the save, {sorted(listing(folder))}")


def save(lab, work, unit):
    folder, log, earlier = work / "volumes", work / "save.txt", work / "cut"
    for name in ("volumes", "bench"):
        shutil.rmtree(work / name, ignore_errors=True)
    with flasher_for(lab, work) as flasher:
        print(flasher.tool("check"), end="")
        with console(flasher.port) as echo:
            run(echo, f"opendot-flash attach {unit}", show=True)
            run(echo, "opendot-flash status", show=True)
        kept = listing(earlier)
        refused = subprocess.run([sys.executable, "-B", TOOL, "--port", flasher.port, "save", earlier],
                                 stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, check=False)
        print(refused.stdout, end="")
        require(refused.returncode == 1 and "from an earlier start of the Echo" in refused.stdout,
                "the folder of the earlier start was not refused")
        require(listing(earlier) == kept, "the refused folder changed")
        print("PASSED save refuses the folder of the earlier start")
        with console(flasher.port) as echo:
            start = settle(echo)
        before = nand_digest(work)
        process = begin_save(flasher.port, folder, log)
        try:
            wait_for_part(process, folder / "system_a.bin.part", log)
            process.send_signal(signal.SIGINT)
            process.wait(timeout=600)
        finally:
            process.kill()
        require(process.returncode == 130, f"the interrupted save returned {process.returncode}:\n{log.read_text(errors='replace')}")
        print("PASSED save was interrupted with Ctrl-C")
        output = flasher.tool("save", folder)
        print(output, end="")
        require("continuing at " in output, "the second run did not continue")
        with console(flasher.port) as echo:
            end = counters(echo)
            entries = int(run(echo, "busybox wc -l </proc/synthnand_log").strip())
        after = nand_digest(work)
        print(f"since the reset before the first save: {end}, {entries} lines in /proc/synthnand_log")
        require(entries == 0 and not any(end[name] for name in ("log", "ec", "vid", "data", "erase")), "the save wrote to the NAND")
        require(end["overwrites"] == start["overwrites"] and end["read"] > 0, "the counters of the synthetic NAND do not fit")
        require(before == after, "the NAND changed during the save")
        print(f"PASSED no data write, VID write, EC write or erase during the save, the NAND is bit for bit the same {after}")
        with console(flasher.port) as echo:
            run(echo, "opendot-flash bench save /run/bench", show=True)
        print(flasher.tool("get", "/run/bench", work / "bench"), end="")
        with console(flasher.port) as echo:
            run(echo, "opendot-flash detach", show=True)
    files, sums = original(), ""
    require(stat.S_IMODE(folder.stat().st_mode) == 0o700, "the folder is not private")
    for name in (*SAVED, *LOADERS):
        path = folder / f"{name}.bin"
        expected = full(name, files[name])
        require(path.read_bytes() == expected, f"{name} differs from what the fixture put there")
        require(stat.S_IMODE(path.stat().st_mode) == 0o600, f"{name}.bin is not private")
        sums += f"{sha256(expected)}  {name}.bin\n"
        print(f"SAME {name} {len(expected)} {sha256(expected)}")
    labelled = f"{transfer.UNIT_LABEL} {unit}".encode()
    require((folder / "unit").read_text() == f"{sha256(labelled)}\n", "the unit file does not name this unit")
    sums += f"{sha256((folder / 'unit').read_bytes())}  unit\n"
    require((folder / "SHA256SUMS").read_text() == sums, "SHA256SUMS differs")
    subprocess.run(["sha256sum", "-c", "SHA256SUMS"], cwd=folder, check=True)
    for path in folder.iterdir():
        if path.stat().st_size < MIB:
            require(unit.encode() not in path.read_bytes(), f"{path.name} holds the unit fingerprint")
    require(unit not in output and unit not in log.read_text(errors="replace"), "save printed the unit fingerprint")
    for name in ("uboot_a", "uboot_b", "misc"):
        require((work / "bench" / name).read_bytes() == full(name, files[name]), f"bench/{name} differs")
    print("PASSED the saved files and the bench state hold what the fixture put there")


def forward(lab, work, unit):
    source = work / "forward"
    shutil.rmtree(source, ignore_errors=True)
    source.mkdir()
    files = changed()
    for name, data in files.items():
        (source / name).write_bytes(data)
    stage(source / "stage")
    (work / "opendot.tar").unlink(missing_ok=True)
    with flasher_for(lab, work) as flasher:
        with console(flasher.port) as echo:
            run(echo, f"opendot-flash attach {unit}", show=True)
            settle(echo)
        for turn, (volume, name) in enumerate((("system_b", "system_b"), ("boot_b", "boot_b"), ("cache", "record_b"),
                                               ("system_a", "system_a"), ("boot_a", "boot_a"), ("cache", "record_ab"))):
            target = kit_file(flasher, source / name, name)
            with console(flasher.port) as echo:
                run(echo, f"opendot-flash write {volume} {target} {sha256(files[name])}", show=True)
                if not turn:
                    state = counters(echo)
                    require(state["log"] and state["data"] and state["vid"], "the log does not see a write")
                    print(f"PASSED the log sees a write: {state}")
                run(echo, f"busybox rm {target}")
        targets = [kit_file(flasher, source / name, name) for name in ("pair-a", "pair-b")]
        flasher.tool("put", source / "stage", "stage")
        with console(flasher.port) as echo:
            run(echo, f"opendot-flash write-pair {targets[0]} {sha256(files['pair-a'])} {targets[1]} {sha256(files['pair-b'])}",
                show=True)
            run(echo, "opendot-flash provision /run/kit/stage /run/opendot.tar", show=True)
        flasher.tool("get", "/run/opendot.tar", work / "opendot.tar")
        with console(flasher.port) as echo:
            new = {"uboot_a": files["pair-a"], "uboot_b": files["pair-b"], "cache": files["record_ab"],
                   **{name: files[name] for name in SAVED if name != "cache"}}
            before = original()
            for name, data in new.items():
                require(volume_hash(echo, name) == sha256(full(name, data)) != sha256(full(name, before[name])),
                        f"{name} does not hold the new content")
            run(echo, "opendot-flash detach", show=True)
    print("PASSED all five volumes and both loaders now hold other contents")


def restore(lab, work, unit):
    saved, bench, record_file = work / "volumes", work / "bench", work / "record-old-a"
    sums = dict(reversed(line.split("  ")) for line in (saved / "SHA256SUMS").read_text().splitlines())
    loaders = dict(reversed(line.split("  ")) for line in (bench / "SHA256SUMS").read_text().splitlines())
    files = original()
    record_file.unlink(missing_ok=True)
    subprocess.run([sys.executable, "-B", HERE.parent / "make_record.py", "--seq", "100", "--active", "a",
                    "--system-a", saved / "system_a.bin", record_file], check=True)
    require(record_file.read_bytes() == image(record(100, "a", "a", {"a": build_id(files["system_a"])})),
            "the record made from the saved system_a names another build")
    tar = work / "opendot.tar"
    steps = [("uboot_a", bench / "uboot_a", loaders["uboot_a"]), ("uboot_b", bench / "uboot_b", loaders["uboot_b"]),
             ("system_a", saved / "system_a.bin", sums["system_a.bin"]), ("boot_a", saved / "boot_a.bin", sums["boot_a.bin"]),
             ("cache", record_file, sha256(record_file.read_bytes())),
             ("system_b", saved / "system_b.bin", sums["system_b.bin"]), ("boot_b", saved / "boot_b.bin", sums["boot_b.bin"]),
             ("cache", saved / "cache.bin", sums["cache.bin"]), ("userdata", tar, sha256(tar.read_bytes()))]
    with flasher_for(lab, work) as flasher:
        print(flasher.tool("check"), end="")
        with console(flasher.port) as echo:
            run(echo, f"opendot-flash attach {unit}", show=True)
            order = run(echo, "opendot-flash rollback begin", show=True)
            require("rollback order: uboot_a, uboot_b, slot a, a record for slot a only, slot b, the saved cache, userdata" in order,
                    "the rollback has another order")
        for volume, path, digest in steps:
            if path.stat().st_size > 4 * PIECE:
                target = put_in_pieces(flasher, path, work)
            else:
                target = kit_file(flasher, path, path.name)
            began = time.monotonic()
            with console(flasher.port) as echo:
                output = run(echo, f"opendot-flash rollback {volume} {target} {digest}", show=True)
                require(f"VERIFIED {volume}" in output or volume == "userdata", f"{volume} was not verified")
                run(echo, f"busybox rm {target}")
            print(f"PASSED rollback {volume} with {path.name}, {time.monotonic() - began:.0f} s", flush=True)
        require("rollback finished" in output, "the rollback did not finish")
        pinned = json.loads((work / "pinned.json").read_text())
        with console(flasher.port) as echo:
            for name in (*SAVED, "uboot_a", "uboot_b"):
                require(volume_hash(echo, name) == sha256(full(name, files[name])), f"{name} is not as before")
                print(f"ORIGINAL {name}")
            for name in PINNED:
                require(volume_hash(echo, name) == pinned[name], f"the pinned volume {name} changed")
                print(f"UNCHANGED {name}")
            run(echo, "opendot-flash status", show=True)
            run(echo, "opendot-flash detach", show=True)
    print("PASSED all five volumes and both loaders are restored, the pinned volumes did not change")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("lab", type=Path)
    parser.add_argument("work", type=Path)
    parser.add_argument("--phase", choices=PHASES, action="append", help="run only this phase, all that are left when left out")
    parser.add_argument("--virtio-kernel", type=Path,
                        help="an Image of build-save-kernel.sh, the link to the tool then is a virtio console instead of the much slower UART")
    args = parser.parse_args()
    lab, work = args.lab.resolve(), args.work.resolve()
    Virtio.image = args.virtio_kernel.resolve() if args.virtio_kernel else None
    work.mkdir(parents=True, exist_ok=True)
    state = work / "passed.json"
    passed = json.loads(state.read_text()) if state.exists() else []
    for phase in args.phase or [name for name in PHASES if name not in passed]:
        at = PHASES.index(phase)
        require(phase == "prepare" or passed[:at] == list(PHASES[:at]), f"{phase} needs {' '.join(PHASES[:at])} first")
        memory, spare = work / "ram", work / f"ram.{phase}"
        if phase != "prepare":
            source, target = (spare, memory) if spare.exists() else (memory, spare)
            subprocess.run(["cp", "--sparse=always", source, target], check=True)
        state.write_text(json.dumps(passed[:at]))
        began = time.monotonic()
        if phase == "prepare":
            prepare(lab, work)
        else:
            unit = json.loads((work / "pinned.json").read_text())["idme_nand"]
            {"cut": cut, "save": save, "forward": forward, "restore": restore}[phase](lab, work, unit)
        passed = list(PHASES[:at + 1])
        state.write_text(json.dumps(passed))
        spare.unlink(missing_ok=True)
        print(f"PASSED phase {phase}, {time.monotonic() - began:.0f} s", flush=True)


if __name__ == "__main__":
    main()
