import base64
import hashlib
import json
import os
import re
import secrets
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
WORK = Path(os.environ.get("LAB_CANNOLI_OUT") or REPO / "out" / "ubi-lab-cannoli")
RUN = WORK / "run"
ROOT = WORK / "root"
CANNOLI_IMAGE = Path(os.environ.get("LAB_CANNOLI_KERNEL") or WORK / "kernel/out/arch/arm64/boot/Image")
NET_IMAGE = Path(os.environ.get("LAB_NET_IMAGE", ""))
IMAGE = os.environ.get("LAB_QEMU_IMAGE", "")
WRITABLE = os.environ.get("LAB_WRITABLE_DATA", "0") == "1"
UBOOT = os.environ.get("LAB_UBOOT_UPDATES", "0") == "1"
CONTROLLER = Path(os.environ.get("LAB_CONTROLLER") or WORK / "target-ota/debug/opendot-ota-controller")
OTA_KEYS = REPO / "tools/ota-keys.sh"
SIGN_PREFIX = b"opendot approved builds 1\0"
REG_STATE = 0xFF00
REG_FAIL = 0xF0000
SYSTEM_VOLS = {"a": ("boot_a", "system_a"), "b": ("boot_b", "system_b")}
VOLUMES = [
    "uboot_a", "uboot_b", "tee1", "tee2", "idme_nand", "persist", "misc", "boot_a", "boot_b",
    "system_a", "system_b", "cache", "userdata", "mcupm_a", "mcupm_b", "scp_a", "scp_b",
]
GUARD_SLOTS = ("cache boot_a system_a", "cache boot_b system_b")
GUARD_WORDS = ("none", "cache") + GUARD_SLOTS
PREFIX = f"ubilab-cannoli-{os.getpid()}-"
T0 = time.time()


class LabError(Exception):
    pass


def log(text):
    print(f"[{time.time() - T0:7.1f}] {text}", flush=True)


def sh(*cmd, check=True, **kw):
    done = subprocess.run(cmd, capture_output=True, text=True, **kw)
    if check and done.returncode:
        raise LabError(f"{' '.join(map(str, cmd))[:200]}: {done.stderr.strip()[-400:]}")
    return done


def sha(data):
    return hashlib.sha256(data).hexdigest()


class Build:
    def __init__(self, version, blocks, fit_blocks=2):
        stream = bytearray()
        counter = 0
        while len(stream) < blocks * 4096:
            stream += hashlib.sha256(f"{version}/{counter}".encode()).digest()
            counter += 1
        self.version = version
        self.system = bytes(stream[: blocks * 4096])
        self.system_sha = sha(self.system)
        manifest = f"format 1\nslot-policy uboot\nbytes {len(self.system)}\nsha256 {self.system_sha}\n".encode()
        total = fit_blocks * 4096
        head = b"SFIT" + total.to_bytes(4, "little") + len(manifest).to_bytes(4, "little") + manifest
        fill = hashlib.shake_256(f"fit/{version}".encode()).digest(total - 32 - len(head))
        body = head + fill
        self.fit = body + hashlib.sha256(body).digest()
        self.fit_sha = sha(self.fit)
        self.build_id = self.system_sha[:16]

    def line(self):
        return f"build {self.version} {len(self.fit)} {self.fit_sha} {len(self.system)} {self.system_sha}"


def approved_text(builds, sequence):
    return "".join(
        [f"opendot-ota-approved 2\nsequence {sequence}\n"] + [b.line() + "\n" for b in builds]
    )


def sign(pem, text):
    work = Path(tempfile.mkdtemp(prefix="sig", dir=pem.parent))
    msg = work / "msg"
    msg.write_bytes(SIGN_PREFIX + text.encode())
    sig = work / "sig"
    sh("openssl", "pkeyutl", "-sign", "-rawin", "-inkey", str(pem), "-in", str(msg), "-out", str(sig))
    out = sig.read_bytes()
    shutil.rmtree(work)
    return out.hex()


def signed_list(pem, builds, sequence):
    text = approved_text(builds, sequence)
    return text + f"signature {sign(pem, text)}\n"


def docker_names():
    return sh("docker", "ps", "-a", "--filter", f"name={PREFIX}", "--format", "{{.Names}}").stdout.split()


def cleanup_containers():
    for name in docker_names():
        sh("docker", "rm", "-f", name, check=False)


class Console:
    def __init__(self, name):
        self.name = name
        self.lines = []
        self.cond = threading.Condition()
        self.frames = None
        self.file = open(RUN / "logs" / f"{name}.log", "a")

    def feed(self, line):
        self.file.write(line + "\n")
        self.file.flush()
        with self.cond:
            self.lines.append(line)
            self.cond.notify_all()

    def wait(self, pattern, timeout, since=0, dead=lambda: False):
        end = time.time() + timeout
        rx = re.compile(pattern)
        with self.cond:
            while True:
                for i in range(since, len(self.lines)):
                    m = rx.search(self.lines[i])
                    if m:
                        return m
                if dead() or time.time() > end:
                    return None
                self.cond.wait(0.5)


class Guest:
    def __init__(self, board, mode, kernel, extra, dtb=None, limit=900):
        self.board = board
        self.mode = mode
        self.name = f"{PREFIX}{board.name}-{secrets.token_hex(3)}"
        self.con = board.con
        self.start_line = len(self.con.lines)
        self.ready = False
        self.execs = {}
        self.stdin_lock = threading.Lock()
        self.done = threading.Event()
        self.exit_code = None
        self.extra = extra
        if dtb:
            shutil.copy(dtb, extra / "dtb")
        script = (
            "(cd /root-ro && find . | LC_ALL=C sort | cpio -o -H newc --quiet -R 0:0 > /run/initrd);"
            "(cd /extra && find . -mindepth 1 | LC_ALL=C sort | cpio -o -H newc --quiet -R 0:0 >> /run/initrd);"
            "set --; [ -f /extra/dtb ] && set -- -dtb /extra/dtb;"
            'exec timeout -k 10 "$LIMIT" qemu-system-aarch64 -M virt,gic-version=3 -cpu cortex-a55 -smp 1 -m 1088M '
            "-object memory-backend-file,id=ram,size=1088M,mem-path=/ram/ram,share=on "
            "-machine virt,gic-version=3,memory-backend=ram "
            "-nodefaults -no-user-config -nic none -display none -monitor none -serial stdio -no-reboot "
            '-kernel /Image -initrd /run/initrd "$@" '
            f'-append "console=ttyAMA0 loglevel=1 panic=0 mem=256M synthnand.phys=0x60000000 lab.mode=$MODE"'
        )
        sh(
            "docker", "create", "-i", "--name", self.name, "--pull=never", "--network=none", "--cpus", "1",
            "--memory", "1800m", "--read-only", "--tmpfs", "/run:size=256m", "--cap-drop", "ALL",
            "--security-opt", "no-new-privileges", "--user", "0", "-e", f"LIMIT={limit}", "-e", f"MODE={mode}",
            "-v", f"{ROOT}:/root-ro:ro", "-v", f"{kernel}:/Image:ro", "-v", f"{extra}:/extra:ro",
            "-v", f"{board.dir}:/ram", "--entrypoint", "nice", IMAGE, "-n", "19", "sh", "-euc", script,
        )
        self.proc = subprocess.Popen(
            ["docker", "start", "-ai", self.name], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT, bufsize=0,
        )
        threading.Thread(target=self.read, daemon=True).start()
        self.con.feed(f"--- start {mode} {self.name}")

    def read(self):
        buf = b""
        while True:
            chunk = self.proc.stdout.read(65536)
            if not chunk:
                break
            buf += chunk
            while b"\n" in buf:
                raw, buf = buf.split(b"\n", 1)
                line = raw.decode("utf-8", "replace").replace("\r", "")
                if line.startswith("~"):
                    self.frame(line)
                else:
                    self.con.feed(line)
        self.exit_code = self.proc.wait()
        self.done.set()
        self.board.guest_gone(self)
        with self.con.cond:
            self.con.cond.notify_all()

    def frame(self, line):
        if line == "~ready":
            self.ready = True
            self.con.feed("~ready")
        else:
            self.board.frame(self, line)

    def send(self, text):
        with self.stdin_lock:
            try:
                self.proc.stdin.write((text + "\n").encode())
            except (BrokenPipeError, OSError, ValueError):
                pass

    def wait_line(self, pattern, timeout):
        return self.con.wait(pattern, timeout, self.start_line, self.done.is_set)

    def kill(self):
        sh("docker", "kill", self.name, check=False)

    def finish(self, timeout):
        if not self.done.wait(timeout):
            self.kill()
            self.done.wait(30)
            raise LabError(f"{self.mode} guest did not finish in {timeout}s")
        sh("docker", "rm", "-f", self.name, check=False)

    def tail(self, n=40):
        return "\n".join(self.con.lines[self.start_line:][-n:])


class Relay:
    def __init__(self, board):
        self.board = board
        self.sock = socket.socket()
        self.sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.sock.bind(("127.0.0.1", 0))
        self.sock.listen(8)
        self.port = self.sock.getsockname()[1]
        self.conns = {}
        self.next_id = 1
        self.blocked = False
        self.cut_after = None
        self.hold_after = None
        self.opened = 0
        self.lock = threading.Lock()
        threading.Thread(target=self.accept, daemon=True).start()

    def accept(self):
        while True:
            conn, _ = self.sock.accept()
            guest = self.board.guest
            if self.blocked or guest is None or not guest.ready or guest.mode != "system":
                conn.close()
                continue
            with self.lock:
                cid = self.next_id
                self.next_id += 1
                self.opened += 1
                self.conns[cid] = {"sock": conn, "sent": 0, "guest": guest}
            guest.send(f"~c{cid} open")
            threading.Thread(target=self.pump, args=(cid,), daemon=True).start()

    def pump(self, cid):
        c = self.conns[cid]
        guest = c["guest"]
        try:
            while True:
                data = c["sock"].recv(1024)
                if not data:
                    break
                limit = self.cut_after
                if limit is not None and c["sent"] + len(data) > limit:
                    self.cut_after = None
                    data = data[: max(limit - c["sent"], 0)]
                    if data:
                        guest.send(f"~c{cid} {data.hex()}")
                    c["sent"] += len(data)
                    raise OSError("cut")
                c["sent"] += len(data)
                guest.send(f"~c{cid} {data.hex()}")
                while self.hold_after is not None and c["sent"] > self.hold_after and cid in self.conns:
                    time.sleep(0.05)
        except OSError:
            pass
        self.drop(cid, tell=True)

    def drop(self, cid, tell=False):
        with self.lock:
            c = self.conns.pop(cid, None)
        if c:
            if tell:
                c["guest"].send(f"~c{cid} close")
            try:
                c["sock"].shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
            c["sock"].close()

    def from_guest(self, cid, what):
        c = self.conns.get(cid)
        if not c:
            return
        if what == "close":
            self.drop(cid)
            return
        try:
            c["sock"].sendall(bytes.fromhex(what))
        except (OSError, ValueError):
            self.drop(cid, tell=True)

    def block(self, on=True):
        self.blocked = on
        if on:
            for cid in list(self.conns):
                self.drop(cid, tell=True)

    def cut_all(self):
        for cid in list(self.conns):
            self.drop(cid, tell=True)


def fdt(dtb, typ, node, prop, *vals):
    sh("fdtput", "-t", typ, str(dtb), node, prop, *vals)


def make_dtb(base, out, info=None, virt=False, sound=False):
    shutil.copy(base, out)
    if not virt:
        fdt(out, "s", "/", "compatible", "amazon,cannoli", "mediatek,mt8519")
        sh("fdtput", str(out), "/", "opendot,synthetic-nand")
    if sound:
        sh("fdtput", "-c", str(out), "/sound")
    if info:
        c = "/chosen"
        fdt(out, "s", c, "opendot,slot", info["slot"])
        fdt(out, "s", c, "opendot,boot-reason", info["reason"])
        for key, name in (("trial", "trial"), ("fail", "fail-count"), ("seq", "record-seq")):
            fdt(out, "x", c, f"opendot,{name}", f"0x{info[key]:x}")
        fdt(out, "bx", c, "opendot,fit-sha256", *[f"{b:02x}" for b in bytes.fromhex(info["fit"])])
    return out


def dump_base_dtb(path):
    if path.exists():
        return path
    sh(
        "docker", "run", "--rm", "--pull=never", "--network=none", "--cap-drop", "ALL", "--user", "0",
        "-v", f"{path.parent}:/out", "--entrypoint", "qemu-system-aarch64", IMAGE,
        "-machine", "virt,gic-version=3,dumpdtb=/out/" + path.name, "-cpu", "cortex-a55", "-smp", "1",
        "-m", "1088M", "-nodefaults", "-nic", "none", "-display", "none",
    )
    return path


class Board:
    def __init__(self, name, base_dtb):
        self.name = name
        self.dir = RUN / name
        shutil.rmtree(self.dir, ignore_errors=True)
        self.dir.mkdir(parents=True)
        (self.dir / "ram").touch()
        os.truncate(self.dir / "ram", 1088 << 20)
        self.con = Console(name)
        self.base_dtb = base_dtb
        self.relay = Relay(self)
        self.guest = None
        self.reg = 0
        self.key = 0
        self.info = None
        self.lock = threading.Lock()
        self.thread = None
        self.stop = False
        self.history = []
        self.exits = []
        self.power_cut = False
        self.cut_next = None
        self.hostkey = None
        self.virt = False
        self.sound_slot = None
        self.boots = 0
        self.hold = threading.Event()
        self.hold.set()

    def guest_gone(self, guest):
        for cid in list(self.relay.conns):
            if self.relay.conns[cid]["guest"] is guest:
                self.relay.drop(cid)

    def frame(self, guest, line):
        m = re.match(r"~c(\d+) (\S+)$", line)
        if m:
            self.relay.from_guest(int(m.group(1)), m.group(2))
            return
        m = re.match(r"~x(\S+) (\d+) ?(\S*)$", line)
        if m and guest.execs.get(m.group(1)) is not None:
            guest.execs[m.group(1)].update(code=int(m.group(2)), out=bytes.fromhex(m.group(3)).decode("utf-8", "replace"))
            guest.execs[m.group(1)]["ev"].set()

    def extra(self, files):
        d = Path(tempfile.mkdtemp(prefix="extra", dir=self.dir))
        (d / "inputs").mkdir()
        for k, v in files.items():
            p = d / "inputs" / k
            p.write_bytes(v if isinstance(v, bytes) else str(v).encode())
        return d

    def start(self, mode, kernel, files, dtb=None, limit=900):
        g = Guest(self, mode, kernel, self.extra(files), dtb, limit)
        self.guest = g
        return g

    def exec(self, cmd, timeout=60, nowait=False):
        g = self.guest
        if g is None or not g.ready or g.mode != "system":
            raise LabError("no system guest to run on")
        tag = secrets.token_hex(3)
        slot = {"ev": threading.Event(), "code": None, "out": ""}
        g.execs[tag] = slot
        g.send(f"~x{tag} {cmd.encode().hex()}")
        if nowait:
            return None, ""
        end = time.time() + timeout
        while not slot["ev"].wait(0.5):
            if g.done.is_set() or time.time() > end:
                raise LabError(f"exec {cmd[:60]!r} did not answer")
        return slot["code"], slot["out"]

    def provision(self, files):
        g = self.start("provision", NET_IMAGE, files, limit=600)
        g.finish(600)
        text = "\n".join(self.con.lines[g.start_line:])
        if "LAB provision ok" not in text:
            raise LabError("provision failed:\n" + g.tail())
        m = re.search(r"LAB hostkey (ssh-ed25519 \S+)", text)
        self.hostkey = m.group(1)

    def provision_keys(self, bundle):
        g = self.start("provision-keys", NET_IMAGE, {"bundle.tar": Path(bundle).read_bytes()}, limit=300)
        g.finish(300)
        if "LAB provision-keys ok" not in "\n".join(self.con.lines[g.start_line:]):
            raise LabError("provision-keys failed:\n" + g.tail())

    def loader(self):
        g = self.start("loader", NET_IMAGE, {"reg": f"{self.reg:x}", "key": str(self.key)}, limit=300)
        g.finish(300)
        text = "\n".join(self.con.lines[g.start_line:])
        m = re.search(r"LAB loader copy=(\S+) action=(\d+) slot=(\w) reason=(\S+) trial=(\d+) fail=(\d+) seq=(\d+) fit=(\S+) reg=([0-9a-f]+)", text)
        if not m:
            raise LabError("loader failed:\n" + g.tail())
        info = dict(
            copy=m[1], action=int(m[2]), slot=m[3], reason=m[4], trial=int(m[5]), fail=int(m[6]),
            seq=int(m[7]), fit=m[8], reg=int(m[9], 16),
        )
        self.reg = info["reg"]
        self.info = info
        self.history.append(info)
        return info

    def system(self, info, limit=2400):
        dtb = make_dtb(self.base_dtb, self.dir / "board.dtb", info, self.virt, info["slot"] == self.sound_slot)
        return self.start("system", NET_IMAGE if self.virt else CANNOLI_IMAGE, {}, dtb, limit)

    def classify(self, g):
        text = "\n".join(self.con.lines[g.start_line:])
        m = re.findall(r"Restarting system(?: with command '([^']*)')?", text)
        if "opendot-lab: watchdog expired" in text:
            return "watchdog"
        if m:
            return "cmd:" + m[-1] if m[-1] else "plain"
        if "Power down" in text or "reboot: Power" in text:
            return "poweroff"
        return "other"

    def apply_exit(self, kind):
        if kind.startswith("cmd:"):
            how = kind[4:]
            bits = {"try-a": 0xA100, "try-b": 0xB100, "normal": 0xC000}.get(how)
            if bits is None:
                raise LabError(f"unknown restart command {how}")
            self.reg = (self.reg & ~REG_STATE) | bits
        elif kind == "plain":
            self.reg = (self.reg & ~REG_STATE) | 0xC000

    def boot_once(self):
        info = self.loader()
        log(f"{self.name} loader {info['reason']} slot={info['slot']} seq={info['seq']} fail={info['fail']} reg={info['reg']:x}")
        if info["action"] != 3:
            return "stop"
        g = self.system(info)
        self.boots += 1
        started = time.time()
        g.done.wait()
        lasted = time.time() - started
        sh("docker", "rm", "-f", g.name, check=False)
        kind = "cut" if self.power_cut else self.classify(g)
        self.power_cut = False
        self.exits.append((kind, lasted))
        log(f"{self.name} system exit {kind}")
        if kind == "cut":
            self.reg = 0
        else:
            self.apply_exit(kind)
        return kind

    def run_loop(self):
        while not self.stop:
            self.hold.wait()
            if self.stop:
                break
            try:
                if self.boot_once() in ("stop", "poweroff"):
                    self.hold.clear()
            except Exception as e:
                log(f"{self.name} board loop: {e}")
                self.error = e
                break

    def go(self):
        self.hold.set()
        if self.thread is None:
            self.thread = threading.Thread(target=self.run_loop, daemon=True)
            self.thread.start()

    def wait_up(self, timeout=600, since=None):
        n = self.boots if since is None else since
        end = time.time() + timeout
        while time.time() < end:
            g = self.guest
            if self.boots > n and g and g.mode == "system" and g.ready:
                return g
            time.sleep(0.5)
        raise LabError(f"{self.name} did not come up in {timeout}s")

    def cut_power(self):
        self.power_cut = True
        if self.guest:
            self.guest.kill()

    def shutdown(self):
        self.stop = True
        self.hold.set()
        if self.guest:
            self.guest.kill()


class Keys:
    def __init__(self, base):
        self.base = base

    def approver(self, name):
        d = self.base / name
        sh(str(OTA_KEYS), "approver", str(d))
        return d / "approver.pem", (d / "approver.pub").read_text()

    def device(self, name):
        d = self.base / name
        sh(str(OTA_KEYS), "device", str(d))
        return d, (d / "device.pub").read_text().strip()


class Controller:
    def __init__(self, name, state, sock, extra_args=()):
        self.name = name
        self.state = state
        self.sock = sock
        self.logf = open(RUN / "logs" / f"controller-{name}.log", "a")
        self.proc = subprocess.Popen(
            [str(CONTROLLER), "serve", str(state), str(sock), *extra_args], stdout=self.logf, stderr=subprocess.STDOUT,
            stdin=subprocess.DEVNULL,
        )
        end = time.time() + 30
        while time.time() < end:
            if self.proc.poll() is not None:
                raise LabError("controller exited: " + Path(self.logf.name).read_text()[-600:])
            if Path(sock).exists():
                try:
                    self.api("status")
                    return
                except OSError:
                    pass
            time.sleep(0.2)
        raise LabError("controller socket did not appear")

    def api(self, line, timeout=30):
        s = socket.socket(socket.AF_UNIX)
        s.settimeout(timeout)
        s.connect(str(self.sock))
        s.sendall(line.encode() + b"\n")
        buf = b""
        while not buf.endswith(b"\n"):
            chunk = s.recv(65536)
            if not chunk:
                break
            buf += chunk
        s.close()
        return json.loads(buf)

    def device(self, dev):
        for d in self.api("status")["devices"]:
            if d["id"] == dev:
                return d
        raise LabError(f"no device {dev}")

    def stop(self):
        if self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(10)
            except subprocess.TimeoutExpired:
                self.proc.kill()


def make_state(path, approver_pem, approver_pub, builds, sequence):
    path.mkdir(mode=0o700)
    sh(str(CONTROLLER), "init", str(path))
    (path / "approver.pub").write_text(approver_pub)
    (path / "approved").write_text(signed_list(approver_pem, builds, sequence))
    (path / "builds").mkdir(exist_ok=True)
    for b in builds:
        (path / "builds" / f"{b.system_sha}.sqfs").write_bytes(b.system)
        (path / "builds" / f"{b.fit_sha}.itb").write_bytes(b.fit)
    lines = ["opendot-ota-registry 2"] + [b.line() for b in builds]
    (path / "registry").write_text("\n".join(lines) + "\n")


def enrol(state, dev, port, hostkey, dev_pub, out):
    hk = Path(str(out) + ".hostkey")
    hk.write_text(hostkey + "\n")
    out.mkdir(mode=0o700)
    line = sh(str(CONTROLLER), "enrol", str(state), dev, "127.0.0.1", str(port), str(hk), dev_pub, str(out)).stdout
    return line.strip()


def bundle(dev_dir, approver_pub_file, enrol_dir, out_tar):
    sh(str(OTA_KEYS), "bundle", str(dev_dir), str(approver_pub_file), str(enrol_dir), str(out_tar))


def fingerprint(board, vols):
    cmds = " ; ".join(
        f"echo {v} $(dd if=/dev/ubi0_{VOLUMES.index(v)} bs=4096 2>/dev/null | sha256sum | cut -c1-16)" for v in vols
    )
    code, out = board.exec(cmds, 600)
    return dict(l.split() for l in out.splitlines() if re.match(r"^\w+ [0-9a-f]{16}$", l))


UBI_FIRST_PEB = 13
INVERT = bytes(255 - i for i in range(256))


def nand_lebs(board):
    best = {}
    with open(board.dir / "ram", "rb") as f:
        f.seek(0x20000000 + UBI_FIRST_PEB * 262144)
        for _ in range(2027):
            blk = f.read(262144)
            ec = blk[:64].translate(INVERT)
            if ec[:4] != b"UBI#":
                continue
            vid, data = int.from_bytes(ec[16:20], "big"), int.from_bytes(ec[20:24], "big")
            v = blk[vid : vid + 64].translate(INVERT)
            if v[:4] != b"UBI!":
                continue
            key = (int.from_bytes(v[8:12], "big"), int.from_bytes(v[12:16], "big"))
            sq = int.from_bytes(v[40:48], "big")
            if key not in best or best[key][0] < sq:
                best[key] = (sq, sha(blk[data:]), blk[data : data + 64].translate(INVERT))
    need(any(vol == VOLUMES.index("cache") for vol, _ in best), f"{board.name}: no record found in the NAND file")
    return best


def nand_fingerprint(board):
    best = nand_lebs(board)
    return {
        name: sha("".join(f"{lnum}:{best[(v, lnum)][1]}," for v, lnum in sorted(best) if v == vol).encode())[:16]
        for vol, name in enumerate(VOLUMES)
    }


def record_seq(board):
    best = nand_lebs(board)
    cache = VOLUMES.index("cache")
    copies = [best[(cache, lnum)][2] for lnum in (0, 1)]
    need(all(c[:4] == b"ODBR" for c in copies), f"{board.name}: record copies {copies}")
    seqs = {int.from_bytes(c[8:12], "little") for c in copies}
    need(len(seqs) == 1, f"{board.name}: record copies disagree {seqs}")
    return seqs.pop()


class Lab:
    def __init__(self):
        (RUN / "logs").mkdir(parents=True, exist_ok=True)
        self.keys_dir = Path(tempfile.mkdtemp(prefix="cannoli-lab-"))
        self.keys = Keys(self.keys_dir)
        self.base = dump_base_dtb(RUN / "base.dtb")
        blocks = int(os.environ.get("LAB_BLOCKS", "64"))
        self.old = Build("0.9", 2)
        self.builds = {v: Build(v, blocks + i) for i, v in enumerate(["1.0", "1.1", "1.2", "1.3"])}
        self.approver = self.keys.approver("approver")
        self.results = []
        self.boards = []
        self.controllers = []

    def approved(self, versions=("1.0", "1.1", "1.2")):
        return [self.builds[v] for v in versions]

    def new_board(self, name, versions=("1.0", "1.1", "1.2"), running="1.0"):
        board = Board(name, self.base)
        self.boards.append(board)
        a = self.builds[running]
        board.provision(
            {"system_a": a.system, "boot_a": a.fit, "system_b": self.old.system, "boot_b": self.old.fit,
             "bid_a": a.build_id, "bid_b": self.old.build_id}
        )
        dev_dir, dev_pub = self.keys.device(name)
        state = self.keys_dir / f"state-{name}"
        make_state(state, self.approver[0], self.approver[1], self.approved(versions), 1)
        enrol_dir = self.keys_dir / f"enrol-{name}"
        enrol(state, name, board.relay.port, board.hostkey, dev_pub, enrol_dir)
        with open(state / "registry", "a") as f:
            f.write(f"device {name} {dev_pub} ssh:127.0.0.1:{board.relay.port} {running} {','.join(versions)}\n")
        (self.keys_dir / f"approver-{name}.pub").write_text(self.approver[1])
        tar = self.keys_dir / f"bundle-{name}.tar"
        bundle(dev_dir, self.keys_dir / f"approver-{name}.pub", enrol_dir, tar)
        board.provision_keys(tar)
        board.state = state
        board.dev_pub = dev_pub
        board.base_fp = nand_fingerprint(board)
        board.fp = dict(board.base_fp)
        return board

    def controller(self, board, extra=()):
        c = Controller(board.name, board.state, self.keys_dir / f"{board.name}-{secrets.token_hex(2)}.sock", extra)
        self.controllers.append(c)
        return c

    def close(self):
        for c in self.controllers:
            c.stop()
        for b in self.boards:
            b.shutdown()
        cleanup_containers()
        shutil.rmtree(self.keys_dir, ignore_errors=True)


def need(cond, text):
    if not cond:
        raise LabError(text)


def poll(fn, timeout, text, step=1.0):
    end = time.time() + timeout
    last = None
    while time.time() < end:
        last = fn()
        if last:
            return last
        time.sleep(step)
    raise LabError(f"timeout {timeout}s: {text} last={str(last)[:200]}")


def wait_result(c, req, timeout=900):
    seen = []

    def done():
        r = c.api(f"result {req}")
        seen[:] = [r]
        return r if r.get("state") in ("done", "failed") else None

    try:
        return poll(done, timeout, f"result {req}", 2.0)
    except LabError as e:
        raise LabError(f"{e} state={seen}")


def running(c, dev):
    d = c.device(dev)
    return d["running"] or {}


def check_fp(b, changed):
    now = nand_fingerprint(b)
    if WRITABLE:
        changed = set(changed) | {"userdata"}
    moved = sorted(v for v in now if now[v] != b.base_fp.get(v))
    need(set(moved) <= set(changed), f"{b.name}: volumes changed {moved}, allowed {sorted(changed)}")
    log(f"{b.name} volumes changed {moved}, allowed {sorted(changed)}")
    return moved


def clear_fail(b):
    b.reg &= ~REG_FAIL


def start_board(lab, name, **kw):
    b = lab.new_board(name, **kw)
    b.go()
    b.wait_up(300)
    c = lab.controller(b)
    poll(lambda: running(c, name).get("committed"), 120, f"{name} committed", 2.0)
    return b, c


def rid():
    return secrets.token_hex(16)


def install(c, b, dev, version, req=None, timeout=1500):
    req = req or rid()
    reply = c.api(f"install {req} {dev} {version}")
    need(reply.get("ok"), f"install {version} refused {reply}")
    r = wait_result(c, req, timeout)
    return r


def s1_update(lab):
    b, c = start_board(lab, "s1")
    guard(b, "cache boot_b system_b")
    code, out = b.exec("ls /run/opendot/approved 2>&1; echo rc=$?")
    need("rc=0" not in out, f"approved list exists before the first approve: {out}")
    r = install(c, b, "s1", "1.1")
    need(r["state"] == "done", f"install {r}")
    up = poll(lambda: running(c, "s1").get("version") == "1.1" and running(c, "s1").get("committed"), 600, "B committed", 2.0)
    run = running(c, "s1")
    need(run["slot"] == "b" and run["reason"] == "trial", f"running {run}")
    guard(b, "cache")
    clear_fail(b)
    hist = [h["reason"] for h in b.history]
    need(hist[-1] == "trial" and b.history[-1]["slot"] == "b", f"loader history {hist}")
    n = b.boots
    b.exec("sync; reboot -f", nowait=True)
    b.wait_up(300, n)
    last = b.history[-1]
    need(last["reason"] == "normal" and last["slot"] == "b", f"after plain reset {last}")
    poll(lambda: running(c, "s1").get("committed"), 120, "B normal committed", 2.0)
    guard(b, "cache boot_a system_a")
    moved = check_fp(b, {"boot_b", "system_b", "cache"})
    return f"A->B committed trial={hist[-1]} then normal slot=b changed={','.join(moved)}"


def guard_texts(want):
    need(want in GUARD_WORDS, f"no guard text {want!r}")
    if want in GUARD_SLOTS:
        return (want + "\n", want + " userdata\n")
    return (want + "\n",)


def guard(b, want):
    code, out = b.exec("cat /sys/class/ubi/opendot_guard")
    need(code == 0 and out in guard_texts(want), f"{b.name}: guard file {code} {out!r}, not {want!r}")
    return want


def trial_hook(b):
    n = len(b.history)
    stop = threading.Event()

    def watch():
        while not stop.is_set():
            if len(b.history) > n and b.history[-1]["reason"] == "trial":
                b.relay.block(True)
                return
            time.sleep(0.05)

    threading.Thread(target=watch, daemon=True).start()
    return stop


def finish_ok(c, req, dev, version):
    r = wait_result(c, req)
    need(r["state"] == "done", f"{version} {r}")
    return r


def keygen(path):
    sh("ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "", "-f", str(path))
    return path


def ssh_line(board, kind, command="x", identity=None, known=None):
    d = board.state / "devices" / board.name / kind
    return [
        "ssh", "-F", "/dev/null", "-T", "-oBatchMode=yes", "-oStrictHostKeyChecking=yes", "-oHostKeyAlias=opendot",
        f"-oUserKnownHostsFile={known or d / 'known_hosts'}", "-oGlobalKnownHostsFile=/dev/null",
        "-oHostKeyAlgorithms=ssh-ed25519", "-oIdentitiesOnly=yes", "-oIdentityAgent=none", "-oConnectTimeout=20",
        "-oPreferredAuthentications=publickey", "-i", str(identity or d / "identity"), "-l", "root",
        "-p", str(board.relay.port), "127.0.0.1", command,
    ]


def rssh(board, kind, stdin, command="x", identity=None, known=None):
    r = subprocess.run(ssh_line(board, kind, command, identity, known), input=stdin, capture_output=True, timeout=90)
    return r.returncode, (r.stdout + r.stderr).decode("utf-8", "replace")


def statement():
    return f"statement {secrets.token_hex(32)}\n".encode()


def s2_rollback(lab, cut=False):
    name = "s2b" if cut else "s2"
    b = lab.new_board(name)
    b.go()
    b.wait_up(300)
    c = lab.controller(b)
    poll(lambda: running(c, name).get("committed"), 120, f"{name} committed", 2.0)
    stop = trial_hook(b)
    req = rid()
    need(c.api(f"install {req} {name} 1.1").get("ok"), "install refused")
    n = b.boots
    poll(lambda: b.boots > n and b.guest and b.guest.ready and b.guest.mode == "system", 300, "trial boot", 0.5)
    need(b.history[-1]["reason"] == "trial" and b.history[-1]["slot"] == "b", f"history {b.history[-1]}")
    g = guard(b, "cache")
    boot = b.exec("tr -d - < /proc/sys/kernel/random/boot_id")[1].strip()
    head = header(lab.builds["1.2"], boot, slot="a", seq=b.history[-1]["seq"]).decode().strip()
    code, out = b.exec(f"echo '{head}' | /usr/bin/opendot-ubi-install --receive 2>&1; echo rc=$?")
    need("installs are refused in this boot" in out and "ready" not in out and "rc=0" not in out, f"installer in a trial: {out!r}")
    refusal = out.strip().splitlines()[0][:80]
    if cut:
        b.cut_power()
    n = b.boots
    poll(lambda: len(b.exits) >= 2, 700, "end of the trial", 0.5)
    how, lasted = b.exits[1]
    if cut:
        need(how == "cut" and lasted < 200, f"trial ended by {how} after {lasted:.0f}s")
    else:
        need(how == "watchdog" and 285 <= lasted <= 360, f"trial ended by {how} after {lasted:.0f}s")
    poll(lambda: b.boots > n and b.guest and b.guest.ready and b.guest.mode == "system", 300, "fallback boot", 1.0)
    last = b.history[-1]
    need(last["slot"] == "a", f"fell back to {last}")
    why = last["reason"]
    need(why == ("normal" if cut else "trial-failed"), f"fallback reason {why}")
    b.relay.block(False)
    r = wait_result(c, req, 900)
    need(r["state"] == "failed", f"job after the rollback {r}")
    need(r["error"] == "trial_failed", f"job error {r['error']}")
    stop.set()
    clear_fail(b)
    run = poll(lambda: running(c, name).get("committed") and running(c, name), 200, "A committed again", 2.0)
    need(run["slot"] == "a" and run["version"] == "1.0", f"running {run}")
    req2 = rid()
    need(c.api(f"install {req2} {name} 1.2").get("ok"), "second install refused")
    finish_ok(c, req2, name, "1.2")
    moved = check_fp(b, {"boot_b", "system_b", "cache"})
    return f"trial ended by {how} after {lasted:.0f}s, loader {why} slot=a, job {r['error']}, guard '{g}', installer refused '{refusal}', then 1.2 installed, changed={','.join(moved)}"


def s2b_rollback(lab):
    return s2_rollback(lab, True)


def s3_cut(lab):
    b, c = start_board(lab, "s3")
    b.relay.cut_after = 100000
    req = rid()
    need(c.api(f"install {req} s3 1.1").get("ok"), "install refused")
    r = wait_result(c, req, 600)
    need(r["state"] == "failed" and r["error"] == "transfer_unknown", f"cut transfer {r}")
    need(b.relay.cut_after is None, "the cut never happened")
    run = running(c, "s3")
    need(run.get("slot") == "a" and run.get("version") == "1.0", f"running {run}")
    moved = check_fp(b, {"boot_b", "system_b", "cache"})
    n = b.boots
    b.exec("sync; reboot -f", nowait=True)
    b.wait_up(300, n)
    last = b.history[-1]
    need(last["slot"] == "a" and last["reason"] == "normal", f"after the cut {last}")
    poll(lambda: running(c, "s3").get("committed"), 120, "A committed", 2.0)
    req2 = rid()
    reply = c.api(f"install {req2} s3 1.1")
    if not reply.get("ok"):
        need(c.api(f"allow-retry {rid()} s3 1.1").get("ok"), f"retry refused {reply}")
        reply = c.api(f"install {req2} s3 1.1")
    need(reply.get("ok"), f"retry refused {reply}")
    finish_ok(c, req2, "s3", "1.1")
    check_fp(b, {"boot_b", "system_b", "cache"})
    return f"cut after 100000 bytes -> {r['error']}, slot a untouched, loader normal slot=a, retry done, changed={','.join(moved)}"


def s4_images(lab):
    b = lab.new_board("s4")
    sha = lab.builds["1.1"].system_sha
    f = b.state / "builds" / f"{sha}.sqfs"
    data = bytearray(f.read_bytes())
    data[100] ^= 1
    f.write_bytes(bytes(data))
    b.go()
    b.wait_up(300)
    c = lab.controller(b)
    poll(lambda: running(c, "s4").get("committed"), 120, "s4 committed", 2.0)
    outs = []
    for version, want in (("1.1", "build_not_available"), ("1.3", "unknown_build")):
        req = rid()
        reply = c.api(f"install {req} s4 {version}")
        found = wait_result(c, req, 600).get("error") if reply.get("ok") else reply.get("error")
        need(found == want, f"{version} gave {found}, not {want}")
        outs.append(f"{version}:{found}")
        check_fp(b, set())
    out = device_cases(lab, b, c)
    return "controller refused " + " ".join(outs) + ", no volume changed; " + out


def header(p, boot, slot="b", seq=None, approval=1):
    return f"ODINSTALL1 {boot} {slot} {seq} {approval} {len(p.fit)} {p.fit_sha} {len(p.system)} {p.system_sha}\n".encode()


def device_cases(lab, b, c):
    code, out = b.exec("tr -d - < /proc/sys/kernel/random/boot_id")
    boot = out.strip()
    seq = b.history[-1]["seq"]
    listing = (b.state / "approved").read_bytes()
    code, out = rssh(b, "control", f"approve {len(listing)}\n".encode() + listing)
    need(out.startswith("ok"), f"approve over the control key: {out!r}")
    good = lab.builds["1.1"]
    before = nand_fingerprint(b)
    code, out = rssh(b, "install", header(lab.builds["1.3"], boot, seq=seq))
    need(code != 0 and "ready" not in out and "unapproved install" in out, f"unapproved build: {code} {out!r}")
    unapproved = out.strip().splitlines()[-1][:70]
    after = nand_fingerprint(b)
    moved = {v for v in after if after[v] != before[v]} - ({"userdata"} if WRITABLE else set())
    need(not moved, f"the unapproved build changed {sorted(moved)}")
    bad = bytearray(good.system)
    bad[4096 * 3 + 7] ^= 1
    code, out = rssh(b, "install", header(good, boot, seq=seq) + bytes(bad) + good.fit)
    need(code != 0 and "digest mismatch" in out, f"flipped image: {code} {out!r}")
    flipped = out.strip().splitlines()[-1][:70]
    check_fp(b, {"boot_b", "system_b", "cache"})
    now = record_seq(b)
    need(now > seq, f"the refused install left the record at {now}")
    code, out = rssh(b, "control", f"try {boot} b {now} {good.fit_sha} {len(good.system)} {good.system_sha}\n".encode())
    need(out.startswith("refused trial-refused") and "notbootable" in out.lower(), f"try of the damaged slot: {out!r}")
    tried = out.strip()[:50]
    n = b.boots
    b.exec("sync; reboot -f", nowait=True)
    b.wait_up(300, n)
    last = b.history[-1]
    need(last["slot"] == "a" and last["reason"] == "normal", f"after the flipped image {last}")
    return f"device: unapproved '{unapproved}' no volume changed; flipped image '{flipped}', try b '{tried}', loader normal slot=a"


def s5_keys(lab):
    b, c = start_board(lab, "s5")
    t = lab.keys_dir / "s5-extra"
    t.mkdir()
    stranger = keygen(t / "stranger")
    code, out = rssh(b, "control", statement(), identity=stranger)
    need(code != 0 and "Permission denied" in out, f"unknown key {code} {out!r}")
    code, out = rssh(b, "control", statement(), "sh -c 'echo PWNED; id'")
    need("PWNED" not in out and "uid=" not in out, f"control key ran a shell: {out!r}")
    code, out = rssh(b, "install", b"garbage\n", "sh -c 'echo PWNED; id'")
    need("PWNED" not in out and "uid=" not in out and code != 0, f"install key ran a shell: {out!r}")
    code, out = rssh(b, "install", statement())
    need(code != 0 and not out.startswith("ok"), f"install key answered a control request: {code} {out!r}")
    code, out = rssh(b, "install", f"confirm {'00' * 64}\n".encode())
    need(code != 0 and not out.startswith("ok"), f"install key confirmed: {code} {out!r}")
    code, out = rssh(b, "control", b"READY\n")
    need(not out.startswith("READY") and "refused" in out, f"control key spoke the installer protocol: {out!r}")
    hk = keygen(t / "host")
    bad = t / "known_hosts"
    bad.write_text("opendot " + " ".join((t / "host.pub").read_text().split()[:2]) + "\n")
    code, out = rssh(b, "control", statement(), known=bad)
    need(code != 0 and "Host key verification failed" in out, f"wrong host key {code} {out!r}")
    other = lab.keys.approver("approver-other")
    forged = lab.keys_dir / "state-s5-forged"
    shutil.copytree(b.state, forged, symlinks=True)
    (forged / "approver.pub").write_text(other[1])
    (forged / "approved").write_text(signed_list(other[0], lab.approved(), 9))
    c2 = Controller("s5-forged", forged, lab.keys_dir / "s5-forged.sock")
    lab.controllers.append(c2)
    req = rid()
    need(c2.api(f"install {req} s5 1.1").get("ok"), "forged install refused at the controller")
    r = wait_result(c2, req, 300)
    need(r["state"] == "failed" and r["error"] == "device_refused:approval-bad-signature", f"approval by another approver {r}")
    hostile = lab.keys_dir / "state-s5-hostkey"
    shutil.copytree(b.state, hostile, symlinks=True)
    for kind in ("install", "control"):
        pin = hostile / "devices" / "s5" / kind / "known_hosts"
        pin.write_bytes(bad.read_bytes())
        pin.chmod(0o600)
    c3 = Controller("s5-hostkey", hostile, lab.keys_dir / "s5-hostkey.sock")
    lab.controllers.append(c3)
    req = rid()
    need(c3.api(f"install {req} s5 1.1").get("ok"), "install with a wrong host key refused before any connection")
    opened = b.relay.opened
    time.sleep(45)
    r3 = c3.api(f"result {req}")
    need(r3["state"] in ("open", "failed"), f"wrong host key {r3}")
    dev = c3.device("s5")
    need(not dev.get("reachable"), f"device reachable with a wrong host key: {dev}")
    need(b.relay.opened > opened, "the controller with the wrong host key never connected")
    why = f"{r3['state']} {r3['error']} unreachable"
    check_fp(b, set())
    return f"stranger key, shells, cross-use, host key refused; approver:{r['error']} hostkey:{why}, no volume changed"


def s6_board(lab):
    b = lab.new_board("s6")
    b.virt = True
    b.go()
    b.wait_up(300)
    code, out = b.exec("printf '' | /usr/bin/opendot-ubi-install --receive 2>&1; echo rc=$?")
    need("this is not an Echo Dot 5" in out and "rc=0" not in out, f"installer under dummy-virt: {out!r}")
    first = out.strip().splitlines()[0][:90]
    code, out = b.exec(f"printf 'statement {'00' * 32}\\n' | /usr/bin/opendot-ota-control --stdio 2>&1; echo rc=$?")
    need(out.startswith("refused wrong-board"), f"control under dummy-virt: {out!r}")
    second = out.strip().splitlines()[0][:90]
    check_fp(b, set())
    b.virt = False
    n = b.boots
    b.exec("sync; reboot -f", nowait=True)
    b.wait_up(300, n)
    code, out = b.exec("printf '' | /lab/lab-install --receive 2>&1; echo rc=$?")
    need("not the synthetic NAND guest" in out and "rc=0" not in out, f"lab installer under the Cannoli DTB: {out!r}")
    third = out.strip().splitlines()[0][:90]
    check_fp(b, set())
    return f"dummy-virt installer '{first}', control '{second}', lab installer under Cannoli '{third}', no NAND write"


def s7_busy(lab):
    b, c = start_board(lab, "s7")
    req = rid()
    b.relay.hold_after = 30000
    try:
        need(c.api(f"install {req} s7 1.1").get("ok"), "install refused")
        poll(lambda: any(v["sent"] > 30000 for v in list(b.relay.conns.values())), 120, "transfer running", 0.05)
        poll(lambda: b.exec(INSTALLER_HAS_VOLUME)[0] == 0, 20, "the first installer opens the volume", 0.2)
        second = c.api(f"install {rid()} s7 1.2")
        code, ctl = rssh(b, "control", statement())
        code2, ins = rssh(b, "install", b"garbage\n")
    finally:
        b.relay.hold_after = None
    need(not ctl.startswith("ok") and "busy" in ctl, f"control request during the install: {ctl!r}")
    need(code2 != 0 and "another writer holds the volume" in ins, f"second installer: {ins!r}")
    need(not second.get("ok") and second.get("error") == "busy", f"second install {second}")
    finish_ok(c, req, "s7", "1.1")
    check_fp(b, {"boot_b", "system_b", "cache"})
    return f"second install {second.get('error') or second}, control '{ctl.strip()[:60]}', installer '{ins.strip()[:60]}', first finished"


class Transfer:
    def __init__(self, board, first):
        self.child = subprocess.Popen(ssh_line(board, "install"), stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                      stderr=subprocess.STDOUT)
        self.child.stdin.write(first)
        self.child.stdin.flush()

    def ended(self):
        return self.child.poll() is not None

    def end(self):
        try:
            text = self.child.communicate(timeout=90)[0].decode("utf-8", "replace")
        except subprocess.TimeoutExpired:
            self.child.kill()
            raise
        return self.child.returncode, text


def refuses_as_busy(b):
    return "busy" in rssh(b, "control", statement())[1]


def wait_until_held(b, transfer, kind):
    poll(lambda: transfer.ended() or b.exec(INSTALLER_HAS_VOLUME)[0] == 0, 20, f"the {kind} transfer opens the volume", 0.2)
    if transfer.ended():
        raise LabError(f"the {kind} transfer ended too early: {transfer.end()}")
    need(refuses_as_busy(b), f"the volume is not busy during the {kind} transfer")


def one_of_two(b, first=None):
    barrier = threading.Barrier(2)
    both = {}

    def begin(kind):
        barrier.wait()
        both[kind] = Transfer(b, FIRST_BYTES[kind])

    try:
        if first:
            both[first] = Transfer(b, FIRST_BYTES[first])
            wait_until_held(b, both[first], first)
            second = next(kind for kind in FIRST_BYTES if kind != first)
            both[second] = Transfer(b, FIRST_BYTES[second])
        else:
            threads = [threading.Thread(target=begin, args=(kind,)) for kind in FIRST_BYTES]
            for t in threads:
                t.start()
            for t in threads:
                t.join()
        need(len(both) == 2, f"started {sorted(both)}")
        poll(lambda: any(t.ended() for t in both.values()), 90, "one of the two transfers refused", 0.05)
        time.sleep(2)
        lost = [kind for kind, t in both.items() if t.ended()]
        need(len(lost) == 1, f"ended at once: {lost}")
        code, text = both[lost[0]].end()
        need(code != 0 and "another writer holds the volume" in text, f"{lost[0]} lost with {code} {text!r}")
        won = next(kind for kind in both if kind != lost[0])
        code, text = both[won].end()
        need(code != 0 and CUT_SHORT[won] in text, f"{won} won and ended with {code} {text!r}")
        return won
    finally:
        for t in both.values():
            if not t.ended():
                t.child.kill()


def s10_loader(lab):
    b, c = start_board(lab, "s10")
    code, _ = b.exec("[ -e /sys/class/ubi/opendot_uboot ]")
    need(code == 0, "the kernel has no U-Boot updates")
    wins = {"system": 0, "loader": 0}
    for _ in range(12):
        wins[one_of_two(b)] += 1
    need(all(wins.values()), f"one kind never won at the same moment: {wins}")
    for first in wins:
        won = one_of_two(b, first)
        need(won == first, f"{won} won against {first}, which held the volume")
    check_fp(b, set())

    held = Transfer(b, FIRST_BYTES["loader"])
    wait_until_held(b, held, "loader")
    req = rid()
    before = b.relay.opened
    need(c.api(f"install {req} s10 1.1").get("ok"), "install refused")
    poll(lambda: b.relay.opened >= before + 3 and c.device("s10")["note"] == "device_refused:busy", 20,
         "the controller asked again and was refused as busy", 0.2)
    need(refuses_as_busy(b), "the loader transfer let go of the volume")
    need(not held.ended(), "the loader transfer ended early")
    need(c.api(f"result {req}").get("state") not in ("done", "failed"), "the update ended while the loader held the volume")
    check_fp(b, set())
    held.end()
    poll(lambda: any(v["sent"] > 30000 for v in list(b.relay.conns.values())), 200, "transfer running", 0.05)
    code, text = rssh(b, "install", FIRST_BYTES["loader"])
    need(code != 0 and "another writer holds the volume" in text, f"loader during the update: {code} {text!r}")
    finish_ok(c, req, "s10", "1.1")
    check_fp(b, {"boot_b", "system_b", "cache"})
    return f"12 pairs of transfers at the same moment, wins {wins}, and 2 one after the other: one writer each, the controller was refused as busy during a loader transfer, waited and installed 1.1"


def s8_sound(lab):
    b, c = start_board(lab, "s8")
    b.sound_slot = "b"
    req = rid()
    need(c.api(f"install {req} s8 1.1").get("ok"), "install refused")
    n = b.boots
    poll(lambda: b.boots > n and b.guest and b.guest.ready and b.guest.mode == "system", 300, "trial boot", 0.5)
    need(b.history[-1]["reason"] == "trial" and b.history[-1]["slot"] == "b", f"history {b.history[-1]}")
    code, out = b.exec("[ -d /proc/device-tree/sound ] && [ ! -e /proc/asound/cards ] && /usr/sbin/opendot-agent-supervise probe")
    need(code == 0, f"the trial needs a described card, no card and a working agent: {code} {out!r}")
    poll(lambda: len(b.exits) >= 2, 700, "end of the trial", 0.5)
    how, lasted = b.exits[1]
    need(how == "watchdog" and 285 <= lasted <= 360, f"trial ended by {how} after {lasted:.0f}s")
    r = wait_result(c, req, 900)
    need(r["state"] == "failed" and r["error"] == "trial_failed", f"job after the rollback {r}")
    last = b.history[-1]
    need(last["slot"] == "a" and last["reason"] == "trial-failed", f"fell back to {last}")
    clear_fail(b)
    run = poll(lambda: running(c, "s8").get("committed") and running(c, "s8"), 200, "A committed again", 2.0)
    need(run["slot"] == "a" and run["version"] == "1.0", f"running {run}")
    moved = check_fp(b, {"boot_b", "system_b", "cache"})
    return f"trial without its sound card ended by {how} after {lasted:.0f}s, slot=a, job {r['error']}, changed={','.join(moved)}"


def data_state(b, want):
    code, out = b.exec("/etc/init.d/S42opendot-data status")
    need(code == 0 and out == want + "\n", f"{b.name}: /data is {code} {out!r}, not {want!r}")


def saved_numbers(b):
    return [int(m[1]) for m in (re.match(r"LAB saved (\d+)$", line) for line in list(b.con.lines)) if m]


def stored(b, least):
    code, out = b.exec("cat /data/opendot/room-temp.conf")
    numbers = set(out.splitlines())
    need(code == 0 and len(out.splitlines()) == 100 and len(numbers) == 1, f"{b.name}: the saved file is not whole: {code} {out[:80]!r}")
    number = int(numbers.pop().removeprefix("value "))
    need(number >= least, f"{b.name}: the saved file is {number}, but {least} was acknowledged")
    return number


def start_saver(b):
    number = max(saved_numbers(b), default=0)
    b.exec(f"setsid /lab/saver.sh {number} > /dev/null 2>&1 < /dev/null &")
    poll(lambda: max(saved_numbers(b), default=0) >= number + 5, 60, "five saves", 0.05)


def data_lines(b, since):
    return [line.split("opendot-data: ", 1)[1] for line in list(b.con.lines)[since:] if line.startswith("LAB kmsg ")]


def slot_blocks(b, slot):
    wanted = {VOLUMES.index(v) for v in (*SYSTEM_VOLS[slot], "cache")}
    found = {}
    with open(b.dir / "ram", "rb", buffering=0) as f:
        for block in range(UBI_FIRST_PEB, UBI_FIRST_PEB + 2027):
            start = 0x20000000 + block * 262144
            ec = os.pread(f.fileno(), 64, start).translate(INVERT)
            if ec[:4] != b"UBI#":
                continue
            v = os.pread(f.fileno(), 64, start + int.from_bytes(ec[16:20], "big")).translate(INVERT)
            volume = int.from_bytes(v[8:12], "big")
            if v[:4] == b"UBI!" and volume in wanted:
                found[block] = (volume, int.from_bytes(v[12:16], "big"), int.from_bytes(v[40:48], "big"))
    return found


def update_while_saving(b, c, slot, version, cut=False):
    data_state(b, "persistent")
    code, out = b.exec("cat /sys/class/ubi/opendot_guard")
    need(out == f"cache boot_{slot} system_{slot} userdata\n", f"guard {out!r}")
    start_saver(b)
    before = slot_blocks(b, slot)
    since = len(b.con.lines)
    boots = b.boots
    req = rid()
    need(c.api(f"install {req} {b.name} {version}").get("ok"), "install refused")
    while True:
        if slot_blocks(b, slot) != before:
            break
        need(b.boots == boots and not b.guest.done.is_set(), "the unit restarted before a write was seen")
    if cut:
        b.cut_power()
        b.guest.done.wait(30)
    data = nand_fingerprint(b)["userdata"]
    poll(lambda: len(data_lines(b, since)) >= 2 or b.boots != boots, 5, "the kernel log of the stop", 0.05)
    lines = data_lines(b, since)[:2]
    need(lines == ["pending", "read-only: stopped"], f"at the first write to the slot the kernel log said {lines}")
    b.wait_up(600, boots)
    acknowledged = max(saved_numbers(b))
    if not cut:
        need(nand_fingerprint(b)["userdata"] == data, "userdata changed after the first write to the slot")
    return req, acknowledged


def restart(b):
    n = b.boots
    b.exec("sync; reboot -f", nowait=True)
    b.wait_up(300, n)


def s9_data(lab):
    b, c = start_board(lab, "s9")
    req, least = update_while_saving(b, c, "b", "1.1")
    data_state(b, "read-only: this is not a committed boot of a kernel that allows writes")
    first = stored(b, least)
    finish_ok(c, req, "s9", "1.1")
    poll(lambda: running(c, "s9").get("version") == "1.1" and running(c, "s9").get("committed"), 600, "B committed", 2.0)
    clear_fail(b)
    restart(b)
    need(b.history[-1]["slot"] == "b" and b.history[-1]["reason"] == "normal", f"after the update {b.history[-1]}")
    need(stored(b, least) == first, "the saved file changed without a save")
    poll(lambda: running(c, "s9").get("committed"), 120, "B normal committed", 2.0)
    clear_fail(b)
    req, least = update_while_saving(b, c, "a", "1.2", cut=True)
    last = b.history[-1]
    need(last["slot"] == "b" and last["reason"] == "normal", f"after the power cut {last}")
    second = stored(b, least)
    r = wait_result(c, req, 900)
    need(r["state"] == "failed", f"job after the power cut {r}")
    poll(lambda: running(c, "s9").get("committed"), 120, "B committed after the cut", 2.0)
    clear_fail(b)
    restart(b)
    poll(lambda: running(c, "s9").get("committed"), 120, "B committed again", 2.0)
    reply = c.api(f"allow-retry {rid()} s9 1.2")
    log(f"s9 allow-retry {reply}")
    req, least = update_while_saving(b, c, "a", "1.2")
    finish_ok(c, req, "s9", "1.2")
    third = stored(b, least)
    poll(lambda: running(c, "s9").get("version") == "1.2" and running(c, "s9").get("committed"), 600, "A committed", 2.0)
    clear_fail(b)
    restart(b)
    need(b.history[-1]["slot"] == "a" and b.history[-1]["reason"] == "normal", f"after the second update {b.history[-1]}")
    data_state(b, "persistent")
    need(stored(b, least) == third, "the saved file changed without a save")
    moved = check_fp(b, {"boot_a", "system_a", "boot_b", "system_b", "cache"})
    return f"1.1 into b, power cut in the write of 1.2 into a ({r['error']}), 1.2 into a, each during saves; stopped before the first write, whole files {first} {second} {third}, changed={','.join(moved)}"


FIRST_BYTES = {"system": b"ODINSTALL1 ", "loader": b"opendot-uboot-bundle 1\n"}
INSTALLER_HAS_VOLUME = (
    "(for p in /proc/[0-9]*; do case $(readlink $p/exe) in */opendot-ubi-install)"
    " ls -l $p/fd | grep -q ubi && exit 0;; esac; done; exit 1) 2>/dev/null"
)
CUT_SHORT = {"system": "invalid install request", "loader": "the U-Boot manifest is cut or too long"}
SCENARIOS = {"s1": s1_update, "s2": s2_rollback, "s2b": s2b_rollback, "s3": s3_cut, "s4": s4_images, "s5": s5_keys, "s6": s6_board, "s7": s7_busy, "s8": s8_sound}


GROUPS = [["s1", "s3", "s4", "s5", "s6", "s7"], ["s2", "s2b"], ["s8"]]
if WRITABLE:
    SCENARIOS["s9"] = s9_data
    GROUPS.append(["s9"])
if UBOOT:
    SCENARIOS["s10"] = s10_loader
    GROUPS.append(["s10"])


def run_one(lab, name, failed):
    t = time.time()
    try:
        text = SCENARIOS[name](lab)
        print(f"LAB cannoli {name} ok {text} ({time.time() - t:.0f}s)", flush=True)
    except Exception as e:
        failed.append(name)
        print(f"LAB cannoli {name} FAILED {type(e).__name__}: {e} ({time.time() - t:.0f}s)", flush=True)


def run_group(lab, names, failed):
    for name in names:
        run_one(lab, name, failed)


def main(names):
    unknown = [n for n in names if n not in SCENARIOS]
    if unknown:
        print("LAB cannoli FAILED unknown case " + " ".join(unknown), flush=True)
        return 2
    lab = Lab()
    failed = []
    groups = [[n for n in g if n in names] for g in GROUPS] if names else GROUPS
    try:
        threads = [threading.Thread(target=run_group, args=(lab, g, failed)) for g in groups if g]
        for t in threads:
            t.start()
        for t in threads:
            t.join()
    finally:
        lab.close()
    print("LAB cannoli " + ("FAILED " + " ".join(sorted(failed)) if failed else "PASSED"), flush=True)
    return 1 if failed else 0


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    sys.exit(main(sys.argv[1:]))
