from pathlib import Path
import runpy
import subprocess
import tempfile
import unittest


bench = runpy.run_path(str(Path(__file__).with_name("bench-status.py")))
command = (bench["SYSTEM_REQUEST"].replace(bench["REQUEST"], "echo report")
           .replace("/sys/class/", "./sys/").replace("/dev/ubi0_", "./dev/ubi0_")
           .replace("[ -c ", "[ -f "))
fixture = """
busybox() {
    if [ "$1" = sha256sum ]; then
        cat
        return
    fi
    [ "$1 $2 $3" = "head -c 6512640" ] || exit 1
    echo "$4" >> reads
    cat "$4"
    if [ "$4" = ./dev/ubi0_10 ]; then
        if [ -e fault ]; then exit 1; fi
        if [ -e change ]; then echo 1 > sys/ubi/ubi0_9/upd_marker; fi
    fi
}
"""


class Systems(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)
        self.attributes = {"sys/ubi/ubi0/mtd_num": 7, "sys/ubi/ubi0/ro_mode": 1,
                           "sys/mtd/mtd7/ecc_failures": 0}
        for index, name in [(9, "system_a"), (10, "system_b")]:
            self.put(f"dev/ubi0_{index}", name)
            for key, value in dict(name=name, type="dynamic", reserved_ebs=508,
                                   usable_eb_size=258048, upd_marker=0, corrupted=0).items():
                self.attributes[f"sys/ubi/ubi0_{index}/{key}"] = value
        for key, value in self.attributes.items():
            self.put(key, value)

    def put(self, name, value):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(f"{value}\n")

    def invoke(self):
        return subprocess.run(["bash", "-c", fixture + command], cwd=self.root,
                              capture_output=True, timeout=5)

    def test_reads_both_once(self):
        result = self.invoke()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, b"report\nsystem_a\nsystem_b\n")
        self.assertEqual((self.root / "reads").read_text(), "./dev/ubi0_9\n./dev/ubi0_10\n")

    def test_bad_preconditions_prevent_both_reads(self):
        for key, value in self.attributes.items():
            with self.subTest(key=key):
                self.put(key, "wrong")
                self.assertNotEqual(self.invoke().returncode, 0)
                self.assertFalse((self.root / "reads").exists())
                self.put(key, value)
        node = self.root / "dev/ubi0_10"
        node.unlink()
        node.symlink_to("ubi0_9")
        self.assertNotEqual(self.invoke().returncode, 0)
        self.assertFalse((self.root / "reads").exists())

    def test_failure_after_output_invalidates_both(self):
        for flag in ["fault", "change"]:
            with self.subTest(flag=flag):
                self.put(flag, 1)
                result = self.invoke()
                self.assertEqual(result.stdout, b"report\nsystem_a\nsystem_b\n")
                self.assertNotEqual(result.returncode, 0)
                (self.root / flag).unlink()


if __name__ == "__main__":
    unittest.main()
