import base64
import contextlib
import hashlib
import json
import os
import pwd
import select
import shlex
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import time
import zlib
from pathlib import Path

COMMAND = "/usr/bin/opendot-boot-observe --cannoli-read-only --query-stdin "
CONTEXT = b"opendot boot observation 2\0"
PKCS8 = bytes.fromhex("302e020100300506032b657004220420")
UNAVAILABLE = b'{"ok":false,"error":"unavailable"}\n'
MALFORMED = b'{"ok":false,"error":"malformed"}\n'
OBSERVATION = {
    "boot_id": bytes(range(1, 17)).hex(),
    "slot": "b",
    "reason": "trial",
    "fail_count": 0,
    "boot_seq": 7,
    "current_seq": 8,
    "standing": "committed",
    "build": {"fit_sha256": "66" * 32, "system_bytes": 4096, "system_sha256": "62" * 32},
}
BAD_REPLIES = (
    "empty", "short", "trailing", "late-trailing", "doubled", "banner", "corrupt",
    "foreign", "replay", "exit-after-reply", "exit-without-reply",
)
SLOT_COMMAND = "/usr/bin/opendot-boot-observe --cannoli-read-only --verify-slot-stdin "
APPROVED_CONTEXT = b"opendot approved builds 1\0"
VERIFIED_FIELDS = (
    "slot", "approval", "version", "fit_bytes", "system_bytes", "fit_sha256", "system_sha256", "approver",
)
WRONG_FIELDS = {
    "wrong-slot": ("slot", "b"),
    "wrong-approval": ("approval", "8"),
    "wrong-version": ("version", "0.9"),
    "wrong-fit-bytes": ("fit_bytes", "8192"),
    "wrong-system-bytes": ("system_bytes", "8192"),
    "wrong-fit-hash": ("fit_sha256", "a1" * 32),
    "wrong-system-hash": ("system_sha256", "a2" * 32),
    "wrong-key": ("approver", "a3" * 32),
}
BAD_SLOT_REPLIES = tuple(WRONG_FIELDS) + (
    "uppercase-hash", "empty", "unterminated", "trailing", "late-trailing", "doubled", "banner",
    "exit-after-reply", "exit-without-reply",
)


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


def signed_reply(openssl, seed, nonce):
    with tempfile.TemporaryDirectory(prefix="boot-peer-") as name:
        key, message = Path(name, "key"), Path(name, "message")
        private_file(key, PKCS8 + seed)
        public = run(openssl, "pkey", "-inform", "DER", "-in", key, "-pubout", "-outform", "DER")[-32:]
        header = bytearray(64)
        struct.pack_into("<4sHHIBBB", header, 0, b"ODBR", 1, 64, 8, 1, 7, 3)
        header[24:40] = b"a" * 8 + b"b" * 8
        struct.pack_into("<I", header, 60, zlib.crc32(header[:60]))
        body = (public + nonce + os.urandom(32) + bytes(range(1, 17))
                + struct.pack("<BBBBII", 1, 1, 0, 1, 7, 4096) + b"f" * 32 + b"b" * 32 + bytes(4) + header)
        private_file(message, CONTEXT + body)
        signature = run(openssl, "pkeyutl", "-sign", "-rawin", "-keyform", "DER", "-inkey", key, "-in", message)
    check(len(body) == 256 and len(signature) == 64, "the synthetic reply has an unexpected size")
    return public, body + signature


def answer_query(state):
    with open(state / "launches", "ab") as launches:
        launches.write(b"x")
    settings = json.loads((state / "settings").read_text())
    mode = (state / "mode").read_text()
    if mode == "core":
        turn = (state / "launches").stat().st_size
        mode = {3: "replay", 5: "foreign"}.get(turn, "good")
    check(os.environ.get("SSH_ORIGINAL_COMMAND") == COMMAND + settings["pin"], "the remote command differs")
    check("SSH_TTY" not in os.environ and not os.isatty(0), "the remote command has a terminal")
    query = sys.stdin.buffer.read()
    check(len(query) == 72, f"the query has {len(query)} bytes instead of 72")
    seed, magic, nonce = query[:32], query[32:40], query[40:]
    check(magic == b"ODREAD2\n", "the challenge header differs")
    public, good = signed_reply(settings["openssl"], seed, nonce)
    check(public.hex() == settings["pin"], "the seed does not belong to the pinned key")
    with open(state / "nonces", "a") as nonces:
        nonces.write(nonce.hex() + "\n")
    reply, status = good, 0
    if mode == "hang":
        signal.alarm(25)
        time.sleep(20)
        return 1
    if mode == "empty":
        reply = b""
    elif mode == "short":
        reply = good[:-1]
    elif mode == "trailing":
        reply = good + b"\n"
    elif mode == "doubled":
        reply = good * 2
    elif mode == "banner":
        reply = b"hello\n" + good
    elif mode == "corrupt":
        reply = good[:-64] + bytes([good[-64] ^ 1]) + good[-63:]
    elif mode == "foreign":
        reply = signed_reply(settings["openssl"], os.urandom(32), nonce)[1]
    elif mode == "replay":
        reply = (state / "last").read_bytes()
    elif mode == "exit-after-reply":
        status = 3
    elif mode == "exit-without-reply":
        reply, status = b"", 3
    else:
        check(mode in ("good", "late-trailing"), "the peer mode is unknown")
    if mode == "good":
        (state / "last").write_bytes(good)
    sys.stdout.buffer.write(reply)
    sys.stdout.buffer.flush()
    if mode == "late-trailing":
        time.sleep(0.3)
        sys.stdout.buffer.write(b"\n")
        sys.stdout.buffer.flush()
    with open(state / "served", "a") as served:
        served.write(mode + "\n")
    return status


def verified_line(fields):
    fields = dict(fields)
    return ("verified " + " ".join(f"{name}={fields[name]}" for name in VERIFIED_FIELDS) + "\n").encode()


def answer_slot(state, settings):
    with open(state / "launches", "ab") as launches:
        launches.write(b"x")
    mode = (state / "mode").read_text()
    check(os.environ.get("SSH_ORIGINAL_COMMAND") == f"{SLOT_COMMAND}{settings['slot']} {settings['approver']}",
          "the remote command differs")
    check("SSH_TTY" not in os.environ and not os.isatty(0), "the remote command has a terminal")
    check(sys.stdin.buffer.read() == bytes.fromhex(settings["input"]), "the verification input differs")
    fields = dict(settings["fields"])
    if mode in WRONG_FIELDS:
        name, value = WRONG_FIELDS[mode]
        fields[name] = value
    elif mode == "uppercase-hash":
        fields["fit_sha256"] = fields["fit_sha256"].upper()
    good = verified_line(fields)
    reply, status = good, 0
    if mode == "empty":
        reply = b""
    elif mode == "unterminated":
        reply = good[:-1]
    elif mode == "trailing":
        reply = good + b"x"
    elif mode == "doubled":
        reply = good * 2
    elif mode == "banner":
        reply = b"hello\n" + good
    elif mode == "exit-after-reply":
        status = 3
    elif mode == "exit-without-reply":
        reply, status = b"", 3
    else:
        check(mode in ("good", "late-trailing", "uppercase-hash") or mode in WRONG_FIELDS, "the peer mode is unknown")
    sys.stdout.buffer.write(reply)
    sys.stdout.buffer.flush()
    if mode == "late-trailing":
        time.sleep(0.3)
        sys.stdout.buffer.write(b"\n")
        sys.stdout.buffer.flush()
    with open(state / "served", "a") as served:
        served.write(mode + "\n")
    return status


def peer(state):
    def expired(*_):
        raise Failure("the query did not end in time")

    signal.signal(signal.SIGALRM, expired)
    signal.alarm(8)
    try:
        settings = json.loads((state / "settings").read_text())
        if "approver" in settings:
            return answer_slot(state, settings)
        return answer_query(state)
    except Exception as error:
        text = str(error) if isinstance(error, Failure) else type(error).__name__
        with open(state / "faults", "a") as faults:
            faults.write(text + "\n")
        return 4


def stop(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


class Server:
    def __init__(self, root, state, user, client_key):
        self.root = root
        self.sshd = program("sshd")
        self.log = root / "sshd.log"
        self.process = None
        with socket.socket() as chosen:
            chosen.bind(("127.0.0.1", 0))
            self.port = chosen.getsockname()[1]
        authorized = root / "authorized_keys"
        private_file(authorized, b"restrict " + client_key)
        command = shlex.join([sys.executable, "-IB", os.path.abspath(__file__), "--peer", str(state)])
        self.config = f"""ListenAddress 127.0.0.1
Port {self.port}
PidFile none
LogLevel VERBOSE
StrictModes no
UsePAM no
AllowUsers {user}
AuthenticationMethods publickey
PubkeyAuthentication yes
PasswordAuthentication no
KbdInteractiveAuthentication no
AuthorizedKeysFile "{authorized}"
PermitUserEnvironment no
PermitUserRC no
PermitTTY no
DisableForwarding yes
PrintMotd no
ForceCommand {command}
"""

    def text(self):
        return self.log.read_text(errors="replace") if self.log.exists() else ""

    def start(self, host_key):
        config = self.root / "sshd_config"
        config.write_text(f'HostKey "{host_key}"\n{self.config}')
        run(self.sshd, "-t", "-f", config)
        before = self.text().count("Server listening on")
        self.process = subprocess.Popen(
            [self.sshd, "-D", "-f", config, "-E", self.log],
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        deadline = time.monotonic() + 10
        while self.text().count("Server listening on") == before:
            check(self.process.poll() is None, "sshd stopped during its start")
            check(time.monotonic() < deadline, "sshd did not start in time")
            time.sleep(0.02)

    def stop(self):
        if self.process is not None:
            stop(self.process)


def lines(path):
    return path.read_text().splitlines() if path.exists() else []


class Bench:
    def __init__(self, state, server, controller, path, pin):
        self.state = state
        self.server = server
        self.controller = controller
        self.path = path
        self.pin = pin
        self.answers = []

    def ask(self, request=b"observe\n"):
        received = bytearray()
        deadline = time.monotonic() + 30
        with socket.socket(socket.AF_UNIX) as stream:
            stream.settimeout(30)
            stream.connect(str(self.path))
            stream.sendall(request)
            while True:
                left = deadline - time.monotonic()
                check(left > 0, "the controller did not answer in time")
                stream.settimeout(left)
                part = stream.recv(4096)
                if not part:
                    break
                received += part
                check(len(received) <= 4096, "the controller answered too much")
        self.answers.append(bytes(received))
        return bytes(received)

    def launches(self):
        path = self.state / "launches"
        return path.stat().st_size if path.exists() else 0

    def healthy(self, label):
        faults = lines(self.state / "faults")
        check(not faults, f"{label}: {faults[0] if faults else ''}")
        check(self.controller.poll() is None, f"{label}: the controller stopped")

    def sample(self, mode, label):
        (self.state / "mode").write_text(mode)
        launches = self.launches()
        served = len(lines(self.state / "served"))
        answer = self.ask()
        self.healthy(label)
        check(self.launches() == launches + 1, f"{label}: the observer was not launched exactly once")
        if mode == "good":
            check(answer.endswith(b"\n") and answer.count(b"\n") == 1, f"{label}: the answer is not one line")
            check(answer != UNAVAILABLE, f"{label}: the observation is unavailable")
            check(json.loads(answer) == {"ok": True, "device": self.pin, "observation": OBSERVATION},
                  f"{label}: the observation differs")
        else:
            check(answer == UNAVAILABLE, f"{label}: the reply was not refused")
        if mode != "late-trailing":
            check(lines(self.state / "served")[served:] == [mode], f"{label}: the peer did not send its reply")
        print(f"ok: {label}", flush=True)

    def refused(self, label, request=b"observe\n", expected=UNAVAILABLE):
        launches = self.launches()
        answer = self.ask(request)
        check(self.launches() == launches, f"{label}: the observer was launched")
        check(answer == expected, f"{label}: the answer differs")
        self.healthy(label)
        print(f"ok: {label}", flush=True)


def wait_ready(controller):
    received = b""
    deadline = time.monotonic() + 10
    while not received.endswith(b"\n"):
        left = deadline - time.monotonic()
        check(left > 0 and select.select([controller.stdout], [], [], left)[0], "the controller is not ready in time")
        part = os.read(controller.stdout.fileno(), 64)
        check(part, "the controller stopped before it was ready")
        received += part
    check(received == b"ready\n", "the controller did not report ready")


def exercise(controller_path, root, cleanup, scenario):
    keygen, openssl = program("ssh-keygen"), program("openssl")
    check(os.access("/usr/bin/ssh", os.X_OK), "/usr/bin/ssh is not installed")
    user = pwd.getpwuid(os.getuid()).pw_name
    private, state = root / "private", root / "state"
    state.mkdir(mode=0o700)
    pin = run(controller_path, "init-boot-key", private).decode().strip()
    check((private / "boot.pub").read_text() == pin + "\n", "boot.pub differs from the printed key")
    seed = (private / "boot.seed").read_bytes()
    (state / "settings").write_text(json.dumps({"pin": pin, "openssl": openssl}))

    for path in (root / "client", root / "host", root / "other-host"):
        run(keygen, "-q", "-t", "ed25519", "-N", "", "-C", "", "-f", path)
    identity = (root / "client").read_bytes()
    private_file(private / "identity", identity)
    kind, encoded = (root / "host.pub").read_text().split()[:2]
    check(kind == "ssh-ed25519", "the host key is not ed25519")
    private_file(private / "known_hosts", f"opendot {kind} {encoded}\n".encode())
    original = {path.name: (path.read_bytes(), path.stat().st_mode) for path in private.iterdir()}

    server = Server(root, state, user, (root / "client.pub").read_bytes())
    cleanup.callback(server.stop)
    server.start(root / "host")
    path = root / "boot.sock"
    environment = {key: value for key, value in os.environ.items() if not key.startswith("SSH_")}
    output = root / "controller.log"
    with open(output, "wb") as errors:
        controller = subprocess.Popen(
            [controller_path, "serve-boot-ssh", path, pin, private, user, "127.0.0.1", str(server.port)],
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=errors, env=environment, cwd=root,
        )
    cleanup.callback(controller.stdout.close)
    cleanup.callback(stop, controller)
    wait_ready(controller)
    bench = Bench(state, server, controller, path, pin)

    check(path.stat().st_mode & 0o777 == 0o600, "the local socket is open to others")
    bench.refused("an unknown request is refused without a launch", b"install\n", MALFORMED)
    check("Connection from" not in server.text(), "the controller connected before a request")
    if scenario == "core":
        (state / "mode").write_text("core")
        binary = Path(controller_path).parent
        subprocess.run([Path(__file__).with_name("ha-ota-check.sh"), controller_path,
                        binary / "opendot-ota-sim", binary / "ota-sim-supervisor", "boot-ssh", path, pin],
                       check=True, timeout=100)
        check(lines(state / "served") == ["good", "good", "replay", "good", "foreign", "good"],
              "Core did not request exactly six observations")
        bench.healthy("Core")
    else:
        bench.sample("good", "a signed observation is delivered")
        bench.sample("good", "a second observation uses a new challenge")

    if scenario == "replies":
        for mode in BAD_REPLIES:
            bench.sample(mode, f"a bad reply is refused ({mode})")
        bench.sample("good", "observations recover after bad replies")

        for _ in range(2):
            bench.sample("good", "observations within the limit succeed")
        bench.refused("a seventeenth attempt is refused")
    elif scenario == "outages":
        server.stop()
        bench.refused("a stopped server makes the observation unavailable")

        mark = len(server.text())
        server.start(root / "other-host")
        bench.refused("a server with another key is refused without a launch")
        attempt = server.text()[mark:]
        check("Connection from" in attempt, "the controller did not reach the server with another key")
        check("Accepted" not in attempt, "the controller authenticated to a server with another key")
        server.stop()

        server.start(root / "host")
        bench.sample("good", "observations recover with the original key")

        (state / "mode").write_text("hang")
        start = time.monotonic()
        check(bench.ask() == UNAVAILABLE and 13 < time.monotonic() - start < 18, "hang deadline failed")
        bench.sample("good", "observations recover after a hung command")
        for filename in ("identity", "known_hosts", "boot.pub", "boot.seed"):
            file = private / filename
            file.chmod(0o644)
            bench.refused("unsafe file mode refused for " + filename)
            file.chmod(0o600)
        hosts = private / "known_hosts"
        hosts.write_bytes(original["known_hosts"][0] * 2)
        bench.refused("extra host pin refused")
        hosts.write_bytes(original["known_hosts"][0])
        bench.sample("good", "observations recover with private files restored")

    nonces = lines(state / "nonces")
    check(len(nonces) == bench.launches() == len(set(nonces)), "a challenge was repeated")
    current = {path.name: (path.read_bytes(), path.stat().st_mode) for path in private.iterdir()}
    check(current == original, "the private directory changed")
    stop(controller)
    printed = controller.stdout.read() + output.read_bytes() + server.text().encode() + b"".join(bench.answers)
    secrets = [seed, seed.hex().encode(), base64.b64encode(seed).rstrip(b"=")]
    secrets += [line for line in identity.splitlines() if line and not line.startswith(b"-----")]
    check(not any(secret in printed for secret in secrets), "private key material was printed")
    print("ok: challenges are fresh, private files are unchanged and no private key is printed", flush=True)


def ed25519_sign(openssl, seed, message):
    with tempfile.TemporaryDirectory(prefix="boot-sign-") as name:
        key, data = Path(name, "key"), Path(name, "message")
        private_file(key, PKCS8 + seed)
        private_file(data, message)
        public = run(openssl, "pkey", "-inform", "DER", "-in", key, "-pubout", "-outform", "DER")[-32:]
        signature = run(openssl, "pkeyutl", "-sign", "-rawin", "-keyform", "DER", "-inkey", key, "-in", data)
    check(len(public) == 32 and len(signature) == 64, "the synthetic signature has an unexpected size")
    return public.hex(), signature.hex()


def approved_body(sequence, builds):
    lines = "".join(f"build {' '.join(str(field) for field in build)}\n" for build in builds)
    return f"opendot-ota-approved 2\nsequence {sequence}\n{lines}".encode()


def approved_list(openssl, seed, sequence, builds):
    body = approved_body(sequence, builds)
    public, signature = ed25519_sign(openssl, seed, APPROVED_CONTEXT + body)
    return public, body + f"signature {signature}\n".encode()


class SlotBench:
    def __init__(self, controller_path, root, state, server, private, user):
        self.controller_path = controller_path
        self.root = root
        self.state = state
        self.server = server
        self.private = private
        self.user = user
        self.environment = {key: value for key, value in os.environ.items() if not key.startswith("SSH_")}
        self.printed = []
        self.lists = 0

    def launches(self):
        path = self.state / "launches"
        return path.stat().st_size if path.exists() else 0

    def healthy(self, label):
        faults = lines(self.state / "faults")
        check(not faults, f"{label}: {faults[0] if faults else ''}")

    def write_list(self, data):
        self.lists += 1
        path = self.root / f"approved-{self.lists}"
        private_file(path, data)
        return path

    def attempt(self, slot, approver, sequence, version, listing, fields, mode):
        (self.state / "mode").write_text(mode)
        (self.state / "settings").write_text(json.dumps({
            "slot": slot,
            "approver": approver,
            "input": (f"{sequence} {version}\n".encode() + listing).hex(),
            "fields": fields,
        }))
        result = subprocess.run(
            [self.controller_path, "verify-slot-ssh", self.private, self.user, "127.0.0.1",
             str(self.server.port), slot, approver, str(sequence), version, self.write_list(listing)],
            stdin=subprocess.DEVNULL, capture_output=True, timeout=40, env=self.environment, cwd=self.root,
        )
        self.printed += [result.stdout, result.stderr]
        return result

    def accepted(self, label, slot, approver, sequence, version, listing, fields):
        launches = self.launches()
        served = len(lines(self.state / "served"))
        result = self.attempt(slot, approver, sequence, version, listing, fields, "good")
        self.healthy(label)
        check(self.launches() == launches + 1, f"{label}: the verifier was not launched exactly once")
        check(lines(self.state / "served")[served:] == ["good"], f"{label}: the peer did not send its reply")
        check(result.returncode == 0, f"{label}: the controller failed with status {result.returncode}")
        check(result.stdout == verified_line(fields), f"{label}: the controller printed another verdict")
        print(f"ok: {label}", flush=True)

    def bad_reply(self, label, mode, approver, listing, fields):
        launches = self.launches()
        served = len(lines(self.state / "served"))
        result = self.attempt("a", approver, 7, "1.0", listing, fields, mode)
        self.healthy(label)
        check(self.launches() == launches + 1, f"{label}: the verifier was not launched exactly once")
        if mode != "late-trailing":
            check(lines(self.state / "served")[served:] == [mode], f"{label}: the peer did not send its reply")
        check(result.returncode == 1 and result.stdout == b"", f"{label}: the reply was not refused")
        print(f"ok: {label}", flush=True)

    def refused(self, label, slot, approver, sequence, version, listing, fields, connects=False):
        launches = self.launches()
        mark = len(self.server.text())
        result = self.attempt(slot, approver, sequence, version, listing, fields, "good")
        self.healthy(label)
        check(self.launches() == launches, f"{label}: the verifier was launched")
        check(result.returncode == 1 and result.stdout == b"", f"{label}: the controller did not refuse")
        attempt = self.server.text()[mark:]
        if connects:
            check("Connection from" in attempt, f"{label}: the controller did not reach the server")
            check("Accepted" not in attempt, f"{label}: the controller authenticated")
        else:
            check("Connection from" not in attempt, f"{label}: the controller connected")
        print(f"ok: {label}", flush=True)


def exercise_slot(controller_path, root, cleanup):
    keygen, openssl = program("ssh-keygen"), program("openssl")
    check(os.access("/usr/bin/ssh", os.X_OK), "/usr/bin/ssh is not installed")
    user = pwd.getpwuid(os.getuid()).pw_name
    private, state = root / "private", root / "state"
    private.mkdir(mode=0o700)
    state.mkdir(mode=0o700)
    for path in (root / "client", root / "host", root / "other-host"):
        run(keygen, "-q", "-t", "ed25519", "-N", "", "-C", "", "-f", path)
    identity = (root / "client").read_bytes()
    private_file(private / "identity", identity)
    kind, encoded = (root / "host.pub").read_text().split()[:2]
    check(kind == "ssh-ed25519", "the host key is not ed25519")
    private_file(private / "known_hosts", f"opendot {kind} {encoded}\n".encode())
    original = {path.name: (path.read_bytes(), path.stat().st_mode) for path in private.iterdir()}

    seed, other_seed = os.urandom(32), os.urandom(32)
    fit, system = hashlib.sha256(os.urandom(4096)).hexdigest(), hashlib.sha256(os.urandom(4096)).hexdigest()
    builds = [
        ("0.9", 8192, hashlib.sha256(b"older fit").hexdigest(), 8192, hashlib.sha256(b"older system").hexdigest()),
        ("1.0", 4096, fit, 4096, system),
    ]
    approver, listing = approved_list(openssl, seed, 7, builds)
    _, foreign = approved_list(openssl, other_seed, 7, builds)
    signature_at = listing.rindex(b"signature ") + len(b"signature ")
    corrupt = listing[:signature_at] + (b"0" if listing[signature_at:signature_at + 1] != b"0" else b"1") \
        + listing[signature_at + 1:]
    tampered = listing.replace(f"build 1.0 4096 {fit}".encode(), f"build 1.0 4097 {fit}".encode())
    unsigned = approved_body(7, builds)

    def fields(slot):
        return [["slot", slot], ["approval", "7"], ["version", "1.0"], ["fit_bytes", "4096"],
                ["system_bytes", "4096"], ["fit_sha256", fit], ["system_sha256", system], ["approver", approver]]

    server = Server(root, state, user, (root / "client.pub").read_bytes())
    cleanup.callback(server.stop)
    server.start(root / "host")
    bench = SlotBench(controller_path, root, state, server, private, user)

    bench.accepted("slot a is verified against the approved list", "a", approver, 7, "1.0", listing, fields("a"))
    bench.accepted("slot b is verified against the approved list", "b", approver, 7, "1.0", listing, fields("b"))

    sequence = 2**64 - 1
    version = "v" * 64
    large = [(version, 4096, fit, 4096, system)]
    large.extend((str(i), 4096, hashlib.sha256(str(i).encode()).hexdigest(), 4096, system) for i in range(99))
    spare = 16384 - len(approved_body(sequence, large)) - len(b"signature ") - 129
    for i in range(1, len(large)):
        extra = min(spare, 64 - len(large[i][0]))
        large[i] = (large[i][0] + "x" * extra, *large[i][1:])
        spare -= extra
    _, full = approved_list(openssl, seed, sequence, large)
    check(len(full) == 16384, "the approval list does not reach the exact limit")
    wide = dict(fields("b"), approval=str(sequence), version=version)
    bench.accepted("the longest request and full approval list pass", "b", approver, sequence, version, full, wide)
    bench.refused("an oversized list is refused locally", "b", approver, sequence, version, full + b"x", wide)
    for name in ("identity", "known_hosts"):
        file = private / name
        file.chmod(0o644)
        bench.refused(f"unsafe mode on {name} is refused locally", "a", approver, 7, "1.0", listing, fields("a"))
        file.chmod(0o600)
    for slot, seq, release in (("c", 7, "1.0"), ("a", "07", "1.0"), ("a", 7, "1.0\n")):
        bench.refused("malformed slot request is refused locally", slot, approver, seq, release, listing, fields("a"))

    for label, data in (("signed by another key", foreign), ("with a corrupt signature", corrupt),
                        ("with a tampered build", tampered), ("without a signature", unsigned)):
        bench.refused(f"a list {label} is refused without a connection", "a", approver, 7, "1.0", data, fields("a"))
    bench.refused("a sequence mismatch is refused without a connection", "a", approver, 8, "1.0", listing,
                  fields("a"))
    bench.refused("a version outside the list is refused without a connection", "a", approver, 7, "2.0", listing,
                  fields("a"))

    for mode in BAD_SLOT_REPLIES:
        bench.bad_reply(f"a bad verdict is refused ({mode})", mode, approver, listing, fields("a"))
    bench.accepted("verification recovers after bad verdicts", "a", approver, 7, "1.0", listing, fields("a"))

    server.stop()
    server.start(root / "other-host")
    bench.refused("a server with another key is refused without a launch", "a", approver, 7, "1.0", listing,
                  fields("a"), connects=True)
    server.stop()
    server.start(root / "host")
    bench.accepted("verification recovers with the original key", "a", approver, 7, "1.0", listing, fields("a"))

    current = {path.name: (path.read_bytes(), path.stat().st_mode) for path in private.iterdir()}
    check(current == original, "the private directory changed")
    printed = b"".join(bench.printed) + server.text().encode()
    secrets = [seed, seed.hex().encode(), other_seed, other_seed.hex().encode()]
    secrets += [line for line in identity.splitlines() if line and not line.startswith(b"-----")]
    check(not any(secret in printed for secret in secrets), "private key material was printed")
    print("ok: private files are unchanged and no private key is printed", flush=True)


def main():
    if len(sys.argv) == 3 and sys.argv[1] == "--peer":
        return peer(Path(sys.argv[2]))
    if len(sys.argv) != 2 and not (len(sys.argv) == 3 and sys.argv[2] in ("--core", "--slot")):
        print("usage: python3 -IB tools/test-boot-ssh.py PATH_TO_CONTROLLER [--core | --slot]", file=sys.stderr)
        return 2
    os.umask(0o077)
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    try:
        if len(sys.argv) == 3 and sys.argv[2] == "--slot":
            with tempfile.TemporaryDirectory(prefix="boot-ssh-") as name, contextlib.ExitStack() as cleanup:
                exercise_slot(os.path.abspath(sys.argv[1]), Path(name), cleanup)
            print("slot verification over SSH: all checks passed")
            return 0
        for scenario in (("core",) if len(sys.argv) == 3 else ("replies", "outages")):
            with tempfile.TemporaryDirectory(prefix="boot-ssh-") as name, contextlib.ExitStack() as cleanup:
                exercise(os.path.abspath(sys.argv[1]), Path(name), cleanup, scenario)
    except (Failure, OSError, ValueError, subprocess.SubprocessError) as error:
        text = str(error) if isinstance(error, Failure) else type(error).__name__
        print(f"FAILED: {text}", file=sys.stderr)
        return 1
    print("boot observation over SSH: all checks passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
