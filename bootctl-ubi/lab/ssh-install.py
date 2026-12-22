import base64
import hashlib
import json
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
PLAN = tuple((mode, slot) for slot in "ab" for mode in ("cut", "stall", "install", "replay"))
EXPECTED_STATUS = {"cut": 1, "stall": 1, "install": 0, "replay": 1}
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
ROUNDS_SECONDS = 3600
ROUNDS_SUMMARY = r"LAB hasshrounds ok installs=50 rollbacks=25 confirmations=75 seq=177 seconds=[0-9]+"
ROUNDS_EVENTS = ("install", "try", "confirm", "install", "try", "confirm", "try-retained", "confirm") * 25
CORE_SECONDS = 1200
HOME_SECONDS = 900
ANSWER_SECONDS = 25
STATUS_SECONDS = 2
STATUS_PERIOD = 0.5
TEST_CONTROLLER_KEY = b"c0" * 32 + b"\n"
REGISTRY_HEADER = "opendot-ota-registry 2"
DEVICE_KEY = re.compile(r"[0-9a-f]{64}")
CORE_SUMMARY = r"LAB hassh ok lost_receipt=1 interrupted=1 installs=2 rollbacks=1 seq=8 seconds=[0-9]+"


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
        check(not line.startswith(("io ", "client ", "control-key ")), "the serial console echoed a test frame")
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

    def drain(self):
        while True:
            ready, _, _ = select.select([self.output], [], [], 0)
            if not ready:
                break
            try:
                data = os.read(self.output, 65536)
            except BlockingIOError:
                break
            if not data:
                self.ended = True
                break
            self.buffer += data
        while True:
            end = self.buffer.find(b"\n")
            if end < 0:
                check(len(self.buffer) <= LINE_LIMIT, "a guest line is too long")
                check(not self.ended, "the guest stopped while Core was running")
                return
            check(end <= LINE_LIMIT, "a guest line is too long")
            raw, self.buffer = self.buffer[:end], self.buffer[end + 1:]
            line = raw.removesuffix(b"\r").decode("ascii", errors="replace")
            check(line != "ODSSH" and not line.startswith("ODSSH "), "the guest sent an unrequested ODSSH line")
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


def kill_controller(process):
    process.kill()
    check(process.wait(10) == -signal.SIGKILL, "the controller was not killed")


def relay(guest, connection, deadline, crash=None, on_switch=None):
    ended = False
    while True:
        fields = guest.odssh(deadline)
        if len(fields) == 2 and fields[0] == "switch":
            check(on_switch is not None, "unexpected switch during upload")
            on_switch(fields[1])
            on_switch = None
            continue
        if fields == ["held"]:
            check(crash is not None, "unexpected withheld receipt")
            kill_controller(crash)
            crash = None
            guest.send("killed\n")
            continue
        if fields == ["closed"]:
            check(crash is None, "the SSH session ended before the crash")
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


def stop_gently(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(20)
        except subprocess.TimeoutExpired:
            pass
    stop(process)


def approval_package(text, version):
    found = [line.split(" ", 2)[2] for line in text.split("\n") if line.startswith(f"build {version} ")]
    check(len(found) == 1, f"the approval does not list {version} once")
    return found[0]


def core_request(guest):
    fields = guest.odssh(time.monotonic() + REQUEST_SECONDS)
    check(len(fields) == 4 and fields[0] == "core", "the guest did not send its core request")
    _, device, approver, approved = fields
    check(DEVICE_KEY.fullmatch(device) is not None, "the device key is malformed")
    check(APPROVER.fullmatch(approver) is not None, "the approver is malformed")
    check(len(approved) <= APPROVED_HEX_LIMIT and HEX.fullmatch(approved) is not None,
          "the approved list is malformed")
    return device, approver, bytes.fromhex(approved)


def prepare_state(controller, state, device, approved, packages, device_socket):
    run(controller, "init", state)
    key = state / "controller.key"
    key.unlink()
    private_file(key, TEST_CONTROLLER_KEY)
    text = approved.decode("ascii")
    approval_package(text, "0.9")
    running = approval_package(text, "1.0")
    entries = [f"build 1.0 {running}"]
    versions = ["1.0"]
    for index, package in enumerate(packages, 1):
        check(approval_package(text, f"1.{index}") == package, "unexpected approved package")
        versions.append(f"1.{index}")
        entries.append(f"build {versions[-1]} {package}")
    private_file(state / "approved", approved)
    entries.append(f"device one {device} simulation:{device_socket} {versions[-1]} {','.join(versions)}")
    registry = "\n".join([REGISTRY_HEADER, *entries, ""])
    private_file(state / "registry", registry.encode("ascii"))


def api(socket_path, command):
    try:
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
            client.settimeout(STATUS_SECONDS)
            client.connect(str(socket_path))
            client.sendall((command + "\n").encode("ascii"))
            data = b""
            while not data.endswith(b"\n") and len(data) <= LINE_LIMIT:
                chunk = client.recv(65536)
                if not chunk:
                    break
                data += chunk
    except OSError:
        return False
    try:
        return json.loads(data)
    except ValueError:
        return False


def initial_ready(socket_path):
    status = api(socket_path, "status")
    devices = status.get("devices") if isinstance(status, dict) and status.get("ok") is True else None
    if not isinstance(devices, list) or len(devices) != 1 or not isinstance(devices[0], dict):
        return False
    running = devices[0].get("running")
    return devices[0].get("reachable") is True and isinstance(running, dict) and running.get("version") == "1.0"


def check_pin_change(control_socket, control_dir, duplicate, commands, ssh):
    limit = time.monotonic() + 3
    while not initial_ready(control_socket):
        check(time.monotonic() < limit, "first signed observation was not accepted")
        time.sleep(0.01)
    pin = control_dir / "known_hosts"
    original_pin = pin.read_bytes()
    pin.write_bytes((duplicate / "known_hosts").read_bytes())
    try:
        limit = time.monotonic() + 5
        while True:
            status = api(control_socket, "status")
            check(status and status["ok"], "controller status unavailable during pin test")
            if not status["devices"][0]["reachable"]:
                break
            check(time.monotonic() < limit, "changed control pin did not stop observation")
            ready, _, _ = select.select([commands, ssh], [], [], 0.05)
            check(not ready, "a changed control pin allowed a connection")
    finally:
        pin.write_bytes(original_pin)


def control(guest, connection, process, events, rounds, change_approval):
    killed = False

    def before_reply(command):
        nonlocal killed
        if command == "reach":
            check(not rounds and events == ["try"], "unexpected approval change during reach")
            change_approval()
            guest.send("changed\n")
            return
        expected = ROUNDS_EVENTS if rounds else ("try", "confirm", "try-retained", "confirm")
        check(command in ("try", "try-retained", "confirm") and
              len(events) < len(expected) and command == expected[len(events)],
              "repeated or out-of-order trial or confirmation")
        events.append(command)
        if not rounds and len(events) in (1, 4):
            kill_controller(process)
            killed = True
            print(f"ok: killed controller before delivering the {command} reply", flush=True)
        guest.send("killed\n" if killed else "release\n")

    with connection:
        connection.settimeout(WRITE_SECONDS)
        guest.send("control\n")
        relay(guest, connection, time.monotonic() + ANSWER_SECONDS, on_switch=before_reply)
    return killed


def accept_local(listener):
    try:
        connection, address = listener.accept()
    except BlockingIOError:
        return None
    if listener.family == socket.AF_INET and address[0] != "127.0.0.1":
        connection.close()
        return None
    connection.setblocking(True)
    return connection


def restart_journals(journal, registry):
    builds = {m[1]: m[2] for m in re.finditer(rb"(?m)^build (1\.[01]) \d+ ([0-9a-f]{64} \d+ [0-9a-f]{64})$", registry)}
    change = {b"1.0": b"1.1", b"1.1": b"1.0"}
    open_job = re.compile(rb"(?m)^(job one [0-9a-f]{32} (?:install|rollback) )(1\.[01])"
                          rb"( \d+ \S+ \S+ [0-9a-f]{64} )([0-9a-f]{64} \d+ [0-9a-f]{64})((?: [0-9a-f]{64} \d+ [0-9a-f]{64})?)$")
    named, count = open_job.subn(lambda m: m[1] + change[m[2]] + m[3] + m[4] + m[5], journal)
    rebound, rebound_count = open_job.subn(lambda m: m[1] + change[m[2]] + m[3] + builds[change[m[2]]] + m[5], journal)
    check(count == 1 and rebound_count == 1, "expected exactly one open job at restart")
    return named, rebound


def core(guest, controller, root, private, state, packages, rounds):
    guest.deadline = time.monotonic() + (ROUNDS_SECONDS if rounds else CORE_SECONDS)
    device, approver, approved = core_request(guest)
    shared = root / "shared"
    shared.mkdir(mode=0o700)
    device_socket, control_socket = root / "device.sock", shared / "control.sock"
    prepare_state(controller, state, device, approved, packages, device_socket)
    environment = {key: value for key, value in os.environ.items() if not key.startswith("SSH_")}
    repo = Path(__file__).resolve().parents[2]
    with socket.socket() as commands, socket.socket() as ssh:
        commands.bind(("127.0.0.1", 0))
        commands.listen(2)
        commands.setblocking(False)
        command_port = str(commands.getsockname()[1])
        control_dir = root / "control-key"
        control_args = ["--lab-control-ssh", control_dir, command_port]
        ssh.bind(("127.0.0.1", 0))
        ssh.listen(2)
        ssh.setblocking(False)
        port = ssh.getsockname()[1]
        lab = ["--lab-install-ssh", private, "root", "127.0.0.1", str(port), approver, "1"]
        base = [controller, "serve", state, control_socket]

        def refused(args, reason):
            result = subprocess.run(base + args, capture_output=True, timeout=5, env=environment, cwd=root)
            check(result.returncode == 1 and reason in result.stderr and not control_socket.exists(),
                  "invalid lab configuration was not refused as expected")

        refused(lab, b"lab SSH options need --simulation")
        for seq in ("0", "01", "-1"):
            refused(["--simulation", *lab[:-1], seq], b"usage:")
        refused(["--simulation", *lab[:3], "192.0.2.1", *lab[4:]], b"usage:")
        refused(["--simulation", *lab, *lab], b"usage:")
        registry = state / "registry"
        original = registry.read_bytes()
        registry.write_bytes(original + f"device two {approver} simulation:{root}/two.sock 1.1 1.0,1.1\n".encode())
        refused(["--simulation", *lab], b"one simulated device")
        registry.write_bytes(original)
        refused(["--simulation", *control_args], b"requires lab install")
        refused(["--simulation", *lab, *control_args, *control_args], b"usage:")
        refused(["--simulation", *lab, *control_args[:-1], str(port)], b"separate identity")
        refused(["--simulation", *lab, "--lab-control-ssh", private, command_port], b"separate identity")
        refused(["--simulation", *lab, *control_args[:-1], "0"], b"usage:")
        duplicate = root / "duplicate"
        duplicate.mkdir(mode=0o700)
        private_file(duplicate / "identity", (private / "identity").read_bytes())
        private_file(duplicate / "known_hosts", (private / "known_hosts").read_bytes())
        refused(["--simulation", *lab, "--lab-control-ssh", duplicate, command_port], b"separate identity")
        (duplicate / "identity").write_bytes((control_dir / "identity").read_bytes())
        other = (root / "client.pub").read_text().split()[1]
        (duplicate / "known_hosts").write_text(f"opendot ssh-ed25519 {other}\n")
        refused(["--simulation", *lab, "--lab-control-ssh", duplicate, command_port], b"same host pin")
        reason = b"matching signed approval"
        for version in (b"1.0", b"1.1"):
            registry.write_bytes(original.replace(version, b"9.9"))
            refused(["--simulation", *lab], reason)
        registry.write_bytes(original.replace(b"build 1.0 ", b"build temp ")
                            .replace(b"build 1.1 ", b"build 1.0 ").replace(b"build temp ", b"build 1.1 "))
        refused(["--simulation", *lab], reason)
        registry.write_bytes(original)
        refused(["--simulation", *lab[:-1], "2"], reason)
        approval_path = state / "approved"
        approval_path.unlink()
        refused(["--simulation", *lab], reason)
        private_file(approval_path, approved[:-1])
        refused(["--simulation", *lab], reason)
        bad_signature = approved[:-2] + (b"0" if approved[-2:-1] != b"0" else b"1") + b"\n"
        approval_path.write_bytes(bad_signature)
        refused(["--simulation", *lab], reason)
        approval_path.write_bytes(approved)
        refused(["--simulation", *lab[:-2], device, "1"], reason)
        backup = root / "approved-original"
        approval_path.rename(backup)
        approval_path.symlink_to(backup)
        refused(["--simulation", *lab], reason)
        approval_path.unlink()
        backup.rename(approval_path)
        check(not select.select([commands, ssh], [], [], 0)[0], "invalid configuration reached SSH")
        print("ok: 23 invalid lab configurations refused", flush=True)

        def check_restart():
            journal = state / "journal"
            original = journal.read_bytes()
            other = root / "refused.sock"
            named, rebound = restart_journals(original, registry.read_bytes())
            cases = ((named, lab, b"another build"),
                     (rebound, lab, b"trial ledger does not match"),
                     (original, [*lab[:-1], "2"], reason),
                     (original, [*lab[:-2], device, "1"], reason))
            for altered, settings, expected in cases:
                try:
                    journal.write_bytes(altered)
                    result = subprocess.run([controller, "serve", state, other, "--simulation", *settings, *control_args],
                                            capture_output=True, timeout=5, env=environment, cwd=root)
                    check(result.returncode == 1 and expected in result.stderr and not other.exists(),
                          "restart accepted a different signed version or approval for the recorded trial")
                finally:
                    journal.write_bytes(original)
            print("ok: restart refused a job inconsistent with its recorded trial or approval", flush=True)

        def start():
            return subprocess.Popen(
                base + ["--simulation", "--idle-ms", "500", "--step-ms", "100", "--link-timeout-ms", "30000", *lab, *control_args],
                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, env=environment, cwd=root,
            )

        request = "1" * 32
        upload = f"install {request} one 1.1"
        result = f"result {request}"
        lost = {"ok": True, "state": "failed", "error": "transfer_unknown"}
        done = {"ok": True, "state": "done", "error": None}
        process = start()
        home = None
        home_log = root / "core.log"
        try:
            events = []
            command_sessions = 0
            startup_deadline = time.monotonic() + REQUEST_SECONDS
            submitted = False
            approval_probe = "2" * 32
            checking_approval = False
            changed_request = None
            approval_recovered = False

            def wait_for_warning(warning):
                until = time.monotonic() + ANSWER_SECONDS
                while warning not in home_log.read_bytes().splitlines():
                    check(home.poll() is None and time.monotonic() < until,
                          f"missing Core warning before the next SSH session: {warning.decode()}")
                    time.sleep(0.1)

            def change_approval():
                nonlocal changed_request
                check(reach_warning and changed_request is None and approval_path.read_bytes() == approved,
                      "approval change was repeated or out of order")
                job = api(control_socket, "status")["devices"][0]["job"]
                check(job["trial"] and job["op"] == "install" and job["request"] == requests[-1],
                      "approval change outside the expected install trial")
                changed_request = job["request"]
                approval_path.write_bytes(bad_signature)

            reach_warning = False
            withheld = False
            restored = False
            requests = []
            checked = 0.0
            home_deadline = None
            while True:
                check(process.poll() is None, f"the controller exited with status {process.returncode}")
                now = time.monotonic()
                check(now < guest.deadline, "the Core exercise did not finish in time")
                if not submitted:
                    check(now < startup_deadline, "initial signed observation over SSH was unavailable")
                if home is None and now - checked >= STATUS_PERIOD:
                    checked = now
                    if initial_ready(control_socket):
                        if not rounds:
                            if not submitted:
                                if not checking_approval:
                                    print("ok: signed observation recovered after restoring the control host pin", flush=True)
                                    approval_path.write_bytes(approved[:-1])
                                    check(api(control_socket, f"install {approval_probe} one 1.1") == {"ok": True},
                                          "approval probe did not start")
                                    checking_approval = True
                                    continue
                                rejected = api(control_socket, f"result {approval_probe}")
                                if rejected and rejected.get("state") == "open":
                                    continue
                                check(rejected == {"ok": True, "state": "failed", "error": "approval_not_available"},
                                      "a changed approval was not refused before transfer")
                                approval_path.write_bytes(approved)
                                print("ok: a changed signed list prevented transfer, original list restored", flush=True)
                                check(api(control_socket, upload) == {"ok": True}, "initial upload was refused")
                                submitted = True
                                continue
                            if not requests:
                                continue
                            check(api(control_socket, result) == lost, "the lost receipt did not survive restart")
                            check(api(control_socket, upload) == {"ok": True} and api(control_socket, result) == lost,
                                  "repeating the request ID changed the outcome")
                            check(api(control_socket, f"rollback {request} one") ==
                                  {"ok": False, "error": "request_reused"}, "the request ID was reused for rollback")
                            recovered = api(control_socket, "status")["devices"][0]
                            check(recovered["last"] == {"request": request, "op": "install", "version": "1.1",
                                                        "error": "transfer_unknown"} and
                                  recovered["job"] is None and recovered["previous"] is None and
                                  recovered["running"]["committed"] and recovered["running"]["slot"] == "a",
                                  "the completed upload without a receipt changed the running or retained version")
                            print("ok: controller recovered transfer_unknown, starting Core", flush=True)
                        submitted = True
                        with home_log.open("xb") as output:
                            home = subprocess.Popen(
                                ["sh", repo / "tools" / "ha-ota-check.sh", "ubi-ssh-rounds" if rounds else "ubi-ssh", shared],
                                stdin=subprocess.DEVNULL, stdout=None if rounds else output, env=environment, cwd=root,
                            )
                        home_deadline = guest.deadline if rounds else now + HOME_SECONDS
                if home is not None:
                    status = home.poll()
                    if status is not None:
                        check(status == 0, f"the Home Assistant check exited with status {status}")
                        break
                    check(now < home_deadline, "the Home Assistant check did not finish in time")
                if withheld and not restored:
                    check(len(events) == 3, "rollback confirmed without approval")
                    status = api(control_socket, "status")["devices"][0]
                    if (status["note"] == "approval_not_available" and
                            b"ok: Core displays the trial approval warning" in home_log.read_bytes().splitlines()):
                        check(status["job"]["trial"] and status["job"]["op"] == "rollback",
                              "approval change lost the rollback order")
                        private_file(approval_path, approved)
                        restored = True
                        print("ok: missing approval withheld rollback confirmation until restored", flush=True)
                guest.drain()
                ready, _, _ = select.select([commands, ssh, guest.output], [], [], 0.1)
                if commands in ready:
                    if not rounds and len(events) == 1 and not reach_warning:
                        status = api(control_socket, "status")["devices"][0]
                        if status["note"] == "commit_unreachable":
                            check(status["job"]["trial"] and status["job"]["op"] == "install",
                                  "reachability failure lost the install order")
                            wait_for_warning(b"ok: Core displays the trial reachability warning")
                            reach_warning = True
                    if changed_request is not None and not approval_recovered:
                        status = api(control_socket, "status")["devices"][0]
                        check(status["note"] == "approval_not_available" and events == ["try"]
                              and status["job"]["trial"] and status["job"]["request"] == changed_request,
                              "controller did not withhold confirmation after approval changed during reach")
                        wait_for_warning(b"ok: Core displays the changed approval warning during install")
                        check(approval_path.read_bytes() == bad_signature, "changed approval disappeared")
                        approval_path.write_bytes(approved)
                        approval_recovered = True
                        print("ok: changed approval withheld install confirmation after reach", flush=True)
                    connection = accept_local(commands)
                    if connection is not None:
                        command_sessions += 1
                        if control(guest, connection, process, events, rounds, change_approval):
                            check_restart()
                            process = start()
                        if not rounds and len(events) == 3 and not withheld:
                            approval_path.unlink()
                            withheld = True
                        if not rounds and command_sessions == 1:
                            check_pin_change(control_socket, control_dir, duplicate, commands, ssh)
                if ssh in ready:
                    connection = accept_local(ssh)
                    if connection is not None:
                        with connection:
                            job = api(control_socket, "status")["devices"][0]["job"]
                            check(job and job["op"] == "install" and not job["trial"] and
                                  job["request"] not in requests, "unexpected or repeated install request")
                            if rounds:
                                check(home is not None and len(events) < len(ROUNDS_EVENTS) and
                                      ROUNDS_EVENTS[len(events)] == "install",
                                      "out-of-order SSH transfer")
                                check(job["version"] == ("1.1", "1.2", "1.3", "1.2")[len(requests) % 4],
                                      "wrong install version")
                                if requests:
                                    check(api(control_socket, f"result {requests[-1]}") == done,
                                          "preceding install did not complete")
                                events.append("install")
                                mode = "install"
                            else:
                                check(submitted and len(requests) < 3 and (not requests or home is not None),
                                      "unexpected SSH transfer after restart")
                                check(job["version"] == "1.1" and (requests or job["request"] == request),
                                      "SSH upload has no matching pending install")
                                mode = ("lost", "cut", "install")[len(requests)]
                            requests.append(job["request"])
                            guest.send(f"transfer {mode}\n")
                            connection.settimeout(WRITE_SECONDS)
                            relay(guest, connection, time.monotonic() + REQUEST_SECONDS,
                                  process if mode == "lost" else None)
                        if mode == "lost":
                            process = start()
                        print(f"ok: SSH transfer {mode}", flush=True)
            if rounds:
                check(tuple(events) == ROUNDS_EVENTS and len(requests) == 50, "incomplete SSH rounds")
                final = api(control_socket, "status")["devices"][0]
                check(final["job"] is None and final["running"]["version"] == "1.1" and
                      final["running"]["slot"] == "b" and final["running"]["committed"], "wrong final boot")
                results = [(requests[-1], done)]
            else:
                check(reach_warning, "missing trial reachability warning")
                check(approval_recovered, "approval did not recover during install")
                check(restored and len(events) == 4, "missing approval recovery, trial or confirmation")
                check(len(requests) == 3, "missing SSH transfer")
                results = zip(requests, (lost, lost, done), strict=True)
            print(f"ok: {command_sessions} SSH control sessions, {len(events)} ordered events", flush=True)
            for identifier, expected in results:
                check(api(control_socket, f"result {identifier}") == expected,
                      "a later operation changed an earlier install result")
        finally:
            if home is not None:
                stop_gently(home)
            stop_gently(process)
            if home is not None and not rounds:
                print(home_log.read_text(), end="", flush=True)
    guest.send("finish\n")
    guest.rest()
    if not rounds:
        expected = "LAB SSH approval changed=1 fresh_reach=1 same_boot=1 records=unchanged"
        check([line for line in guest.reports if line.startswith("LAB SSH approval")] == [expected],
              "missing or repeated approval change during reach")
    trials = 75 if rounds else 2
    expected = f"LAB SSH reach trials={trials} stale={trials} refused=1 wrong_boot=1 lost=1"
    check([line for line in guest.reports if line.startswith("LAB SSH reach ")] == [expected],
          "missing or repeated SSH reachability check")
    check(sum(bool(re.fullmatch(ROUNDS_SUMMARY if rounds else CORE_SUMMARY, line)) for line in guest.reports) == 1, "wrong Core SSH totals")
    check(guest.reports.count("LAB PASSED") == 1, "the guest did not report LAB PASSED")
    status = guest.finish()
    check(status == 0, f"docker exited with status {status}")


def deadlines(reports):
    expected = []
    for slot, active in (("a", "b"), ("b", "a")):
        expected.append(f"LAB SSH timeout slot={slot} expired=300 late=refused active={active} records=unchanged")
        expected.append(f"LAB SSH commit-timeout slot={slot} marked=yes expired=900 reserve=refused "
                        f"replay=refused active={active} records=unchanged")
    actual = [line for line in reports if line.startswith(("LAB SSH timeout", "LAB SSH commit-timeout"))]
    check(actual == expected, "missing, repeated or unexpected SSH trial deadline report")


def reconnects(reports):
    expected = []
    for slot in ("a", "b"):
        expected.append(f"LAB SSH reconnect slot={slot} offline=285 reach=290 confirmed=295 "
                        f"records=unchanged reboot=committed")
    actual = [line for line in reports if line.startswith("LAB SSH reconnect")]
    check(actual == expected, "missing, repeated or unexpected SSH reconnect report")


def exercise(controller, name, root, with_core, rounds):
    docker, keygen = program("docker"), program("ssh-keygen")
    private, state = root / "private", root / "state"
    builds = state / "builds" if with_core else root / "builds"
    for directory in (private, state, builds) if with_core else (private, builds):
        directory.mkdir(mode=0o700)
    def identity(name, directory):
        run(keygen, "-q", "-t", "ed25519", "-N", "", "-C", "", "-f", root / name)
        private_file(directory / "identity", (root / name).read_bytes())
        kind, public = (root / f"{name}.pub").read_text().split()[:2]
        check(kind == "ssh-ed25519", "the client key is not ed25519")
        return public

    client = identity("client", private)

    def package(system, fit):
        private_file(builds / f"{sha256(system)}.sqfs", system)
        private_file(builds / f"{sha256(fit)}.itb", fit)
        return f"{len(fit)} {sha256(fit)} {len(system)} {sha256(system)}"

    if rounds:
        packages = [package(bytes([0x50 + i]) * 8192, bytes([0x30 + i]) * 4097) for i in range(1, 4)]
    else:
        packages = [package(SYSTEM, FIT)]

    guest = Guest(docker, name)
    try:
        private_file(private / "known_hosts", f"opendot ssh-ed25519 {host_key(guest)}\n".encode())
        guest.send(f"client {client}\n")
        if with_core:
            control_dir = root / "control-key"
            control_dir.mkdir(mode=0o700)
            control_key = identity("command", control_dir)
            private_file(control_dir / "known_hosts", (private / "known_hosts").read_bytes())
            check(client != control_key, "duplicate control key")
            guest.send(f"control-key {control_key}\n")
            core(guest, controller, root, private, state, packages, rounds)
            return
        for index, (mode, slot) in enumerate(PLAN):
            transfer(guest, controller, root, private, builds, index, mode, slot, packages[0])
        guest.rest()
        deadlines(guest.reports)
        reconnects(guest.reports)
        for slot, active in (("a", "b"), ("b", "a")):
            marker = (f"LAB SSH slot={slot} interrupted=torn eof=timeout concurrent=busy retry=verified replay=writes-0 "
                      f"confirmed=yes rollback=yes active={active}")
            check(guest.reports.count(marker) == 1, f"missing or repeated result for slot {slot}")
        summary = (r"LAB sshinstall ok installs=2 interrupted=2 eof_timeouts=2 busy=2 replays=2 replay_writes=0 "
                   r"confirmations=2 rollbacks=2 seconds=[0-9]+")
        check(sum(bool(re.fullmatch(summary, line)) for line in guest.reports) == 1, "wrong SSH installation totals")
        check(guest.reports.count("LAB PASSED") == 1, "the guest did not report LAB PASSED")
        status = guest.finish()
        check(status == 0, f"docker exited with status {status}")
    except BaseException:
        stop(guest.process)
        raise


def main():
    mode = sys.argv[3:]
    if (len(sys.argv) < 3 or CONTAINER_ID.fullmatch(sys.argv[2]) is None or
            mode not in ([], ["--core"], ["--core-rounds"])):
        print("usage: python3 -IB bootctl-ubi/lab/ssh-install.py CONTROLLER DOCKER_CONTAINER_ID [--core|--core-rounds]",
              file=sys.stderr)
        return 2
    os.umask(0o077)
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    try:
        with tempfile.TemporaryDirectory(prefix="ssh-install-") as name:
            exercise(os.path.abspath(sys.argv[1]), sys.argv[2], Path(name), bool(mode), mode == ["--core-rounds"])
    except (Failure, OSError, ValueError, subprocess.SubprocessError) as error:
        text = str(error) if isinstance(error, Failure) else type(error).__name__
        print(f"FAILED: {text}", file=sys.stderr)
        return 1
    print("installation over SSH through the QEMU tty: all checks passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
