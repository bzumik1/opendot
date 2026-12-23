#!/usr/bin/env python3
import hashlib
import json
import os
import pty
import re
import select
import shutil
import signal
import stat
import struct
import subprocess
import sys
import termios
import time
import tty
import uuid
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent
PLAN = HERE.parent / "shared" / "plan.json"
LEB = 258048
PEB = 262144
PAGE = 4096
OOB = 256
SIZES = {
    "uboot_a": 4, "uboot_b": 4, "tee1": 1, "tee2": 1, "idme_nand": 1, "persist": 2, "misc": 1, "boot_a": 2,
    "boot_b": 2, "system_a": 3, "system_b": 3, "cache": 3, "userdata": 2, "mcupm_a": 1, "mcupm_b": 1, "scp_a": 1, "scp_b": 1,
}
VERSIONS = ("0.9.1-a", "0.9.2-b")
OTA = ["approver.pub", "control.pub", "controller.pub", "device.seed", "install.pub"]
TOOLS = ["busybox", "nanddump", "opendot-flash", "reboot_arg", "ubiattach", "ubidetach", "ubiupdatevol"]


def sha(data):
    return hashlib.sha256(data).hexdigest()


def noise(seed, length):
    out = b""
    counter = 0
    while len(out) < length:
        out += hashlib.sha256(f"{seed}/{counter}".encode()).digest()
        counter += 1
    return out[:length]


def fdt(body, children=None):
    strings = bytearray()

    def node(name, properties, inside):
        out = struct.pack(">I", 1) + name.encode() + b"\0"
        out += b"\0" * (-len(out) % 4)
        for key, value in properties.items():
            out += struct.pack(">III", 3, len(value), len(strings)) + value + b"\0" * (-len(value) % 4)
            strings.extend(key.encode() + b"\0")
        for child, (own, deeper) in inside.items():
            out += node(child, own, deeper)
        return out + struct.pack(">I", 2)

    block = node("", {"data": body}, children or {}) + struct.pack(">I", 9)
    start = 56
    size = start + len(block) + len(strings)
    whole = size + -size % 4
    header = struct.pack(">10I", 0xD00DFEED, whole, start, start + len(block), 40, 17, 16, 0, len(strings), len(block))
    return (header + b"\0" * 16 + block + bytes(strings)).ljust(whole, b"\0")


def container(seed, version):
    chosen = {"conf-1": ({"anti-rollback-version": struct.pack(">I", version)}, {})}
    return fdt(noise(seed, 900000), {"configurations": ({}, chosen)}).ljust(4 * LEB, b"\0")


def fdt_header(path, data):
    if len(data) < 40 or data[:4] != bytes.fromhex("d00dfeed"):
        die(f"{path} is not a FIT")
    total, start, names, _, version, _, _, names_size, size = struct.unpack(">9I", data[4:40])
    if version != 17:
        die(f"{path} is a FIT of version {version}, not 17")
    if total > len(data):
        die(f"{path} is cut, its FIT has {total} bytes")
    if start < 40 or start % 4 or start + size > total or names < 40 or names + names_size > total:
        die(f"{path} has a damaged FIT header")
    return total, start, start + size, names, names + names_size


def check_container(path, data):
    total, at, end, names, names_end = fdt_header(path, data)
    if data[total:].strip(b"\0"):
        die(f"{path} has data behind its FIT")
    tree, declared, found, closed = [], False, False, False
    for _ in range(500):
        if at + 4 > end:
            break
        token = struct.unpack(">I", data[at:at + 4])[0]
        if token == 1:
            name = data[at + 4:data.index(b"\0", at + 4)].decode("latin-1")
            if len(name) >= 64:
                die(f"{path} has a node name of 64 characters or more")
            tree.append(name)
            at += 4 + (len(name) + 4) // 4 * 4
            closed = False
            declared = declared and len(tree) != 3
        elif token == 2:
            here = "/".join(tree)
            if len(tree) == 3 and tree[1] == "configurations":
                if not declared:
                    die(f"{path} has no anti-rollback-version in {here}")
                found = found or tree[2] == "conf-1"
            tree.pop()
            closed = True
            at += 4
            if not tree:
                if data[at:at + 4] != struct.pack(">I", 9) or at + 4 > end:
                    break
                if not found:
                    die(f"{path} has no /configurations/conf-1 with an anti-rollback-version")
                say("container: anti-rollback-version 2 in every configuration, every hash is right")
                return
        elif token == 3:
            size, name = struct.unpack(">II", data[at + 4:at + 12])
            if not tree or closed or at + 12 + size > end or names + name >= names_end:
                die(f"{path} has a damaged FIT property")
            if data[names + name:data.index(b"\0", names + name)] == b"anti-rollback-version":
                value = data[at + 12:at + 12 + size]
                if size != 4:
                    die(f"{path} has an anti-rollback-version of {size} bytes")
                if value != struct.pack(">I", 2):
                    die(f"{path} declares anti-rollback-version {int.from_bytes(value, 'big')}, only 2 may ever be written")
                declared = declared or len(tree) == 3
            at += 12 + (size + 3) // 4 * 4
        elif token == 4:
            at += 4
        else:
            break
    die(f"{path} has a damaged FIT structure")


def squashfs(seed, length):
    body = bytearray(noise(seed, length))
    body[0:4] = b"hsqs"
    struct.pack_into("<Q", body, 40, length)
    return bytes(body).ljust((length + 4095) // 4096 * 4096, b"\0")


def record(seq, active, flags, build_a, build_b):
    head = struct.pack("<IHHIBBBxQ8s8s20x", 0x5242444F, 1, 64, seq, active, flags, 3, 0, build_a, build_b)
    leb = (head + struct.pack("<I", zlib.crc32(head))).ljust(LEB, b"\xff")
    return leb + leb


def parse_record(data):
    head = data[:64]
    if len(head) < 64 or struct.unpack("<IHH", head[:8]) != (0x5242444F, 1, 64):
        return None
    if struct.unpack("<I", head[60:])[0] != zlib.crc32(head[:60]):
        return None
    seq, active, flags, fails = struct.unpack("<IBBB", head[8:15])
    if active > 1 or not flags >> active & 1 or not 1 <= fails <= 7 or seq in (0, 0xFFFFFFFF):
        return None
    return {
        "seq": seq, "active": "ab"[active], "flags": flags, "fails": fails, "a": head[24:32].hex(), "b": head[32:40].hex(),
        "bootable": ("a" if flags & 1 else "") + ("b" if flags & 2 else ""),
    }


def newest(data):
    copies = [parse_record(data[:64]), parse_record(data[LEB:LEB + 64])]
    valid = [copy for copy in copies if copy]
    return copies, max(valid, key=lambda copy: copy["seq"]) if valid else None


def ubi_crc(data):
    return zlib.crc32(data) ^ 0xFFFFFFFF


def ec_header(count, image):
    head = struct.pack(">4sB3xQIII32x", b"UBI#", 1, count, 2048, PAGE, image)
    return head + struct.pack(">I", ubi_crc(head))


def vid_header(volume, lnum, sqnum, copied=None, layout=False):
    size, crc = (len(copied), ubi_crc(copied)) if copied is not None else (0, 0)
    head = struct.pack(
        ">4sBBBBII4xIIII4xQ12x", b"UBI!", 1, 1, 1 if copied is not None else 0, 5 if layout else 0, volume, lnum, size, 0, 0, crc, sqnum,
    )
    return head + struct.pack(">I", ubi_crc(head))


def raw_peb(ec, vid=b"", data=b""):
    page = ec.ljust(2048, b"\xff") + vid.ljust(2048, b"\xff")
    whole = page + data.ljust(LEB, b"\xff")
    return b"".join(whole[at:at + PAGE] + b"\xff" * OOB for at in range(0, PEB, PAGE))


def volume_table(volumes):
    out = b""
    for index in range(128):
        entry = next((item for item in volumes if item["id"] == index), None)
        name = entry["name"].encode() if entry else b""
        body = struct.pack(">IIIBBH", entry["lebs"] if entry else 0, 1 if entry else 0, 0, 1 if entry else 0, 0, len(name))
        body += name.ljust(128, b"\0") + b"\0" * 24
        out += body + struct.pack(">I", ubi_crc(body))
    return out


def ubi_image(volumes, contents):
    image = 0x51A7E001
    blocks = []
    sqnum = 100
    table = volume_table(volumes)
    for lnum in (0, 1):
        blocks.append(raw_peb(ec_header(3, image), vid_header(0x7FFFEFFF, lnum, sqnum, layout=True), table))
        sqnum += 1
    for entry in volumes:
        data = contents[entry["name"]]
        for lnum in range(entry["lebs"]):
            leb = data[lnum * LEB:(lnum + 1) * LEB]
            if not leb.strip(b"\xff"):
                continue
            blocks.append(raw_peb(ec_header(5, image), vid_header(entry["id"], lnum, sqnum), leb))
            sqnum += 1
    boot = next(item for item in volumes if item["name"] == "boot_a")
    persist = next(item for item in volumes if item["name"] == "persist")
    stale = noise("stale", LEB)
    blocks.append(raw_peb(ec_header(4, image), vid_header(boot["id"], 0, 7), stale))
    moved = contents["persist"][:LEB]
    blocks.append(raw_peb(ec_header(4, image), vid_header(persist["id"], 0, sqnum, copied=moved), moved))
    torn = bytearray(raw_peb(ec_header(4, image), vid_header(boot["id"], 0, sqnum + 1, copied=contents["boot_a"][:LEB]), stale))
    blocks.append(bytes(torn))
    blocks.append(b"\xff" * len(blocks[0]))
    blocks.append(raw_peb(ec_header(9, image)))
    blocks.append(raw_peb(ec_header(9, image)))
    order = sorted(range(len(blocks)), key=lambda index: hashlib.sha256(str(index).encode()).digest())
    return b"".join(blocks[index] for index in order)


class Sim:
    def __init__(self, base):
        self.base = Path(base).resolve()
        self.root = self.base / "root"
        self.vol = self.base / "vol"
        self.plan = json.loads((self.base / "plan.json").read_text()) if (self.base / "plan.json").exists() else None

    def lebs(self, name):
        return next(entry["lebs"] for entry in self.plan["volumes"] if entry["name"] == name)

    def number(self, name):
        return next(entry["id"] for entry in self.plan["volumes"] if entry["name"] == name)

    def torn(self, name):
        return (self.vol / f"{name}.torn").exists()

    def content(self, name):
        return None if self.torn(name) else (self.vol / name).read_bytes()

    def set_torn(self, name, torn):
        marker = self.vol / f"{name}.torn"
        if torn:
            marker.touch()
            (self.vol / name).chmod(0)
        else:
            marker.unlink(missing_ok=True)
            (self.vol / name).chmod(0o600)
        node = self.root / f"sys/class/ubi/ubi0_{self.number(name)}/upd_marker"
        if node.exists():
            node.write_text("1\n" if torn else "0\n")

    def faults(self):
        path = self.base / "faults.json"
        return json.loads(path.read_text()) if path.exists() else {}

    def take_fault(self, name):
        faults = self.faults()
        value = faults.pop(name, None)
        if value is not None:
            (self.base / "faults.json").write_text(json.dumps(faults))
        return value

    def update(self, name, data):
        (self.vol / name).chmod(0o600)
        self.set_torn(name, True)
        (self.vol / name).chmod(0o600)
        tear = self.faults().get("tear")
        if data and tear and tear["volume"] == name:
            self.take_fault("tear")
            half = data[: len(data) // 2]
            (self.vol / name).write_bytes(half.ljust(self.lebs(name) * LEB, b"\xff"))
            self.set_torn(name, True)
            self.power()
            sys.exit(1)
        stored = data
        if self.faults().get("flip") == name and data:
            self.take_fault("flip")
            stored = bytes([data[0], data[1], data[2], data[3] ^ 1]) + data[4:]
        (self.vol / name).write_bytes(stored.ljust(self.lebs(name) * LEB, b"\xff"))
        self.set_torn(name, False)

    def attach(self):
        ubi = self.root / "sys/class/ubi"
        mtd = self.root / "sys/class/mtd/mtd7"
        blocks = int((mtd / "size").read_text()) // PEB
        files = {"total_eraseblocks": blocks, "bad_peb_count": 1, "mtd_num": 7, "ro_mode": 0, "eraseblock_size": LEB, "volumes_count": 17}
        (ubi / "ubi0").mkdir(parents=True)
        for name, value in files.items():
            (ubi / "ubi0" / name).write_text(f"{value}\n")
        for entry in self.plan["volumes"]:
            name = entry["name"]
            here = ubi / f"ubi0_{entry['id']}"
            here.mkdir()
            values = {
                "name": name, "reserved_ebs": entry["lebs"], "type": "dynamic", "usable_eb_size": LEB,
                "upd_marker": int(self.torn(name)), "corrupted": 0,
            }
            for key, value in values.items():
                (here / key).write_text(f"{value}\n")
            node = self.root / f"dev/ubi0_{entry['id']}"
            node.unlink(missing_ok=True)
            node.symlink_to(f"../../vol/{name}")

    def detach(self):
        shutil.rmtree(self.root / "sys/class/ubi", ignore_errors=True)
        (self.root / "sys/class/ubi").mkdir()
        for node in (self.root / "dev").glob("ubi0_*"):
            node.unlink()

    def attached(self):
        return (self.root / "sys/class/ubi/ubi0").is_dir()

    def power(self):
        down = self.base / "down"
        down.touch()
        count = self.base / "generation"
        after = self.base / "generation.new"
        after.write_text(str(int(count.read_text()) + 1))
        after.replace(count)
        (self.root / "proc/sys/kernel/random/boot_id").write_text(f"{uuid.uuid4()}\n")
        self.detach()
        shutil.rmtree(self.root / "run", ignore_errors=True)
        (self.root / "run").mkdir()
        down.unlink()


def wrapper(path, body):
    path.write_text(f"#!/bin/sh\n{body}\n")
    path.chmod(0o755)


def init(base, script):
    base = Path(base)
    shutil.rmtree(base, ignore_errors=True)
    base.mkdir(parents=True)
    sim = Sim(base)
    root = sim.root
    plan = json.loads(PLAN.read_text())
    plan["limits"].update(nandChunk=1048576, putChunk=65536, getChunk=262144)
    for entry in plan["volumes"]:
        entry["lebs"] = SIZES[entry["name"]]
    old = {}
    for entry in plan["volumes"]:
        old[entry["name"]] = noise(entry["name"], LEB // 2 + entry["id"] * 1000)
    old["uboot_a"] = old["uboot_b"] = container("old uboot", 2)
    for slot in "ab":
        old[f"boot_{slot}"] = fdt(noise(f"old boot {slot}", 200000 + ord(slot)))
        old[f"system_{slot}"] = squashfs(f"old system {slot}", 300000 + ord(slot))
    builds = [bytes.fromhex(sha(old[f"system_{slot}"])[:16]) for slot in "ab"]
    old["cache"] = record(41, 0, 7, *builds)
    old = {name: data.ljust(SIZES[name] * LEB, b"\xff") for name, data in old.items()}
    for path in ("sys/class/ubi", "proc/sys/kernel/random", "dev", "run", "bin"):
        (root / path).mkdir(parents=True)
    sim.vol.mkdir()
    for name, data in old.items():
        (sim.vol / name).write_bytes(data)
        (sim.vol / name).chmod(0o600)
    parts = [("bl2", 1), ("bl2_backup", 1), ("fip", 2), ("dfu", 1), ("ptgpt", 1), ("info", 1), ("spare", 1)]
    flash = ubi_image(plan["volumes"], old)
    images = [b"".join(raw_peb(noise(name, 64), noise(name, 64), noise(f"{name}{i}", LEB)) for i in range(n)) for name, n in parts] + [flash]
    for index, image in enumerate(images):
        (root / f"dev/mtd{index}").write_bytes(image)
        here = root / f"sys/class/mtd/mtd{index}"
        here.mkdir(parents=True)
        values = {
            "size": len(image) // (PAGE + OOB) * PAGE, "erasesize": PEB, "writesize": PAGE, "oobsize": OOB,
            "flags": "0x400" if index == 7 else "0x0", "name": "ubi0" if index == 7 else parts[index][0],
        }
        for key, value in values.items():
            (here / key).write_text(f"{value}\n")
    (root / "proc/meminfo").write_text("MemTotal: 400000 kB\nMemAvailable: 350000 kB\n")
    (base / "generation").write_text("0")
    user = base / "userdata"
    (user / "techo5-linux").mkdir(parents=True)
    (user / "opendot").mkdir(mode=0o700)
    mac = "02:" + ":".join(f"{byte:02X}" for byte in noise("unit", 5))
    (base / "mac").write_text(mac)
    (user / "techo5-linux/wlan-mac").write_text(f"{mac}\n")
    (user / "techo5-linux/authorized_keys").write_text("old key\n")
    (user / "opendot/satellite.args").write_text("--volume 5\n")
    helper = noise("helper", 1200)
    (base / "helper").write_bytes(helper)
    if script:
        text = Path(script).read_text()
        volumes = " ".join(f"{entry['name']}:{entry['id']}:{entry['lebs']}" for entry in plan["volumes"])
        text = re.sub(r'VOLUMES="[^"]*"', f'VOLUMES="{volumes}"', text)
        text = text.replace("20 * LEB", f"{SIZES['cache']} * LEB").replace("=/sys/", "=$OD1_ROOT/sys/").replace("=/run/", "=$OD1_ROOT/run/")
        text = text.replace("node=/dev/", "node=$OD1_ROOT/dev/").replace('[ -c "$node" ]', '[ -f "$node" ]').replace(" -user 0 -group 0", "")
        (root / "bin/opendot-flash").write_text(text)
    else:
        wrapper(root / "bin/opendot-flash", f'exec python3 "{Path(__file__).resolve()}" flash "$OD1_ROOT/.." "$@"')
    (root / "bin/opendot-flash").chmod(0o755)
    (root / "bin/reboot_arg").write_bytes(helper)
    (root / "bin/reboot_arg").chmod(0o755)
    for tool in ("nanddump", "ubiattach", "ubidetach", "ubiupdatevol"):
        wrapper(root / f"bin/{tool}", f'exec python3 "{Path(__file__).resolve()}" {tool} "$OD1_ROOT/.." "$@"')
    real = os.environ.get("OPENDOT_BUSYBOX") or shutil.which("busybox")
    rest = f'exec "{real}" "$@"' if real else 'case $1 in usleep) exec sleep 0.05 ;; esac\nexec "$@"'
    wrapper(
        root / "bin/busybox",
        f'''case $1 in
timeout) echo "timeout: applet not found" >&2; exit 127 ;;
sync) exit 0 ;;
reboot) exec python3 "{Path(__file__).resolve()}" power "$OD1_ROOT/.." ;;
mount)
	for last; do :; done
	rmdir "$last" && exec ln -s "$OD1_ROOT/../userdata" "$last"
	;;
umount)
	[ -L "$2" ] || exit 1
	[ -e "$2/opendot.before.tar" ] || ! grep -qs '"restored"' "$OD1_ROOT/../faults.json" || python3 "{Path(__file__).resolve()}" cut "$OD1_ROOT/.." restored || exit 1
	rm "$2" && exec mkdir "$2"
	;;
cat)
	case $2 in */stage/name) python3 "{Path(__file__).resolve()}" cut "$OD1_ROOT/.." provision || exit 1 ;; esac
	;;
esac
{rest}''',
    )
    package = base / "package"
    sums = ""
    for slot, version in zip("ab", VERSIONS):
        here = package / version
        here.mkdir(parents=True)
        system = squashfs(f"new system {slot}", 400000 + ord(slot))
        files = {
            "ORIGIN": b"commit " + sha(version.encode())[:40].encode() + b"\n",
            "cannoli-612-Image": noise(f"image {slot}", 5000),
            "cannoli-612.itb": fdt(noise(f"new boot {slot}", 250000 + ord(slot))),
            "mt8519-amazon-cannoli-ro.dtb": fdt(noise("dtb", 100)),
            "system-cannoli-base.manifest": f"format 1\nslot-policy uboot\nbytes {len(system)}\nsha256 {sha(system)}\n".encode(),
            "system-cannoli-base.sqfs": system,
        }
        for name, data in files.items():
            (here / name).write_bytes(data)
            sums += f"{sha(data)}  {version}/{name}\n"
    (package / "SHA256SUMS").write_text(sums)
    new = container("new uboot", 2)
    (base / "uboot").write_bytes(new)
    (base / "uboot-fuse").write_bytes(container("fuse uboot", 3))
    flasher = fdt(noise("flasher", 300000))
    (base / "flasher.itb").write_bytes(flasher)
    plan["knownUboot"] = [sha(old["uboot_a"])]
    plan["flasherFits"] = [sha(flasher)]
    plan["flashTools"] = [sha((root / "bin/opendot-flash").read_bytes())]
    plan["rebootTools"] = [sha(helper)]
    (base / "plan.json").write_text(json.dumps(plan))
    sim.power()


def say(line):
    print(f"opendot-flash: {line}", flush=True)


def die(line, word="REFUSED"):
    print(f"opendot-flash: {word}: {line}", file=sys.stderr, flush=True)
    sys.exit(1)


class Flash:
    def __init__(self, sim):
        self.sim = sim
        self.run = sim.root / "run/opendot-flash"
        self.state = self.run / "rollback"
        self.unit = self.run / "unit"
        self.user = sim.base / "userdata"
        self.baseline_file = self.user / "opendot.before.tar"

    def cache(self):
        data = self.sim.content("cache")
        return newest(data) if data else ([None, None], None)

    def describe(self, label, found):
        if not found:
            say(f"{label}: no valid record, U-Boot starts slot a")
            return
        say(
            f"{label}: sequence {found['seq']}, active {found['active']}, bootable {found['bootable']}, flags {found['flags']}, "
            f"max_fail {found['fails']}, builds {found['a']} {found['b']}"
        )

    def unit_now(self):
        data = self.sim.content("idme_nand")
        if data is None:
            die("idme_nand cannot be read in full")
        return sha(data)

    def unit_gate(self):
        if not self.unit.exists():
            die("the unit is not confirmed, detach and run: opendot-flash attach UNIT_SHA256")
        if self.unit.read_text().strip() != self.unit_now():
            die("this is not the unit that was confirmed at attach")

    def attach(self, wanted=None):
        self.run.mkdir(parents=True, exist_ok=True)
        self.unit.unlink(missing_ok=True)
        fresh = not self.sim.attached()
        if fresh:
            self.sim.attach()
        if wanted is not None:
            if not re.fullmatch("[0-9a-f]{64}", wanted):
                die("a SHA-256 has 64 digits")
            now = self.unit_now()
            if now != wanted:
                if fresh:
                    self.sim.detach()
                end = "UBI was attached for this check, which may move or erase blocks, and is detached again" if fresh else "UBI stays attached"
                die(f"this is another unit, its fingerprint is {now}; {end}", "FAILED")
            self.unit.write_text(f"{wanted}\n")
        self.status()
        if wanted is None:
            say("the unit is not confirmed, nothing can be written")

    def status(self):
        say("MTD flags 0x0 for mtd0 to mtd6 and 0x400 for mtd7, no write guard")
        say("ubi0: 40 blocks, 1 bad, ro_mode 0")
        for entry in self.sim.plan["volumes"]:
            say(f"volume {entry['id']} {entry['name']} upd_marker {int(self.sim.torn(entry['name']))} corrupted 0")
        say(f"unit {self.unit_now()}")
        self.describe("cache", self.cache()[1])

    def holds(self, name, data):
        return self.sim.content(name) == data.ljust(self.sim.lebs(name) * LEB, b"\xff")

    def fit(self, name):
        return (self.sim.content(name) or b"").startswith(bytes.fromhex("d00dfeed"))

    def build(self, slot):
        data = self.sim.content(f"system_{slot}") or b""
        if not data.startswith(b"hsqs"):
            return None
        used = struct.unpack("<Q", data[40:48])[0]
        return sha(data[: (used + 4095) // 4096 * 4096])[:16]

    def bootable(self, found):
        for slot in found["bootable"]:
            if not self.fit(f"boot_{slot}") or self.build(slot) != found[slot]:
                die(f"the record names build {found[slot]} for slot {slot}, the volume holds {self.build(slot)}")

    def loader_order(self):
        return ("uboot_b", "uboot_a") if self.fit("uboot_a") and not self.fit("uboot_b") else ("uboot_a", "uboot_b")

    def last_loader_gate(self, name, data):
        other = "uboot_b" if name == "uboot_a" else "uboot_a"
        if not self.holds(name, data) and not self.fit(other) and self.fit(name):
            die(f"{name} is the only sound loader, first write {other}")

    def partner_gate(self, other, data):
        if not self.holds(other, data):
            die(f"{other} does not hold this file yet, write and check it first")

    def check(self, name, path, digest):
        self.unit_gate()
        if name not in self.sim.plan["writable"]:
            die(f"{name} is never written by this tool")
        data = Path(path).read_bytes()
        if sha(data) != digest:
            die(f"{path} does not have the expected SHA-256")
        if len(data) > self.sim.lebs(name) * LEB:
            die(f"{path} is too long")
        if name.startswith("uboot") and len(data) != self.sim.lebs(name) * LEB:
            die(f"{path} is not a packed container")
        if name.startswith("uboot"):
            check_container(path, data)
        if name.startswith("boot"):
            if len(data) == 4 * LEB:
                die(f"{path} has the size of a U-Boot container, not of a kernel FIT")
            fdt_header(path, data)
        if name.startswith("system"):
            if data[:4] != b"hsqs":
                die(f"{path} is not a SquashFS")
            if len(data) < 96 or struct.unpack("<Q", data[40:48])[0] > len(data):
                die(f"{path} is cut")
        if name == "cache" and len(data) not in (2 * LEB, self.sim.lebs(name) * LEB):
            die("a cache image has another length")
        return data

    def slot_gate(self, name, strict):
        if not name.startswith(("boot_", "system_")):
            return
        copies, found = self.cache()
        self.describe("cache", found)
        slot = name[-1]
        if (found["active"] if found else "a") == slot:
            die(f"slot {slot} is the one U-Boot starts, write the other slot first")
        if strict and any(copy and copy["active"] == slot for copy in copies):
            die(f"one copy of the record still names slot {slot}")

    def uboot_gate(self, name, data):
        if name == "uboot_a":
            self.last_loader_gate(name, data)
        if name == "uboot_b":
            self.partner_gate("uboot_a", data)

    def store(self, name, data, digest):
        if name != "cache" and self.holds(name, data):
            say(f"{name} already holds this file, not written again")
        else:
            blank = f"boot_{name[-1]}" if name.startswith("system_") else name if name == "cache" else None
            if blank:
                say(f"emptying {blank}")
                self.sim.update(blank, b"")
                say(f"{blank} is empty, upd_marker 0")
            say(f"writing {name} ({len(data)} bytes)")
            self.sim.update(name, data)
        if not self.holds(name, data):
            die(f"the readback of {name} differs, or its upd_marker is not 0", "FAILED")
        say(f"VERIFIED {name} {len(data)} bytes {digest}, upd_marker 0, corrupted 0")

    def write(self, name, path, digest):
        if self.state.exists():
            die("a rollback is in progress, use: opendot-flash rollback")
        data = self.check(name, path, digest)
        self.slot_gate(name, True)
        self.uboot_gate(name, data)
        found = self.cache()[1]
        if name == "uboot_a":
            if not found or (found["active"], found["bootable"]) != ("b", "ab"):
                die("the record must name slot b and make both slots bootable before uboot_a is written")
            self.bootable(found)
        if name == "cache":
            copies, fresh = newest(data)
            if not fresh or copies[0] != copies[1]:
                die(f"{path} does not hold two identical valid records")
            self.describe("new record", fresh)
            self.bootable(fresh)
            if found and fresh["seq"] <= found["seq"]:
                die(f"the new sequence {fresh['seq']} is not above {found['seq']}")
            if found and not (self.fit("boot_a") and self.build("a")):
                die("slot a is not complete, and U-Boot starts it while cache is empty")
        self.store(name, data, digest)

    def verify(self, name, length, digest):
        data = self.sim.content(name)
        if data is None or sha(data[: int(length)]) != digest:
            die(f"{name} does not hold this content, or its upd_marker is not 0", "FAILED")
        if data[int(length):].strip(b"\xff"):
            die(f"{name} holds more than these {length} bytes", "FAILED")
        say(f"VERIFIED {name} {length} bytes {digest}, upd_marker 0, corrupted 0")

    def tree(self, top):
        return {str(path.relative_to(top)): path.read_bytes() if path.is_file() else None for path in top.rglob("*")} if top.is_dir() else None

    def restore(self, path, digest):
        data = Path(path).read_bytes()
        if sha(data) != digest:
            die(f"{path} does not have the expected SHA-256")
        saved = self.run / "saved"
        shutil.rmtree(saved, ignore_errors=True)
        saved.mkdir(parents=True)
        if data.strip(b"\0"):
            subprocess.run(["tar", "-xpf", path, "-C", saved], check=True)
        if self.baseline_file.exists():
            if self.baseline_file.read_bytes() != data:
                die(f"{path} is not the first backup, fetch that one with: opendot-flash baseline NEW_BACKUP_TAR")
            shutil.rmtree(self.user / "opendot", ignore_errors=True)
            if data.strip(b"\0"):
                subprocess.run(["tar", "-xpf", path, "-C", self.user], check=True)
            self.baseline_file.unlink()
            if self.sim.take_fault("restored"):
                self.sim.power()
                sys.exit(1)
        if self.tree(saved / "opendot") != self.tree(self.user / "opendot"):
            die(f"userdata holds no first backup, and userdata/opendot differs from {path}")
        shutil.rmtree(saved)
        say("VERIFIED userdata/opendot restored, techo5-linux unchanged")

    def copy_out(self, path):
        shutil.copyfile(self.baseline_file, path)
        say(f"first backup of userdata/opendot: SHA-256 {sha(Path(path).read_bytes())} {path}")

    def baseline(self, path):
        if Path(path).exists():
            die(f"{path} already exists")
        if not self.baseline_file.exists():
            die("userdata holds no first backup, provision has changed nothing")
        self.copy_out(path)

    def rollback(self, name, *rest):
        if name == "begin":
            if self.state.exists():
                die(f"a rollback is already in progress, the next step is {self.state.read_text().splitlines()[0]}")
            self.unit_gate()
            order = self.loader_order()
            found = self.cache()[1]
            self.describe("cache", found)
            named = found["active"] if found else "a"
            spare = "b" if named == "a" else "a"
            self.run.mkdir(parents=True, exist_ok=True)
            steps = [*order, f"system_{spare}", f"boot_{spare}", f"cache only {spare}", f"system_{named}", f"boot_{named}", "cache saved", "userdata"]
            self.state.write_text("".join(f"{step}\n" for step in steps))
            say(f"rollback order: {', '.join(order)}, slot {spare}, a record for slot {spare} only, slot {named}, the saved cache, userdata")
            return
        if not self.state.exists():
            die("run first: opendot-flash rollback begin")
        steps = self.state.read_text().splitlines()
        if steps[0].split(" ")[0] != name:
            die(f"the next rollback step is {steps[0]}")
        path, digest = rest
        self.unit_gate()
        if name == "userdata":
            self.restore(path, digest)
        else:
            data = self.check(name, path, digest)
            self.slot_gate(name, False)
            if name.startswith("uboot_"):
                other = "uboot_b" if name == "uboot_a" else "uboot_a"
                if steps[1] == other:
                    self.last_loader_gate(name, data)
                else:
                    self.partner_gate(other, data)
            if steps[0].startswith("cache only"):
                slot = steps[0][-1]
                copies, fresh = newest(data)
                if not fresh or copies[0] != copies[1] or (fresh["active"], fresh["bootable"]) != (slot, slot):
                    die(f"this record must name slot {slot} and make only it bootable")
            self.store(name, data, digest)
        if steps[1:]:
            self.state.write_text("".join(f"{step}\n" for step in steps[1:]))
            say(f"next rollback step: {steps[1]}")
        else:
            self.state.unlink()
            say("rollback finished")

    def provision(self, stage, backup):
        if self.state.exists():
            die("a rollback is in progress")
        self.unit_gate()
        stage, backup, user = Path(stage), Path(backup), self.user
        names = sorted(path.name for path in stage.iterdir())
        if any(name not in ("api.key", "ha-ca.pem", "name", "ota", "satellite.args") for name in names):
            die("a file does not belong into userdata/opendot")
        if (stage / "ota").exists() and sorted(path.name for path in (stage / "ota").iterdir()) != OTA:
            die("ota must hold exactly five files")
        settings = stage / "satellite.args"
        if settings.exists() and re.search(rb"(?im)^[ \t\r\v\f]*--output|speaker", settings.read_bytes()):
            die("satellite.args sets an output, and playback is on hold")
        if self.baseline_file.exists():
            if not backup.exists():
                self.copy_out(backup)
            elif backup.read_bytes() != self.baseline_file.read_bytes():
                die(f"{backup} is not the first backup, fetch that one with: opendot-flash baseline NEW_BACKUP_TAR")
            say("an earlier provision may have changed userdata/opendot, the first backup is kept and no other is made")
        else:
            if backup.exists():
                die(f"{backup} already exists")
            if (user / "opendot").is_dir():
                subprocess.run(["tar", "-cf", backup, "-C", user, "opendot"], check=True)
            else:
                backup.write_bytes(bytes(1024))
            shutil.copyfile(backup, self.baseline_file)
            say(f"saved the first backup of userdata/opendot, also on userdata: SHA-256 {sha(backup.read_bytes())} {backup}")
        (user / "opendot").mkdir(mode=0o700, exist_ok=True)
        for name in [name for name in names if name != "ota"]:
            shutil.copy(stage / name, user / "opendot" / name)
            if self.sim.take_fault("provision"):
                self.sim.power()
                sys.exit(1)
            say(f"VERIFIED userdata/opendot/{name}")
        if (stage / "ota").exists():
            shutil.rmtree(user / "opendot/ota", ignore_errors=True)
            shutil.copytree(stage / "ota", user / "opendot/ota")
            for name in OTA:
                say(f"VERIFIED userdata/opendot/ota/{name}")
        say("VERIFIED techo5-linux unchanged")

    def main(self, command, *rest):
        if command == "attach":
            self.attach(*rest)
        elif command == "detach":
            self.sim.detach()
            self.unit.unlink(missing_ok=True)
            say("ubi0 is detached; go on with block status for a bench check, or end the session with: reboot -f, then cut the power for 10 s")
        elif not self.sim.attached():
            die("ubi0 is not attached, run: opendot-flash attach")
        else:
            getattr(self, command)(*rest)


def ubiupdatevol(sim, *args):
    empty = args[0] == "-t"
    node = args[1] if empty else args[0]
    index = int(re.search(r"ubi0_(\d+)$", node).group(1))
    name = next(entry["name"] for entry in sim.plan["volumes"] if entry["id"] == index)
    sim.update(name, b"" if empty else Path(args[1]).read_bytes())


def nanddump(sim, *args):
    options = {args[i]: args[i + 1] for i in range(len(args) - 1) if args[i] in ("-s", "-l", "-f")}
    offset, length = int(options["-s"]), int(options["-l"])
    ratio = (PAGE + OOB) / PAGE
    with open(args[-1], "rb") as source:
        source.seek(int(offset * ratio))
        data = source.read(int(length * ratio))
    index = int(args[-1][-1])
    for mtd, at in sim.faults().get("ecc", []):
        if mtd == index and offset <= at < offset + length:
            print(f"ECC: 1 uncorrectable bitflip(s) at offset 0x{at:08x}", file=sys.stderr)
    Path(options["-f"]).write_bytes(data)


def boot(sim, nonce, trial=None):
    running = next((name for name in ("uboot_a", "uboot_b") if not sim.torn(name) and sim.content(name).startswith(bytes.fromhex("d00dfeed"))), None)
    if not running:
        sys.exit("DEAD no U-Boot")
    old = sha(sim.content(running)) in sim.plan["knownUboot"]
    data = sim.content("cache")
    found = newest(data)[1] if data else None
    slot = found["active"] if found else "a"
    marker = sim.base / "trialed"
    reason = "trial-failed" if marker.exists() else "normal"
    marker.unlink(missing_ok=True)
    if trial:
        if not found or trial not in found["bootable"]:
            sys.exit("DEAD this slot is not bootable")
        slot, reason = trial, "trial"
        marker.touch()
    flash = Flash(sim)
    if not flash.fit(f"boot_{slot}") or not flash.build(slot) or (found and flash.build(slot) != found[slot]):
        sys.exit(f"DEAD slot {slot}")
    image = sim.content(f"boot_{slot}")
    fit = "none" if old else sha(image[: struct.unpack(">I", image[4:8])[0]])
    mac = (sim.base / "mac").read_text().lower()
    word = lambda value: value.encode().hex() + "00"
    body = (
        f"{nonce} slot={word(slot)} reason={word(reason)} trial={int(bool(trial)):08x} seq={found['seq'] if found else 0:08x} fit={fit} "
        f"boot={uuid.uuid4()} up=61 mac={sha((nonce + mac).encode())}"
    )
    print(f"OPENDOT-REPORT 1 {body} sum={sha(body.encode())[:8]}")


def shell(sim):
    while (sim.base / "down").exists():
        time.sleep(0.01)
    master, slave = pty.openpty()
    environment = {
        "PATH": f"{sim.root}/bin:{os.environ['PATH']}", "OD1_ROOT": str(sim.root), "PS1": "~ # ", "TERM": "vt100", "HOME": "/", "LC_ALL": "C",
    }
    real = os.environ.get("OPENDOT_BUSYBOX") or shutil.which("busybox")
    command = [real, "ash", "-i"] if real else ["sh", "-i"]
    child = subprocess.Popen(command, stdin=slave, stdout=slave, stderr=slave, env=environment, cwd=sim.root, start_new_session=True, preexec_fn=lambda: __import__("fcntl").ioctl(0, termios.TIOCSCTTY, 0))
    os.close(slave)
    return master, child


def current(sim):
    try:
        return (sim.base / "generation").read_text()
    except FileNotFoundError:
        return None


def pump(sim, source, sink):
    master, child = shell(sim)
    generation = current(sim)
    pending = b""
    prompt = False
    try:
        while child.poll() is None and current(sim) == generation:
            ready, writable, _ = select.select([master, source], [master] if pending and prompt else [], [], 0.2)
            if master in ready:
                prompt = True
                try:
                    data = os.read(master, 65536)
                except OSError:
                    break
                if current(sim) != generation:
                    break
                while data:
                    data = data[os.write(sink, data):]
            if source in ready and len(pending) < 65536:
                try:
                    data = os.read(source, 65536)
                except OSError:
                    break
                if not data:
                    break
                pending += data
            if writable:
                pending = pending[os.write(master, pending[:1024]):]
    finally:
        os.killpg(child.pid, signal.SIGHUP) if child.poll() is None else None
        os.close(master)
        time.sleep(0.05)
        if child.poll() is None:
            child.kill()


def bridge(sim):
    outer, slave = pty.openpty()
    tty.setraw(slave)
    path = os.ttyname(slave)
    os.chmod(path, stat.S_IRUSR | stat.S_IWUSR)
    print(path, flush=True)
    pump(sim, outer, outer)


def main():
    command, base, *rest = sys.argv[1:]
    if command == "init":
        init(base, rest[0] if rest else None)
        return
    sim = Sim(base)
    if command == "flash":
        Flash(sim).main(*rest)
    elif command == "ubiattach":
        sim.attach()
    elif command == "ubidetach":
        sim.detach()
    elif command == "power":
        sim.power()
    elif command == "cut":
        if sim.take_fault(rest[0]):
            sim.power()
            sys.exit(1)
    elif command == "boot":
        boot(sim, *rest)
    elif command == "serial":
        pump(sim, 0, 1)
    elif command == "pty":
        bridge(sim)
    else:
        {"ubiupdatevol": ubiupdatevol, "nanddump": nanddump}[command](sim, *rest)


main()
