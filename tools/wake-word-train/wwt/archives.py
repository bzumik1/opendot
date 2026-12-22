# SPDX-License-Identifier: MIT OR Apache-2.0
import struct
import tarfile
import zlib

from .common import Refused, require

MEMBER_LIMIT = 256 * 1024 * 1024
END = b"PK\x05\x06"
CENTRAL = b"PK\x01\x02"
LOCAL = b"PK\x03\x04"


def tar_members(path, wanted):
    with tarfile.open(path, "r|gz") as archive:
        for member in archive:
            if not member.isreg() or not wanted(member.name):
                continue
            require(
                member.size <= MEMBER_LIMIT,
                f"{member.name} in {path.name} is too large",
            )
            with archive.extractfile(member) as file:
                data = file.read()
            require(len(data) == member.size, f"{member.name} is cut off")
            yield member.name, data


class Zip:
    def __init__(self, paths):
        self.names = [path.name for path in paths]
        self.files = []
        self.starts = []
        total = 0
        try:
            for path in paths:
                file = open(path, "rb")
                self.files.append(file)
                self.starts.append(total)
                total += file.seek(0, 2)
            self.total = total
            self.members = self._directory()
        except BaseException:
            self.close()
            raise

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()

    def close(self):
        for file in self.files:
            file.close()

    def _bytes(self, at, length):
        require(
            at >= 0 and length >= 0 and at + length <= self.total,
            f"{self.names[-1]} points outside itself",
        )
        parts = []
        for index, file in enumerate(self.files):
            start = self.starts[index]
            end = self.starts[index + 1] if index + 1 < len(self.starts) else self.total
            if length and start <= at < end:
                size = min(length, end - at)
                file.seek(at - start)
                data = file.read(size)
                require(len(data) == size, f"{self.names[index]} is cut off")
                parts.append(data)
                at += size
                length -= size
        return b"".join(parts)

    def _at(self, disk, offset):
        require(disk < len(self.starts), f"{self.names[-1]} names a missing part")
        return self.starts[disk] + offset

    def _directory(self):
        tail = min(self.total, 65557)
        data = self._bytes(self.total - tail, tail)
        found = data.rfind(END)
        require(found >= 0 and found + 22 <= len(data), "not a zip archive")
        disk, first, _, count, size, offset = struct.unpack_from(
            "<4H2I", data, found + 4
        )
        require(
            disk + 1 == len(self.files) and count != 0xFFFF and offset != 0xFFFFFFFF,
            f"{self.names[-1]} does not have {len(self.files)} parts",
        )
        data = self._bytes(self._at(first, offset), size)
        members = {}
        at = 0
        for _ in range(count):
            require(data[at : at + 4] == CENTRAL, "a zip directory is damaged")
            try:
                flags, method = struct.unpack_from("<2H", data, at + 8)
                crc, packed, length = struct.unpack_from("<3I", data, at + 16)
                name_size, extra, comment, disk = struct.unpack_from(
                    "<4H", data, at + 28
                )
                offset = struct.unpack_from("<I", data, at + 42)[0]
                name = data[at + 46 : at + 46 + name_size].decode()
            except (struct.error, UnicodeDecodeError):
                raise Refused("a zip directory is damaged") from None
            at += 46 + name_size + extra + comment
            if name.endswith("/"):
                continue
            require(name not in members, f"{name} is in the archive twice")
            require(not flags & 1, f"{name} is encrypted")
            require(length <= MEMBER_LIMIT, f"{name} is too large")
            members[name] = (disk, offset, method, crc, packed, length)
        return members

    def read(self, name):
        require(name in self.members, f"{name} is not in {self.names[-1]}")
        disk, offset, method, crc, packed, length = self.members[name]
        start = self._at(disk, offset)
        header = self._bytes(start, 30)
        require(header[:4] == LOCAL, f"{name} has no header")
        name_size, extra = struct.unpack_from("<2H", header, 26)
        data = self._bytes(start + 30 + name_size + extra, packed)
        if method == 8:
            unpack = zlib.decompressobj(-15)
            try:
                data = unpack.decompress(data, length + 1)
            except zlib.error:
                raise Refused(f"{name} is damaged") from None
        else:
            require(method == 0, f"{name} uses an unknown compression")
        require(len(data) == length and zlib.crc32(data) == crc, f"{name} is damaged")
        return data
