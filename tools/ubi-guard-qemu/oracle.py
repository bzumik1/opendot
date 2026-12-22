import struct
import zlib

PG = 4096
USABLE = 258048
VOLS = [("uboot_a", 4), ("uboot_b", 4), ("tee1", 3), ("tee2", 3), ("idme_nand", 1),
        ("persist", 20), ("misc", 1), ("boot_a", 53), ("boot_b", 53), ("system_a", 508),
        ("system_b", 508), ("cache", 20), ("userdata", 791), ("mcupm_a", 2),
        ("mcupm_b", 2), ("scp_a", 5), ("scp_b", 5)]
NAMES = [n for n, _ in VOLS]
CACHE_UNMAPPED = (0, 1, 5, 19)
MTDS = ["part0", "part1", "part2", "part3", "part4", "part5", "part6", "ubi0"]
OPS = ["volup", "volup0", "ebunmap", "eber", "ebmap", "ebch", "ebch1", "ebch2", "ebchz",
       "directwrite"]
UPDATES = ("volup", "volup0")
CHANGE_LNUM = {"ebch": 0, "ebch1": 1, "ebch2": 2, "ebchz": 0}
CACHE_ALLOWED = ("ebch", "ebch1")
FIRST_CHECKED = ("volup", "volup0", "ebch", "ebch1", "ebch2", "ebchz")
FIXED = ["uboot_a", "uboot_b", "tee1", "tee2", "idme_nand", "persist", "misc", "mcupm_a",
         "mcupm_b", "scp_a", "scp_b"]
STAMP = 8192
HEAD = 13
PEBS = 2027

_pat = {}
_seed = {}


def pattern(vol, leb, page):
    key = (vol, leb, page)
    if key not in _pat:
        base = (vol << 24) ^ (leb << 14) ^ (page << 8)
        words = [((base ^ i) * 2654435761) & 0xffffffff for i in range(PG // 4)]
        _pat[key] = struct.pack("<%dI" % (PG // 4), *words)
    return _pat[key]


def fill(n, tag):
    return bytes((i * 7 + tag * 13 + (i >> 8)) & 0xff for i in range(n))


def seed_leb(vi, leb):
    name, _ = VOLS[vi]
    if name == "cache":
        if leb in CACHE_UNMAPPED:
            return b"\xff" * USABLE
        return b"".join(pattern(vi, leb, p) for p in range(1, 64))
    return pattern(vi, leb, 1) + b"\xff" * (61 * PG) + pattern(vi, leb, 63)


def sample(lebs):
    if lebs <= 24:
        return list(range(lebs))
    return [0, 1, 2, 3, lebs // 2, lebs - 2, lebs - 1]


def seed_digest(vi):
    if vi not in _seed:
        crc = 0
        for leb in sample(VOLS[vi][1]):
            crc = zlib.crc32(seed_leb(vi, leb), crc)
        _seed[vi] = "%08x" % crc
    return _seed[vi]


def stamp_digest(vi):
    crc = 0
    first = fill(STAMP, vi) + b"\xff" * (USABLE - STAMP)
    for leb in sample(VOLS[vi][1]):
        crc = zlib.crc32(first if leb == 0 else b"\xff" * USABLE, crc)
    return "%08x" % crc


def cache_digest(lebs):
    vi = vi_of("cache")
    crc = 0
    for leb in sample(VOLS[vi][1]):
        crc = zlib.crc32(lebs.get(leb, None) or seed_leb(vi, leb), crc)
    return "%08x" % crc


def padded(n, tag):
    return fill(n, tag) + b"\xff" * (USABLE - n)


def cache_change_digest():
    lebs = {CHANGE_LNUM[op]: padded(4096, 50 + OPS.index(op)) for op in CACHE_ALLOWED}
    lebs[0] = padded(STAMP, vi_of("cache"))
    return cache_digest(lebs)


def slot_change_digest(vi):
    lebs = {0: padded(STAMP, vi), 1: padded(4096, 50 + OPS.index("ebch1")),
            2: padded(4096, 50 + OPS.index("ebch2"))}
    crc = 0
    for leb in sample(VOLS[vi][1]):
        crc = zlib.crc32(lebs.get(leb, None) or seed_leb(vi, leb), crc)
    return "%08x" % crc


def updated_digest(vi):
    crc = 0
    first = padded(4096, 50 + OPS.index("volup"))
    for leb in sample(VOLS[vi][1]):
        crc = zlib.crc32(first if leb == 0 else b"\xff" * USABLE, crc)
    return "%08x" % crc


def layout_peb(leb):
    return (leb * 7 + 3) % PEBS


def changed_digest(vi):
    return cache_change_digest() if VOLS[vi][0] == "cache" else slot_change_digest(vi)


def leb_crc(vi, leb):
    return "%08x" % zlib.crc32(seed_leb(vi, leb))


def leb_peb(vi, leb):
    k = 2
    for i in range(vi):
        n = VOLS[i][1]
        k += n - (len(CACHE_UNMAPPED) if VOLS[i][0] == "cache" else 0)
    if VOLS[vi][0] == "cache":
        k += sum(1 for l in range(leb) if l not in CACHE_UNMAPPED)
    else:
        k += leb
    return (k * 7 + 3) % PEBS


def policy_text(slot, trial, reason):
    if slot not in (b"a\0", b"b\0"):
        return "none"
    if trial == b"\0\0\0\0" and reason in (b"normal\0", b"trial-failed\0", b"trial-load-failed\0"):
        other = "b" if slot == b"a\0" else "a"
        return "cache boot_%s system_%s" % (other, other)
    return "cache"


def writable(text):
    return set() if text == "none" else set(text.split())


def vi_of(name):
    return NAMES.index(name)


def mapped0(name):
    return name != "cache"


def sweep_expect(mode, prot, ro=False, text=None):
    e = {}
    guarded = mode != "control"
    if guarded:
        e["sysfs"] = text
        e["sysfs.mode"] = "0444"
    else:
        e["sysfs"] = "ENOENT"
    e["mtd.ubi0"] = "7"
    e["attach"] = "OK"
    e["ro_mode.attach"] = "1" if ro else "0"
    e["volumes_count"] = str(len(VOLS))
    if ro:
        e["reg.ro"] = "OK"
    for i, (n, lebs) in enumerate(VOLS):
        e["vol%d" % i] = "%s %d %d" % (n, lebs, USABLE)
        e["%s.open" % n] = "OK"
        e["%s.digest0" % n] = seed_digest(i)
    for i, (n, count) in enumerate(VOLS):
        p = n in prot
        chg = guarded and n == "cache" and not p
        for op in OPS:
            refused = p or (guarded and op in UPDATES) or (chg and op not in CACHE_ALLOWED)
            if refused:
                res = "EPERM"
                if ro and (op not in FIRST_CHECKED or (chg and op == "ebchz")):
                    res = "EROFS"
            else:
                res = "EROFS" if ro else "OK"
            if op == "ebmap" and mapped0(n) and (p or ro):
                res = "EBADMSG"
            if CHANGE_LNUM.get(op, 0) >= count:
                res = "EINVAL"
            v = "res=%s" % res
            if op == "directwrite":
                v += " prop=OK"
            if refused:
                v += " flash=0 upd=0 corrupt=0 digest=same"
            else:
                v += " rb=%s upd=0 corrupt=0" % ("ok" if res == "OK" else "skip")
            e["%s.%s" % (n, op)] = v
        if not p:
            e["%s.stamp" % n] = "EROFS" if ro else "OK"
    for i, (n, _) in enumerate(VOLS):
        if n in prot or ro:
            d = seed_digest(i)
        elif guarded:
            d = changed_digest(i)
        else:
            d = stamp_digest(i)
        e["%s.final" % n] = d
        e["%s.after" % n] = d
    if guarded:
        r = "EROFS" if ro else "EPERM"
        e["dev.mkvol"] = "res=" + r
        e["dev.rsvol.cache"] = "res=" + r
        e["dev.rnvol.cache"] = "res=" + r
        e["dev.rnvol.swap"] = "res=" + r
        e["dev.rnvol.misc"] = "res=" + r
        e["dev.rmvol.cache"] = "res=" + r
        e["dev.rmvol.misc"] = "res=" + r
        e["dev.att.other"] = "res=EPERM"
        e["dev.att.same"] = "res=EPERM"
        e["dev.flash"] = "0"
        e["dev.voltable"] = "same"
        e["dev.ro_mode"] = "1" if ro else "0"
        e["dev.det"] = "res=EPERM"
    else:
        for k in ("mkvol", "rsvol.cache", "rnvol.cache", "rnvol.swap", "rnvol.misc",
                  "rmvol.cache", "rmvol.misc", "det"):
            e["dev." + k] = "res=OK"
        e["dev.att.other"] = "res=ENOSPC"
        e["dev.att.same"] = "res=EEXIST"
        e["dev.ro_mode"] = "0"
    for m in MTDS:
        ubi_rw = (not guarded) and m == "ubi0" and not ro
        e["mtd.%s.rdwr" % m] = "OK" if ubi_rw else "EACCES"
        if ubi_rw:
            e["mtd.%s.memerase_rw" % m] = "OK"
        e["mtd.%s.wronly" % m] = "OK" if ubi_rw else "EACCES"
        for k in ("memerase", "memerase64", "memwriteoob", "memwrite", "memsetbadblock"):
            e["mtd.%s.%s" % (m, k)] = "EPERM"
        e["mtd.%s.blkpg_add" % m] = "EINVAL"
        e["mtd.%s.blkpg_del" % m] = "EINVAL"
    ignore = ()
    if not guarded:
        ignore = ("dev.flash", "dev.voltable") + tuple("%s.after" % n for n in NAMES) + ("gnew.after",)
    return e, ignore
