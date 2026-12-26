import argparse
import hashlib
from pathlib import Path

import libfdt


LIMIT = 12_697_600
BOARDS = ["hvt"] + [
    f"{rev}-{case}"
    for rev in ("evt", "dvt", "pvt")
    for case in ("aluminum", "plastic")
]
CONFIGS = {"conf-1"} | {
    f"cannoli-{board}{suffix}" for board in BOARDS for suffix in ("", "-recovery")
}
TYPES = {"kernel": "kernel", "fdt": "flat_dt"}
END = (libfdt.NOTFOUND,)


def require(condition, message):
    if not condition:
        raise ValueError(message)


def children(fit, node):
    result = {}
    offset = fit.first_subnode(node, quiet=END)
    while offset >= 0:
        name = fit.get_name(offset)
        require(name not in result, "duplicate node")
        result[name] = offset
        offset = fit.next_subnode(offset, quiet=END)
    return result


def properties(fit, node, keys):
    result = {}
    offset = fit.first_property_offset(node, quiet=END)
    while offset >= 0:
        prop = fit.get_property_by_offset(offset)
        require(prop.name not in result, "duplicate property")
        result[prop.name] = prop
        offset = fit.next_property_offset(offset, quiet=END)
    require(result.keys() == keys, "unexpected or missing FIT property")
    return result


def check(blob, image=None, dtb=None):
    require(len(blob) <= LIMIT, f"boot_a exceeds {LIMIT} bytes")
    require(len(blob) >= 40 and libfdt.fdt_check_full(blob, len(blob)) == 0,
            "malformed FIT")
    fit = libfdt.FdtRo(blob)
    require(fit.totalsize() == len(blob), "trailing data after FIT")
    root = children(fit, 0)
    require(root.keys() == {"images", "configurations"}, "unexpected FIT layout")
    header = properties(fit, 0, {"timestamp", "description", "#address-cells"})
    require(header["#address-cells"] == (1).to_bytes(4, "big"),
            "unexpected address cell count")
    require(len(header["timestamp"]) == 4, "invalid timestamp")
    properties(fit, root["images"], set())
    images = children(fit, root["images"])
    roles = {"kernel", "fdt"}
    require(images.keys() == {role + "-1" for role in roles}, "unexpected image set")
    for role in sorted(roles):
        node = images[role + "-1"]
        keys = {"type", "arch", "compression", "load", "data", "description"}
        if role != "fdt":
            keys.add("os")
        if role == "kernel":
            keys.add("entry")
        props = properties(fit, node, keys)
        require(props["type"] == TYPES[role].encode() + b"\0" and
                props["arch"] == b"arm64\0" and props["compression"] == b"none\0",
                f"unexpected {role} format")
        address = 0x40200000 if role == "kernel" else 0x46000000
        require(props["load"] == address.to_bytes(4, "big"), f"unexpected {role} load address")
        if role == "kernel":
            require(props["entry"] == props["load"] and props["os"] == b"linux\0",
                    "unexpected kernel entry or OS")
        hashes = children(fit, node)
        require(hashes.keys() == {"hash-1"}, f"expected one hash for {role}")
        require(not children(fit, hashes["hash-1"]), "unexpected hash child")
        digest = properties(fit, hashes["hash-1"], {"algo", "value"})
        data = props["data"]
        require(data and digest["algo"] == b"sha256\0" and
                digest["value"] == hashlib.sha256(data).digest(),
                f"invalid {role} data or hash")
        source = {"kernel": image, "fdt": dtb}.get(role)
        if source is not None:
            with source.open("rb") as stream:
                require(stream.read(len(data) + 1) == data, f"{role} differs from input")

    conf = root["configurations"]
    require(properties(fit, conf, {"default"})["default"] == b"cannoli-pvt-aluminum\0",
            "unexpected default configuration")
    configs = children(fit, conf)
    require(configs.keys() == CONFIGS, "expected all 15 cannoli configurations")
    for name, node in configs.items():
        require(not children(fit, node), f"unexpected child of {name}")
        refs = properties(fit, node, roles | {"description"})
        for role in roles:
            require(refs[role] == role.encode() + b"-1\0", f"wrong {role} in {name}")
    return len(images)


def main():
    parser = argparse.ArgumentParser(description="Check an unsigned OpenDot boot_a FIT")
    parser.add_argument("fit", type=Path)
    parser.add_argument("--image", type=Path, help="compare embedded kernel with Image")
    parser.add_argument("--dtb", type=Path, help="compare embedded FDT with the cannoli DTB")
    args = parser.parse_args()
    try:
        with args.fit.open("rb") as stream:
            blob = bytearray(stream.read(LIMIT + 1))
        count = check(blob, args.image, args.dtb)
    except OSError as error:
        parser.exit(1, f"Cannot read input: {error.strerror}\n")
    except (ValueError, libfdt.FdtException) as error:
        parser.exit(1, f"FIT check failed: {error}\n")
    print(f"{len(blob)}/{LIMIT} bytes, {LIMIT - len(blob)} spare")
    print(f"{count} SHA-256 hashes and {len(CONFIGS)} configuration mappings checked")
    print("Unsigned OpenDot FIT. Vendor acceptance and recovery are unverified.")


if __name__ == "__main__":
    main()
