import argparse
import hashlib
import json
import os
import select
import shutil
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import lab

QEMU_FIXED = [
    "qemu-system-aarch64", "-M", "virt,gic-version=3", "-cpu", "cortex-a55", "-smp", "1", "-m", "512M",
    "-no-reboot", "-nodefaults", "-no-user-config", "-nic", "none", "-display", "none", "-monitor", "none",
    "-serial", "stdio",
]
TERMINATE_GRACE = 10
READ_BYTES = 65536


def positive_int(text):
    value = int(text)
    if value <= 0:
        raise argparse.ArgumentTypeError(f"{text} is not a positive number of seconds")
    return value


def build_dtb(args, scenario):
    lab_dts = os.path.join(args.out, "lab.dts")
    lab_dtb = os.path.join(args.work, "lab.dtb")
    command = [sys.executable, "-I", os.path.join(HERE, "mkdtb.py"), args.base_dts, scenario.slot, scenario.trial,
               scenario.reason, lab_dts]
    if scenario.ubi == "rw":
        command.append("--ubi-rw")
    subprocess.run(command, check=True)
    with open(os.path.join(args.out, "dtc.err"), "w") as errors:
        subprocess.run(["dtc", "-I", "dts", "-O", "dtb", "-o", lab_dtb, lab_dts], check=True, stderr=errors)
    shutil.copyfile(lab_dtb, os.path.join(args.out, "lab.dtb"))
    return lab_dtb


def flash_access(scenario):
    return "snapshot" if scenario.ubi == "rw" else "readonly"


def qemu_command(args, scenario, dtb, cmdline):
    drive = "readonly=off,snapshot=on" if scenario.ubi == "rw" else "readonly=on"
    return QEMU_FIXED + [
        "-kernel", args.kernel, "-initrd", args.initramfs, "-dtb", dtb,
        "-drive", f"if=pflash,format=raw,unit=1,file={args.flash},{drive}",
        "-append", cmdline,
    ]


def stop_qemu(process):
    process.terminate()
    try:
        process.wait(TERMINATE_GRACE)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()


def drive(process, serial, stop_line, timeout):
    deadline = time.monotonic() + timeout
    descriptor = process.stdout.fileno()
    pending = b""
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            stop_qemu(process)
            return "timeout", None
        if not select.select([descriptor], [], [], remaining)[0]:
            continue
        chunk = os.read(descriptor, READ_BYTES)
        if not chunk:
            if pending:
                serial.append(pending.decode(errors="replace").replace("\r", ""))
            process.wait()
            return "exited", process.returncode
        pending += chunk
        *complete, pending = pending.split(b"\n")
        for raw in complete:
            line = raw.decode(errors="replace").replace("\r", "")
            serial.append(line)
            if stop_line is not None and line == stop_line:
                stop_qemu(process)
                return "stop_pattern", None


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--scenarios", required=True)
    parser.add_argument("--name", required=True)
    parser.add_argument("--nonce", required=True)
    parser.add_argument("--timeout", type=positive_int, required=True)
    parser.add_argument("--kernel", required=True)
    parser.add_argument("--initramfs", required=True)
    parser.add_argument("--flash", required=True)
    parser.add_argument("--base-dts", required=True)
    parser.add_argument("--work", required=True)
    parser.add_argument("--out", required=True)
    args = parser.parse_args()
    try:
        scenario = lab.find_scenario(args.scenarios, args.name)
    except (ValueError, OSError) as error:
        print(f"FAIL {error}", file=sys.stderr)
        return 1
    cmdline = lab.cmdline(scenario, args.nonce)
    with open(os.path.join(args.out, "cmdline"), "w") as handle:
        handle.write(cmdline + "\n")
    dtb = build_dtb(args, scenario)
    inputs = {
        "kernel_sha256": lab.sha256_file(args.kernel),
        "initramfs_sha256": lab.sha256_file(args.initramfs),
        "flash_sha256": lab.sha256_file(args.flash),
        "base_dts_sha256": lab.sha256_file(args.base_dts),
        "dts_sha256": lab.sha256_file(os.path.join(args.out, "lab.dts")),
        "dtb_sha256": lab.sha256_file(dtb),
    }
    stop_line = lab.BOOT_STOP if scenario.expect == "boot" else None
    serial = []
    started = time.time()
    overlay = os.path.join(args.work, "overlay")
    os.makedirs(overlay, exist_ok=True)
    with open(os.path.join(args.out, "qemu.err"), "wb") as errors:
        process = subprocess.Popen(qemu_command(args, scenario, dtb, cmdline), stdin=subprocess.DEVNULL,
                                   stdout=subprocess.PIPE, stderr=errors, env={**os.environ, "TMPDIR": overlay})
        outcome, exit_status = drive(process, serial, stop_line, args.timeout)
    finished = time.time()
    text = "".join(line + "\n" for line in serial)
    with open(os.path.join(args.out, "serial.log"), "w", encoding="utf-8", newline="") as handle:
        handle.write(text)
    status = {
        "complete": True,
        "name": scenario.name,
        "nonce": args.nonce,
        "outcome": outcome,
        "exit_status": exit_status,
        "started": started,
        "finished": finished,
        "timeout": args.timeout,
        "serial_lines": len(serial),
        "serial_sha256": hashlib.sha256(text.encode()).hexdigest(),
        "flash_access": flash_access(scenario),
        "flash_sha256_after": lab.sha256_file(args.flash),
        **inputs,
    }
    with open(os.path.join(args.out, "status.json"), "w") as handle:
        json.dump(status, handle, indent=2, sort_keys=True)
        handle.write("\n")
    print(f"{scenario.name}: {outcome}, {len(serial)} lines")
    return 0


if __name__ == "__main__":
    sys.exit(main())
