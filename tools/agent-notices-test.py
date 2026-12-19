import hashlib
import importlib.util
import json
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
import unittest

HERE = pathlib.Path(__file__).resolve().parent
SCRIPT = HERE / "agent-notices.py"
spec = importlib.util.spec_from_file_location("agent_notices", SCRIPT)
notices = importlib.util.module_from_spec(spec)
sys.dont_write_bytecode = True
spec.loader.exec_module(notices)

REGISTRY = notices.CRATES_IO
LOCAL_IDS = {
    "opendot-agent": "path+file:///src/agent#opendot-agent@0.1.0",
    "opendot-peripherals": "path+file:///src/peripherals#opendot-peripherals@0.1.0",
}
LOCAL_MANIFESTS = {
    "opendot-agent": "/src/agent/Cargo.toml",
    "opendot-peripherals": "/src/peripherals/Cargo.toml",
}
HTTPS_FEATURES = ["announce", "announce-https", "simulated-output"]


def split(key):
    return tuple(key.split(" "))


def checksum_of(name, version):
    return hashlib.sha256(f"{name} {version}".encode()).hexdigest()


class Fixture:
    def __init__(self, base, profile):
        self.base = pathlib.Path(base)
        self.profile = profile
        self.root = self.base / "repo"
        self.vendor = self.base / "vendor"
        self.root.mkdir()
        self.vendor.mkdir()
        self.packages = {split(key): files for key, files in notices.PROFILES[profile].items()}
        self.lock_entries = {}
        for (name, version), files in self.packages.items():
            self.make_crate(name, version, files)
            self.lock_entries[(name, version)] = checksum_of(name, version)
        self.lock_extra = ""
        self.write_lock()
        self.entries = self.default_entries()

    def crate(self, name, version):
        return self.vendor / f"{name}-{version}"

    def make_crate(self, name, version, files):
        directory = self.crate(name, version)
        directory.mkdir()
        (directory / "Cargo.toml").write_text(
            f'[package]\nname = "{name}"\nversion = "{version}"\nlicense = "MIT OR Apache-2.0"\n', encoding="utf-8"
        )
        (directory / ".cargo-checksum.json").write_text(
            json.dumps({"files": {}, "package": checksum_of(name, version)}), encoding="utf-8"
        )
        (directory / "src").mkdir()
        (directory / "src" / "lib.rs").write_text("pub fn f() {}\n", encoding="utf-8")
        for relative in files:
            path = directory / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(f"Notice of {name} {version} from {relative}\n\nSecond paragraph.\n", encoding="utf-8")

    def write_lock(self):
        lines = ["version = 4", ""]
        for name, version in (("opendot-agent", "0.1.0"), ("opendot-peripherals", "0.1.0")):
            lines += ["[[package]]", f'name = "{name}"', f'version = "{version}"', ""]
        for (name, version), checksum in sorted(self.lock_entries.items()):
            lines += ["[[package]]", f'name = "{name}"', f'version = "{version}"', f'source = "{REGISTRY}"']
            if checksum:
                lines.append(f'checksum = "{checksum}"')
            lines.append("")
        (self.root / "Cargo.lock").write_text("\n".join(lines) + self.lock_extra, encoding="utf-8")

    def default_entries(self):
        entries = []
        for name, version in sorted(self.packages):
            entries.append(self.artifact(f"{REGISTRY}#{name}@{version}", str(self.crate(name, version) / "Cargo.toml")))
        for name, package_id in LOCAL_IDS.items():
            if name == "opendot-agent":
                continue
            entries.append(self.artifact(package_id, LOCAL_MANIFESTS[name]))
        features = HTTPS_FEATURES if self.profile == "1" else []
        entries.append(
            self.artifact(
                LOCAL_IDS["opendot-agent"],
                LOCAL_MANIFESTS["opendot-agent"],
                kind=["bin"],
                executable="/src/target/release/opendot-agent",
                features=features,
            )
        )
        entries.append({"reason": "build-finished", "success": True})
        return entries

    @staticmethod
    def artifact(package_id, manifest, kind=None, executable=None, features=None):
        return {
            "reason": "compiler-artifact",
            "package_id": package_id,
            "manifest_path": manifest,
            "target": {"kind": kind or ["lib"], "name": "x"},
            "features": features or [],
            "executable": executable,
            "fresh": True,
        }

    def log(self, name="build.jsonl"):
        path = self.base / name
        path.write_text("\n".join(json.dumps(entry) for entry in self.entries) + "\n", encoding="utf-8")
        return path

    def generate(self, profile=None):
        self.write_lock()
        return notices.generate(profile or self.profile, self.log(), self.root)

    def drop(self, key):
        name, version = split(key)
        self.entries = [e for e in self.entries if e.get("package_id") != f"{REGISTRY}#{name}@{version}"]

    def bin_entry(self):
        return next(e for e in self.entries if e.get("executable"))


class Base(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.base = pathlib.Path(self.temp.name)

    def fixture(self, profile="0", name=None):
        self.count = getattr(self, "count", 0) + 1
        directory = self.base / (name or f"f{self.count}")
        directory.mkdir()
        return Fixture(directory, profile)

    def refuse(self, fixture, pattern, profile=None):
        with self.assertRaisesRegex(notices.Failure, pattern):
            fixture.generate(profile)


class Output(Base):
    def test_both_profiles_render_every_reviewed_notice(self):
        for profile in ("0", "1"):
            fixture = self.fixture(profile, f"p{profile}")
            text = fixture.generate()
            for key in notices.PROFILES[profile]:
                name, version = split(key)
                self.assertIn(f"Package: {name}\nVersion: {version}\nLicense: MIT OR Apache-2.0\n", text)
                self.assertIn(f"Checksum: {checksum_of(name, version)}", text)
            self.assertEqual(text.count("\nFile: "), sum(len(f) for f in notices.PROFILES[profile].values()))

    def test_profile_one_carries_all_six_ring_notices_and_rustls_texts(self):
        text = self.fixture("1").generate()
        for relative in notices.HTTPS["ring 0.17.14"]:
            self.assertIn(f"File: {relative}\n", text)
        self.assertEqual(text.count("Notice of ring 0.17.14 from "), 6)
        self.assertEqual(text.count("Notice of rustls 0.23.49 from "), 3)
        self.assertEqual(text.count("Notice of typenum 1.20.1 from "), 3)
        self.assertIn("Notice of untrusted 0.9.0 from LICENSE.txt", text)
        self.assertNotIn("rustls 0.23.49", self.fixture("0", "z").generate())

    def test_output_is_reproducible_and_has_no_paths_or_times(self):
        first = self.fixture("1", "one")
        second = self.fixture("1", "two")
        text = first.generate()
        self.assertEqual(text, second.generate())
        self.assertEqual(text, first.generate())
        self.assertNotIn(str(self.base), text)
        self.assertNotIn(str(first.vendor), text)
        self.assertNotIn("/src/", text)
        self.assertNotRegex(text, r"\d{4}-\d{2}-\d{2}")

    def test_log_order_and_fresh_flag_do_not_change_the_output(self):
        fixture = self.fixture("1")
        text = fixture.generate()
        fixture.entries.reverse()
        fixture.entries.append(dict(fixture.entries[3]))
        for entry in fixture.entries:
            entry["fresh"] = False
        self.assertEqual(fixture.generate(), text)

    def test_line_endings_are_normalised(self):
        fixture = self.fixture()
        path = fixture.crate("aead", "0.6.1") / "LICENSE-MIT"
        path.write_bytes(b"line one\r\nline two\r\n\r\n")
        self.assertIn("File: LICENSE-MIT\n" + notices.THIN + "\nline one\nline two\n", fixture.generate())

    def test_the_other_profile_is_refused(self):
        self.refuse(self.fixture("1"), "features", "0")
        self.refuse(self.fixture("0"), "features", "1")
        self.refuse(self.fixture("0"), "profile must be 0 or 1", "2")
        mixed = self.fixture("0")
        mixed.bin_entry()["features"] = HTTPS_FEATURES
        self.refuse(mixed, "differs from profile 1", "1")
        mixed = self.fixture("1")
        mixed.bin_entry()["features"] = []
        self.refuse(mixed, "differs from profile 0", "0")


class Build(Base):
    def test_a_failed_or_missing_build_finished_is_refused(self):
        fixture = self.fixture()
        fixture.entries[-1] = {"reason": "build-finished", "success": False}
        self.refuse(fixture, "successful build-finished")
        fixture.entries.pop()
        self.refuse(fixture, "successful build-finished")
        fixture.entries += [{"reason": "build-finished", "success": True}] * 2
        self.refuse(fixture, "successful build-finished")

    def test_a_line_that_is_not_json_or_not_an_object_is_refused(self):
        fixture = self.fixture()
        path = fixture.log()
        for bad in ("not json", "[1]", ""):
            path.write_text(path.read_text() + bad + "\n" + json.dumps(fixture.entries[-1]) + "\n")
            with self.assertRaisesRegex(notices.Failure, "not JSON|not a JSON object"):
                notices.generate("0", path, fixture.root)
            path = fixture.log()

    def test_an_empty_log_is_refused(self):
        fixture = self.fixture()
        path = fixture.base / "empty.jsonl"
        path.write_text("")
        with self.assertRaisesRegex(notices.Failure, "empty"):
            notices.generate("0", path, fixture.root)

    def test_the_agent_executable_is_required(self):
        fixture = self.fixture()
        fixture.bin_entry()["executable"] = None
        self.refuse(fixture, "executable")
        fixture.entries = [e for e in fixture.entries if e.get("target", {}).get("kind") != ["bin"]]
        self.refuse(fixture, "exactly one opendot-agent executable")

    def test_the_executable_must_be_named_opendot_agent(self):
        fixture = self.fixture()
        fixture.bin_entry()["executable"] = "/src/target/release/other"
        self.refuse(fixture, "executable")

    def test_two_agent_executables_are_refused(self):
        fixture = self.fixture()
        fixture.entries.insert(0, dict(fixture.bin_entry()))
        self.refuse(fixture, "exactly one opendot-agent executable")

    def test_the_announce_https_feature_must_match_the_profile(self):
        fixture = self.fixture("1")
        fixture.bin_entry()["features"] = ["announce", "simulated-output"]
        self.refuse(fixture, "features")
        other = self.fixture("0", "b")
        other.bin_entry()["features"] = ["announce-https"]
        self.refuse(other, "features")

    def test_a_missing_package_is_refused(self):
        fixture = self.fixture("1")
        fixture.drop("untrusted 0.9.0")
        self.refuse(fixture, r"missing \[\('untrusted', '0.9.0'\)\]")

    def test_an_unreviewed_registry_package_is_refused(self):
        fixture = self.fixture()
        fixture.make_crate("extra-crate", "1.0.0", notices.DUAL)
        fixture.lock_entries[("extra-crate", "1.0.0")] = checksum_of("extra-crate", "1.0.0")
        fixture.entries.insert(
            0, fixture.artifact(f"{REGISTRY}#extra-crate@1.0.0", str(fixture.crate("extra-crate", "1.0.0") / "Cargo.toml"))
        )
        self.refuse(fixture, r"extra \[\('extra-crate', '1.0.0'\)\]")

    def test_a_second_version_of_a_reviewed_crate_is_refused(self):
        fixture = self.fixture()
        fixture.make_crate("libc", "0.2.192", notices.DUAL)
        fixture.entries.insert(0, fixture.artifact(f"{REGISTRY}#libc@0.2.192", str(fixture.crate("libc", "0.2.192") / "Cargo.toml")))
        self.refuse(fixture, "extra")

    def test_other_sources_are_refused(self):
        for package_id in (
            "git+https://example.invalid/x.git?rev=1#0123456789abcdef#widget@1.0.0",
            "registry+https://example.invalid/index#widget@1.0.0",
        ):
            fixture = self.fixture()
            fixture.entries.insert(0, fixture.artifact(package_id, "/x/Cargo.toml"))
            self.refuse(fixture, "unreviewed source")

    def test_only_the_two_local_packages_are_allowed(self):
        fixture = self.fixture()
        fixture.entries.insert(0, fixture.artifact("path+file:///src/voice-input#voice-input@0.1.0", "/src/voice-input/Cargo.toml"))
        self.refuse(fixture, "local packages")
        other = self.fixture("0", "b")
        other.entries = [e for e in other.entries if e.get("package_id") != LOCAL_IDS["opendot-peripherals"]]
        self.refuse(other, "local packages")

    def test_a_local_package_must_match_the_lock_and_its_directory(self):
        fixture = self.fixture()
        fixture.bin_entry()["package_id"] = "path+file:///src/agent#opendot-agent@0.2.0"
        self.refuse(fixture, "not a local package of Cargo.lock")
        other = self.fixture("0", "b")
        other.bin_entry()["manifest_path"] = "/src/elsewhere/Cargo.toml"
        self.refuse(other, "agent/Cargo.toml")

    def test_one_package_from_two_manifests_is_refused(self):
        fixture = self.fixture()
        fixture.entries.insert(0, fixture.artifact(f"{REGISTRY}#libc@0.2.191", "/elsewhere/libc-0.2.191/Cargo.toml"))
        self.refuse(fixture, "two manifests")


class Lock(Base):
    def test_a_crate_missing_from_the_lock_or_without_checksum_is_refused(self):
        fixture = self.fixture()
        del fixture.lock_entries[("libc", "0.2.191")]
        self.refuse(fixture, "no checksum in Cargo.lock")
        other = self.fixture("0", "b")
        other.lock_entries[("libc", "0.2.191")] = None
        self.refuse(other, "no checksum in Cargo.lock")

    def test_a_lock_with_another_version_is_refused(self):
        fixture = self.fixture()
        del fixture.lock_entries[("libc", "0.2.191")]
        fixture.lock_entries[("libc", "0.2.190")] = checksum_of("libc", "0.2.190")
        self.refuse(fixture, "no checksum in Cargo.lock")

    def test_a_duplicate_lock_entry_is_refused(self):
        fixture = self.fixture()
        fixture.lock_extra = f'\n[[package]]\nname = "libc"\nversion = "0.2.191"\nsource = "{REGISTRY}"\nchecksum = "{checksum_of("libc", "0.2.191")}"\n'
        self.refuse(fixture, "twice")

    def test_a_missing_lock_is_refused(self):
        fixture = self.fixture()
        fixture.write_lock()
        (fixture.root / "Cargo.lock").unlink()
        with self.assertRaisesRegex(notices.Failure, "Cargo.lock"):
            notices.generate("0", fixture.log(), fixture.root)

    def test_a_vendored_checksum_that_differs_is_refused(self):
        fixture = self.fixture()
        (fixture.crate("libc", "0.2.191") / ".cargo-checksum.json").write_text(json.dumps({"files": {}, "package": "0" * 64}))
        self.refuse(fixture, "checksum differs")


class Source(Base):
    def test_a_manifest_naming_another_package_or_version_is_refused(self):
        fixture = self.fixture()
        (fixture.crate("libc", "0.2.191") / "Cargo.toml").write_text('[package]\nname = "libd"\nversion = "0.2.191"\nlicense = "MIT"\n')
        self.refuse(fixture, "names a different package")
        other = self.fixture("0", "b")
        (other.crate("libc", "0.2.191") / "Cargo.toml").write_text('[package]\nname = "libc"\nversion = "0.2.0"\nlicense = "MIT"\n')
        self.refuse(other, "names a different package")

    def test_a_missing_or_odd_license_expression_is_refused(self):
        for body in ('[package]\nname = "libc"\nversion = "0.2.191"\n', '[package]\nname = "libc"\nversion = "0.2.191"\nlicense = "MIT; rm"\n'):
            fixture = self.fixture()
            (fixture.crate("libc", "0.2.191") / "Cargo.toml").write_text(body)
            self.refuse(fixture, "SPDX")

    def test_a_manifest_that_is_not_toml_is_refused(self):
        fixture = self.fixture()
        (fixture.crate("libc", "0.2.191") / "Cargo.toml").write_text("[package\n")
        self.refuse(fixture, "not TOML")

    def test_a_directory_that_does_not_match_the_package_is_refused(self):
        fixture = self.fixture()
        for entry in fixture.entries:
            if entry.get("package_id") == f"{REGISTRY}#libc@0.2.191":
                entry["manifest_path"] = str(fixture.vendor / "libc" / "Cargo.toml")
        self.refuse(fixture, "libc-0.2.191 directory")

    def test_a_relative_manifest_path_is_refused(self):
        fixture = self.fixture()
        for entry in fixture.entries:
            if entry.get("package_id") == f"{REGISTRY}#libc@0.2.191":
                entry["manifest_path"] = "libc-0.2.191/Cargo.toml"
        self.refuse(fixture, "unusable manifest path")

    def test_a_missing_source_directory_is_refused(self):
        fixture = self.fixture()
        shutil.rmtree(fixture.crate("libc", "0.2.191"))
        self.refuse(fixture, "source is missing")

    def test_a_symlinked_crate_directory_is_refused(self):
        fixture = self.fixture()
        real = fixture.base / "real-libc"
        shutil.move(fixture.crate("libc", "0.2.191"), real)
        os.symlink(real, fixture.crate("libc", "0.2.191"))
        self.refuse(fixture, "plain directory")

    def test_a_symlinked_manifest_is_refused(self):
        fixture = self.fixture()
        crate = fixture.crate("libc", "0.2.191")
        shutil.move(crate / "Cargo.toml", fixture.base / "moved.toml")
        os.symlink(fixture.base / "moved.toml", crate / "Cargo.toml")
        self.refuse(fixture, "symlink")


class Notices(Base):
    def test_a_missing_notice_file_is_refused(self):
        fixture = self.fixture()
        (fixture.crate("aead", "0.6.1") / "LICENSE-MIT").unlink()
        self.refuse(fixture, "aead 0.6.1 notice files")

    def test_a_missing_nested_notice_is_refused(self):
        fixture = self.fixture("1")
        (fixture.crate("ring", "0.17.14") / "third_party" / "fiat" / "LICENSE").unlink()
        self.refuse(fixture, "ring 0.17.14 notice files")

    def test_an_empty_notice_is_refused(self):
        for content in (b"", b" \n\n\t\n"):
            fixture = self.fixture()
            (fixture.crate("aead", "0.6.1") / "LICENSE-MIT").write_bytes(content)
            self.refuse(fixture, "is empty")

    def test_an_extra_notice_file_is_refused(self):
        for relative in ("NOTICE", "LICENSE-GPL", "docs/COPYING.md", "src/license.txt"):
            fixture = self.fixture()
            path = fixture.crate("aead", "0.6.1") / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("another text\n")
            self.refuse(fixture, "aead 0.6.1 notice files")

    def test_an_extra_ring_notice_is_refused(self):
        fixture = self.fixture("1")
        (fixture.crate("ring", "0.17.14") / "third_party" / "LICENSE").write_text("x\n")
        self.refuse(fixture, "ring 0.17.14 notice files")

    def test_a_symlinked_notice_is_refused(self):
        fixture = self.fixture()
        path = fixture.crate("aead", "0.6.1") / "LICENSE-MIT"
        target = fixture.base / "elsewhere.txt"
        target.write_text("outside text\n")
        path.unlink()
        os.symlink(target, path)
        self.refuse(fixture, "symlink")

    def test_a_notice_behind_a_symlinked_directory_is_refused(self):
        fixture = self.fixture("1")
        crate = fixture.crate("ring", "0.17.14")
        real = fixture.base / "real-fiat"
        shutil.move(crate / "third_party" / "fiat", real)
        os.symlink(real, crate / "third_party" / "fiat")
        self.refuse(fixture, "ring 0.17.14 notice files")

    def test_a_notice_that_is_not_a_regular_file_is_refused(self):
        fixture = self.fixture()
        path = fixture.crate("aead", "0.6.1") / "LICENSE-MIT"
        path.unlink()
        os.mkfifo(path)
        self.refuse(fixture, "not a regular file")

    def test_a_notice_that_is_not_utf8_or_holds_nul_is_refused(self):
        fixture = self.fixture()
        path = fixture.crate("aead", "0.6.1") / "LICENSE-MIT"
        path.write_bytes(b"\xff\xfe text")
        self.refuse(fixture, "not UTF-8")
        path.write_bytes(b"text\x00more")
        self.refuse(fixture, "NUL")

    def test_an_oversized_notice_is_refused(self):
        fixture = self.fixture()
        (fixture.crate("aead", "0.6.1") / "LICENSE-MIT").write_bytes(b"a" * (notices.MAX_NOTICE + 1))
        self.refuse(fixture, "larger than")


class Command(Base):
    def run_cli(self, fixture, *arguments):
        tools = fixture.root / "tools"
        tools.mkdir(exist_ok=True)
        shutil.copy(SCRIPT, tools / "agent-notices.py")
        fixture.write_lock()
        return subprocess.run(
            [sys.executable, "-I", "-B", str(tools / "agent-notices.py"), *arguments],
            capture_output=True,
            text=True,
            cwd=fixture.base,
        )

    def test_the_command_writes_the_output_atomically(self):
        fixture = self.fixture("1")
        output = fixture.base / "out" / "NOTICES.txt"
        output.parent.mkdir()
        result = self.run_cli(fixture, "1", str(fixture.log()), str(output))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(output.read_text(encoding="utf-8"), fixture.generate())
        self.assertEqual([p.name for p in output.parent.iterdir()], ["NOTICES.txt"])
        self.assertEqual(output.stat().st_mode & 0o777, 0o644)

    def test_a_failure_leaves_an_existing_output_alone_and_no_temporary_file(self):
        fixture = self.fixture()
        output = fixture.base / "out" / "NOTICES.txt"
        output.parent.mkdir()
        output.write_text("previous\n")
        (fixture.crate("aead", "0.6.1") / "LICENSE-MIT").unlink()
        result = self.run_cli(fixture, "0", str(fixture.log()), str(output))
        self.assertEqual(result.returncode, 1)
        self.assertIn("agent-notices:", result.stderr)
        self.assertEqual(output.read_text(), "previous\n")
        self.assertEqual([p.name for p in output.parent.iterdir()], ["NOTICES.txt"])

    def test_a_failure_creates_no_output(self):
        fixture = self.fixture()
        output = fixture.base / "NOTICES.txt"
        result = self.run_cli(fixture, "1", str(fixture.log()), str(output))
        self.assertEqual(result.returncode, 1)
        self.assertFalse(output.exists())

    def test_the_arguments_are_checked(self):
        fixture = self.fixture()
        self.assertEqual(self.run_cli(fixture).returncode, 2)
        self.assertEqual(self.run_cli(fixture, "0", "a").returncode, 2)
        self.assertEqual(self.run_cli(fixture, "2", str(fixture.log()), str(fixture.base / "o")).returncode, 1)
        self.assertEqual(self.run_cli(fixture, "0", str(fixture.base / "none"), str(fixture.base / "o")).returncode, 1)
        self.assertEqual(self.run_cli(fixture, "0", str(fixture.log()), str(fixture.base)).returncode, 1)

    def test_the_lock_comes_from_the_repository_of_the_script(self):
        fixture = self.fixture()
        output = fixture.base / "NOTICES.txt"
        (fixture.root / "tools").mkdir()
        shutil.copy(SCRIPT, fixture.root / "tools" / "agent-notices.py")
        fixture.write_lock()
        (fixture.root / "Cargo.lock").write_text("version = 4\n")
        result = subprocess.run(
            [sys.executable, "-I", "-B", str(fixture.root / "tools" / "agent-notices.py"), "0", str(fixture.log()), str(output)],
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 1)
        self.assertFalse(output.exists())


if __name__ == "__main__":
    unittest.main()
