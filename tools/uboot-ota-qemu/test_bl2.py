import itertools
import os
import random
import struct
import subprocess
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import bl2
import fdt

BLANK = b"\xff" * 8
INTERESTING = (0x00, 0x0E, 0x0F, 0x1E, 0x1F, 0x2F, 0x3E, 0x3F, 0x8E, 0x8F, 0x9F, 0xFF)


def record(a, b, magic=bl2.MAGIC, version=1, recovery=0):
    return magic + bytes([version, a, b, recovery])


def inputs():
    blanks = (BLANK, BLANK, BLANK)
    for a in range(256):
        for b in range(256):
            yield (record(a, b),) + blanks
            yield (record(0x1F, 0x8E), record(a, b), BLANK, BLANK)
    for a, b, c, d in itertools.product(INTERESTING, repeat=4):
        yield record(a, b), record(c, d), BLANK, BLANK
        yield record(a, b), None, record(c, d), BLANK
        yield record(a, b), BLANK, record(c, d), BLANK
        yield None, record(a, b), record(c, d), BLANK
    rng = random.Random(20261222)

    def any_region():
        kind = rng.randrange(8)
        if kind == 0:
            return None
        if kind == 1:
            return BLANK
        if kind == 2:
            return rng.randbytes(8)
        if kind == 3:
            return record(rng.randrange(256), rng.randrange(256), rng.choice((b"BBA\0", b"\0ABC")))
        return record(rng.randrange(256), rng.randrange(256), version=rng.randrange(256),
                      recovery=rng.randrange(256))

    for _ in range(200000):
        yield tuple(any_region() for _ in range(4))


def main():
    tool, images = sys.argv[1:]
    cases = list(inputs())
    text = "".join(" ".join("-" if r is None else r.hex() for r in case) + "\n" for case in cases)
    out = subprocess.run([tool, "--oracle"], input=text, capture_output=True, text=True, check=True)
    answers = out.stdout.splitlines()
    assert len(answers) == len(cases)
    for case, answer in zip(cases, answers):
        regions = [None if r is None else bytes(bl2.RECORD) + r for r in case]
        choice = bl2.choose(regions[0], regions[1:])
        mine = "%s %s %s" % ("ab"[choice.slot], "-" if choice.reserve is None else choice.reserve,
                             choice.write[bl2.RECORD:].hex() if choice.write else "-")
        assert mine == answer, (case, mine, answer)
    print("PASS %d BL2 selections agree" % len(cases))
    names = sorted(os.listdir(images))
    found = {}
    for name in names:
        with open(os.path.join(images, name), "rb") as f:
            image = f.read()
        found[bl2.loadable(image)] = name
        root = fdt.parse(image)
        assert fdt.parse(fdt.flatten(root)).at("images/kernel-1").props == \
            root.at("images/kernel-1").props
        for version in (None, 0, 1, 3):
            node = fdt.parse(image)
            props = node.at("configurations/conf-1").props
            if version is None:
                del props["anti-rollback-version"]
            else:
                props["anti-rollback-version"] = struct.pack(">I", version)
            try:
                refused = bl2.loadable(fdt.flatten(node)) is None
            except bl2.EfuseBurn:
                refused = version == 3
            assert refused, (name, version)
    assert len(found) == len(names) and None not in found
    print("PASS %d images load, their 4 bad versions do not" % len(names))


if __name__ == "__main__":
    main()
