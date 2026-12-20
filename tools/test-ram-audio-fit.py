import gzip
import os
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

TOOLS = Path(__file__).resolve().parent
MAKE = TOOLS / "make-ram-linux-fit.sh"
CHECK = TOOLS / "check-ram-audio-fit.py"

ITS = """/dts-v1/;

/ {
	description = "cannoli RAM-only Linux with the OpenDot ramtest overlay";
	#address-cells = <1>;

	images {
		kernel-1 {
			description = "Linux arm64 Image";
			data = /incbin/("Image.gz");
			type = "kernel";
			arch = "arm64";
			os = "linux";
			compression = "gzip";
			load = <0x40200000>;
			entry = <0x40200000>;
			hash-1 { algo = "sha256"; };
		};

		fdt-1 {
			description = "mt8519-amazon-cannoli-ro";
			data = /incbin/("board.dtb");
			type = "flat_dt";
			arch = "arm64";
			compression = "none";
			load = <0x46000000>;
			hash-1 { algo = "sha256"; };
		};

		ramdisk-1 {
			description = "opendot-ramtest overlay initramfs";
			data = /incbin/("overlay.cpio.gz");
			type = "ramdisk";
			arch = "arm64";
			os = "linux";
			compression = "none";
			load = <0x52000000>;
			hash-1 { algo = "sha256"; };
		};
	};

	configurations {
		default = "conf-1";

		conf-1 {
			description = "cannoli RAM-only Linux";
			kernel = "kernel-1";
			fdt = "fdt-1";
			ramdisk = "ramdisk-1";
		};
	};
};
"""


def entry(ino, mode, name, data=b""):
    path = name.encode() + b"\0"
    fields = (ino, mode, 0, 0, 1, 0, len(data), 0, 0, 0, 0, len(path), 0)
    header = b"070701" + b"".join(b"%08X" % field for field in fields) + path
    return header + bytes(-len(header) % 4) + data + bytes(-len(data) % 4)


def canonical(init, helper):
    return [
        entry(1, 0o100755, "init", init),
        entry(2, 0o40755, "usr"),
        entry(3, 0o40755, "usr/sbin"),
        entry(4, 0o100755, "usr/sbin/od-alsactl-ro", helper),
        entry(0, 0, "TRAILER!!!"),
    ]


def overlay_gz(parts):
    return gzip.compress(b"".join(parts), 9, mtime=0)


def rebuild(work, overlay):
    (work / "overlay.cpio.gz").write_bytes(overlay)
    (work / "ram-linux.its").write_text(ITS)
    subprocess.run(["mkimage", "-f", "ram-linux.its", "ram-linux.itb"], cwd=work,
                   env={**os.environ, "SOURCE_DATE_EPOCH": "0"},
                   check=True, stdout=subprocess.DEVNULL)
    return work / "ram-linux.itb"


def check(fit, image, dtb, helper, label, reason=None):
    result = subprocess.run([sys.executable, "-IB", CHECK, fit, image, dtb, helper],
                            capture_output=True, text=True)
    if reason is None:
        passed = result.returncode == 0 and "FIT sha256 " in result.stdout
    else:
        passed = (result.returncode == 1 and not result.stdout and
                  "RAM audio FIT refused:" in result.stderr and reason in result.stderr)
    if not passed:
        raise AssertionError(f"{label} (exit {result.returncode})\n{result.stdout}{result.stderr}")
    print("ok", label)


def main():
    if len(sys.argv) != 4:
        sys.exit("usage: test-ram-audio-fit.py IMAGE DTB HELPER")
    image = Path(sys.argv[1]).resolve()
    dtb = Path(sys.argv[2]).resolve()
    helper = Path(sys.argv[3]).resolve()
    for path in (image, dtb, helper):
        if not path.is_file():
            sys.exit(f"missing input {path}")

    init = (TOOLS / "ram-audio-init.sh").read_bytes()
    helper_bytes = helper.read_bytes()
    dtb_bytes = dtb.read_bytes()

    with tempfile.TemporaryDirectory() as name:
        work = Path(name)
        fit1 = work / "fit1.itb"
        fit2 = work / "fit2.itb"
        for out in (fit1, fit2):
            subprocess.run(["sh", str(MAKE), "--image", str(image), "--dtb", str(dtb),
                            "--out", str(out), "--audio-read-only", str(helper)],
                           check=True, stdout=subprocess.DEVNULL)
        original = fit1.read_bytes()
        if original != fit2.read_bytes():
            raise AssertionError("different FITs from identical inputs")
        print("ok reproducible FIT")
        check(fit1, image, dtb, helper, "accept the produced FIT")
        mixer = work / "mixer"
        subprocess.run([sys.executable, "-IB", CHECK, fit1, image, dtb, helper, "--mixer-dir", mixer],
                       check=True, stdout=subprocess.DEVNULL)
        for name, cells in (("control-max", (67, 1, 1, 1, 1)),
                            ("amp-registers", (0x21ff, 0xff, 0x41, 0x20af, 1, 0, 0x210f, 1, 0))):
            if (mixer / f"opendot,{name}").read_bytes() != struct.pack(f">{len(cells)}I", *cells):
                raise AssertionError(f"wrong mixer property {name}")
        print("ok exact mixer properties")

        image_gz = work / "Image.gz"
        board_dtb = work / "board.dtb"
        reviewed = image.read_bytes()
        compressed = gzip.compress(reviewed, 9, mtime=0)
        image_gz.write_bytes(compressed)
        board_dtb.write_bytes(dtb_bytes)
        parts = canonical(init, helper_bytes)
        baseline = overlay_gz(parts)
        check(rebuild(work, baseline), image, dtb, helper, "accept the independently rebuilt FIT")

        stale = work / "stale-Image"
        for marker, reason in [
            (b"OpenDot Safe Mode and ramp switches are read-only", "missing read-only speaker switches"),
            (b"OpenDot limits verified on %s, speaker playback %s", "missing amplifier limits"),
        ]:
            if marker not in reviewed:
                raise AssertionError(reason)
            changed = reviewed.replace(marker, b"X" * len(marker))
            stale.write_bytes(changed)
            refused = work / "refused.itb"
            result = subprocess.run(["sh", MAKE, "--image", stale, "--dtb", dtb, "--out", refused,
                                     "--audio-read-only", helper], capture_output=True, text=True)
            if result.returncode != 1 or reason not in result.stderr or refused.exists():
                raise AssertionError(f"builder failed to reject {reason}: {result.stderr}")
            print("ok builder refused", reason)
            image_gz.write_bytes(gzip.compress(changed, 1, mtime=0))
            check(rebuild(work, baseline), stale, dtb, helper, f"reject {reason}", reason)
        image_gz.write_bytes(compressed)

        flipped = bytearray(helper_bytes)
        flipped[-1] ^= 1
        second = [entry(1, 0o100755, "init", init), entry(0, 0, "TRAILER!!!")]
        overlays = {
            "modified init": overlay_gz(canonical(init + b"\n", helper_bytes)),
            "modified helper": overlay_gz(canonical(init, bytes(flipped))),
            "extra path": overlay_gz(parts[:-1] + [entry(5, 0o100755, "usr/sbin/extra", b"x"), parts[-1]]),
            "wrong mode": overlay_gz([entry(1, 0o100700, "init", init), *parts[1:]]),
            "second archive": overlay_gz(parts + second),
            "second gzip member": baseline + overlay_gz(second),
            "truncated gzip trailer": baseline[:-1],
        }
        for label, overlay in overlays.items():
            check(rebuild(work, overlay), image, dtb, helper, f"reject {label}", "diagnostic overlay differs")

        copy = work / "altered.itb"
        for label, kind, path, prop, values in [
            ("configuration", "s", "/configurations/conf-1", "fdt", ["fdt-x"]),
            ("load address", "u", "/images/kernel-1", "load", ["0"]),
            ("stored hash", "bx", "/images/fdt-1/hash-1", "value", ["00"] * 32),
        ]:
            shutil.copyfile(fit1, copy)
            subprocess.run(["fdtput", "-t", kind, copy, path, prop, *values], check=True)
            check(copy, image, dtb, helper, f"reject altered {label}", f"wrong {path} {prop}")

        offset = original.index(dtb_bytes)
        damaged = bytearray(original)
        damaged[offset + 40] ^= 1
        copy.write_bytes(damaged)
        check(copy, image, dtb, helper, "reject corrupted DTB", "wrong /images/fdt-1/hash-1 value")
        check(fit1, image, dtb, work / "no-such-helper", "reject missing helper", "no-such-helper")
        check(fit1, image, dtb, dtb, "reject non-ELF helper", "expected an AArch64 executable")
        image_gz.write_bytes(image_gz.read_bytes() + gzip.compress(b"", mtime=0))
        check(rebuild(work, baseline), image, dtb, helper, "reject second kernel gzip member", "kernel differs")

    print("all cases passed")


if __name__ == "__main__":
    main()
