import nand as N

PROBE = b"\x5a" * N.PAGE


class Unknown(Exception):
    pass


class Op:
    def __init__(self, line):
        kind, peb, page, size, volume, lnum = line.split()
        self.kind = kind
        self.peb = int(peb) + N.HEAD
        self.page = int(page)
        self.size = int(size)
        self.volume = int(volume)
        self.lnum = int(lnum)

    def __repr__(self):
        return "%s %d.%d of %d:%d" % (self.kind, self.peb, self.page, self.volume, self.lnum)

    @property
    def at(self):
        return self.page * N.PAGE + (N.HALF if self.kind == "vid" else 0)


class Replay:
    def __init__(self, first, last, lines):
        self.first = first
        self.ops = [Op(line) for line in lines]
        self.data = self.payloads(last)

    def payloads(self, last):
        final_erase = {}
        for index, op in enumerate(self.ops):
            if op.kind == "erase":
                final_erase[op.peb] = index
        counts = {}
        out = []
        for index, op in enumerate(self.ops):
            if op.kind == "erase":
                if op.peb >= N.HEAD:
                    old = counts.get(op.peb, self.first.erase_count(op.peb))
                    if old is None:
                        raise Unknown("erase count of %r" % op)
                    counts[op.peb] = old + 1
                out.append(None)
            elif op.kind == "ec" and op.peb >= N.HEAD:
                out.append(N.ec_header(counts[op.peb]))
            elif final_erase.get(op.peb, -1) < index:
                block = last.block(op.peb)
                out.append(bytes(block.data[op.at:op.at + op.size]))
            elif op.peb < N.HEAD and op.size == N.PAGE:
                out.append(PROBE)
            else:
                raise Unknown("data of %r" % op)
        return out

    def apply(self, nand, index, torn="full"):
        op = self.ops[index]
        if op.kind != "erase":
            nand.program(op.peb, op.at, self.data[index], torn)
        elif torn == "full":
            nand.erase(op.peb)
        else:
            nand.erase_torn(op.peb)

    def whole(self):
        nand = self.first.fork()
        for index in range(len(self.ops)):
            self.apply(nand, index)
        return nand

    def middle_pages(self):
        skip = set()
        run = []

        def close():
            keep = {run[0], run[len(run) // 2], run[-1]} if run else set()
            skip.update(set(run) - keep)
            run.clear()

        for index, op in enumerate(self.ops):
            if op.kind != "data" or op.peb < N.HEAD:
                close()
                continue
            if run and self.ops[run[-1]].peb != op.peb:
                close()
            run.append(index)
        close()
        return skip

    def cuts(self):
        skip = self.middle_pages()
        nand = self.first.fork()
        for index, op in enumerate(self.ops):
            if index not in skip:
                torns = ["part"]
                if op.kind != "erase":
                    torns.append("parity")
                if op.kind == "data" and op.peb >= N.HEAD:
                    torns = ["parity"]
                for torn in torns:
                    cut = nand.fork()
                    self.apply(cut, index, torn)
                    yield index, torn, cut
            self.apply(nand, index)
            if index not in skip:
                yield index, "full", nand.fork()


def differences(one, two):
    blocks = set(one.blocks) | set(two.blocks)
    return [peb for peb in sorted(blocks) if not one.block(peb).same(two.block(peb))]

