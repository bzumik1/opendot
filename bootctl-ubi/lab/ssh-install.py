import base64
import hashlib
import os
import re
import select
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

SYSTEM = bytes([0x5A]) * 131072
FIT = bytes([0x39]) * 70001
PLAN = tuple((mode, slot) for slot in "ab" for mode in ("cut", "install", "replay"))
EXPECTED_STATUS = {"cut": 1, "install": 0, "replay": 1}
SEQ_LAST = 0xFFFFFFFE
TOTAL_SECONDS = 300
REQUEST_SECONDS = 90
CONNECT_SECONDS = 15
WRITE_SECONDS = 60
EXIT_SECONDS = 60
POLL_SECONDS = 0.005
CHUNK = 1024
LINE_LIMIT = 1 << 18
IO_HEX_LIMIT = 1 << 17
APPROVED_HEX_LIMIT = 1 << 16
HOST_PREFIX = b"\0\0\0\x0bssh-ed25519\0\0\0\x20"
CONTAINER_ID = re.compile(r"[0-9a-f]{64}")
HEX = re.compile(r"(?:[0-9a-f]{2})+")
BOOT_ID = re.compile(r"[0-9a-f]{32}")
APPROVER = re.compile(r"[0-9a-f]{64}")
DECIMAL = re.compile(r"0|[1-9][0-9]{0,9}")
BASE64 = re.compile(r"[A-Za-z0-9+/]{1,128}={0,2}")


class Failure(Exception):
    pass


def check(condition, text):
    if not condition:
        raise Failure(text)


def program(name):
    found = shutil.which(name, path=os.environ.get("PATH", os.defpath) + ":/usr/sbin:/usr/local/sbin")
    if found is None:
        raise Failure(f"{name} is not installed")
    return os.path.abspath(found)


def private_file(path, data):
    with open(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "wb") as file:
        file.write(data)


def run(*command):
    result = subprocess.run(command, stdin=subprocess.DEVNULL, capture_output=True, timeout=10)
    check(result.returncode == 0, f"{Path(command[0]).name} failed with status {result.returncode}")
    return result.stdout


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def next_seq(seq):
    return seq + 1 if 1 <= seq < SEQ_LAST else 1


def stop(process):
    if process.poll() is None:
        process.kill()
        try:
            process.wait(10)
        except subprocess.TimeoutExpired:
            pass


class Guest:
    def __init__(self, docker, name):
        self.deadline = time.monotonic() + TOTAL_SECONDS
        self.buffer = b""
        self.ended = False
        self.reports = []
        self.process = subprocess.Popen([docker, "start", "-ai", name], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.output = self.process.stdout.fileno()
        self.input = self.process.stdin.fileno()
        os.set_blocking(self.output, False)
        os.set_blocking(self.input, False)

    def line(self, limit):
        deadline = min(self.deadline, limit)
        while True:
            end = self.buffer.find(b"\n")
            if end >= 0:
                check(end <= LINE_LIMIT, "a guest line is too long")
                raw, self.buffer = self.buffer[:end], self.buffer[end + 1:]
                return raw.removesuffix(b"\r").decode("ascii", errors="replace")
            check(len(self.buffer) <= LINE_LIMIT, "a guest line is too long")
            if self.ended:
                raw, self.buffer = self.buffer, b""
                return raw.removesuffix(b"\r").decode("ascii", errors="replace") if raw else None
            remaining = deadline - time.monotonic()
            check(remaining > 0, "the guest did not answer in time")
            ready, _, _ = select.select([self.output], [], [], remaining)
            if not ready:
                continue
            try:
                data = os.read(self.output, 65536)
            except BlockingIOError:
                continue
            if data:
                self.buffer += data
            else:
                self.ended = True

    def lab(self, line):
        check(not line.startswith(("io ", "client ")), "the serial console echoed a test frame")
        print(line, flush=True)
        check("panic" not in line.lower() and "FAIL" not in line, f"the guest reported: {line}")
        self.reports.append(line)

    def odssh(self, limit):
        while True:
            line = self.line(limit)
            check(line is not None, "the guest stopped during the exchange")
            if line == "ODSSH" or line.startswith("ODSSH "):
                return line.split(" ")[1:]
            self.lab(line)

    def send(self, text):
        data = text.encode("ascii")
        deadline = min(self.deadline, time.monotonic() + WRITE_SECONDS)
        while data:
            remaining = deadline - time.monotonic()
            check(remaining > 0, "the guest did not read its input in time")
            _, ready, _ = select.select([], [self.input], [], remaining)
            if not ready:
                continue
            try:
                written = os.write(self.input, data)
            except BlockingIOError:
                continue
            data = data[written:]

    def rest(self):
        while True:
            line = self.line(self.deadline)
            if line is None:
                return
            check(line != "ODSSH" and not line.startswith("ODSSH "), "the guest sent more than six requests")
            self.lab(line)

    def finish(self):
        self.process.stdin.close()
        return self.process.wait(EXIT_SECONDS)


def host_key(guest):
    fields = guest.odssh(guest.deadline)
    check(len(fields) == 2 and fields[0] == "host", "the guest did not send its host key first")
    check(BASE64.fullmatch(fields[1]) is not None, "the host key is not base64")
    blob = base64.b64decode(fields[1], validate=True)
    check(len(blob) == 51 and blob.startswith(HOST_PREFIX), "the host key is not ed25519")
    return fields[1]


def request(guest, mode, slot):
    fields = guest.odssh(time.monotonic() + REQUEST_SECONDS)
    check(len(fields) == 7 and fields[0] == "request", "the guest did not send a request")
    _, got_mode, got_slot, boot_id, seq, approver, approved = fields
    check((got_mode, got_slot) == (mode, slot), f"expected request {mode} {slot}, got {got_mode} {got_slot}")
    check(BOOT_ID.fullmatch(boot_id) is not None, "the boot ID is malformed")
    check(DECIMAL.fullmatch(seq) is not None and int(seq) <= 0xFFFFFFFF, "the record sequence is malformed")
    check(APPROVER.fullmatch(approver) is not None, "the approver is malformed")
    check(len(approved) <= APPROVED_HEX_LIMIT and HEX.fullmatch(approved) is not None,
          "the approved list is malformed")
    return boot_id, seq, approver, bytes.fromhex(approved)


def accept(listener, process):
    deadline = time.monotonic() + CONNECT_SECONDS
    while True:
        check(process.poll() is None, "the controller exited before it connected")
        check(time.monotonic() < deadline, "the controller did not connect in time")
        ready, _, _ = select.select([listener], [], [], 0.05)
        if ready:
            connection, address = listener.accept()
            if address[0] == "127.0.0.1":
                return connection
            connection.close()


def relay(guest, connection, deadline):
    ended = False
    while True:
        fields = guest.odssh(deadline)
        if fields == ["closed"]:
            return
        check(len(fields) == 2 and fields[0] == "io", "unexpected ODSSH line during a transfer")
        if fields[1] != "-":
            check(len(fields[1]) <= IO_HEX_LIMIT and HEX.fullmatch(fields[1]) is not None,
                  "the guest sent malformed io")
            if not ended:
                try:
                    connection.sendall(bytes.fromhex(fields[1]))
                except (BrokenPipeError, ConnectionResetError):
                    ended = True
        if ended:
            guest.send("io eof\n")
            continue
        ready, _, _ = select.select([connection], [], [], POLL_SECONDS)
        if not ready:
            guest.send("io -\n")
            continue
        try:
            chunk = connection.recv(CHUNK)
        except ConnectionResetError:
            chunk = b""
        if chunk:
            guest.send(f"io {chunk.hex()}\n")
        else:
            ended = True
            guest.send("io eof\n")


def transfer(guest, controller, root, private, builds, index, mode, slot, package):
    boot_id, seq, approver, approved = request(guest, mode, slot)
    deadline = time.monotonic() + REQUEST_SECONDS
    path = root / f"approved-{index}"
    private_file(path, approved)
    environment = {key: value for key, value in os.environ.items() if not key.startswith("SSH_")}
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen(1)
        port = listener.getsockname()[1]
        process = subprocess.Popen(
            [controller, "install-ssh", private, "root", "127.0.0.1", str(port), slot, approver, "1", "v2",
             path, builds, boot_id, seq],
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env=environment, cwd=root,
        )
        try:
            connection = accept(listener, process)
        except BaseException:
            stop(process)
            raise
    try:
        with connection:
            connection.settimeout(WRITE_SECONDS)
            relay(guest, connection, deadline)
        stdout, _ = process.communicate(timeout=EXIT_SECONDS)
    finally:
        stop(process)
    expected = b""
    if mode == "install":
        expected = f"installed {next_seq(int(seq))} ODINSTALL1 {boot_id} {slot} {seq} 1 {package}\n".encode()
    check(process.returncode == EXPECTED_STATUS[mode],
          f"{mode} {slot}: the controller exited with status {process.returncode}")
    check(stdout == expected, f"{mode} {slot}: the controller printed another result")
    print(f"ok: {mode} {slot}", flush=True)


def exercise(controller, name, root):
    docker, keygen = program("docker"), program("ssh-keygen")
    private, builds = root / "private", root / "builds"
    for directory in (private, builds):
        directory.mkdir(mode=0o700)
    run(keygen, "-q", "-t", "ed25519", "-N", "", "-C", "", "-f", root / "client")
    private_file(private / "identity", (root / "client").read_bytes())
    kind, client = (root / "client.pub").read_text().split()[:2]
    check(kind == "ssh-ed25519", "the client key is not ed25519")
    private_file(builds / f"{sha256(SYSTEM)}.sqfs", SYSTEM)
    private_file(builds / f"{sha256(FIT)}.itb", FIT)
    package = f"{len(FIT)} {sha256(FIT)} {len(SYSTEM)} {sha256(SYSTEM)}"

    guest = Guest(docker, name)
    try:
        private_file(private / "known_hosts", f"opendot ssh-ed25519 {host_key(guest)}\n".encode())
        guest.send(f"client {client}\n")
        for index, (mode, slot) in enumerate(PLAN):
            transfer(guest, controller, root, private, builds, index, mode, slot, package)
        guest.rest()
        for slot, active in (("a", "b"), ("b", "a")):
            marker = (f"LAB SSH slot={slot} interrupted=torn retry=verified replay=writes-0 "
                      f"confirmed=yes rollback=yes active={active}")
            check(guest.reports.count(marker) == 1, f"missing or repeated result for slot {slot}")
        summary = (r"LAB sshinstall ok installs=2 interrupted=2 replays=2 replay_writes=0 "
                   r"confirmations=2 rollbacks=2 seconds=[0-9]+")
        check(sum(bool(re.fullmatch(summary, line)) for line in guest.reports) == 1, "wrong SSH installation totals")
        check(guest.reports.count("LAB PASSED") == 1, "the guest did not report LAB PASSED")
        status = guest.finish()
        check(status == 0, f"docker exited with status {status}")
    except BaseException:
        stop(guest.process)
        raise


def main():
    if len(sys.argv) != 3 or CONTAINER_ID.fullmatch(sys.argv[2]) is None:
        print("usage: python3 -IB bootctl-ubi/lab/ssh-install.py CONTROLLER DOCKER_CONTAINER_ID", file=sys.stderr)
        return 2
    os.umask(0o077)
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    try:
        with tempfile.TemporaryDirectory(prefix="ssh-install-") as name:
            exercise(os.path.abspath(sys.argv[1]), sys.argv[2], Path(name))
    except (Failure, OSError, ValueError, subprocess.SubprocessError) as error:
        text = str(error) if isinstance(error, Failure) else type(error).__name__
        print(f"FAILED: {text}", file=sys.stderr)
        return 1
    print("installation over SSH through the QEMU tty: all checks passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
