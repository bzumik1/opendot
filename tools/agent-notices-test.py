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
    "opendot-ultrasound-presence": "path+file:///src/ultrasound-presence#opendot-ultrasound-presence@0.1.0",
}
LOCAL_MANIFESTS = {
    "opendot-agent": "/src/agent/Cargo.toml",
    "opendot-peripherals": "/src/peripherals/Cargo.toml",
    "opendot-ultrasound-presence": "/src/ultrasound-presence/Cargo.toml",
}
HTTPS_FEATURES = ["announce", "announce-https", "simulated-output"]
IMPROV_FEATURES = ["improv-read", "improv-store"]
IMPROV_EXECUTABLE = "/out/aarch64-unknown-linux-musl/release/opendot-improv"
DATASTORE_EXECUTABLE = "/out/aarch64-unknown-linux-musl/release/opendot-data-save"
MIT_TERMS = """Permission is hereby granted, free of charge, to any
person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the
Software without restriction, including without
limitation the rights to use, copy, modify, merge,
publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software
is furnished to do so, subject to the following
conditions:

The above copyright notice and this permission notice
shall be included in all copies or substantial portions
of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF
ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED
TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A
PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT
SHALL THE AUTHOR OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION
OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR
IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE."""
SLASHED_MIT = "\n".join(f"// {line}".rstrip() for line in MIT_TERMS.split("\n")) + "\n\nmod as_chunks;\n"
ISC_BODY = "// Permission to use, copy, modify, and/or distribute this software for any\n// purpose with or without fee is hereby granted.\n"
SEED = {
    "ring 0.17.14": {
        "crypto/poly1305.c": "/* Copyright (c) 2014, Google Inc.\n *\n * Permission to use, copy, modify.\n * CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE. */\n\n#include <x.h>\n",
        "crypto/p256_shared.h": "// Copyright 2014-2016 The OpenSSL Project Authors. All Rights Reserved.\n// Copyright (c) 2014, Intel Corporation. All Rights Reserved.\n//\n// Originally written by Shay Gueron\n",
        "crypto/ecp_nistz384.inl": "/* Copyright (c) 2014, Intel Corporation.\n *\n * Licensed under the ISC. */\n",
        "crypto/asm/p256-x86_64-asm.pl": "#!/usr/bin/env perl\n\n# Copyright (c) 2014, Intel Corporation. All Rights Reserved.\n# Copyright (c) 2015 CloudFlare, Inc.\n#\n# Written by Andy Polyakov <appro@openssl.org>\n",
        "crypto/asm/chacha20_poly1305_armv8.pl": "#!/usr/bin/env perl\n\n# Copyright (c) 2020, CloudFlare Ltd.\n",
        "crypto/asm/aesv8-gcm-armv8.pl": "#!/usr/bin/env perl\n\n# Copyright (c) 2022, ARM Inc.\n",
        "pregenerated/sha256-armv8-linux64.S": "#include <x>\n#if defined(X)\n// Copyright 1995-2016 The OpenSSL Project Authors. All Rights Reserved.\n",
        "pregenerated/sha256-armv4-linux32.S": "@ Copyright 2007-2016 The OpenSSL Project Authors. All Rights Reserved.\n",
        "pregenerated/aesni-x86_64-nasm.asm": "; Copyright 2009-2016 The OpenSSL Project Authors. All Rights Reserved.\n",
        "src/polyfill/slice.rs": SLASHED_MIT,
        "src/polyfill/mod.rs": "// Copyright 2016 David Judd.\n\npub mod slice;\n",
        "src/aead/chacha.rs": "// Copyright 2016 Brian Smith.\n// Portions Copyright (c) 2016, Google Inc.\n",
        "src/aead/gcm.rs": "// Copyright 2020 The BoringSSL Authors\n",
    },
    "rustls-webpki 0.103.17": {
        "src/lib.rs": "// Copyright 2015 Brian Smith.\n\n#![no_std]\n",
        "src/error.rs": "// Copyright 2022 Rafael Fern\u00e1ndez L\u00f3pez.\n",
        "src/time.rs": "// Copyright 2023 Daniel McCarney.\n",
    },
    "untrusted 0.9.0": {
        "src/lib.rs": "// Copyright 2015-2021 Brian Smith.\n",
        "tests/tests.rs": "// Copyright 2015-2019 Brian Smith.\n",
        "mk/cargo.sh": "#!/usr/bin/env bash\n#\n# Copyright 2020 Brian Smith.\n",
    },
}


def split(key):
    return tuple(key.split(" "))


def checksum_of(name, version):
    return hashlib.sha256(f"{name} {version}".encode()).hexdigest()


class Fixture:
    lock_name = "Cargo.lock"
    local_names = ("opendot-agent", "opendot-peripherals", "opendot-ultrasound-presence")

    def __init__(self, base, profile):
        self.base = pathlib.Path(base)
        self.profile = profile
        self.root = self.base / "repo"
        self.vendor = self.base / "vendor"
        self.lock_path = self.root / self.lock_name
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
        for relative, content in SEED.get(f"{name} {version}", {}).items():
            path = directory / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content, encoding="utf-8")

    def write_lock(self):
        lines = ["version = 4", ""]
        for name in self.local_names:
            lines += ["[[package]]", f'name = "{name}"', 'version = "0.1.0"', ""]
        for (name, version), checksum in sorted(self.lock_entries.items()):
            lines += ["[[package]]", f'name = "{name}"', f'version = "{version}"', f'source = "{REGISTRY}"']
            if checksum:
                lines.append(f'checksum = "{checksum}"')
            lines.append("")
        self.lock_path.parent.mkdir(exist_ok=True)
        self.lock_path.write_text("\n".join(lines) + self.lock_extra, encoding="utf-8")

    def registry_entries(self):
        return [
            self.artifact(f"{REGISTRY}#{name}@{version}", str(self.crate(name, version) / "Cargo.toml"))
            for name, version in sorted(self.packages)
        ]

    def default_entries(self):
        entries = self.registry_entries()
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


class ObserverFixture(Fixture):
    lock_name = "bootctl-ubi/Cargo.lock"
    local_names = ("opendot-bootctl", "opendot-bootctl-ubi")

    def local_artifact(self, directory, name, **fields):
        path = self.root / directory
        return self.artifact(f"path+file://{path}#{name}@0.1.0", str(path / "Cargo.toml"), **fields)

    def default_entries(self):
        features = ["cannoli-read-only"]
        binary = self.local_artifact(
            "bootctl-ubi",
            "opendot-bootctl-ubi",
            kind=["bin"],
            executable="/out/release/opendot-boot-observe",
            features=features,
        )
        binary["target"]["name"] = "opendot-boot-observe"
        return self.registry_entries() + [
            self.local_artifact("bootctl", "opendot-bootctl"),
            self.local_artifact("bootctl-ubi", "opendot-bootctl-ubi", features=features),
            binary,
            {"reason": "build-finished", "success": True},
        ]


class OtaFixture(ObserverFixture):
    features = ["cannoli-install", "install", "trial-reach"]
    names = ("opendot-ota-control", "opendot-ota-restart", "opendot-ubi-install")

    def binary(self, name):
        binary = self.local_artifact(
            "bootctl-ubi",
            "opendot-bootctl-ubi",
            kind=["bin"],
            executable=f"/out/aarch64-unknown-linux-musl/release/{name}",
            features=self.features,
        )
        binary["target"]["name"] = name
        return binary

    def default_entries(self):
        return self.registry_entries() + [
            self.local_artifact("bootctl", "opendot-bootctl"),
            self.local_artifact("bootctl-ubi", "opendot-bootctl-ubi", features=self.features),
            *(self.binary(name) for name in self.names),
            {"reason": "build-finished", "success": True},
        ]


class ImprovFixture(ObserverFixture):
    lock_name = "Cargo.lock"
    local_names = ("opendot-peripherals",)

    def default_entries(self):
        binary = self.local_artifact(
            "peripherals",
            "opendot-peripherals",
            kind=["bin"],
            executable=IMPROV_EXECUTABLE,
            features=IMPROV_FEATURES,
        )
        binary["target"]["name"] = "opendot-improv"
        return self.registry_entries() + [
            self.local_artifact("peripherals", "opendot-peripherals", features=IMPROV_FEATURES),
            binary,
            {"reason": "build-finished", "success": True},
        ]


class DatastoreFixture(ObserverFixture):
    lock_name = "Cargo.lock"
    local_names = ("opendot-datastore",)

    def default_entries(self):
        binary = self.local_artifact(
            "datastore",
            "opendot-datastore",
            kind=["bin"],
            executable=DATASTORE_EXECUTABLE,
        )
        binary["target"]["name"] = "opendot-data-save"
        return self.registry_entries() + [
            self.local_artifact("datastore", "opendot-datastore"),
            binary,
            {"reason": "build-finished", "success": True},
        ]


class Ul9RingFixture(ObserverFixture):
    lock_name = "Cargo.lock"
    features = ["panel-ring", "ul9-button", "ul9-improv", "ul9-input", "ul9-ring"]
    local_names = ("opendot-agent", "opendot-peripherals", "opendot-ultrasound-presence", "micprobe", "voice-input", "wake-word")

    def __init__(self, base, profile):
        super().__init__(base, profile)
        (self.root / "wake-word/LICENSES").mkdir(parents=True)
        for relative in ("NOTICE", "LICENSES/Apache-2.0.txt", "LICENSES/BSD-3-Clause.txt"):
            source = SCRIPT.parent.parent / "wake-word" / relative
            shutil.copyfile(source, self.root / "wake-word" / relative)

    def default_entries(self):
        binary = self.local_artifact(
            "agent",
            "opendot-agent",
            kind=["bin"],
            executable="/out/aarch64-unknown-linux-musl/release/opendot-agent",
            features=self.features,
        )
        binary["target"]["name"] = "opendot-agent"
        return self.registry_entries() + [
            self.local_artifact("peripherals", "opendot-peripherals"),
            self.local_artifact("ultrasound-presence", "opendot-ultrasound-presence"),
            self.local_artifact("tools/micprobe", "micprobe"),
            self.local_artifact("voice-input", "voice-input"),
            self.local_artifact("wake-word", "wake-word"),
            binary,
            {"reason": "build-finished", "success": True},
        ]


class Ul9ButtonFixture(Ul9RingFixture):
    features = ["ul9-button", "ul9-input"]


SATELLITE_FEATURES = [
    "announce",
    "announce-https",
    "media-output",
    "panel-ring",
    "satellite",
    "satellite-ring",
    "speaker-output",
    "ul9-button",
    "ul9-input",
]


class SatelliteFixture(Ul9RingFixture):
    features = SATELLITE_FEATURES
    local_names = (*Ul9RingFixture.local_names, "opendot-speaker-dsp")

    def default_entries(self):
        return [self.local_artifact("speaker-dsp", "opendot-speaker-dsp"), *super().default_entries()]


FIXTURES = {
    "observer": ObserverFixture,
    "ota": OtaFixture,
    "improv": ImprovFixture,
    "datastore": DatastoreFixture,
    "ul9-ring": Ul9RingFixture,
    "ul9-button": Ul9ButtonFixture,
    "satellite": SatelliteFixture,
}


class Base(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.base = pathlib.Path(self.temp.name)

    def fixture(self, profile="0", name=None):
        self.count = getattr(self, "count", 0) + 1
        directory = self.base / (name or f"f{self.count}")
        directory.mkdir()
        return FIXTURES.get(profile, Fixture)(directory, profile)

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
        self.refuse(self.fixture("0"), "profile must be one of", "2")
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
        for relative in ("NOTICE", "LICENSE-GPL", "docs/COPYING.md", "src/license.txt", "ACKNOWLEDGEMENTS.md", "Acknowledgments.txt"):
            fixture = self.fixture()
            path = fixture.crate("aead", "0.6.1") / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("another text\n")
            self.refuse(fixture, "aead 0.6.1 notice files")

    def test_dalek_acknowledgements_are_in_both_profiles(self):
        for profile in ("0", "1"):
            fixture = self.fixture(profile)
            path = fixture.crate("curve25519-dalek", "5.1.0") / "ACKNOWLEDGEMENTS.md"
            self.assertIn(path.read_text().strip(), fixture.generate())
            path.unlink()
            self.refuse(fixture, "curve25519-dalek 5.1.0 notice files")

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


def section(text, name):
    start = text.index(f"Package: {name}\n")
    end = text.find(notices.RULE, start)
    return text[start : end if end >= 0 else len(text)]


def attribution(text, name):
    body = section(text, name).split(f"Source copyright lines\n{notices.THIN}\n", 1)[1]
    return body.split(f"\n{notices.THIN}\n", 1)[0].rstrip("\n").split("\n")


class Attribution(Base):
    def test_every_reviewed_marker_is_required_and_present_in_the_fixture(self):
        text = self.fixture("1").generate()
        for key, expected in notices.SOURCES.items():
            lines = attribution(text, key.split(" ")[0])
            for line in expected["lines"]:
                self.assertIn(line, lines)

    def test_vendor_holders_are_listed_with_the_package_wide_licence(self):
        text = self.fixture("1").generate()
        ring = section(text, "ring")
        self.assertLess(ring.index("File: third_party/fiat/LICENSE"), ring.index("Source copyright lines"))
        lines = attribution(text, "ring")
        for expected in (
            "Copyright (c) 2015 CloudFlare, Inc.",
            "Copyright (c) 2020, CloudFlare Ltd.",
            "Copyright (c) 2022, ARM Inc.",
            "Copyright (c) 2014, Intel Corporation. All Rights Reserved.",
            "Copyright (c) 2014, Intel Corporation.",
            "Copyright 2016 David Judd.",
            "Copyright 2020 The BoringSSL Authors",
            "Portions Copyright (c) 2016, Google Inc.",
            "Copyright 2014-2016 The OpenSSL Project Authors. All Rights Reserved.",
            "Copyright 2007-2016 The OpenSSL Project Authors. All Rights Reserved.",
            "Copyright 2009-2016 The OpenSSL Project Authors. All Rights Reserved.",
        ):
            self.assertIn(expected, lines)
        self.assertIn("Copyright 2022 Rafael Fern\u00e1ndez L\u00f3pez.", attribution(text, "rustls-webpki"))
        self.assertEqual(attribution(text, "untrusted"), ["Copyright 2015-2019 Brian Smith.", "Copyright 2015-2021 Brian Smith.", "Copyright 2020 Brian Smith."])

    def test_lines_are_distinct_and_sorted(self):
        fixture = self.fixture("1")
        extra = fixture.crate("ring", "0.17.14") / "src" / "again.rs"
        extra.write_text("// Copyright 2016 David Judd.\n//   Copyright   2016   David   Judd.\n", encoding="utf-8")
        lines = attribution(fixture.generate(), "ring")
        self.assertEqual(lines, sorted(set(lines)))
        self.assertEqual(lines.count("Copyright 2016 David Judd."), 1)

    def test_creation_order_does_not_change_the_output(self):
        holders = (("src/zz.rs", "Zed"), ("src/aa.rs", "Ann"), ("crypto/mm.c", "Max"))
        outputs = []
        for name, order in (("one", holders), ("two", holders[::-1])):
            fixture = self.fixture("1", name)
            for relative, holder in order:
                path = fixture.crate("ring", "0.17.14") / relative
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(f"// Copyright 2024 {holder}.\n")
            outputs.append(fixture.generate())
        self.assertEqual(outputs[0], outputs[1])
        lines = attribution(outputs[0], "ring")
        self.assertLess(lines.index("Copyright 2024 Ann."), lines.index("Copyright 2024 Max."))
        self.assertLess(lines.index("Copyright 2024 Max."), lines.index("Copyright 2024 Zed."))

    def test_the_first_profile_does_not_scan_or_list_anything(self):
        text = self.fixture("0").generate()
        self.assertNotIn("Source copyright lines", text)
        self.assertNotIn("CloudFlare", text)

    def test_only_the_three_reviewed_packages_are_scanned(self):
        fixture = self.fixture("1")
        path = fixture.crate("libc", "0.2.191") / "src" / "x.rs"
        path.write_text("// Copyright 2099 Somebody Else.\n")
        text = fixture.generate()
        self.assertNotIn("Somebody Else", text)
        self.assertEqual(text.count("Source copyright lines"), 3)

    def test_the_licence_files_are_not_scanned_again(self):
        fixture = self.fixture("1")
        path = fixture.crate("untrusted", "0.9.0") / "LICENSE.txt"
        path.write_text("// Copyright 2099 Notice Holder.\n// Permission to use.\n")
        text = fixture.generate()
        self.assertIn("Copyright 2099 Notice Holder.", section(text, "untrusted"))
        self.assertNotIn("Copyright 2099 Notice Holder.", attribution(text, "untrusted"))

    def test_comment_leaders_and_trailing_markers_are_removed(self):
        fixture = self.fixture("1")
        crate = fixture.crate("untrusted", "0.9.0")
        (crate / "src" / "a.rs").write_text("/// Copyright 2001 Triple.\n//! Copyright 2002 Bang.\n")
        (crate / "src" / "b.rs").write_text("  /* Copyright 2003 Block. */\n /** Copyright 2004 Doc.\n  * Copyright 2005 Star.\n  **/\n")
        (crate / "src" / "c.rs").write_text("\t#  Copyright (C) 2006 Upper.\n;; Copyright (c) 2007 Semi.\n@\tCopyright 2008 At.\n")
        lines = attribution(fixture.generate(), "untrusted")
        for expected in (
            "Copyright 2001 Triple.",
            "Copyright 2002 Bang.",
            "Copyright 2003 Block.",
            "Copyright 2004 Doc.",
            "Copyright 2005 Star.",
            "Copyright (C) 2006 Upper.",
            "Copyright (c) 2007 Semi.",
            "Copyright 2008 At.",
        ):
            self.assertIn(expected, lines)

    def test_code_prose_and_authorship_lines_are_not_pulled(self):
        fixture = self.fixture("1")
        crate = fixture.crate("untrusted", "0.9.0")
        (crate / "src" / "a.rs").write_text(
            "let x = 1; // Copyright 2099 Trailing.\n"
            'let s = "Copyright 2098 String";\n'
            "// copyright notice and this permission notice appear in all copies.\n"
            "// THE COPYRIGHT HOLDERS BE LIABLE.\n"
            "// Written by Andy Polyakov <appro@openssl.org> for the OpenSSL\n"
            "// Originally written by Shay Gueron\n"
        )
        text = fixture.generate()
        self.assertEqual(len(attribution(text, "untrusted")), 3)
        for fragment in ("Trailing", "String", "Polyakov", "Gueron", "appro@"):
            self.assertNotIn(fragment, text)
        self.assertNotIn("let x", text)

    def test_the_output_has_no_paths_for_the_lines(self):
        fixture = self.fixture("1")
        text = fixture.generate()
        for fragment in (str(self.base), "crypto/asm", "p256-x86_64-asm", "pregenerated", "src/aead"):
            self.assertNotIn(fragment, text)

    def test_unicode_is_kept_and_not_normalised(self):
        fixture = self.fixture("1")
        crate = fixture.crate("rustls-webpki", "0.103.17")
        composed = "Copyright 2024 Ren\u00e9 \u0160ebesta."
        decomposed = "Copyright 2024 Rene\u0301 S\u030cebesta."
        (crate / "src" / "u.rs").write_text(f"// {composed}\n// {decomposed}\n", encoding="utf-8")
        lines = attribution(fixture.generate(), "rustls-webpki")
        self.assertIn(composed, lines)
        self.assertIn(decomposed, lines)
        self.assertEqual(lines, sorted(lines))

    def test_an_unrecognised_copyright_line_is_refused(self):
        for line in ("Copyright Brian Smith", "Copyright (c) Google Inc.", "Portions Copyright Someone", "Copyright [yyyy] [owner]"):
            fixture = self.fixture("1")
            (fixture.crate("untrusted", "0.9.0") / "src" / "x.rs").write_text(f"// {line}\n")
            self.refuse(fixture, "unrecognised copyright line")

    def test_a_control_character_or_a_long_line_is_refused(self):
        for tail in ("\x01 x", "x" * notices.MAX_LINE):
            fixture = self.fixture("1")
            (fixture.crate("untrusted", "0.9.0") / "src" / "x.rs").write_text(f"// Copyright 2020 {tail}\n")
            self.refuse(fixture, "unusable copyright line")

    def test_a_reviewed_copyright_line_that_disappears_is_refused(self):
        for key, expected in notices.SOURCES.items():
            for line in expected["lines"]:
                fixture = self.fixture("1")
                name, version = key.split(" ")
                crate = fixture.crate(name, version)
                for path in crate.rglob("*"):
                    if path.is_file() and path.suffix in notices.SOURCE_SUFFIXES:
                        text = path.read_text(encoding="utf-8")
                        path.write_text("\n".join(l for l in text.split("\n") if line not in l), encoding="utf-8")
                self.refuse(fixture, "lacks the reviewed copyright lines")

    def test_named_vendors_are_each_required(self):
        for relative in (
            "crypto/asm/p256-x86_64-asm.pl",
            "crypto/asm/chacha20_poly1305_armv8.pl",
            "crypto/asm/aesv8-gcm-armv8.pl",
            "src/polyfill/mod.rs",
        ):
            fixture = self.fixture("1")
            (fixture.crate("ring", "0.17.14") / relative).write_text("// nothing\n")
            self.refuse(fixture, "lacks the reviewed copyright lines")

    def test_a_symlinked_source_file_is_refused(self):
        fixture = self.fixture("1")
        path = fixture.crate("ring", "0.17.14") / "src" / "aead" / "chacha.rs"
        target = fixture.base / "elsewhere.rs"
        target.write_text("// Copyright 2016 Brian Smith.\n")
        path.unlink()
        os.symlink(target, path)
        self.refuse(fixture, "symlink")

    def test_a_symlinked_source_directory_is_refused(self):
        fixture = self.fixture("1")
        crate = fixture.crate("untrusted", "0.9.0")
        real = fixture.base / "real-mk"
        shutil.move(crate / "mk", real)
        os.symlink(real, crate / "mk")
        self.refuse(fixture, "symlink")

    def test_a_source_that_is_not_a_regular_file_is_refused(self):
        fixture = self.fixture("1")
        os.mkfifo(fixture.crate("untrusted", "0.9.0") / "src" / "pipe.rs")
        self.refuse(fixture, "not a regular file")

    def test_a_source_that_is_not_utf8_or_holds_nul_is_refused(self):
        fixture = self.fixture("1")
        path = fixture.crate("untrusted", "0.9.0") / "src" / "bad.rs"
        path.write_bytes(b"// Copyright 2020 \xff\xfe\n")
        self.refuse(fixture, "not UTF-8")
        path.write_bytes(b"// Copyright 2020 A\x00B\n")
        self.refuse(fixture, "NUL")

    def test_an_oversized_source_is_refused(self):
        fixture = self.fixture("1")
        (fixture.crate("untrusted", "0.9.0") / "src" / "big.rs").write_bytes(b"a" * (notices.MAX_SOURCE + 1))
        self.refuse(fixture, "larger than")

    def test_an_empty_source_and_other_suffixes_are_ignored(self):
        fixture = self.fixture("1")
        crate = fixture.crate("untrusted", "0.9.0")
        (crate / "src" / "empty.rs").write_bytes(b"")
        (crate / "README.md").write_text("// Copyright 2099 Readme.\n")
        (crate / "blob.bin").write_bytes(b"\xff\x00")
        text = fixture.generate()
        self.assertNotIn("Readme", text)

    def test_missing_mit_terms_are_refused(self):
        fixture = self.fixture("1")
        (fixture.crate("ring", "0.17.14") / "src" / "polyfill" / "slice.rs").write_text("// Copyright 2024 Nobody.\n")
        self.refuse(fixture, r"lacks the reviewed terms in \['src/polyfill/slice.rs'\]")

    def test_mit_terms_that_the_package_does_not_carry_are_added(self):
        text = self.fixture("1").generate()
        ring = section(text, "ring")
        self.assertIn(f"{notices.THIN}\nSource terms: src/polyfill/slice.rs\n{notices.THIN}\n{MIT_TERMS}", ring)
        self.assertNotIn("//", ring.split("Source terms:")[1])
        self.assertLess(ring.index("Source copyright lines"), ring.index("Source terms:"))

    def test_mit_terms_that_a_licence_file_already_holds_are_not_repeated(self):
        fixture = self.fixture("1")
        (fixture.crate("ring", "0.17.14") / "src" / "polyfill" / "once_cell" / "LICENSE-MIT").write_text(MIT_TERMS.replace("\n", "\r\n") + "\n")
        text = fixture.generate()
        self.assertNotIn("Source terms:", text)
        self.assertEqual(section(text, "ring").count("Permission is hereby granted, free of charge"), 1)

    def test_mit_terms_with_a_holder_are_added_even_when_a_licence_file_has_the_text(self):
        fixture = self.fixture("1")
        (fixture.crate("ring", "0.17.14") / "src" / "polyfill" / "once_cell" / "LICENSE-MIT").write_text(MIT_TERMS + "\n")
        path = fixture.crate("ring", "0.17.14") / "src" / "polyfill" / "slice.rs"
        path.write_text("// Copyright 2018 Example Holder.\n" + SLASHED_MIT)
        ring = section(fixture.generate(), "ring")
        self.assertIn("Source terms: src/polyfill/slice.rs", ring)
        self.assertIn("Copyright 2018 Example Holder.\nPermission is hereby granted", ring)
        self.assertIn("Copyright 2018 Example Holder.", attribution(fixture.generate(), "ring"))

    def test_an_incomplete_mit_grant_is_refused(self):
        fixture = self.fixture("1")
        path = fixture.crate("ring", "0.17.14") / "src" / "polyfill" / "slice.rs"
        path.write_text("// Permission is hereby granted, free of charge, to any\n// person.\n")
        self.refuse(fixture, "not a complete MIT grant")

    def test_two_files_with_the_same_terms_are_listed_once(self):
        fixture = self.fixture("1")
        other = fixture.crate("ring", "0.17.14") / "src" / "polyfill" / "other.rs"
        other.write_text(SLASHED_MIT)
        ring = section(fixture.generate(), "ring")
        self.assertEqual(ring.count("Permission is hereby granted, free of charge"), 1)
        self.assertIn("Source terms: src/polyfill/other.rs, src/polyfill/slice.rs", ring)


class Ota(Base):
    def test_the_three_binaries_share_one_notice(self):
        text = self.fixture("ota").generate()
        self.assertTrue(text.startswith("OpenDot OTA third-party notices, profile ota\n18 crates.io packages\n"))

    def binaries(self, fixture):
        return [e for e in fixture.entries if e.get("target", {}).get("kind") == ["bin"]]

    def test_a_missing_or_extra_binary_is_refused(self):
        fixture = self.fixture("ota")
        fixture.entries.remove(self.binaries(fixture)[0])
        self.refuse(fixture, "not exactly")
        fixture = self.fixture("ota")
        fixture.entries.insert(-1, fixture.binary("opendot-boot-reach"))
        self.refuse(fixture, "not exactly")

    def test_the_laboratory_feature_is_refused(self):
        for index in range(3):
            fixture = self.fixture("ota")
            self.binaries(fixture)[index]["features"] = ["install", "lab-install"]
            self.refuse(fixture, "are not")

    def test_a_build_for_the_host_is_refused(self):
        fixture = self.fixture("ota")
        binary = self.binaries(fixture)[1]
        binary["executable"] = "/out/release/" + binary["target"]["name"]
        self.refuse(fixture, "is not a aarch64-unknown-linux-musl release build")


class Observer(Base):
    def test_every_reviewed_notice_is_rendered(self):
        text = self.fixture("observer").generate()
        self.assertTrue(text.startswith("OpenDot boot observer third-party notices, profile observer\n18 crates.io packages\n"))
        for key, files in notices.OBSERVER.items():
            name, version = split(key)
            body = section(text, name)
            self.assertIn(f"Version: {version}\n", body)
            self.assertIn(f"Checksum: {checksum_of(name, version)}", body)
            for relative in files:
                self.assertIn(f"Notice of {name} {version} from {relative}", body)
        self.assertEqual(text.count("\nFile: "), sum(len(files) for files in notices.OBSERVER.values()))
        self.assertNotIn(str(self.base), text)

    def test_the_agent_headers_are_unchanged(self):
        for profile, count in (("0", 25), ("1", 36)):
            text = self.fixture(profile).generate()
            self.assertTrue(text.startswith(f"OpenDot agent third-party notices, profile {profile}\n{count} crates.io packages\n"))

    def test_agent_and_observer_logs_are_not_interchangeable(self):
        for profile in ("0", "1"):
            self.refuse(self.fixture("observer"), "exactly one opendot-agent executable|cannot read Cargo.lock", profile)
            self.refuse(self.fixture(profile), "cannot read bootctl-ubi/Cargo.lock", "observer")
            fixture = self.fixture(profile)
            with self.assertRaisesRegex(notices.Failure, "exactly one opendot-boot-observe executable"):
                notices.collect(fixture.entries, "observer")
            with self.assertRaisesRegex(notices.Failure, "exactly one opendot-agent executable"):
                notices.collect(self.fixture("observer").entries, profile)

    def test_only_the_observer_lock_is_used(self):
        fixture = self.fixture("observer")
        (fixture.root / "Cargo.lock").write_text("not toml [")
        fixture.generate()
        del fixture.lock_entries[("signature", "3.0.0")]
        shutil.copy(fixture.lock_path, fixture.root / "Cargo.lock")
        self.refuse(fixture, "signature 3.0.0 has no checksum")
        fixture.lock_path.unlink()
        with self.assertRaisesRegex(notices.Failure, "cannot read bootctl-ubi/Cargo.lock"):
            notices.generate("observer", fixture.log(), fixture.root)

    def test_a_vendored_checksum_that_differs_is_refused(self):
        fixture = self.fixture("observer")
        fixture.lock_entries[("ed25519", "3.0.0")] = "0" * 64
        self.refuse(fixture, "ed25519 3.0.0 checksum differs")

    def test_the_features_must_be_exact(self):
        for features in ([], ["default"], ["cannoli-read-only", "extra"], ["cannoli-read-only"] * 2, None):
            fixture = self.fixture("observer")
            fixture.bin_entry()["features"] = features
            self.refuse(fixture, "features")

    def test_the_binary_must_be_exact(self):
        fixture = self.fixture("observer")
        fixture.bin_entry()["target"]["name"] = "other"
        self.refuse(fixture, "binary target is not opendot-boot-observe")
        for executable in (None, "/out/release/other"):
            fixture = self.fixture("observer")
            next(e for e in fixture.entries if e.get("target", {}).get("kind") == ["bin"])["executable"] = executable
            self.refuse(fixture, "no opendot-boot-observe executable")

    def test_exactly_one_binary_is_required(self):
        fixture = self.fixture("observer")
        fixture.entries.insert(0, dict(fixture.bin_entry()))
        self.refuse(fixture, "exactly one opendot-boot-observe executable")
        fixture = self.fixture("observer")
        fixture.entries.remove(fixture.bin_entry())
        self.refuse(fixture, "exactly one opendot-boot-observe executable")

    def test_local_packages_must_come_from_this_repository(self):
        for directory, name in (("bootctl", "opendot-bootctl"), ("bootctl-ubi", "opendot-bootctl-ubi")):
            for field in ("package_id", "manifest_path"):
                fixture = self.fixture("observer")
                for entry in fixture.entries:
                    if f"#{name}@" in entry.get("package_id", ""):
                        entry[field] = entry[field].replace(str(fixture.root), "/elsewhere")
                self.refuse(fixture, f"local package {name} is not built from .*/{directory}$")

    def test_the_local_package_set_must_be_exact(self):
        fixture = self.fixture("observer")
        fixture.entries.insert(0, fixture.local_artifact("peripherals", "peripherals"))
        self.refuse(fixture, "local packages")
        fixture = self.fixture("observer")
        fixture.entries = [e for e in fixture.entries if "#opendot-bootctl@" not in e.get("package_id", "")]
        self.refuse(fixture, "local packages")
        fixture = self.fixture("observer")
        duplicate = fixture.local_artifact("bootctl", "opendot-bootctl")
        duplicate["package_id"] = duplicate["package_id"].replace("@0.1.0", "@0.2.0")
        fixture.entries.insert(0, duplicate)
        self.refuse(fixture, "built twice")

    def test_a_local_version_outside_the_lock_is_refused(self):
        fixture = self.fixture("observer")
        for entry in fixture.entries:
            if "#opendot-bootctl@" in entry.get("package_id", ""):
                entry["package_id"] = entry["package_id"].replace("@0.1.0", "@0.2.0")
        self.refuse(fixture, "not a local package of Cargo.lock")

    def test_a_repository_path_that_cargo_percent_encodes_is_accepted(self):
        fixture = self.fixture("observer", "with space")
        for entry in fixture.entries:
            if entry.get("package_id", "").startswith("path+file://"):
                entry["package_id"] = entry["package_id"].replace(" ", "%20")
        fixture.generate()

    def test_the_third_party_set_must_be_exact(self):
        for key in notices.OBSERVER:
            fixture = self.fixture("observer")
            fixture.drop(key)
            self.refuse(fixture, "differs from profile observer: missing")
        fixture = self.fixture("observer")
        fixture.make_crate("snow", "0.10.3", notices.DUAL)
        fixture.lock_entries[("snow", "0.10.3")] = checksum_of("snow", "0.10.3")
        fixture.entries.insert(0, fixture.artifact(f"{REGISTRY}#snow@0.10.3", str(fixture.crate("snow", "0.10.3") / "Cargo.toml")))
        self.refuse(fixture, r"extra \[\('snow', '0.10.3'\)\]")

    def test_the_notice_files_must_be_exact(self):
        for key, files in notices.OBSERVER.items():
            name, version = split(key)
            fixture = self.fixture("observer")
            (fixture.crate(name, version) / files[0]).unlink()
            self.refuse(fixture, f"{name} {version} notice files")
            fixture = self.fixture("observer")
            (fixture.crate(name, version) / "NOTICE").write_text("x\n")
            self.refuse(fixture, f"{name} {version} notice files")


class Improv(Base):
    def test_every_reviewed_notice_is_rendered(self):
        text = self.fixture("improv").generate()
        self.assertTrue(text.startswith("OpenDot Improv third-party notices, profile improv\n15 crates.io packages\n"))
        for key, files in notices.IMPROV.items():
            name, version = split(key)
            body = section(text, name)
            self.assertIn(f"Version: {version}\n", body)
            self.assertIn(f"Checksum: {checksum_of(name, version)}", body)
            for relative in files:
                self.assertIn(f"Notice of {name} {version} from {relative}", body)
        self.assertEqual(text.count("\nFile: "), sum(len(files) for files in notices.IMPROV.values()))
        self.assertNotIn(str(self.base), text)

    def test_the_reviewed_notices_match_the_agent_profiles(self):
        reviewed = {**notices.BASE, **notices.HTTPS}
        for key, files in notices.IMPROV.items():
            self.assertEqual(files, reviewed[key])

    def test_ring_and_untrusted_source_attribution_is_carried(self):
        text = self.fixture("improv").generate()
        self.assertEqual(text.count("Source copyright lines"), 2)
        for key in ("ring 0.17.14", "untrusted 0.9.0"):
            lines = attribution(text, key.split(" ")[0])
            for line in notices.SOURCES[key]["lines"]:
                self.assertIn(line, lines)
        self.assertIn("Source terms: src/polyfill/slice.rs", section(text, "ring"))

    def test_logs_of_other_profiles_are_not_interchangeable(self):
        for profile in ("0", "1", "observer"):
            self.refuse(self.fixture("improv"), "exactly one|cannot read", profile)
            other = self.fixture(profile)
            with self.assertRaisesRegex(notices.Failure, "exactly one opendot-improv executable"):
                notices.collect(other.entries, "improv")

    def test_only_the_workspace_lock_is_used(self):
        fixture = self.fixture("improv")
        del fixture.lock_entries[("ring", "0.17.14")]
        self.refuse(fixture, "ring 0.17.14 has no checksum")
        fixture = self.fixture("improv")
        fixture.write_lock()
        fixture.lock_path.unlink()
        with self.assertRaisesRegex(notices.Failure, "cannot read Cargo.lock"):
            notices.generate("improv", fixture.log(), fixture.root)

    def test_the_features_must_be_exact(self):
        for features in ([], ["improv-read"], ["improv-store"], ["improv-store", "improv-read"], IMPROV_FEATURES + ["default"], None):
            fixture = self.fixture("improv")
            fixture.bin_entry()["features"] = features
            self.refuse(fixture, "features")

    def test_the_binary_must_be_exact(self):
        fixture = self.fixture("improv")
        fixture.bin_entry()["target"]["name"] = "opendot-peripherals"
        self.refuse(fixture, "binary target is not opendot-improv")
        for executable in (None, "/out/aarch64-unknown-linux-musl/release/opendot-peripherals"):
            fixture = self.fixture("improv")
            next(e for e in fixture.entries if e.get("target", {}).get("kind") == ["bin"])["executable"] = executable
            self.refuse(fixture, "no opendot-improv executable")

    def test_the_target_and_release_profile_must_be_exact(self):
        for executable in (
            "/out/x86_64-unknown-linux-gnu/release/opendot-improv",
            "/out/aarch64-unknown-linux-gnu/release/opendot-improv",
            "/out/aarch64-unknown-linux-musl/debug/opendot-improv",
            "/out/release/opendot-improv",
            "opendot-improv",
        ):
            fixture = self.fixture("improv")
            fixture.bin_entry()["executable"] = executable
            self.refuse(fixture, "not a aarch64-unknown-linux-musl release build")

    def test_exactly_one_binary_is_required(self):
        fixture = self.fixture("improv")
        fixture.entries.insert(0, dict(fixture.bin_entry()))
        self.refuse(fixture, "exactly one opendot-improv executable")
        fixture = self.fixture("improv")
        fixture.entries.remove(fixture.bin_entry())
        self.refuse(fixture, "exactly one opendot-improv executable")

    def test_the_peripherals_package_must_come_from_this_repository(self):
        for field in ("package_id", "manifest_path"):
            fixture = self.fixture("improv")
            for entry in fixture.entries:
                if "#opendot-peripherals@" in entry.get("package_id", ""):
                    entry[field] = entry[field].replace(str(fixture.root), "/elsewhere")
            self.refuse(fixture, "local package opendot-peripherals is not built from .*/peripherals$")

    def test_the_local_package_set_must_be_exact(self):
        fixture = self.fixture("improv")
        fixture.entries.insert(0, fixture.local_artifact("agent", "opendot-agent"))
        self.refuse(fixture, "local package opendot-agent")
        fixture = self.fixture("improv")
        duplicate = fixture.local_artifact("peripherals", "opendot-peripherals")
        duplicate["package_id"] = duplicate["package_id"].replace("@0.1.0", "@0.2.0")
        fixture.entries.insert(0, duplicate)
        self.refuse(fixture, "built twice")

    def test_a_local_version_outside_the_lock_is_refused(self):
        fixture = self.fixture("improv")
        for entry in fixture.entries:
            if "#opendot-peripherals@" in entry.get("package_id", ""):
                entry["package_id"] = entry["package_id"].replace("@0.1.0", "@0.2.0")
        self.refuse(fixture, "not a local package of Cargo.lock")

    def test_the_third_party_set_must_be_exact(self):
        for key in notices.IMPROV:
            fixture = self.fixture("improv")
            fixture.drop(key)
            self.refuse(fixture, "differs from profile improv: missing")
        for name, version in (("rustls", "0.23.49"), ("libc", "0.2.192")):
            fixture = self.fixture("improv")
            fixture.make_crate(name, version, notices.DUAL)
            fixture.lock_entries[(name, version)] = checksum_of(name, version)
            fixture.entries.insert(0, fixture.artifact(f"{REGISTRY}#{name}@{version}", str(fixture.crate(name, version) / "Cargo.toml")))
            self.refuse(fixture, rf"extra \[\('{name}', '{version}'\)\]")

    def test_the_notice_files_must_be_exact(self):
        for key, files in notices.IMPROV.items():
            name, version = split(key)
            fixture = self.fixture("improv")
            (fixture.crate(name, version) / files[0]).unlink()
            self.refuse(fixture, f"{name} {version} notice files")
            fixture = self.fixture("improv")
            (fixture.crate(name, version) / "NOTICE").write_text("x\n")
            self.refuse(fixture, f"{name} {version} notice files")


class Datastore(Base):
    def test_only_libc_is_rendered(self):
        text = self.fixture("datastore").generate()
        self.assertTrue(text.startswith("OpenDot data store third-party notices, profile datastore\n1 crates.io packages\n"))
        self.assertEqual(list(notices.DATASTORE), ["libc 0.2.191"])
        body = section(text, "libc")
        self.assertIn(f"Checksum: {checksum_of('libc', '0.2.191')}", body)
        for relative in notices.DUAL:
            self.assertIn(f"Notice of libc 0.2.191 from {relative}", body)
        self.assertEqual(text.count("\nFile: "), 2)
        self.assertNotIn("Source copyright lines", text)
        self.assertNotIn(str(self.base), text)

    def test_the_reviewed_notices_match_the_agent_profiles(self):
        self.assertEqual(notices.DATASTORE["libc 0.2.191"], notices.BASE["libc 0.2.191"])

    def test_logs_of_other_profiles_are_not_interchangeable(self):
        for profile in ("0", "1", "observer", "improv"):
            self.refuse(self.fixture("datastore"), "exactly one|cannot read", profile)
            other = self.fixture(profile)
            with self.assertRaisesRegex(notices.Failure, "exactly one opendot-data-save executable"):
                notices.collect(other.entries, "datastore")

    def test_the_features_must_be_empty(self):
        for features in (["default"], ["improv-store"], None):
            fixture = self.fixture("datastore")
            fixture.bin_entry()["features"] = features
            self.refuse(fixture, "features")

    def test_the_binary_must_be_exact(self):
        fixture = self.fixture("datastore")
        fixture.bin_entry()["target"]["name"] = "opendot-datastore"
        self.refuse(fixture, "binary target is not opendot-data-save")
        for executable in (None, "/out/aarch64-unknown-linux-musl/release/opendot-datastore"):
            fixture = self.fixture("datastore")
            fixture.bin_entry()["executable"] = executable
            self.refuse(fixture, "exactly one opendot-data-save executable|no opendot-data-save executable")

    def test_the_target_and_release_profile_must_be_exact(self):
        for executable in (
            "/out/x86_64-unknown-linux-gnu/release/opendot-data-save",
            "/out/aarch64-unknown-linux-musl/debug/opendot-data-save",
            "/out/release/opendot-data-save",
            "opendot-data-save",
        ):
            fixture = self.fixture("datastore")
            fixture.bin_entry()["executable"] = executable
            self.refuse(fixture, "not a aarch64-unknown-linux-musl release build")

    def test_the_package_must_come_from_this_repository(self):
        for field in ("package_id", "manifest_path"):
            fixture = self.fixture("datastore")
            for entry in fixture.entries:
                if "#opendot-datastore@" in entry.get("package_id", ""):
                    entry[field] = entry[field].replace(str(fixture.root), "/elsewhere")
            self.refuse(fixture, "local package opendot-datastore is not built from .*/datastore$")

    def test_the_third_party_set_must_be_exact(self):
        fixture = self.fixture("datastore")
        fixture.drop("libc 0.2.191")
        self.refuse(fixture, "differs from profile datastore: missing")
        for name, version in (("libc", "0.2.192"), ("sha2", "0.11.3")):
            fixture = self.fixture("datastore")
            fixture.make_crate(name, version, notices.DUAL)
            fixture.lock_entries[(name, version)] = checksum_of(name, version)
            fixture.entries.insert(0, fixture.artifact(f"{REGISTRY}#{name}@{version}", str(fixture.crate(name, version) / "Cargo.toml")))
            self.refuse(fixture, rf"extra \[\('{name}', '{version}'\)\]")

    def test_the_notice_files_must_be_exact(self):
        fixture = self.fixture("datastore")
        (fixture.crate("libc", "0.2.191") / "LICENSE-MIT").unlink()
        self.refuse(fixture, "libc 0.2.191 notice files")
        fixture = self.fixture("datastore")
        (fixture.crate("libc", "0.2.191") / "NOTICE").write_text("x\n")
        self.refuse(fixture, "libc 0.2.191 notice files")


class Ul9Ring(Base):
    def test_includes_reviewed_notices_without_model_files(self):
        fixture = self.fixture("ul9-ring")
        (fixture.root / "wake-word/model.bin").write_bytes(b"model payload")
        text = fixture.generate()
        self.assertIn("31 crates.io packages", text)
        self.assertIn("\nPackage: ring\nVersion: 0.17.14\n", text)
        for relative in ("NOTICE", "LICENSES/Apache-2.0.txt", "LICENSES/BSD-3-Clause.txt"):
            path = fixture.root / "wake-word" / relative
            self.assertIn(f"File: wake-word/{relative}", text)
            self.assertIn(path.read_text().strip(), text)
        self.assertNotIn("model payload", text)
        self.assertNotIn("model.bin", text)

    def test_rejects_a_different_package_graph(self):
        fixture = self.fixture("ul9-ring")
        fixture.drop("ring 0.17.14")
        self.refuse(fixture, "differs from profile ul9-ring: missing")
        self.refuse(self.fixture("ul9-ring"), "local packages", "0")
        other = self.fixture("1")
        other.bin_entry()["target"]["name"] = "opendot-agent"
        self.refuse(other, "features", "ul9-ring")

    def test_rejects_wrong_features_and_target(self):
        fixture = self.fixture("ul9-ring")
        fixture.bin_entry()["features"] = ["ul9-ring"]
        self.refuse(fixture, "features")
        fixture = self.fixture("ul9-ring")
        fixture.bin_entry()["features"] = ["ul9-improv", "ul9-input", "ul9-ring"]
        self.refuse(fixture, "features")
        fixture = self.fixture("ul9-ring")
        fixture.bin_entry()["executable"] = "/out/aarch64-unknown-linux-gnu/release/opendot-agent"
        self.refuse(fixture, "not a aarch64-unknown-linux-musl release build")

    def test_rejects_wrong_local_paths_and_versions(self):
        fixture = self.fixture("ul9-ring")
        micprobe = next(entry for entry in fixture.entries if "#micprobe@" in entry.get("package_id", ""))
        micprobe["manifest_path"] = str(fixture.root / "micprobe/Cargo.toml")
        self.refuse(fixture, "local package micprobe is not built from")
        fixture = self.fixture("ul9-ring")
        binary = fixture.bin_entry()
        binary["package_id"] = binary["package_id"].replace("@0.1.0", "@0.2.0")
        fixture.lock_extra = '\n[[package]]\nname = "opendot-agent"\nversion = "0.2.0"\n'
        self.refuse(fixture, "reviewed local version")

    def test_rejects_missing_changed_or_symlinked_notice_sources(self):
        for relative in ("NOTICE", "LICENSES/Apache-2.0.txt", "LICENSES/BSD-3-Clause.txt"):
            with self.subTest(relative=relative):
                fixture = self.fixture("ul9-ring")
                path = fixture.root / "wake-word" / relative
                backup = fixture.base / "original.txt"
                path.rename(backup)
                self.refuse(fixture, "cannot stat")
                path.write_bytes(backup.read_bytes() + b"\n")
                self.refuse(fixture, "differs from the reviewed text")
                path.unlink()
                path.symlink_to(backup)
                self.refuse(fixture, "symlink")

    def test_rejects_symlinked_notice_directories(self):
        for relative in ("wake-word", "wake-word/LICENSES"):
            fixture = self.fixture("ul9-ring")
            path = fixture.root / relative
            backup = fixture.base / "original"
            path.rename(backup)
            path.symlink_to(backup)
            self.refuse(fixture, "symlink")


class Ul9Button(Base):
    def test_lists_the_agent_packages_without_the_improv_writer(self):
        button = self.fixture("ul9-button").generate()
        ring = self.fixture("ul9-ring").generate()
        self.assertEqual(notices.PROFILES["ul9-button"], notices.PROFILES["0"])
        self.assertIn("25 crates.io packages", button)
        self.assertIn("31 crates.io packages", ring)
        for name in ("ring", "cc", "shlex", "untrusted", "find-msvc-tools"):
            self.assertNotIn(f"Package: {name}\n", button)
            self.assertIn(f"Package: {name}\n", ring)
        self.assertIn("File: wake-word/NOTICE", button)

    def test_rejects_the_improv_and_ring_features_and_the_ring_profile_on_a_button_log(self):
        self.refuse(self.fixture("ul9-ring"), "features", "ul9-button")
        self.refuse(self.fixture("ul9-button"), "features", "ul9-ring")
        for features in (
            ["ul9-improv", "ul9-input"],
            ["ul9-button", "ul9-improv", "ul9-input"],
            ["ul9-button", "ul9-improv", "ul9-input", "ul9-ring"],
            ["ul9-input"],
            ["ul9-button"],
            [],
        ):
            fixture = self.fixture("ul9-button")
            fixture.bin_entry()["features"] = features
            self.refuse(fixture, "features")

    def test_rejects_the_package_graph_of_the_improv_writer(self):
        fixture = self.fixture("ul9-button")
        ring = self.fixture("ul9-ring").registry_entries()
        fixture.entries.insert(0, next(entry for entry in ring if "#ring@" in entry["package_id"]))
        self.refuse(fixture, "differs from profile ul9-button: missing \\[\\], extra .*ring")

    def test_rejects_a_missing_package(self):
        fixture = self.fixture("ul9-button")
        fixture.drop("snow 0.10.3")
        self.refuse(fixture, "differs from profile ul9-button: missing")


class Satellite(Base):
    def test_lists_the_https_packages_and_the_wake_word_notices(self):
        satellite = self.fixture("satellite").generate()
        self.assertEqual(notices.PROFILES["satellite"], notices.PROFILES["1"])
        self.assertIn("36 crates.io packages", satellite)
        self.assertIn("profile satellite", satellite)
        for name in ("ring", "rustls", "rustls-webpki", "untrusted"):
            self.assertIn(f"Package: {name}\n", satellite)
        self.assertIn("File: wake-word/NOTICE", satellite)

    def test_rejects_other_feature_sets_and_other_profiles_logs(self):
        self.refuse(self.fixture("ul9-button"), "features", "satellite")
        self.refuse(self.fixture("satellite"), "features", "ul9-button")
        self.refuse(self.fixture("ul9-ring"), "features", "satellite")
        for features in (
            ["ul9-button", "ul9-input"],
            ["satellite", "ul9-button", "ul9-input"],
            [name for name in SATELLITE_FEATURES if name != "speaker-output"],
            [name for name in SATELLITE_FEATURES if name != "announce-https"],
            sorted([*SATELLITE_FEATURES, "simulated-output"]),
            [name for name in SATELLITE_FEATURES if name not in ("panel-ring", "satellite-ring")],
            sorted([*SATELLITE_FEATURES, "ul9-improv", "ul9-ring"]),
            [],
        ):
            fixture = self.fixture("satellite")
            fixture.bin_entry()["features"] = features
            self.refuse(fixture, "features")

    def test_rejects_the_package_graph_without_https(self):
        fixture = self.fixture("satellite")
        fixture.drop("rustls 0.23.49")
        self.refuse(fixture, "differs from profile satellite: missing .*rustls")

    def test_rejects_an_extra_package(self):
        fixture = self.fixture("satellite")
        extra = self.fixture("observer").registry_entries()
        fixture.entries.insert(0, next(entry for entry in extra if "#ed25519-dalek@" in entry["package_id"]))
        self.refuse(fixture, "differs from profile satellite: missing \\[\\], extra .*ed25519-dalek")

    def test_rejects_a_missing_package(self):
        fixture = self.fixture("satellite")
        fixture.drop("snow 0.10.3")
        self.refuse(fixture, "differs from profile satellite: missing")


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

    def test_the_command_supports_the_observer(self):
        fixture = self.fixture("observer")
        output = fixture.base / "NOTICES.txt"
        result = self.run_cli(fixture, "observer", str(fixture.log()), str(output))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(output.read_text(encoding="utf-8"), fixture.generate())

    def test_the_command_supports_improv(self):
        fixture = self.fixture("improv")
        output = fixture.base / "NOTICES.txt"
        result = self.run_cli(fixture, "improv", str(fixture.log()), str(output))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(output.read_text(encoding="utf-8"), fixture.generate())

    def test_the_command_supports_the_datastore(self):
        fixture = self.fixture("datastore")
        output = fixture.base / "NOTICES.txt"
        result = self.run_cli(fixture, "datastore", str(fixture.log()), str(output))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(output.read_text(encoding="utf-8"), fixture.generate())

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
