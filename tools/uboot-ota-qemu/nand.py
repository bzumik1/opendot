import hashlib
import os
import struct
import zlib

PAGE = 4096
HALF = PAGE // 2
PAGES = 64
PEB = PAGE * PAGES
PEBS = 2048
HEAD = 13
END = HEAD + 2027
LEB = PEB - PAGE
FLASH_AT = 0x20000000
FLASH_BYTES = PEB * PEBS
PERSIST_AT = FLASH_AT + FLASH_BYTES
FLAGS_AT = PERSIST_AT + 4 + PEBS
RAM_BYTES = 0x44000000
MAGIC = 0x53594E54
WRITTEN = 0x80
TORN = 0x7F
FLAGS = PAGES * 2
IMAGE_SEQ = 0x12345678
LAYOUT = 0x7FFFEFFF
LAYOUT_PAGES = 6
INVERT = bytes(255 - i for i in range(256))
BLANK = b"\xff" * PAGE

BL2_BLOCKS = (0, 4, 8, 12)
RESERVES = ((1, 2, 3), (5, 6, 7), (9, 10, 11))

VOLUMES = (
    ("uboot_a", 4), ("uboot_b", 4), ("tee1", 3), ("tee2", 3), ("idme_nand", 1),
    ("persist", 20), ("misc", 1), ("boot_a", 53), ("boot_b", 53), ("system_a", 508),
    ("system_b", 508), ("cache", 20), ("userdata", 791), ("mcupm_a", 2), ("mcupm_b", 2),
    ("scp_a", 5), ("scp_b", 5),
)
IDS = {name: index for index, (name, _) in enumerate(VOLUMES)}
PINNED = ("tee1", "tee2", "idme_nand", "persist", "mcupm_a", "mcupm_b", "scp_a", "scp_b")
TWINS = {"mcupm_b": "mcupm_a", "scp_b": "scp_a"}

ORIGINS = {}


class ReadError(Exception):
    pass


def crc(data):
    return zlib.crc32(data) ^ 0xFFFFFFFF


def ec_header(count):
    head = struct.pack(">4sB3xQIII", b"UBI#", 1, count, HALF, PAGE, IMAGE_SEQ).ljust(60, b"\0")
    return (head + struct.pack(">I", crc(head))).ljust(HALF, b"\xff")


def vid_header(volume, lnum, sqnum):
    head = struct.pack(">4sBBBB2I", b"UBI!", 1, 1, 0, 5 if volume == LAYOUT else 0, volume, lnum)
    head = (head.ljust(40, b"\0") + struct.pack(">Q", sqnum)).ljust(60, b"\0")
    return (head + struct.pack(">I", crc(head))).ljust(HALF, b"\xff")


class Vid:
    def __init__(self, raw):
        self.copy = raw[6]
        self.volume, self.lnum = struct.unpack_from(">2I", raw, 8)
        self.data_size, _, _, self.data_crc = struct.unpack_from(">4I", raw, 20)
        (self.sqnum,) = struct.unpack_from(">Q", raw, 40)


class Block:
    __slots__ = ("data", "flags")

    def __init__(self, data=None, flags=None):
        self.data = data if data is not None else bytearray(b"\xff" * PEB)
        self.flags = flags if flags is not None else bytearray(FLAGS)

    def copy(self):
        return Block(bytearray(self.data), bytearray(self.flags))

    def same(self, other):
        return self.flags == other.flags and self.data == other.data


class Nand:
    def __init__(self, path):
        self.path = path
        self.blocks = {}
        self.dirty = set()
        self.shared = set()
        with open(path, "rb") as f:
            f.seek(PERSIST_AT)
            head = f.read(4 + PEBS + PEBS * FLAGS)
        if len(head) != 4 + PEBS + PEBS * FLAGS or struct.unpack_from("<I", head)[0] != MAGIC:
            raise ValueError("no flash in " + path)
        self.bad = head[4:4 + PEBS]
        self.flags = head[4 + PEBS:]

    def fork(self):
        other = object.__new__(Nand)
        other.path = self.path
        other.blocks = dict(self.blocks)
        other.dirty = set(self.dirty)
        other.shared = set(self.blocks)
        self.shared = set(self.blocks)
        other.bad = self.bad
        other.flags = self.flags
        return other

    def block(self, peb):
        if peb not in self.blocks:
            flags = bytearray(self.flags[peb * FLAGS:(peb + 1) * FLAGS])
            if any(flags):
                with open(self.path, "rb") as f:
                    f.seek(FLASH_AT + peb * PEB)
                    data = bytearray(f.read(PEB).translate(INVERT))
            else:
                data = bytearray(b"\xff" * PEB)
            self.blocks[peb] = Block(data, flags)
        return self.blocks[peb]

    def change(self, peb):
        block = self.block(peb)
        if peb in self.shared:
            block = block.copy()
            self.blocks[peb] = block
            self.shared.discard(peb)
        self.dirty.add(peb)
        return block

    def erase(self, peb):
        self.change(peb)
        self.blocks[peb] = Block()

    def erase_torn(self, peb):
        block = self.change(peb)
        block.data[:PEB // 2] = b"\xff" * (PEB // 2)
        block.flags[:] = bytes([WRITTEN | TORN]) * FLAGS

    def program(self, peb, at, data, torn="full"):
        if at % HALF or len(data) % HALF or at + len(data) > PEB:
            raise ValueError("unaligned program")
        block = self.change(peb)
        span = range(at // HALF, (at + len(data)) // HALF)
        if any(block.flags[h] & WRITTEN for h in span):
            raise ValueError("page %d of block %d programmed twice" % (at // PAGE, peb))
        old = block.data[at:at + len(data)]
        new = bytearray(a & b for a, b in zip(old, data)) if old.strip(b"\xff") else bytearray(data)
        if torn == "part":
            new[0::2] = old[0::2]
        block.data[at:at + len(data)] = new
        for h in span:
            block.flags[h] = WRITTEN if torn == "full" else WRITTEN | TORN

    def read(self, peb, at, size):
        block = self.block(peb)
        for h in range(at // HALF, (at + size - 1) // HALF + 1):
            if block.flags[h] & 0x7F == TORN:
                raise ReadError("block %d page %d" % (peb, h // 2))
        return bytes(block.data[at:at + size])

    def rot(self, peb, page):
        block = self.change(peb)
        for h in (0, 1):
            block.flags[page * 2 + h] = WRITTEN | TORN

    def vid(self, peb):
        try:
            raw = self.read(peb, HALF, 64)
        except ReadError:
            return None
        if raw[:5] != b"UBI!\x01" or struct.unpack_from(">I", raw, 60)[0] != crc(raw[:60]):
            return None
        return Vid(raw)

    def erase_count(self, peb):
        raw = self.block(peb).data[:64]
        if raw[:4] != b"UBI#" or struct.unpack_from(">I", raw, 60)[0] != crc(raw[:60]):
            return None
        return struct.unpack_from(">Q", raw, 8)[0]

    def map(self):
        found = {}
        for peb in range(HEAD, END):
            vid = self.vid(peb)
            if vid:
                found.setdefault((vid.volume, vid.lnum), []).append((vid.sqnum, peb))
        return {key: [peb for _, peb in sorted(entries)] for key, entries in found.items()}

    def leb(self, peb):
        return self.read(peb, PAGE, LEB)

    def whole(self, peb):
        vid = self.vid(peb)
        try:
            return not vid.copy or crc(self.read(peb, PAGE, vid.data_size)) == vid.data_crc
        except ReadError:
            return False

    def best(self, pebs):
        return next((peb for peb in reversed(pebs) if self.whole(peb)), pebs[0])

    def volume(self, name, where=None):
        where = where or self.map()
        lebs = dict(VOLUMES)[name]
        return b"".join(
            self.leb(self.best(where[IDS[name], lnum])) if (IDS[name], lnum) in where else b"\xff" * LEB
            for lnum in range(lebs))

    def changed(self, path):
        out = []
        with open(self.path, "rb") as old, open(path, "rb") as new:
            new.seek(FLAGS_AT)
            flags = new.read(PEBS * FLAGS)
            for peb in range(PEBS):
                block = self.blocks.get(peb)
                marks = block.flags if block else self.flags[peb * FLAGS:(peb + 1) * FLAGS]
                new.seek(FLASH_AT + peb * PEB)
                now = new.read(PEB)
                if block:
                    was = block.data.translate(INVERT)
                else:
                    old.seek(FLASH_AT + peb * PEB)
                    was = old.read(PEB)
                if marks != flags[peb * FLAGS:(peb + 1) * FLAGS] or was != now:
                    out.append(peb)
        return out

    def after(self, path, pebs):
        other = self.fork()
        ran = Nand(path)
        for peb in pebs:
            other.blocks[peb] = ran.block(peb)
            other.shared.discard(peb)
            other.dirty.add(peb)
        return other

    def content(self, peb):
        block = self.block(peb)
        vid = self.vid(peb)
        return vid.copy, hashlib.sha256(block.data[PAGE:] + block.flags[1:]).digest()

    def contents(self, peb):
        try:
            return hashlib.sha256(self.leb(peb)).digest()
        except ReadError:
            return self.content(peb)

    def key(self):
        if self.path not in ORIGINS:
            origin = Nand(self.path)
            ORIGINS[self.path] = origin, origin.map()
        origin, before = ORIGINS[self.path]
        plain = set()
        for peb in self.dirty:
            block = self.blocks[peb]
            if peb < HEAD:
                plain.add((peb, bytes(block.flags), hashlib.sha256(block.data).digest()))
            elif self.vid(peb) is None and any(block.flags[:2]):
                plain.add((-1, bytes(block.flags[:2]), self.erase_count(peb) is not None))
        now = self.map()
        order = []
        for at in sorted(set(before) | set(now)):
            pebs = now.get(at, [])
            if pebs == before.get(at) and not self.dirty.intersection(pebs):
                continue
            held = [self.content(peb) for peb in pebs]
            old = [origin.content(peb) for peb in before.get(at, [])]
            if len(held) == 1 and [c for _, c in held] == [c for _, c in old]:
                continue
            places = sorted(pebs)
            order.append((at, tuple((places.index(peb),) + h for peb, h in zip(pebs, held))))
        return hashlib.sha256(repr((sorted(plain), order)).encode()).hexdigest()

    def save(self, path):
        if os.path.exists(path):
            os.unlink(path)
        clone(self.path, path)
        with open(path, "r+b") as f:
            for peb in sorted(self.dirty):
                block = self.blocks[peb]
                f.seek(FLASH_AT + peb * PEB)
                old = f.read(PEB)
                new = block.data.translate(INVERT)
                for at in range(0, PEB, PAGE):
                    if old[at:at + PAGE] != new[at:at + PAGE]:
                        f.seek(FLASH_AT + peb * PEB + at)
                        f.write(new[at:at + PAGE])
                f.seek(FLAGS_AT + peb * FLAGS)
                f.write(block.flags)
        return path


def clone(source, target):
    with open(source, "rb") as src, open(target, "xb") as dst:
        dst.truncate(RAM_BYTES)
        at = FLASH_AT
        end = FLAGS_AT + PEBS * FLAGS + PAGE
        while at < end:
            try:
                at = os.lseek(src.fileno(), at, os.SEEK_DATA)
            except OSError:
                break
            if at >= end:
                break
            stop = min(os.lseek(src.fileno(), at, os.SEEK_HOLE), end)
            src.seek(at)
            dst.seek(at)
            left = stop - at
            while left:
                part = src.read(min(left, 1 << 20))
                dst.write(part)
                left -= len(part)
            at = stop


def pattern(volume, lnum, page):
    seed = (volume << 24 ^ lnum << 14 ^ page << 8) * 2654435761 & 0xFFFFFFFF
    return struct.pack("<I", seed) * (PAGE // 4)


def volume_table(renamed):
    table = bytearray()
    for index in range(128):
        row = b""
        if index < len(VOLUMES):
            name, lebs = VOLUMES[index]
            name = renamed.get(name, name)
            row = struct.pack(">3IBBH", lebs, 1, 0, 1, 0, len(name)) + name.encode()
        row = row.ljust(168, b"\0")
        table += row + struct.pack(">I", crc(row))
    return bytes(table).ljust(LAYOUT_PAGES * PAGE, b"\0")


def create(path, contents, bl2, renamed=None):
    empty = path + ".empty"
    with open(empty, "wb") as f:
        f.truncate(RAM_BYTES)
        f.seek(PERSIST_AT)
        f.write(struct.pack("<I", MAGIC))
        f.flush()
    nand = Nand(empty)
    for peb in BL2_BLOCKS:
        nand.program(peb, 0, bl2)
    for peb in range(HEAD, END):
        nand.program(peb, 0, ec_header(4))
    taken = 0

    def put(volume, lnum, data):
        nonlocal taken
        peb = HEAD + (taken * 7 + 3) % (END - HEAD)
        taken += 1
        nand.program(peb, HALF, vid_header(volume, lnum, 99 + taken))
        for at in range(0, len(data), PAGE):
            page = data[at:at + PAGE]
            if page != BLANK:
                nand.program(peb, PAGE + at, page)

    table = volume_table(renamed or {})
    for lnum in range(2):
        put(LAYOUT, lnum, table)
    for index, (name, lebs) in enumerate(VOLUMES):
        same = IDS[TWINS.get(name, name)]
        for lnum in range(lebs):
            data = contents.get((name, lnum))
            if data is None:
                data = pattern(same, lnum, 1) + BLANK * (PAGES - 3) + pattern(same, lnum, 63)
            put(index, lnum, data)
    nand.save(path)
    os.unlink(empty)
    return path
