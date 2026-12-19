import base64
import ipaddress
import os
from pathlib import Path
import re
import selectors
import subprocess
import sys
import tempfile
import time


ALIAS = "opendot-bench"
REQUEST = (
    "cd /sys/firmware/devicetree/base/chosen && uname -r && cat /proc/uptime "
    "opendot,slot opendot,boot-reason opendot,trial opendot,fail-count opendot,record-seq"
)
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


def command(address, identity):
    ip = ipaddress.IPv4Address(address)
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
        f"root@{ip}", REQUEST,
    ]


def exchange(args, directory, timeout=12):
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
                    block = os.read(child.stdout.fileno(), 257)
                    if not block:
                        break
                    data.extend(block)
                    if len(data) > 256:
                        raise ValueError
            if child.wait(timeout=max(0, deadline - time.monotonic())):
                raise OSError
            return bytes(data)
        finally:
            if child.poll() is None:
                child.kill()


def report(data):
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
    return (f"kernel={kernel.decode()} uptime_s={times.split()[0].decode()} "
            f"slot={slot.decode()} reason={reason} trial={trial} failures={fails} boot_seq={seq}")


def main(argv):
    if len(argv) != 3:
        print("usage: bench-status.py IPV4 KNOWN_HOSTS IDENTITY", file=sys.stderr)
        return 2
    try:
        address, hosts, key = argv
        pin = pinned_key(Path(hosts))
        args = command(address, Path(key))
    except (OSError, ValueError, RuntimeError):
        print("Invalid address, bench pin or identity path.", file=sys.stderr)
        return 2
    try:
        with tempfile.TemporaryDirectory() as directory:
            Path(directory, "pin").write_bytes(pin)
            result = report(exchange(args, directory))
    except (OSError, ValueError, subprocess.TimeoutExpired):
        print("Could not verify the bench SSH session and boot report.", file=sys.stderr)
        return 1
    print(result)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
