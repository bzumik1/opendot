import argparse
import base64
import os
import shlex
import socket
import struct
import subprocess
import tempfile
import time

MAC = "02:00:00:00:00:01"
NAME = "opendot-000001"
IFACE = "odsim0"
GROUP = "224.0.0.251"
SERVICE = "_esphomelib._tcp.local"
FIRST, SECOND, THIRD = "192.0.2.10", "192.0.2.20", "192.0.2.30"
TYPE_A, TYPE_PTR, TYPE_TXT = 1, 12, 16
CHECKS = []


def check(condition, message):
    CHECKS.append(message)
    if not condition:
        raise SystemExit(f"FAIL: {message}")
    print(f"ok: {message}")


def encode_name(name):
    return b"".join(bytes([len(label)]) + label.encode() for label in name.split(".")) + b"\0"


def query(name, kind, ident):
    return struct.pack("!6H", ident, 0, 1, 0, 0, 0) + encode_name(name) + struct.pack("!2H", kind, 1)


def read_name(packet, at):
    labels = []
    end = None
    while True:
        length = packet[at]
        if length == 0:
            return ".".join(labels), end if end is not None else at + 1
        if length >= 0xC0:
            end = end if end is not None else at + 2
            at = struct.unpack("!H", packet[at : at + 2])[0] & 0x3FFF
            continue
        labels.append(packet[at + 1 : at + 1 + length].decode())
        at += 1 + length


def records(packet):
    ident, flags, questions, answers, authority, additional = struct.unpack("!6H", packet[:12])
    at = 12
    for _ in range(questions):
        at = read_name(packet, at)[1] + 4
    found = []
    for _ in range(answers + authority + additional):
        name, at = read_name(packet, at)
        kind, _, _, length = struct.unpack("!HHIH", packet[at : at + 10])
        found.append((name, kind, packet[at + 10 : at + 10 + length]))
        at += 10 + length
    return ident, flags, found


def addresses(found):
    return [socket.inet_ntoa(data) for _, kind, data in found if kind == TYPE_A]


def txt(found):
    entries = []
    for _, kind, data in found:
        at = 0
        while kind == TYPE_TXT and at < len(data):
            entries.append(data[at + 1 : at + 1 + data[at]].decode())
            at += 1 + data[at]
    return entries


def ip(command, *args):
    subprocess.run([*command, *args], check=True)


def listener():
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    sock.bind(("", 5353))
    sock.setsockopt(
        socket.IPPROTO_IP,
        socket.IP_ADD_MEMBERSHIP,
        socket.inet_aton(GROUP) + socket.inet_aton(FIRST),
    )
    return sock


def announcements(sock, count, timeout):
    seen = []
    deadline = time.monotonic() + timeout
    while len(seen) < count and time.monotonic() < deadline:
        sock.settimeout(max(0.05, deadline - time.monotonic()))
        try:
            packet, _ = sock.recvfrom(9000)
        except TimeoutError:
            break
        ident, flags, found = records(packet)
        if flags & 0x8000 and len(found) == 5:
            seen.append(addresses(found))
    return seen


def drain(sock):
    sock.settimeout(0.05)
    try:
        while True:
            sock.recvfrom(9000)
    except TimeoutError:
        pass


def ask(address, name, kind, ident=7):
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.bind((address, 0))
    sock.settimeout(1.5)
    sock.sendto(query(name, kind, ident), (address, 5353))
    try:
        packet, _ = sock.recvfrom(9000)
    except TimeoutError:
        return None
    finally:
        sock.close()
    return records(packet)


def server_hello(address):
    with socket.create_connection((address, 6053), timeout=3) as conn:
        conn.sendall(b"\x01\x00\x00")
        header = conn.recv(3)
        payload = b""
        while len(payload) < struct.unpack("!H", header[1:3])[0]:
            payload += conn.recv(64)
    return header[:1], payload


def expect_hello(address, label):
    try:
        indicator, payload = server_hello(address)
    except OSError as e:
        check(False, f"{label}: server hello on {address}:6053 ({e})")
    check(
        indicator == b"\x01" and payload == b"\x01" + NAME.encode() + b"\0" + MAC.replace(":", "").lower().encode() + b"\0",
        f"{label}: the API on {address}:6053 answers with the device identity",
    )


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary")
    parser.add_argument("--ip", default="ip")
    args = parser.parse_args()
    command = shlex.split(args.ip)

    ip(command, "link", "set", "lo", "up")
    ip(command, "link", "add", IFACE, "type", "dummy")
    ip(command, "link", "set", IFACE, "multicast", "on")
    ip(command, "link", "set", IFACE, "up")
    ip(command, "addr", "add", f"{FIRST}/24", "dev", IFACE)

    with tempfile.TemporaryDirectory() as directory:
        key = base64.b64encode(os.urandom(32)).decode()
        key_file = os.path.join(directory, "api.key")
        fd = os.open(key_file, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(fd, "w") as f:
            f.write(f"{MAC} {key}\n")
        log_path = os.path.join(directory, "agent.log")
        sock = listener()
        with open(log_path, "w") as log:
            agent = subprocess.Popen(
                [args.binary, "serve", "--mac", MAC, "--listen", "0.0.0.0:6053", "--encryption-key-file", key_file, "--mdns", IFACE],
                stderr=log,
            )
        try:
            seen = announcements(sock, 2, 6)
            check(seen == [[FIRST], [FIRST]], f"start: two announcements with {FIRST} ({seen})")
            answer = ask(FIRST, f"{NAME}.local", TYPE_A)
            check(answer is not None and addresses(answer[2]) == [FIRST], "start: the host name resolves to the first address")
            browse = ask(FIRST, SERVICE, TYPE_PTR)
            entries = txt(browse[2]) if browse else []
            check("mac=020000000001" in entries, "start: browsing finds the service with the MAC in TXT")
            check(any(e.startswith("api_encryption=Noise_NNpsk0") for e in entries), "start: TXT says the API needs encryption")
            expect_hello(FIRST, "start")

            ip(command, "addr", "del", f"{FIRST}/24", "dev", IFACE)
            ip(command, "addr", "add", f"{SECOND}/24", "dev", IFACE)
            seen = announcements(sock, 2, 6)
            check(seen == [[SECOND], [SECOND]], f"new DHCP address without a restart: announced with {SECOND} ({seen})")
            answer = ask(SECOND, f"{NAME}.local", TYPE_A)
            check(answer is not None and addresses(answer[2]) == [SECOND], "new address: the host name resolves to it")
            expect_hello(SECOND, "new address")

            ip(command, "link", "set", IFACE, "down")
            time.sleep(2.5)
            drain(sock)
            check(ask(SECOND, f"{NAME}.local", TYPE_A) is None, "link down: no answers while the link is down")
            ip(command, "link", "set", IFACE, "up")
            seen = announcements(sock, 2, 6)
            check(seen == [[SECOND], [SECOND]], f"link back with the same address: announced again ({seen})")
            expect_hello(SECOND, "link back")

            ip(command, "addr", "flush", "dev", IFACE)
            time.sleep(2.5)
            drain(sock)
            ip(command, "addr", "add", f"{THIRD}/24", "dev", IFACE)
            seen = announcements(sock, 2, 6)
            check(seen == [[THIRD], [THIRD]], f"lease lost, then a new one: announced with {THIRD} ({seen})")
            expect_hello(THIRD, "after the lease")

            check(agent.poll() is None, "the agent ran through every change without a restart")
        finally:
            agent.kill()
            agent.wait()
            sock.close()
        with open(log_path) as f:
            log = f.read()
        print("".join(f"  agent: {line}\n" for line in log.splitlines()), end="")
        check(log.count("serving the ESPHome native API") == 1, "one start in the agent log")
        check(key not in log, "the key is not in the agent log")
    print(f"PASS: {len(CHECKS)} checks")


if __name__ == "__main__":
    main()
