import hashlib
import struct
import zlib

import lab

FLASH_BYTES = 0x4000000
RESERVED_BYTES = 0x340000
PEB_BYTES = 0x40000
PEB_COUNT = (FLASH_BYTES - RESERVED_BYTES) // PEB_BYTES
FILL = 0xFF
EC_MAGIC = b"UBI#"
VID_MAGIC = b"UBI!"
EC_FORMAT = ">4sB3sQIII32sI"
VID_FORMAT = ">4sBBBBIIIIIIIIQ12sI"
EC_SIZE = struct.calcsize(EC_FORMAT)
VID_SIZE = struct.calcsize(VID_FORMAT)
VTBL_VOL_ID = 0x7FFFEFFF
VTBL_FORMAT = ">IIIBBH128sB23sI"
VTBL_RECORD = struct.calcsize(VTBL_FORMAT)
VTBL_RECORDS = 128
VOLUMES = ("system_a", "system_b", "userdata")
UBIFS_NODE_MAGIC = b"\x31\x18\x10\x06"


class LayoutError(ValueError):
    pass


def ubi_crc(data):
    return zlib.crc32(data) ^ 0xFFFFFFFF


def erased(data):
    return not data.strip(bytes([FILL]))


def leb_table(image):
    if len(image) != FLASH_BYTES:
        raise LayoutError(f"the flash image is {len(image)} bytes, expected {FLASH_BYTES}")
    if image[:RESERVED_BYTES].strip(bytes([FILL])):
        raise LayoutError("the reserved flash region is not erased")
    lebs = {}
    for start in range(RESERVED_BYTES, FLASH_BYTES, PEB_BYTES):
        peb = image[start:start + PEB_BYTES]
        if peb[:4] != EC_MAGIC:
            if not erased(peb):
                raise LayoutError(f"the block at {start:#x} has no erase counter header but is not erased")
            continue
        ec = struct.unpack(EC_FORMAT, peb[:EC_SIZE])
        if ubi_crc(peb[:EC_SIZE - 4]) != ec[-1]:
            raise LayoutError(f"erase counter header at {start:#x} has a bad CRC")
        vid_offset, data_offset = ec[4], ec[5]
        if vid_offset + VID_SIZE > data_offset or data_offset > PEB_BYTES:
            raise LayoutError(f"erase counter header at {start:#x} has unusable offsets")
        if peb[vid_offset:vid_offset + 4] != VID_MAGIC:
            if not erased(peb[vid_offset:]):
                raise LayoutError(f"the block at {start:#x} has no volume header but is not erased")
            continue
        vid_bytes = peb[vid_offset:vid_offset + VID_SIZE]
        vid = struct.unpack(VID_FORMAT, vid_bytes)
        if ubi_crc(vid_bytes[:-4]) != vid[-1]:
            raise LayoutError(f"volume header at {start:#x} has a bad CRC")
        key = (vid[5], vid[6])
        if vid[6] >= PEB_COUNT:
            raise LayoutError(f"volume header at {start:#x} names logical block {vid[6]}, beyond the flash of {PEB_COUNT} blocks")
        if key in lebs:
            raise LayoutError(f"logical block {vid[6]} of volume {vid[5]:#x} is stored twice")
        lebs[key] = (start + data_offset, PEB_BYTES - data_offset)
    return lebs


def leb_bytes(image, entry):
    return image[entry[0]:entry[0] + entry[1]]


def volume_ids(image, lebs):
    entries = [lebs.get((VTBL_VOL_ID, number)) for number in (0, 1)]
    size = VTBL_RECORD * VTBL_RECORDS
    if None in entries:
        raise LayoutError("a volume table copy is missing")
    copies = [leb_bytes(image, entry)[:size] for entry in entries]
    if any(len(copy) != size for copy in copies):
        raise LayoutError("a volume table copy is shorter than the volume table")
    if copies[0] != copies[1]:
        raise LayoutError("the volume table copies differ")
    table = copies[0]
    ids = {}
    for index in range(VTBL_RECORDS):
        raw = table[index * VTBL_RECORD:(index + 1) * VTBL_RECORD]
        record = struct.unpack(VTBL_FORMAT, raw)
        if ubi_crc(raw[:-4]) != record[-1]:
            raise LayoutError(f"volume table record {index} has a bad CRC")
        if record[0]:
            name = record[6][:record[5]].decode(errors="replace")
            if name in ids:
                raise LayoutError(f"volume {name} is listed twice")
            ids[name] = index
    return ids


def read_volumes(image):
    lebs = leb_table(image)
    ids = volume_ids(image, lebs)
    if sorted(ids) != sorted(VOLUMES):
        raise LayoutError(f"the volumes are {sorted(ids)}, expected {sorted(VOLUMES)}")
    volumes = {}
    for name, vol_id in ids.items():
        numbers = [lnum for (found, lnum) in lebs if found == vol_id]
        if not numbers:
            raise LayoutError(f"volume {name} holds no data")
        empty = bytes([FILL]) * lebs[(vol_id, numbers[0])][1]
        volumes[name] = b"".join(leb_bytes(image, lebs[(vol_id, lnum)]) if (vol_id, lnum) in lebs else empty
                                 for lnum in range(max(numbers) + 1))
    return volumes


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def unflip(data, offset):
    return data[:offset] + bytes([data[offset] ^ 1]) + data[offset + 1:]


def check_layout(image, name, infos, record):
    try:
        volumes = read_volumes(image)
    except LayoutError as error:
        return [str(error)], {}
    problems = []
    written = {}
    first, second, flip = lab.FLASH_LAYOUTS[name]
    for volume, label, flipped in (("system_a", first, flip), ("system_b", second, None)):
        info = infos[label]
        size = info["sqfs_bytes"]
        body, tail = volumes[volume][:size], volumes[volume][size:]
        written[volume] = sha256(body)
        original = body if flipped is None or flipped >= len(body) else unflip(body, flipped)
        if len(body) != size or sha256(original) != info["sqfs_sha256"]:
            problems.append(f"{volume} is not the {label} system" + ("" if flipped is None else f" with bit 0 of byte {flipped} flipped"))
        if flipped is not None and written[volume] == info["sqfs_sha256"]:
            problems.append(f"{volume} was not bit-flipped")
        if tail.strip(bytes([FILL])):
            problems.append(f"{volume} holds data after the {size} byte system")
    if volumes["userdata"][:4] != UBIFS_NODE_MAGIC:
        problems.append("userdata does not start with a UBIFS node")
    wanted = {
        "flash_sha256": sha256(image),
        "system_a_sha256": written.get("system_a"),
        "system_b_sha256": written.get("system_b"),
        "bit_flipped_in_a_at": flip,
    }
    for key, value in wanted.items():
        if record.get(key) != value:
            problems.append(f"the build record says {key} {record.get(key)}, the image has {value}")
    return problems, written
