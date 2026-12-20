import argparse
import hashlib
import json
import os
import subprocess
import sys
import tempfile

RESERVED_BYTES = 0x340000
FLASH_BYTES = 0x4000000
LEB_BYTES = 262016
MAX_LEBS = 33
VOLUMES = (("system_a", 0, "16MiB"), ("system_b", 1, "16MiB"), ("userdata", 2, "8MiB"))
WPA_CONF = 'ctrl_interface=/run/wpa_supplicant\nnetwork={\n\tssid="LAB-DUMMY-NOT-REAL"\n\tkey_mgmt=NONE\n}\n'
AUTHORIZED_KEYS = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAILABDUMMYLABDUMMYLABDUMMYLABDUMMYLABDUMM lab-dummy-not-a-real-key\n"
UBINIZE_VOLUME = "[{name}]\nmode=ubi\nimage={image}\nvol_id={vol_id}\nvol_type=dynamic\nvol_name={name}\nvol_size={size}\n"


def read(path):
    with open(path, "rb") as handle:
        return handle.read()


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def flip_bit(data, offset):
    if not 0 <= offset < len(data):
        raise SystemExit(f"build_flash: bit-flip offset {offset} is outside the {len(data)} byte system")
    return data[:offset] + bytes([data[offset] ^ 1]) + data[offset + 1:]


def write_userdata_tree(root):
    directory = os.path.join(root, "techo5-linux")
    os.makedirs(directory)
    with open(os.path.join(directory, "wpa_supplicant.conf"), "w") as handle:
        handle.write(WPA_CONF)
    with open(os.path.join(directory, "authorized_keys"), "w") as handle:
        handle.write(AUTHORIZED_KEYS)


def build_ubi(work, systems):
    userdata_tree = os.path.join(work, "userdata-tree")
    write_userdata_tree(userdata_tree)
    userdata = os.path.join(work, "userdata.ubifs")
    subprocess.run(["mkfs.ubifs", "-m", "1", "-e", str(LEB_BYTES), "-c", str(MAX_LEBS), "-x", "zstd",
                    "-r", userdata_tree, "-o", userdata], check=True)
    images = {"system_a": systems[0], "system_b": systems[1], "userdata": userdata}
    config = os.path.join(work, "ubinize.cfg")
    with open(config, "w") as handle:
        for name, vol_id, size in VOLUMES:
            handle.write(UBINIZE_VOLUME.format(name=name, image=images[name], vol_id=vol_id, size=size))
    ubi = os.path.join(work, "ubi.img")
    subprocess.run(["ubinize", "-o", ubi, "-m", "1", "-p", "256KiB", config], check=True)
    return read(ubi)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--system-a", required=True)
    parser.add_argument("--system-b", required=True)
    parser.add_argument("--flip-bit-in-a", type=int)
    parser.add_argument("--out", required=True)
    args = parser.parse_args()
    system_a = read(args.system_a)
    system_b = read(args.system_b)
    if args.flip_bit_in_a is not None:
        system_a = flip_bit(system_a, args.flip_bit_in_a)
    with tempfile.TemporaryDirectory() as work:
        paths = []
        for name, data in (("system_a.sqfs", system_a), ("system_b.sqfs", system_b)):
            path = os.path.join(work, name)
            with open(path, "wb") as handle:
                handle.write(data)
            paths.append(path)
        ubi = build_ubi(work, paths)
    if RESERVED_BYTES + len(ubi) > FLASH_BYTES:
        raise SystemExit(f"build_flash: the UBI image of {len(ubi)} bytes does not fit the model flash")
    padding = FLASH_BYTES - RESERVED_BYTES - len(ubi)
    with open(args.out, "wb") as handle:
        handle.write(b"\xff" * RESERVED_BYTES + ubi + b"\xff" * padding)
    record = {
        "flash_sha256": sha256(read(args.out)),
        "system_a_sha256": sha256(system_a),
        "system_b_sha256": sha256(system_b),
        "bit_flipped_in_a_at": args.flip_bit_in_a,
        "ubi_bytes": len(ubi),
    }
    with open(args.out + ".json", "w") as handle:
        json.dump(record, handle, indent=2, sort_keys=True)
        handle.write("\n")
    print(f"flash {os.path.basename(args.out)} sha256 {record['flash_sha256']}")


if __name__ == "__main__":
    sys.exit(main())
