import struct

MAGIC = 0xD00DFEED
BEGIN, END, PROP, NOP, LAST = 1, 2, 3, 4, 9


class Bad(Exception):
    pass


class Node:
    def __init__(self, name):
        self.name = name
        self.props = {}
        self.children = {}

    def at(self, path):
        node = self
        for name in path.strip("/").split("/"):
            node = node.children.get(name) if node else None
        return node

    def walk(self):
        yield self
        for child in self.children.values():
            yield from child.walk()


def words(raw, at, count):
    if at < 0 or at + 4 * count > len(raw):
        raise Bad("cut")
    return struct.unpack_from(">%dI" % count, raw, at)


def string(raw, at):
    end = raw.find(b"\0", at)
    if at >= len(raw) or end < 0:
        raise Bad("name")
    return raw[at:end].decode("ascii")


def parse(raw):
    magic, total, structure, strings = words(raw, 0, 4)
    if magic != MAGIC or total > len(raw):
        raise Bad("header")
    raw = bytes(raw[:total])
    at = structure
    stack = []
    root = None
    while True:
        (token,) = words(raw, at, 1)
        at += 4
        if token == NOP:
            continue
        if token == BEGIN:
            node = Node(string(raw, at))
            at += (len(node.name) + 4) & ~3
            if stack:
                if node.name in stack[-1].children:
                    raise Bad("node twice")
                stack[-1].children[node.name] = node
            elif root is None:
                root = node
            else:
                raise Bad("second root")
            stack.append(node)
        elif token == PROP and stack:
            size, name_at = words(raw, at, 2)
            at += 8
            if at + size > len(raw):
                raise Bad("property")
            name = string(raw, strings + name_at)
            if name in stack[-1].props:
                raise Bad("property twice")
            stack[-1].props[name] = raw[at:at + size]
            at += (size + 3) & ~3
        elif token == END and stack:
            stack.pop()
        elif token == LAST and root is not None and not stack:
            return root
        else:
            raise Bad("token")


def flatten(root, reserve=b"\0" * 16):
    structure = bytearray()
    strings = bytearray()
    places = {}

    def emit(node):
        name = node.name.encode() + b"\0"
        structure.extend(struct.pack(">I", BEGIN) + name + b"\0" * (-len(name) % 4))
        for key, value in node.props.items():
            if key not in places:
                places[key] = len(strings)
                strings.extend(key.encode() + b"\0")
            structure.extend(struct.pack(">3I", PROP, len(value), places[key]))
            structure.extend(value + b"\0" * (-len(value) % 4))
        for child in node.children.values():
            emit(child)
        structure.extend(struct.pack(">I", END))

    emit(root)
    structure.extend(struct.pack(">I", LAST))
    first = 40 + len(reserve)
    text = first + len(structure)
    total = (text + len(strings) + 3) & ~3
    head = struct.pack(">10I", MAGIC, total, first, text, 40, 17, 16, 0,
                       len(strings), len(structure))
    return (head + reserve + structure + strings).ljust(total, b"\0")
