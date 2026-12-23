import base64
import hashlib
import ipaddress
import os
from pathlib import Path
import re
import selectors
import socket
import struct
import subprocess
import sys
import tempfile
import time
import zlib


ALIAS = "opendot-bench"
REQUEST = (
    "cd /sys/firmware/devicetree/base/chosen && uname -r && cat /proc/uptime "
    "opendot,slot opendot,boot-reason opendot,trial opendot,fail-count opendot,record-seq"
)
FIT_SIZE = 5697536
FIT_SHA256 = "0279cfc3b1eeff623a1448629381beaddf92ee042163285d3184cc3ec9799e0f"
AUDIO_REQUEST = f"""set -eu
ubi=/sys/class/ubi/ubi0
expect() {{
    value=$(cat "$1") || exit 1
    [ "$value" = "$2" ] || exit 1
}}
check() {{
    expect "$ubi/mtd_num" 7
    expect "$ubi/ro_mode" 1
    expect "${{ubi}}_7/name" boot_a
    expect "${{ubi}}_8/name" boot_b
    for volume in "${{ubi}}_7" "${{ubi}}_8"; do
        expect "$volume/corrupted" 0
        expect "$volume/upd_marker" 0
    done
}}
check
{REQUEST} || exit 1
busybox head -c {FIT_SIZE} /dev/ubi0_7
busybox head -c {FIT_SIZE} /dev/ubi0_8
check"""
SYSTEM_A = "f6374f5967cae6e84b1009fcdd00231a603bd91a9f85dc4f08e3c6ad0c0b6a3d"
SYSTEM_B = "a1982ab67e4f6015ad0e6727aeb0ca2f57986ac323fa991f84df153f27ddcffa"
UBOOT = "0386851fb455cfcaedf6e580db93981c9fe095ceb0c0fd818071e7fb5e675cd9"


ATTACHED = """attached() {
    [ "$(cat "$ubi/mtd_num")" = 7 ]
    case "$(cat "$ubi/ro_mode")" in
        1) return 0 ;;
        0) ;;
        *) exit 1 ;;
    esac
    guard=$(cat /sys/class/ubi/opendot_guard)
    slot=$(busybox tr -d '\\000' < /sys/firmware/devicetree/base/chosen/opendot,slot)
    case "$slot:$guard" in
        a:cache|b:cache|"a:cache boot_b system_b"|"b:cache boot_a system_a") ;;
        "a:cache boot_b system_b userdata"|"b:cache boot_a system_a userdata") ;;
        *) exit 1 ;;
    esac
}"""


def image_request(name, first, lebs, size):
    return f"""set -eu
set -o pipefail
ubi=/sys/class/ubi/ubi0
volume() {{
    v=${{ubi}}_$1
    [ "$(cat "$v/name")" = "$2" ]
    [ "$(cat "$v/type")" = dynamic ]
    [ "$(cat "$v/reserved_ebs")" = {lebs} ]
    [ "$(cat "$v/data_bytes")" = {lebs * 258048} ]
    minor=$((1 + $1))
    [ "$(cat "$v/dev")" = "$major:$minor" ]
    [ "$(cat "$v/usable_eb_size")" = 258048 ]
    [ "$(cat "$v/upd_marker")" = 0 ]
    [ "$(cat "$v/corrupted")" = 0 ]
    [ ! -L "/dev/ubi0_$1" ]
    [ -c "/dev/ubi0_$1" ]
    device=$(busybox ls -ln "/dev/ubi0_$1")
    set -f
    set -- $device
    [ "$5" = "$major," ]
    [ "$6" = "$minor" ]
}}
{ATTACHED}
check() {{
    attached
    [ "$(cat /sys/class/mtd/mtd7/ecc_failures)" = 0 ]
    dev=$(cat "$ubi/dev")
    major=${{dev%:0}}
    case "$major" in ''|0*|*[!0-9]*) exit 1 ;; esac
    [ "$dev" = "$major:0" ]
    volume {first} {name}_a
    volume {first + 1} {name}_b
}}
check
({REQUEST}) || exit 1
busybox head -c {size} /dev/ubi0_{first} | busybox sha256sum
busybox head -c {size} /dev/ubi0_{first + 1} | busybox sha256sum
check"""


SYSTEM_REQUEST = image_request("system", 9, 508, 6512640)
UBOOT_REQUEST = image_request("uboot", 0, 4, 1032192)
RECORD_REQUEST = f"""set -eu
ubi=/sys/class/ubi/ubi0
volume=${{ubi}}_11
{ATTACHED}
check() {{
    attached
    [ "$(cat "$volume/name")" = cache ]
    [ "$(cat "$volume/type")" = dynamic ]
    [ "$(cat "$volume/reserved_ebs")" = 20 ]
    [ "$(cat "$volume/usable_eb_size")" = 258048 ]
    [ "$(cat "$volume/upd_marker")" = 0 ]
    [ "$(cat "$volume/corrupted")" = 0 ]
    [ ! -L /dev/ubi0_11 ]
    [ -c /dev/ubi0_11 ]
}}
check
({REQUEST}) || exit 1
busybox dd if=/dev/ubi0_11 bs=64 count=1
busybox dd if=/dev/ubi0_11 bs=64 skip=4032 count=1
check"""
RECOVERY_RESULT = "recovery_baseline=pass"
RECOVERY_REQUEST = r"""exec 2>/dev/null
set -eu
set -o pipefail
export LC_ALL=C
ubi=/sys/class/ubi/ubi0
boot_id() {
    busybox awk '
        NR == 1 && length == 36 && /^[0-9a-f-]+$/ &&
        substr($0,9,1) == "-" && substr($0,14,2) == "-4" &&
        substr($0,19,2) ~ /^-[89ab]$/ && substr($0,24,1) == "-" {
            id = $0
            if (gsub(/-/, "") == 4) valid = 1
        }
        END { if (NR != 1 || !valid) exit 1; print id }
    ' /proc/sys/kernel/random/boot_id
}
expect() {
    actual=$(cat "$1" && printf .)
    [ "$actual" = "$2
." ]
}
volume() {
    path=${ubi}_$1
    expect "$path/name" "$2"
    expect "$path/corrupted" 0
    expect "$path/upd_marker" 0
}
storage() {
    expect "$ubi/mtd_num" 7
    expect "$ubi/ro_mode" 1
    expect /sys/class/mtd/mtd7/ecc_failures 0
    index=0
    for name in uboot_a uboot_b tee1 tee2 idme_nand persist misc boot_a boot_b \
                system_a system_b cache userdata mcupm_a mcupm_b scp_a scp_b; do
        volume "$index" "$name"
        index=$((index + 1))
    done
    set -- "$ubi"_*
    [ "$#" = "$index" ]
}
property() {
    hex=$(busybox hexdump -v -e '1/1 "%02x"' "opendot,$1")
    [ "$hex" = "$2" ]
}
before=$(boot_id)
release=$(uname -r)
[ "$release" = 6.12.120-echo64 ]
busybox awk '
    NR == 1 && /^[0-9]+\.[0-9][0-9] [0-9]+\.[0-9][0-9]$/ && $1 > 600 { ok = 1 }
    END { exit !(NR == 1 && ok) }
' /proc/uptime
cd /sys/firmware/devicetree/base/chosen
property slot 6100
property boot-reason 6e6f726d616c00
property trial 00000000
property fail-count 00000000
property record-seq 00000007
storage
busybox dmesg | busybox awk '
    BEGIN {
        key = "dropbear_ed25519_host_key"
        message = "opendot-stage1: copied /mnt/data/techo5-linux/dropbear/" key
    }
    index($0, key) {
        candidates++
        if (sub(/^\[ *[0-9]+\.[0-9][0-9][0-9][0-9][0-9][0-9]\] /, "") && $0 == message) matches++
    }
    END { exit !(candidates == 1 && matches == 1) }
'
storage
after=$(boot_id)
[ "$before" = "$after" ]
echo recovery_baseline=pass"""
BUTTON_LINES = {
    "volumeup": ("cpld", "1"),
    "volumedown": ("cpld", "0"),
    "action": ("mt-eint", "41"),
    "mute": ("cpld", "3"),
    "mute_state": ("cpld", "4"),
}
BUTTON_REQUEST = (
    "grep -E '^[[:space:]]*CPU[0-9]|[[:space:]](volumeup|volumedown|action|mute|mute_state)$' "
    "/proc/interrupts && " + REQUEST
)
REQUESTS = {"--recovery-baseline": RECOVERY_REQUEST, "": REQUEST,
            "--audio-preflight": AUDIO_REQUEST, "--records": RECORD_REQUEST,
            "--button-irqs": BUTTON_REQUEST, "--systems": SYSTEM_REQUEST, "--bootloaders": UBOOT_REQUEST}
REASONS = {
    "normal", "trial", "key", "trial-failed", "trial-load-failed", "fallback",
    "fallback-load-failed", "manual", "both-failing", "no-record",
}


def pinned_key(path):
    with path.open("rb") as source:
        data = source.read(256)
    if len(data) == 256 or not re.fullmatch(rb"opendot-bench ssh-ed25519 [A-Za-z0-9+/]{68}\n?", data):
        raise ValueError
    blob = base64.b64decode(data.split()[2], validate=True)
    if not blob.startswith(b"\0\0\0\x0bssh-ed25519\0\0\0\x20") or len(blob) != 51:
        raise ValueError
    return data.rstrip() + b"\n"


def bench_address(address):
    if address != "opendot":
        return ipaddress.IPv4Address(address)
    answers = socket.getaddrinfo("opendot", None, socket.AF_INET, socket.SOCK_STREAM)
    ip, = {ipaddress.IPv4Address(info[4][0]) for info in answers}
    if not any(ip in ipaddress.IPv4Network(net) for net in ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16")):
        raise ValueError
    return ip


def command(address, identity, *, mode=""):
    ip = bench_address(address)
    if ip.is_multicast or ip.is_unspecified or ip.is_loopback or ip.is_reserved:
        raise ValueError
    key = str(identity.resolve(strict=True))
    if not identity.is_file() or any(c in key for c in "%$\r\n"):
        raise ValueError
    return [
        "ssh", "-F", "/dev/null", "-nT", "-i", key,
        "-o", "BatchMode=yes", "-o", "ConnectTimeout=5",
        "-o", "PreferredAuthentications=publickey", "-o", "IdentitiesOnly=yes",
        "-o", "IdentityAgent=none", "-o", "ClearAllForwardings=yes",
        "-o", "StrictHostKeyChecking=yes", "-o", "UpdateHostKeys=no",
        "-o", "GlobalKnownHostsFile=/dev/null", "-o", "UserKnownHostsFile=pin",
        "-o", "HostKeyAlgorithms=ssh-ed25519", "-o", f"HostKeyAlias={ALIAS}",
        f"root@{ip}", REQUESTS[mode],
    ]


def exchange(args, directory, timeout=12, limit=256):
    deadline = time.monotonic() + timeout
    with subprocess.Popen(args, cwd=directory, stdin=subprocess.DEVNULL,
                          stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as child:
        try:
            data = bytearray()
            with selectors.DefaultSelector() as poll:
                poll.register(child.stdout, selectors.EVENT_READ)
                while True:
                    remaining = deadline - time.monotonic()
                    if remaining <= 0 or not poll.select(remaining):
                        raise TimeoutError
                    block = os.read(child.stdout.fileno(), min(65536, limit + 1 - len(data)))
                    if not block:
                        break
                    data.extend(block)
                    if len(data) > limit:
                        raise ValueError
            if child.wait(timeout=max(0, deadline - time.monotonic())):
                raise OSError
            return bytes(data)
        finally:
            if child.poll() is None:
                child.kill()


def report(data, *, baseline=False, committed=None):
    kernel, times, chosen = data.split(b"\n", 2)
    if not re.fullmatch(rb"[0-9]+\.[0-9]+\.[0-9]+-echo64", kernel):
        raise ValueError
    if not re.fullmatch(rb"[0-9]+\.[0-9]{2} [0-9]+\.[0-9]{2}", times):
        raise ValueError
    slot, reason, cells = chosen.split(b"\0", 2)
    reason = reason.decode("ascii")
    if slot not in (b"a", b"b") or reason not in REASONS or len(cells) != 12:
        raise ValueError
    trial, fails, seq = (int.from_bytes(cells[i:i + 4], "big") for i in (0, 4, 8))
    if trial != int(reason in ("trial", "key")) or fails > 15 or (reason == "no-record" and seq):
        raise ValueError
    if committed is not None and (slot, seq, reason) != (*committed, "normal"):
        raise ValueError
    if baseline and (kernel, slot, reason, trial, fails, seq) != (
        b"6.12.120-echo64", b"a", "normal", 0, 0, 7
    ):
        raise ValueError
    return (f"kernel={kernel.decode()} uptime_s={times.split()[0].decode()} "
            f"slot={slot.decode()} reason={reason} trial={trial} failures={fails} boot_seq={seq}")


def audio_report(data):
    handoff = data[:-2 * FIT_SIZE]
    status = report(handoff, baseline=True)
    for start in (len(handoff), len(handoff) + FIT_SIZE):
        fit = memoryview(data)[start:start + FIT_SIZE]
        if (fit[:4] != bytes.fromhex("d00dfeed") or int.from_bytes(fit[4:8], "big") != FIT_SIZE
                or hashlib.sha256(fit).hexdigest() != FIT_SHA256):
            raise ValueError
    return status + " boot_a=match boot_b=match"


def image_report(data, mode):
    name, a, b = {"--systems": ("system", SYSTEM_A, SYSTEM_B),
                  "--bootloaders": ("uboot", UBOOT, UBOOT)}[mode]
    expected = f"{a}  -\n{b}  -\n".encode()
    if not data.endswith(expected):
        raise ValueError
    return report(data[:-len(expected)], baseline=True) + f" {name}_a=match {name}_b=match"


def record_report(data):
    first, second = data[-128:-64], data[-64:]
    if len(first) != 64 or first != second:
        raise ValueError
    magic, version, length, seq, active, flags, maximum = struct.unpack_from("<4sHHIBBB", first)
    if ((magic, version, length) != (b"ODBR", 1, 64)
            or zlib.crc32(first[:60]) != int.from_bytes(first[60:], "little")
            or seq in (0, 0xffffffff) or active > 1 or flags & ~7
            or not flags & (1 << active) or not 1 <= maximum <= 7):
        raise ValueError
    status = report(data[:-128], committed=((b"a", b"b")[active], seq))
    return (f"{status} records=match bootable_a={flags & 1} bootable_b={(flags >> 1) & 1}"
            f" fallback={(flags >> 2) & 1} max_fail={maximum}")


def button_report(data):
    header, *rows, handoff = data.split(b"\n", len(BUTTON_LINES) + 1)
    cpus = header.split()
    if not cpus or len(set(cpus)) != len(cpus) or not all(re.fullmatch(rb"CPU[0-3]", c) for c in cpus):
        raise ValueError
    counts = {}
    seen = set()
    for row in rows:
        fields = row.decode("ascii").split()
        if len(fields) != len(cpus) + 5:
            raise ValueError
        irq, *values, controller, line, trigger, name = fields
        if (not re.fullmatch(r"[0-9]+:", irq) or irq in seen or name in counts
                or BUTTON_LINES.get(name) != (controller, line) or trigger != "Edge"
                or not all(re.fullmatch(r"[0-9]{1,10}", v) for v in values)):
            raise ValueError
        seen.add(irq)
        counts[name] = sum(map(int, values))
    if counts.keys() != BUTTON_LINES.keys():
        raise ValueError
    return report(handoff) + "".join(f" {name}_irqs={counts[name]}" for name in BUTTON_LINES)


def main(argv):
    mode = argv[0] if argv and argv[0] in REQUESTS else ""
    if mode:
        argv = argv[1:]
    if len(argv) != 3:
        print("usage: bench-status.py [--recovery-baseline|--audio-preflight|--records|--button-irqs|--systems|--bootloaders] IPV4|opendot KNOWN_HOSTS IDENTITY", file=sys.stderr)
        return 2
    try:
        address, hosts, key = argv
        pin = pinned_key(Path(hosts))
        args = command(address, Path(key), mode=mode)
    except (OSError, ValueError, RuntimeError):
        print("Invalid address, bench pin or identity path.", file=sys.stderr)
        return 2
    try:
        with tempfile.TemporaryDirectory() as directory:
            Path(directory, "pin").write_bytes(pin)
            if mode == "--recovery-baseline":
                expected = (RECOVERY_RESULT + "\n").encode()
                if exchange(args, directory, limit=len(expected)) != expected:
                    raise ValueError
                result = RECOVERY_RESULT
            elif mode == "--audio-preflight":
                result = audio_report(exchange(args, directory, timeout=120, limit=256 + 2 * FIT_SIZE))
            elif mode in ("--systems", "--bootloaders"):
                result = image_report(exchange(args, directory, timeout=120, limit=392), mode)
            elif mode == "--records":
                result = record_report(exchange(args, directory, limit=384))
            elif mode == "--button-irqs":
                result = button_report(exchange(args, directory, limit=1536))
            else:
                result = report(exchange(args, directory))
    except (OSError, ValueError, subprocess.TimeoutExpired):
        if mode == "--audio-preflight":
            print("Audio preflight failed. Stop before Session A.", file=sys.stderr)
        else:
            print("Could not verify the bench SSH session and boot report.", file=sys.stderr)
        return 1
    print(result)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
