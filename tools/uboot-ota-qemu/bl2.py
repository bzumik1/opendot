import functools
import hashlib
import struct

import fdt
import nand as N

RECORD = 0x360
READ = 0x368
MAGIC = bytes.fromhex("00414242")
STAMP = b"OpenDot U-Boot 1"
VERSION = 2
LOAD = 0x44E00000
MISC = N.IDS["misc"]
POLICIES = ("newest-crc", "newest", "first", "last")
RESETS = 5


class EfuseBurn(Exception):
    pass


class Stuck(Exception):
    pass


class Entry:
    def __init__(self, byte):
        self.priority = byte & 15
        self.tries = byte >> 4 & 7
        self.successful = byte >> 7

    def byte(self):
        return self.priority | self.tries << 4 | self.successful << 7


def valid(raw):
    return raw is not None and raw[RECORD:RECORD + 4] == MAGIC


def default():
    return bytes(RECORD) + MAGIC + bytes([1, 0x3F, 0x3E, 0])


def entries(raw):
    return [Entry(raw[0x365]), Entry(raw[0x366])]


class Choice:
    def __init__(self, slot, write, reserve):
        self.slot = slot
        self.write = write
        self.reserve = reserve


def choose(misc, reserves):
    record = None
    reserve = None
    if valid(misc):
        slots = entries(misc)
        if slots[0 if slots[0].priority > slots[1].priority else 1].successful:
            record = misc
    if record is None:
        for index, raw in enumerate(reserves):
            if raw is None:
                continue
            if valid(raw):
                record = raw
                reserve = index
            break
    if record is None:
        record = misc
    dirty = False
    if not valid(record):
        record = default()
        dirty = True
    slots = entries(record)
    if slots[0].priority == slots[1].priority:
        return Choice(0, default() if slots[0].priority else None, reserve)
    slot = 0 if slots[0].priority > slots[1].priority else 1
    if not slots[slot].successful:
        dirty = True
        if slots[slot].tries:
            slots[slot].tries -= 1
        else:
            slots[slot].priority = 0
            slots[slot].successful = 0
            slot = 1 - slot
            if not slots[slot].priority:
                slot = 0
    record = record[:0x365] + bytes(s.byte() for s in slots) + record[0x367:]
    return Choice(slot, record if dirty else None, reserve)


@functools.lru_cache(maxsize=256)
def loadable(image):
    try:
        tree = fdt.parse(image)
        configurations = tree.at("configurations")
        if configurations.props.get("default") != b"conf-1\0":
            return None
        configuration = configurations.children["conf-1"]
        version = struct.unpack(">I", configuration.props["anti-rollback-version"])[0]
        if version > VERSION:
            raise EfuseBurn("anti-rollback-version %d" % version)
        if version < VERSION or configuration.props["kernel"] != b"kernel-1\0":
            return None
        kernel = tree.at("images/kernel-1")
        payload = kernel.props["data"]
        for name in ("load", "entry"):
            if struct.unpack(">I", kernel.props[name])[0] != LOAD:
                return None
        if kernel.props["arch"] != b"arm64\0" or kernel.props["compression"] != b"none\0":
            return None
        hashes = [node for name, node in kernel.children.items() if name.startswith("hash")]
        for node in hashes:
            algorithm = node.props["algo"].rstrip(b"\0").decode()
            if hashlib.new(algorithm, payload).digest() != node.props["value"]:
                return None
        if not hashes:
            return None
    except (fdt.Bad, KeyError, AttributeError, struct.error, ValueError):
        return None
    at = payload.find(STAMP)
    return payload[at + 32:at + 64].hex() if at >= 0 else "unstamped"


class Bl2:
    def __init__(self, policy="newest-crc", unreadable=(), unwritable=()):
        self.policy = policy
        self.unreadable = set(unreadable)
        self.unwritable = set(unwritable)

    def pick(self, nand, candidates):
        if self.policy == "first":
            return min(candidates)
        if self.policy == "last":
            return max(candidates)
        return candidates[-1] if self.policy == "newest" else nand.best(candidates)

    def lebs(self, nand, where, volume, count, size=N.LEB):
        out = []
        for lnum in range(count):
            candidates = where.get((volume, lnum))
            if not candidates:
                return None
            try:
                out.append(nand.read(self.pick(nand, candidates), N.PAGE, size))
            except N.ReadError:
                return None
        return b"".join(out)

    def finds_record(self, nand):
        return valid(self.lebs(nand, nand.map(), MISC, 1, READ))

    def boot(self, nand, where=None):
        where = where or nand.map()
        reserves = []
        for index, blocks in enumerate(N.RESERVES):
            try:
                if index in self.unreadable:
                    raise N.ReadError
                reserves.append(nand.read(blocks[0], 0, READ))
            except N.ReadError:
                reserves.append(None)
        choice = choose(self.lebs(nand, where, MISC, 1, READ), reserves)
        choice.written = None
        if choice.write:
            for index, blocks in enumerate(N.RESERVES):
                if index in self.unwritable:
                    continue
                for peb in blocks:
                    nand.erase(peb)
                nand.program(blocks[0], 0, choice.write.ljust(N.PAGE, b"\xff"))
                choice.written = index
                break
        image = self.lebs(nand, where, choice.slot, 4)
        choice.id = loadable(image) if image else None
        return choice

    def start(self, nand, hanging=(), refused=()):
        where = nand.map()
        attempts = []
        while len(attempts) < RESETS:
            choice = self.boot(nand, where)
            if choice.id in refused:
                choice.id = None
            attempts.append(("ab"[choice.slot], choice.id))
            if choice.id and choice.id not in hanging:
                return attempts
        raise Stuck(attempts)
