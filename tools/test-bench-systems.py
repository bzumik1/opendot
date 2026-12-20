from pathlib import Path
import runpy
import subprocess
import tempfile
import unittest


bench = runpy.run_path(str(Path(__file__).with_name("bench-status.py")))


def make_command(request):
    return (request.replace(bench["REQUEST"], "echo report")
            .replace("/sys/class/", "./sys/").replace("/dev/ubi0_", "./dev/ubi0_")
            .replace("[ -c ", "[ -f "))


def make_fixture(size, first, second):
    return f"""
busybox() {{
    if [ "$1" = sha256sum ]; then
        cat
        return
    fi
    if [ "$1" = ls ]; then
        [ "$2" = -ln ] || exit 1
        node=${{3##*_}}
        if [ -e alias ] && [ "$node" = {second} ]; then node={first}; fi
        echo "crw------- 1 0 0 245, $((node + 1)) Jan 1 00:00 $3"
        return
    fi
    [ "$1 $2 $3" = "head -c {size}" ] || exit 1
    echo "$4" >> reads
    cat "$4"
    if [ "$4" = ./dev/ubi0_{second} ]; then
        if [ -e fault ]; then exit 1; fi
        if [ -e change ]; then echo 1 > sys/ubi/ubi0_{first}/upd_marker; fi
    fi
}}
"""


class BenchImage:
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)
        self.command = make_command(bench[self.request])
        self.fixture = make_fixture(self.size, self.first, self.second)
        self.attributes = {"sys/ubi/ubi0/mtd_num": 7, "sys/ubi/ubi0/ro_mode": 1,
                           "sys/ubi/ubi0/dev": "245:0",
                           "sys/mtd/mtd7/ecc_failures": 0}
        for index, suffix in [(self.first, "a"), (self.second, "b")]:
            volume = f"{self.name}_{suffix}"
            self.put(f"dev/ubi0_{index}", volume)
            for key, value in dict(name=volume, type="dynamic", reserved_ebs=self.lebs,
                                   data_bytes=self.lebs * 258048, dev=f"245:{index + 1}",
                                   usable_eb_size=258048, upd_marker=0, corrupted=0).items():
                self.attributes[f"sys/ubi/ubi0_{index}/{key}"] = value
        for key, value in self.attributes.items():
            self.put(key, value)

    def put(self, name, value):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(f"{value}\n")

    def invoke(self):
        return subprocess.run(["bash", "-c", self.fixture + self.command], cwd=self.root,
                              capture_output=True, timeout=5)

    def expected_stdout(self):
        return f"report\n{self.name}_a\n{self.name}_b\n".encode()

    def test_reads_both_once(self):
        result = self.invoke()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, self.expected_stdout())
        self.assertEqual((self.root / "reads").read_text(),
                         f"./dev/ubi0_{self.first}\n./dev/ubi0_{self.second}\n")

    def test_bad_preconditions_prevent_both_reads(self):
        for key, value in self.attributes.items():
            with self.subTest(key=key):
                self.put(key, "wrong")
                self.assertNotEqual(self.invoke().returncode, 0)
                self.assertFalse((self.root / "reads").exists())
                self.put(key, value)
        node = self.root / f"dev/ubi0_{self.second}"
        node.unlink()
        node.symlink_to(f"ubi0_{self.first}")
        self.assertNotEqual(self.invoke().returncode, 0)
        self.assertFalse((self.root / "reads").exists())

    def test_aliased_device_prevents_both_reads(self):
        self.put("alias", 1)
        self.assertNotEqual(self.invoke().returncode, 0)
        self.assertFalse((self.root / "reads").exists())

    def test_failure_after_output_invalidates_both(self):
        for flag in ["fault", "change"]:
            with self.subTest(flag=flag):
                self.put(flag, 1)
                result = self.invoke()
                self.assertEqual(result.stdout, self.expected_stdout())
                self.assertNotEqual(result.returncode, 0)
                (self.root / flag).unlink()


class Systems(BenchImage, unittest.TestCase):
    request = "SYSTEM_REQUEST"
    name = "system"
    first, second = 9, 10
    lebs = 508
    size = 6512640


class Bootloaders(BenchImage, unittest.TestCase):
    request = "UBOOT_REQUEST"
    name = "uboot"
    first, second = 0, 1
    lebs = 4
    size = 1032192


if __name__ == "__main__":
    unittest.main()
