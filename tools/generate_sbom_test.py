import contextlib
import gzip
import hashlib
import importlib.util
import io
import json
import os
import pathlib
import re
import shutil
import subprocess
import tarfile
import tempfile
import unittest
import unittest.mock

spec = importlib.util.spec_from_file_location("generate_sbom", pathlib.Path(__file__).with_name("generate-sbom.py"))
sbom = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sbom)

REPO = pathlib.Path(__file__).resolve().parent.parent
EPOCH = "1700000000"
INDEX = "registry+https://github.com/rust-lang/crates.io-index"
SPDX_ID = re.compile(r"^SPDXRef-[A-Za-z0-9.-]+$")
SERIAL = re.compile(r"^urn:uuid:[0-9a-f]{8}-[0-9a-f]{4}-[1-5][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$")
PURL = re.compile(r"^pkg:[a-z]+/[A-Za-z0-9._~%/-]+(@[A-Za-z0-9._~%-]+)?(\?[^#\s]+)?(#\S+)?$")
STAMP = re.compile(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z$")
PURPOSES = {"APPLICATION", "FRAMEWORK", "LIBRARY", "CONTAINER", "OPERATING_SYSTEM", "DEVICE", "FIRMWARE", "SOURCE", "ARCHIVE", "FILE", "INSTALL", "OTHER"}
RELATIONS = {"DESCRIBES", "CONTAINS", "DEPENDS_ON", "BUILD_TOOL_OF", "TEST_DEPENDENCY_OF", "OPTIONAL_DEPENDENCY_OF", "PATCH_FOR"}
TYPES = {"application", "container", "data", "firmware", "library", "machine-learning-model", "operating-system", "file"}
SCOPES = {"required", "optional", "excluded"}
CRATES = {
    ("left", "1.0.0"): 'license = "MIT OR Apache-2.0"',
    ("right", "2.0.0"): 'license = "MIT/Apache-2.0"',
    ("only-test", "0.3.0"): 'license = "Unlicense"',
    ("odd", "0.1.0"): 'license-file = "LICENSE"',
}
TARGET = "aarch64-unknown-linux-musl"
VERSIONS = {"app": "0.1.0", "tool": "0.2.0", "probe": "0.1.0", **{name: version for name, version in CRATES}}
GRAPHS = {
    "Cargo.lock": {"app": ["left", "tool"], "left": ["right"], "right": [], "tool": ["odd"], "odd": []},
    "tools/probe/Cargo.lock": {"probe": ["left", "only-test"], "left": [], "only-test": []},
}
KERNEL_SHA = "ab" * 32
BUSYBOX_SHA = "1b" * 32
ZSTD_SHA = "2c" * 32
STAGE_SHA = "3d" * 32
MANIFEST = [
    ("busybox", "1.37.0", "GPL-2.0, bzip2-1.0.4", "LICENSE", "busybox-1.37.0.tar.bz2", "https://www.busybox.net/downloads", ""),
    ("alsa-utils", "1.2", "GPL-2.0", "COPYING", "alsa-utils-1.2.tar.bz2", "https://example.org/utils", "alsa-lib [LGPL-2.1+ (library), GPL-2.0+ (aserver)] linux [GPL-2.0]"),
    ("alsa-lib", "1.2", "LGPL-2.1+ (library), GPL-2.0+ (aserver)", "COPYING, aserver/COPYING", "alsa-lib-1.2.tar.bz2", "https://example.org/lib", ""),
    ("linux", "6.1.1", "GPL-2.0", "COPYING", "linux-6.1.1.tar.xz", "https://example.org", ""),
    ("blob", "7", "Vendor licence (binary)", "LICENCE", "blob.bin", "https://example.org/fw", ""),
    ("stage", "", "GPL-2.0-only", "", "stage.tar.gz", "/work/board/stage", "busybox [GPL-2.0, bzip2-1.0.4]"),
    ("zlib", "1.3", "Zlib", "LICENSE", "zlib-1.3.tar.gz", "https://example.org/zlib", ""),
    ("scripts", "", "unknown", "", "", "", ""),
]
HOST_MANIFEST = [
    ("buildroot", "2026.02.3", "GPL-2.0+", "COPYING", "not saved", "not saved", ""),
    ("zstd", "1.5.7", "BSD-3-Clause or GPL-2.0", "LICENSE, COPYING", "zstd-1.5.7.tar.gz", "https://example.org/zstd", "host-pkgconf [pkgconf license] host-zlib [Zlib]"),
    ("pkgconf", "2.3.0", "pkgconf license", "COPYING", "pkgconf-2.3.0.tar.xz", "https://example.org/pkgconf", ""),
    ("zlib", "1.3", "Zlib", "LICENSE", "zlib-1.3.tar.gz", "https://example.org/zlib", ""),
]
LEGAL_SUMS = [
    (BUSYBOX_SHA, "sources/busybox-1.37.0/busybox-1.37.0.tar.bz2"),
    (KERNEL_SHA, "sources/linux-6.1.1/linux-6.1.1.tar.xz"),
    (STAGE_SHA, "sources/stage/stage.tar.gz"),
    (ZSTD_SHA, "host-sources/zstd-1.5.7/zstd-1.5.7.tar.gz"),
]


def crate_archive(name, version):
    manifest = f'[package]\nname = "{name}"\nversion = "{version}"\n{CRATES[(name, version)]}\n'.encode()
    plain = io.BytesIO()
    with tarfile.open(fileobj=plain, mode="w") as bundle:
        member = tarfile.TarInfo(f"{name}-{version}/Cargo.toml")
        member.size = len(manifest)
        bundle.addfile(member, io.BytesIO(manifest))
    packed = io.BytesIO()
    with gzip.GzipFile(fileobj=packed, mode="wb", mtime=0) as stream:
        stream.write(plain.getvalue())
    return packed.getvalue()


def checksum(name, version):
    return hashlib.sha256(crate_archive(name, version)).hexdigest()


def metadata(graph, kinds=None, macros=()):
    members = [name for name in graph if (name, VERSIONS[name]) not in CRATES]
    return {
        "packages": [
            {
                "id": f"id {name}",
                "name": name,
                "version": VERSIONS[name],
                "source": None if name in members else INDEX,
                "targets": [{"kind": ["proc-macro" if name in macros else "lib"]}],
            }
            for name in graph
        ],
        "resolve": {
            "nodes": [
                {
                    "id": f"id {name}",
                    "deps": [{"pkg": f"id {other}", "dep_kinds": [{"kind": kind, "target": None} for kind in (kinds or {}).get((name, other), [None])]} for other in depends],
                }
                for name, depends in graph.items()
            ]
        },
        "workspace_members": [f"id {name}" for name in members],
    }


def resolved(root, relative, target, home):
    return metadata(GRAPHS[relative])


def package(name, version, depends=(), registry=True, digest=None, source=INDEX):
    lines = ["[[package]]", f'name = "{name}"', f'version = "{version}"']
    if registry:
        lines += [f'source = "{source}"', f'checksum = "{digest or checksum(name, version)}"']
    if depends:
        lines += ["dependencies = ["] + [f' "{other}",' for other in depends] + ["]"]
    return "\n".join(lines) + "\n"


def lock(*packages, version=4):
    return f"version = {version}\n\n" + "\n".join(packages)


def csv_rows(rows):
    header = '"PACKAGE","VERSION","LICENSE","LICENSE FILES","SOURCE ARCHIVE","SOURCE SITE","DEPENDENCIES WITH LICENSES"\n'
    return header + "".join(",".join(f'"{field}"' for field in row) + "\n" for row in rows)


def components():
    return {
        "project": {"name": "widget", "license": "MIT/Apache-2.0", "license_note": "Own code.", "namespace": "https://example.org/sbom/"},
        "rust_roles": {"probe": "test"},
        "rust_target": {"triple": TARGET, "evidence": [{"path": "build.sh", "line": "TARGET=" + TARGET}]},
        "components": [
            {
                "id": "kernel",
                "kind": "operating-system",
                "name": "linux",
                "version": "6.1.1",
                "buildroot": "linux",
                "license": "GPL-2.0-only WITH Linux-syscall-note",
                "archive": {"url": "https://example.org/linux-6.1.1.tar.xz", "sha256": KERNEL_SHA},
                "purl": "pkg:generic/linux@6.1.1",
                "configs": ["board/kernel.config"],
                "patches": ["board/patches"],
                "evidence": [{"path": "build.sh", "line": "KERNEL=6.1.1"}],
            },
            {
                "id": "drivers",
                "kind": "source",
                "name": "drivers",
                "role": "patch",
                "parent": "kernel",
                "license": "GPL-2.0",
                "vcs": {"url": "https://example.org/drivers.git", "commit": "c" * 40},
                "comment": "Vendored drivers.",
                "notices": ["board/NOTICE"],
                "evidence": [{"path": "docs/upstream.md", "text": "drivers at `" + "c" * 40 + "`"}],
            },
            {
                "id": "u-boot",
                "kind": "firmware",
                "name": "u-boot",
                "version": "2026.01",
                "license": "GPL-2.0+",
                "vcs": {"url": "https://example.org/u-boot.git", "commit": "d" * 40},
                "configs": ["boot/defconfig"],
                "evidence": [{"path": "build.sh", "line": "UBOOT=v2026.01"}],
            },
            {"id": "compiler", "kind": "application", "name": "rust", "version": "1.2.3", "role": "build", "license": "MIT OR Apache-2.0"},
            {"id": "blob", "kind": "firmware", "name": "blob", "version": "7", "buildroot": "blob", "license": "Vendor licence (binary)"},
            {
                "id": "model",
                "kind": "model",
                "name": "word",
                "version": "e" * 40,
                "license": "Apache-2.0",
                "archive": {"url": "https://example.org/word.tflite", "sha256": "ef" * 32},
            },
        ],
    }


def write(root, relative, text):
    path = pathlib.Path(root, relative)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(text if isinstance(text, bytes) else text.encode())


def tree(root, reverse=False):
    files = {
        "Cargo.lock": lock(
            package("app", "0.1.0", ["left", "tool"], registry=False),
            package("left", "1.0.0", ["right"]),
            package("right", "2.0.0"),
            package("tool", "0.2.0", ["odd"], registry=False),
            package("odd", "0.1.0"),
        ),
        "Cargo.toml": '[workspace]\nmembers = ["app", "tool"]\n',
        "app/Cargo.toml": '[package]\nname = "app"\nversion = "0.1.0"\nlicense = "GPL-2.0-or-later"\n',
        "tool/Cargo.toml": '[package]\nname = "tool"\nversion = "0.2.0"\n',
        "tools/probe/Cargo.lock": lock(
            package("probe", "0.1.0", ["left 1.0.0", f"only-test 0.3.0 ({INDEX})"], registry=False),
            package("left", "1.0.0"),
            package("only-test", "0.3.0"),
            version=3,
        ),
        "tools/probe/Cargo.toml": '[package]\nname = "probe"\nversion = "0.1.0"\n',
        "tools/supply-chain/components.json": json.dumps(components()),
        "tools/one.py": "# SPDX-License-Identifier: GPL-2.0+\nimport sys\n",
        "tools/two.py": "import os\n",
        "build.sh": "#!/bin/sh\nKERNEL=6.1.1\n  UBOOT=v2026.01\nTARGET=" + TARGET + "\n",
        "docs/upstream.md": "| drivers at `" + "c" * 40 + "` | all of it |\n",
        "board/kernel.config": "CONFIG_A=y\n",
        "board/NOTICE": "Notice.\n",
        "board/patches/a-b.patch": "one\n",
        "board/patches/a_b.patch": "two\n",
        "boot/defconfig": "CONFIG_B=y\n",
        ".github/workflows/ci.yml": (
            "jobs:\n  test:\n    steps:\n"
            '      - run: pip install --no-cache-dir "Requests==2.0.0" py_yaml && echo numpy==9\n'
            "      - run: python -m pip install -r requirements.txt --index-url https://example.org/simple numpy==1.0\n"
        ),
    }
    for relative in sorted(files, reverse=reverse):
        write(root, relative, files[relative])
    cargo = pathlib.Path(root, "cargo-home")
    for name, version in CRATES:
        write(cargo, f"registry/cache/index.crates.io-test/{name}-{version}.crate", crate_archive(name, version))
    with unittest.mock.patch.object(sbom, "cargo_metadata", resolved):
        uses = sbom.crate_uses(pathlib.Path(root), sbom.walk(pathlib.Path(root)), {"probe": "test"}, TARGET, None)
    table = sbom.crate_license_table(sbom.load_locks(pathlib.Path(root), sbom.walk(pathlib.Path(root)))[0], cargo / "registry" / "cache", TARGET, uses)
    shutil.rmtree(cargo)
    write(root, "tools/supply-chain/crate-licenses.json", table)
    return pathlib.Path(root)


def legal(root, rows=None, host=None, sums=None):
    write(root, "manifest.csv", csv_rows(MANIFEST if rows is None else rows))
    write(root, "host-manifest.csv", csv_rows(HOST_MANIFEST if host is None else host))
    write(root, "legal-info.sha256", "".join(f"{digest}  {name}\n" for digest, name in (LEGAL_SUMS if sums is None else sums)))
    return pathlib.Path(root)


def documents(root, legal_info=None, epoch=EPOCH, version="1.0"):
    spdx, cyclonedx = sbom.generate(pathlib.Path(root), legal_info, epoch, version)
    return json.loads(spdx), json.loads(cyclonedx)


def by_name(items, name):
    found = [item for item in items if item["name"] == name]
    if len(found) != 1:
        raise AssertionError(f"{len(found)} entries named {name}")
    return found[0]


def by_ref(document, reference):
    return next(item for item in document["components"] if item["bom-ref"] == reference)


class Case(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.base = pathlib.Path(self.temporary.name)
        self.root = tree(self.base / "repo")
        self.legal = legal(self.base / "legal")

    def change(self, relative, edit):
        path = self.root / relative
        path.write_text(edit(path.read_text()))

    def declare(self, edit):
        data = components()
        edit(data)
        write(self.root, "tools/supply-chain/components.json", json.dumps(data))

    def refused(self, text, legal_info=None, epoch=EPOCH):
        with self.assertRaises(sbom.Failure) as caught:
            sbom.generate(self.root, legal_info, epoch, "1.0")
        self.assertIn(text, str(caught.exception))

    def run_main(self, *arguments, environment=None):
        errors = io.StringIO()
        with (
            unittest.mock.patch.dict(os.environ, environment or {}, clear=True),
            unittest.mock.patch.object(sbom, "cargo_metadata", resolved),
            contextlib.redirect_stderr(errors),
        ):
            status = sbom.main(["generate-sbom.py", "--repo", str(self.root), *arguments])
        return status, errors.getvalue()

    def check_spdx(self, document):
        self.assertEqual(document["spdxVersion"], "SPDX-2.3")
        self.assertEqual(document["dataLicense"], "CC0-1.0")
        self.assertEqual(document["SPDXID"], "SPDXRef-DOCUMENT")
        self.assertTrue(document["name"])
        self.assertRegex(document["documentNamespace"], r"^https://[^#\s]+$")
        self.assertRegex(document["creationInfo"]["created"], STAMP)
        self.assertTrue(all(re.match(r"^(Tool|Organization|Person): \S", creator) for creator in document["creationInfo"]["creators"]))
        identifiers = [item["SPDXID"] for item in document["packages"] + document["files"]]
        self.assertEqual(len(identifiers), len(set(identifiers)))
        for identifier in identifiers:
            self.assertRegex(identifier, SPDX_ID)
        known = set(identifiers) | {"SPDXRef-DOCUMENT"}
        files = {item["SPDXID"]: item for item in document["files"]}
        for item in document["packages"]:
            for field in ("name", "downloadLocation", "licenseConcluded", "licenseDeclared", "copyrightText"):
                self.assertTrue(isinstance(item[field], str) and item[field], (item["SPDXID"], field))
            self.assertIn(item["primaryPackagePurpose"], PURPOSES)
            self.assertRegex(item["downloadLocation"], r"^(NOASSERTION|https://\S+|git\+https://\S+@[0-9a-f]{40})$")
            if item["licenseDeclared"] != "NOASSERTION":
                self.assertEqual(sbom.normalize_license(item["licenseDeclared"]), item["licenseDeclared"])
            for entry in item.get("checksums", []):
                self.assertEqual(entry["algorithm"], "SHA256")
                self.assertRegex(entry["checksumValue"], r"^[0-9a-f]{64}$")
            for entry in item.get("externalRefs", []):
                self.assertEqual((entry["referenceCategory"], entry["referenceType"]), ("PACKAGE-MANAGER", "purl"))
                self.assertRegex(entry["referenceLocator"], PURL)
            self.assertEqual(item["filesAnalyzed"], "hasFiles" in item)
            self.assertEqual(item["filesAnalyzed"], "packageVerificationCode" in item)
            if item["filesAnalyzed"]:
                self.assertEqual(item["hasFiles"], sorted(set(item["hasFiles"])))
                joined = "".join(sorted(files[name]["checksums"][0]["checksumValue"] for name in item["hasFiles"]))
                self.assertEqual(item["packageVerificationCode"]["packageVerificationCodeValue"], hashlib.sha1(joined.encode()).hexdigest())
        for item in document["files"]:
            self.assertRegex(item["fileName"], r"^\./[^/].*$")
            self.assertEqual([entry["algorithm"] for entry in item["checksums"]], ["SHA1", "SHA256"])
            self.assertRegex(item["checksums"][0]["checksumValue"], r"^[0-9a-f]{40}$")
            self.assertRegex(item["checksums"][1]["checksumValue"], r"^[0-9a-f]{64}$")
            self.assertEqual(len(item["licenseInfoInFiles"]), 1)
        owned = {name for item in document["packages"] for name in item.get("hasFiles", [])}
        self.assertEqual(owned, set(files))
        seen = set()
        for item in document["relationships"]:
            self.assertIn(item["relationshipType"], RELATIONS)
            self.assertIn(item["spdxElementId"], known)
            self.assertIn(item["relatedSpdxElement"], known)
            triple = (item["spdxElementId"], item["relationshipType"], item["relatedSpdxElement"])
            self.assertNotIn(triple, seen)
            seen.add(triple)
        described = [target for source, relation, target in seen if source == "SPDXRef-DOCUMENT" and relation == "DESCRIBES"]
        self.assertEqual(len(described), 1)
        attached = {source for source, _, _ in seen} | {target for _, _, target in seen}
        self.assertEqual({item["SPDXID"] for item in document["packages"]} - attached, set())

    def check_cyclonedx(self, document):
        self.assertEqual(document["bomFormat"], "CycloneDX")
        self.assertEqual(document["specVersion"], "1.5")
        self.assertEqual(document["version"], 1)
        self.assertRegex(document["serialNumber"], SERIAL)
        self.assertRegex(document["metadata"]["timestamp"], STAMP)
        self.assertTrue(document["metadata"]["tools"]["components"][0]["name"])
        root = document["metadata"]["component"]
        references = [root["bom-ref"]]
        for item in document["components"]:
            references.append(item["bom-ref"])
            self.assertIn(item["type"], TYPES - {"file"})
            self.assertIn(item["scope"], SCOPES)
            self.assertTrue(item["name"])
            if "purl" in item:
                self.assertRegex(item["purl"], PURL)
            for entry in item.get("hashes", []):
                self.assertEqual(entry["alg"], "SHA-256")
                self.assertRegex(entry["content"], r"^[0-9a-f]{64}$")
            for entry in item.get("licenses", []):
                self.assertEqual(len(entry), 1)
                if "expression" in entry:
                    self.assertEqual(sbom.normalize_license(entry["expression"]), entry["expression"])
                    self.assertEqual(len(item["licenses"]), 1)
                else:
                    self.assertTrue(entry["license"]["name"])
            for entry in item.get("externalReferences", []):
                self.assertIn(entry["type"], {"vcs", "distribution"})
                self.assertRegex(entry["url"], r"^(git\+)?https://\S+$")
            for entry in item.get("properties", []):
                self.assertTrue(isinstance(entry["name"], str) and isinstance(entry["value"], str))
            for nested in item.get("components", []):
                references.append(nested["bom-ref"])
                self.assertEqual(nested["type"], "file")
                self.assertEqual([entry["alg"] for entry in nested["hashes"]], ["SHA-1", "SHA-256"])
                self.assertRegex(nested["hashes"][0]["content"], r"^[0-9a-f]{40}$")
                self.assertRegex(nested["hashes"][1]["content"], r"^[0-9a-f]{64}$")
        self.assertEqual(len(references), len(set(references)))
        graph = [item["ref"] for item in document["dependencies"]]
        self.assertEqual(len(graph), len(set(graph)))
        self.assertEqual(set(graph), {root["bom-ref"]} | {item["bom-ref"] for item in document["components"]})
        for item in document["dependencies"]:
            self.assertEqual(item["dependsOn"], sorted(set(item["dependsOn"])))
            self.assertLessEqual(set(item["dependsOn"]), set(graph))
            self.assertNotIn(item["ref"], item["dependsOn"])


class Documents(Case):
    def test_both_documents_hold_their_required_fields(self):
        for legal_info in (None, self.legal):
            spdx, cyclonedx = documents(self.root, legal_info)
            self.check_spdx(spdx)
            self.check_cyclonedx(cyclonedx)

    def test_both_documents_list_the_same_components(self):
        spdx, cyclonedx = documents(self.root, self.legal)
        self.assertEqual(len(spdx["packages"]), len(cyclonedx["components"]) + 1)
        self.assertEqual(sorted(item["name"] for item in spdx["packages"]), sorted([item["name"] for item in cyclonedx["components"]] + ["widget"]))

    def test_the_described_package_carries_the_project(self):
        spdx, cyclonedx = documents(self.root)
        root = by_name(spdx["packages"], "widget")
        self.assertEqual((root["versionInfo"], root["licenseDeclared"], root["licenseComments"]), ("1.0", "MIT OR Apache-2.0", "Own code."))
        self.assertEqual(root["primaryPackagePurpose"], "FIRMWARE")
        self.assertIn({"spdxElementId": "SPDXRef-DOCUMENT", "relationshipType": "DESCRIBES", "relatedSpdxElement": root["SPDXID"]}, spdx["relationships"])
        self.assertEqual(cyclonedx["metadata"]["component"]["licenses"], [{"expression": "MIT OR Apache-2.0"}])
        self.assertEqual(cyclonedx["metadata"]["component"]["version"], "1.0")
        self.assertTrue(spdx["documentNamespace"].startswith("https://example.org/sbom/widget-"))

    def test_a_project_without_a_licence_asserts_none(self):
        self.declare(lambda data: data["project"].update(license=None))
        spdx, cyclonedx = documents(self.root)
        self.assertEqual(by_name(spdx["packages"], "widget")["licenseDeclared"], "NOASSERTION")
        self.assertNotIn("licenses", cyclonedx["metadata"]["component"])
        self.assertEqual(by_name(spdx["packages"], "tool")["licenseDeclared"], "NOASSERTION")

    def test_the_time_comes_from_the_epoch(self):
        spdx, cyclonedx = documents(self.root, epoch="86400")
        self.assertEqual(spdx["creationInfo"]["created"], "1970-01-02T00:00:00Z")
        self.assertEqual(cyclonedx["metadata"]["timestamp"], "1970-01-02T00:00:00Z")


class Rust(Case):
    def test_every_locked_crate_has_its_checksum_licence_and_purl(self):
        spdx, cyclonedx = documents(self.root)
        wanted = {"left": "MIT OR Apache-2.0", "right": "MIT OR Apache-2.0", "only-test": "Unlicense", "odd": "NOASSERTION"}
        for (name, version), _ in CRATES.items():
            item = by_name(spdx["packages"], name)
            self.assertEqual(item["versionInfo"], version)
            self.assertEqual(item["checksums"], [{"algorithm": "SHA256", "checksumValue": checksum(name, version)}])
            self.assertEqual(item["downloadLocation"], f"https://static.crates.io/crates/{name}/{name}-{version}.crate")
            self.assertEqual(item["externalRefs"][0]["referenceLocator"], f"pkg:cargo/{name}@{version}")
            self.assertEqual(item["licenseDeclared"], wanted[name])
            other = by_ref(cyclonedx, f"opendot:crate/{name}@{version}")
            self.assertEqual(other["hashes"], [{"alg": "SHA-256", "content": checksum(name, version)}])
            self.assertEqual(other["purl"], f"pkg:cargo/{name}@{version}")
        self.assertEqual(by_name(spdx["packages"], "odd")["licenseComments"], "Declared as: licence file LICENSE")
        self.assertEqual(by_ref(cyclonedx, "opendot:crate/odd@0.1.0")["licenses"], [{"license": {"name": "licence file LICENSE"}}])
        self.assertEqual(by_ref(cyclonedx, "opendot:crate/right@2.0.0")["licenses"], [{"expression": "MIT OR Apache-2.0"}])

    def test_a_crate_names_the_lock_files_that_hold_it(self):
        _, cyclonedx = documents(self.root)
        self.assertIn({"name": "opendot:lockfiles", "value": "Cargo.lock tools/probe/Cargo.lock"}, by_ref(cyclonedx, "opendot:crate/left@1.0.0")["properties"])
        self.assertIn({"name": "opendot:lockfiles", "value": "tools/probe/Cargo.lock"}, by_ref(cyclonedx, "opendot:crate/only-test@0.3.0")["properties"])

    def test_the_dependency_graph_follows_the_lock_files(self):
        spdx, cyclonedx = documents(self.root)
        graph = {item["ref"]: item["dependsOn"] for item in cyclonedx["dependencies"]}
        self.assertEqual(graph["opendot:member/app@0.1.0"], ["opendot:crate/left@1.0.0", "opendot:member/tool@0.2.0"])
        self.assertEqual(graph["opendot:crate/left@1.0.0"], ["opendot:crate/right@2.0.0"])
        self.assertEqual(graph["opendot:member/probe@0.1.0"], ["opendot:crate/left@1.0.0", "opendot:crate/only-test@0.3.0"])
        self.assertIn("opendot:member/app@0.1.0", graph["opendot:widget"])
        self.assertNotIn("opendot:crate/left@1.0.0", graph["opendot:widget"])
        triples = {(item["spdxElementId"], item["relationshipType"], item["relatedSpdxElement"]) for item in spdx["relationships"]}
        self.assertIn(("SPDXRef-Package-member-app-0.1.0", "DEPENDS_ON", "SPDXRef-Package-crate-left-1.0.0"), triples)
        self.assertIn(("SPDXRef-Package-widget", "CONTAINS", "SPDXRef-Package-member-app-0.1.0"), triples)
        self.assertIn(("SPDXRef-Package-member-probe-0.1.0", "TEST_DEPENDENCY_OF", "SPDXRef-Package-widget"), triples)

    def test_only_what_a_shipped_member_reaches_is_required(self):
        _, cyclonedx = documents(self.root)
        scopes = {item["bom-ref"]: item["scope"] for item in cyclonedx["components"]}
        self.assertEqual(scopes["opendot:member/app@0.1.0"], "required")
        self.assertEqual(scopes["opendot:member/probe@0.1.0"], "excluded")
        for name in ("left@1.0.0", "right@2.0.0", "odd@0.1.0"):
            self.assertEqual(scopes[f"opendot:crate/{name}"], "required")
        self.assertEqual(scopes["opendot:crate/only-test@0.3.0"], "excluded")

    def test_a_member_takes_its_own_licence_or_the_project_one(self):
        spdx, _ = documents(self.root)
        self.assertEqual(by_name(spdx["packages"], "app")["licenseDeclared"], "GPL-2.0-or-later")
        self.assertEqual(by_name(spdx["packages"], "tool")["licenseDeclared"], "MIT OR Apache-2.0")

    def test_lock_files_that_cannot_be_trusted_are_refused(self):
        cases = {
            "two checksums": lambda text: text.replace(checksum("left", "1.0.0"), "0" * 64),
            "does not come from crates.io": lambda text: text.replace(INDEX, "git+https://example.org/left"),
            "does not come from crates.io with a SHA-256": lambda text: text.replace(f'checksum = "{checksum("only-test", "0.3.0")}"\n', ""),
            "not 3 or 4": lambda text: text.replace("version = 3", "version = 5"),
            "twice": lambda text: text + "\n" + package("only-test", "0.3.0"),
            "does not name exactly one package": lambda text: text.replace('"left 1.0.0"', '"left 9.9.9"'),
            "is not TOML": lambda text: text + "[[package\n",
        }
        original = (self.root / "tools/probe/Cargo.lock").read_text()
        for message, edit in cases.items():
            with self.subTest(message):
                self.change("tools/probe/Cargo.lock", lambda text: edit(original))
                self.refused(message)

    def test_a_checksum_that_is_not_lower_case_hex_is_refused(self):
        self.change("Cargo.lock", lambda text: text.replace(checksum("odd", "0.1.0"), "G" * 64))
        self.refused("does not come from crates.io with a SHA-256")

    def test_a_crate_says_how_the_device_target_uses_it(self):
        spdx, cyclonedx = documents(self.root)
        self.assertIn({"name": "opendot:use", "value": f"runtime on {TARGET}"}, by_ref(cyclonedx, "opendot:crate/left@1.0.0")["properties"])
        self.assertIn({"name": "opendot:use", "value": f"test on {TARGET}"}, by_ref(cyclonedx, "opendot:crate/only-test@0.3.0")["properties"])
        self.assertIn(f"opendot:use: test on {TARGET}", by_name(spdx["packages"], "only-test")["comment"])
        for use, scope in (("build", "excluded"), ("unused", "excluded"), ("runtime", "required")):
            self.change("tools/supply-chain/crate-licenses.json", lambda text: re.sub(r'("name": "right", "use": )"\w+"', rf'\1"{use}"', text))
            _, cyclonedx = documents(self.root)
            self.assertEqual(by_ref(cyclonedx, "opendot:crate/right@2.0.0")["scope"], scope)

    def test_a_locked_member_needs_a_manifest(self):
        os.unlink(self.root / "tools/probe/Cargo.toml")
        self.refused("no Cargo.toml in the tree declares the locked package probe 0.1.0")

    def test_a_role_for_an_unknown_member_is_refused(self):
        self.declare(lambda data: data["rust_roles"].update(ghost="test"))
        self.refused("rust_roles names ghost")
        self.declare(lambda data: data["rust_roles"].update(probe="spare"))
        self.refused("rust_roles names probe")


class CrateLicences(Case):
    def cache(self):
        cargo = self.base / "cargo"
        for name, version in CRATES:
            write(cargo, f"registry/cache/index.crates.io-test/{name}-{version}.crate", crate_archive(name, version))
        return cargo

    def test_the_table_is_read_from_archives_with_the_locked_checksum(self):
        table = json.loads((self.root / "tools/supply-chain/crate-licenses.json").read_text())
        self.assertEqual([entry["name"] for entry in table["crates"]], ["left", "odd", "only-test", "right"])
        self.assertEqual(table["crates"][0], {"checksum": checksum("left", "1.0.0"), "license": "MIT OR Apache-2.0", "name": "left", "use": "runtime", "version": "1.0.0"})
        self.assertEqual(table["target"], TARGET)
        self.assertEqual({entry["name"]: entry["use"] for entry in table["crates"]}, {"left": "runtime", "odd": "runtime", "only-test": "test", "right": "runtime"})
        self.assertEqual(table["crates"][1]["license_file"], "LICENSE")
        self.assertNotIn("license", table["crates"][1])

    def test_update_and_check_agree(self):
        cargo = self.cache()
        before = (self.root / "tools/supply-chain/crate-licenses.json").read_bytes()
        self.assertEqual(self.run_main("--cargo-home", str(cargo), "--check-crate-licenses"), (0, ""))
        os.unlink(self.root / "tools/supply-chain/crate-licenses.json")
        self.assertEqual(self.run_main("--cargo-home", str(cargo), "--update-crate-licenses"), (0, ""))
        self.assertEqual((self.root / "tools/supply-chain/crate-licenses.json").read_bytes(), before)

    def test_the_cargo_home_comes_from_the_environment(self):
        self.assertEqual(self.run_main("--check-crate-licenses", environment={"CARGO_HOME": str(self.cache())}), (0, ""))

    def test_a_table_that_differs_fails_the_check(self):
        cargo = self.cache()
        self.change("tools/supply-chain/crate-licenses.json", lambda text: text.replace("Unlicense", "MIT"))
        status, errors = self.run_main("--cargo-home", str(cargo), "--check-crate-licenses")
        self.assertEqual(status, 1)
        self.assertIn("does not match the locked crates", errors)

    def test_an_archive_with_another_checksum_is_not_read(self):
        cargo = self.cache()
        write(cargo, "registry/cache/index.crates.io-test/left-1.0.0.crate", crate_archive("right", "2.0.0"))
        status, errors = self.run_main("--cargo-home", str(cargo), "--check-crate-licenses")
        self.assertEqual(status, 1)
        self.assertIn("no archive of left 1.0.0 with the locked checksum", errors)

    def test_a_missing_or_stale_entry_stops_the_documents(self):
        original = (self.root / "tools/supply-chain/crate-licenses.json").read_text()
        self.change("tools/supply-chain/crate-licenses.json", lambda text: text.replace(checksum("right", "2.0.0"), "0" * 64))
        self.refused("has no entry for right 2.0.0 with the locked checksum")
        lines = [line for line in original.splitlines() if '"odd"' not in line]
        write(self.root, "tools/supply-chain/crate-licenses.json", "\n".join(lines) + "\n")
        self.refused("has no entry for odd 0.1.0 with the locked checksum")
        write(self.root, "tools/supply-chain/crate-licenses.json", "[]")
        self.refused("has no crates list")

    def test_a_table_without_a_use_or_for_another_target_stops_the_documents(self):
        original = (self.root / "tools/supply-chain/crate-licenses.json").read_text()
        write(self.root, "tools/supply-chain/crate-licenses.json", original.replace('"use": "test"', '"use": "spare"'))
        self.refused("does not say how only-test 0.3.0 is used")
        write(self.root, "tools/supply-chain/crate-licenses.json", original.replace(', "use": "test"', ""))
        self.refused("does not say how only-test 0.3.0 is used")
        write(self.root, "tools/supply-chain/crate-licenses.json", original.replace(TARGET, "x86_64-unknown-linux-gnu"))
        self.refused("was made for the target x86_64-unknown-linux-gnu")

    def test_the_target_needs_its_evidence(self):
        self.declare(lambda data: data.pop("rust_target"))
        self.refused("has no rust_target with a triple and its evidence")
        self.declare(lambda data: data["rust_target"].update(evidence=[]))
        self.refused("has no rust_target with a triple and its evidence")
        self.declare(lambda data: None)
        self.change("build.sh", lambda text: text.replace("TARGET=" + TARGET, "TARGET=other"))
        self.refused("which pins rust_target")
        status, errors = self.run_main("--cargo-home", str(self.cache()), "--check-crate-licenses")
        self.assertEqual(status, 1)
        self.assertIn("which pins rust_target", errors)


class Uses(Case):
    def uses(self, graph, kinds=None, macros=(), roles=None, before=None):
        found = dict(before or {})
        sbom.resolved_uses(metadata(graph, kinds, macros), roles or {}, found)
        return {name: sbom.USES[level] for (name, _), level in found.items()}

    def test_the_kind_of_an_edge_sets_the_use(self):
        graph = {"app": ["left", "right", "only-test"], "left": ["odd"], "right": [], "only-test": [], "odd": []}
        kinds = {("app", "right"): ["build"], ("app", "only-test"): ["dev"]}
        self.assertEqual(self.uses(graph, kinds), {"left": "runtime", "odd": "runtime", "right": "build", "only-test": "test"})

    def test_what_a_build_or_test_dependency_needs_is_not_shipped(self):
        graph = {"app": ["left", "only-test"], "left": ["right"], "right": [], "only-test": ["odd"], "odd": []}
        kinds = {("app", "left"): ["build"], ("app", "only-test"): ["dev"]}
        self.assertEqual(self.uses(graph, kinds), {"left": "build", "right": "build", "only-test": "test", "odd": "test"})

    def test_the_most_shipped_use_wins(self):
        graph = {"app": ["left", "right"], "left": ["odd"], "right": ["odd"], "odd": []}
        self.assertEqual(self.uses(graph, {("app", "left"): ["dev"]})["odd"], "runtime")
        self.assertEqual(self.uses(graph, {("app", "left"): ["dev", None], ("app", "right"): ["build"]})["left"], "runtime")
        self.assertEqual(self.uses(graph, {("app", "left"): ["dev"], ("app", "right"): ["dev"]}, before={("odd", "0.1.0"): 1})["odd"], "build")

    def test_a_procedural_macro_and_what_it_needs_run_at_build_time(self):
        graph = {"app": ["left"], "left": ["right"], "right": []}
        self.assertEqual(self.uses(graph, macros=("left",)), {"left": "build", "right": "build"})

    def test_a_test_member_ships_nothing(self):
        graph = {"probe": ["left"], "left": ["right"], "right": []}
        self.assertEqual(self.uses(graph, roles={"probe": "test"}), {"left": "test", "right": "test"})

    def test_a_crate_no_member_reaches_is_unused(self):
        cargo = self.base / "cargo"
        for name, version in CRATES:
            write(cargo, f"registry/cache/index.crates.io-test/{name}-{version}.crate", crate_archive(name, version))

        def partial(root, relative, target, home):
            return metadata({"app": ["left"], "left": []} if relative == "Cargo.lock" else {"probe": []})

        with unittest.mock.patch.object(sbom, "cargo_metadata", partial):
            uses = sbom.crate_uses(self.root, sbom.walk(self.root), {"probe": "test"}, TARGET, None)
        table = json.loads(sbom.crate_license_table(sbom.load_locks(self.root, sbom.walk(self.root))[0], cargo / "registry" / "cache", TARGET, uses))
        self.assertEqual({entry["name"]: entry["use"] for entry in table["crates"]}, {"left": "runtime", "odd": "unused", "only-test": "unused", "right": "unused"})

    def test_an_answer_with_another_shape_is_refused(self):
        for broken in ({}, {"packages": [], "resolve": None, "workspace_members": []}, metadata({"app": ["left"], "left": []}, {("app", "left"): ["host"]})):
            with unittest.mock.patch.object(sbom, "cargo_metadata", lambda *arguments: broken), self.assertRaises(sbom.Failure) as caught:
                sbom.crate_uses(self.root, ["Cargo.lock"], {}, TARGET, None)
            self.assertIn("cargo metadata for Cargo.lock has an unknown shape", str(caught.exception))

    def test_cargo_is_asked_for_the_locked_graph_of_the_target(self):
        script = self.base / "cargo"
        write(self.base, "cargo", '#!/bin/sh\nprintf \'{"arguments": "%s", "home": "%s"}\' "$*" "$CARGO_HOME"\n')
        os.chmod(script, 0o755)
        with unittest.mock.patch.dict(os.environ, {"CARGO": str(script)}):
            answer = sbom.cargo_metadata(self.root, "tools/probe/Cargo.lock", TARGET, "/cargo/home")
        manifest = self.root / "tools/probe/Cargo.toml"
        self.assertEqual(answer["arguments"], f"metadata --format-version 1 --locked --offline --all-features --filter-platform {TARGET} --manifest-path {manifest}")
        self.assertEqual(answer["home"], "/cargo/home")

    def test_a_cargo_that_fails_or_is_missing_is_reported(self):
        script = self.base / "cargo"
        write(self.base, "cargo", "#!/bin/sh\necho 'the lock file needs an update' >&2\nexit 101\n")
        os.chmod(script, 0o755)
        for program, text in ((str(script), "cargo metadata failed for Cargo.lock: the lock file needs an update"), (str(self.base / "none"), "cannot run cargo metadata for Cargo.lock"), ("/bin/true", "is not JSON")):
            with unittest.mock.patch.dict(os.environ, {"CARGO": program}), self.assertRaises(sbom.Failure) as caught:
                sbom.cargo_metadata(self.root, "Cargo.lock", TARGET, None)
            self.assertIn(text, str(caught.exception))


class Declared(Case):
    def test_the_kernel_carries_its_version_archive_configuration_and_patches(self):
        spdx, cyclonedx = documents(self.root)
        item = by_name(spdx["packages"], "linux")
        self.assertEqual((item["versionInfo"], item["primaryPackagePurpose"]), ("6.1.1", "OPERATING_SYSTEM"))
        self.assertEqual(item["licenseDeclared"], "GPL-2.0-only WITH Linux-syscall-note")
        self.assertEqual(item["downloadLocation"], "https://example.org/linux-6.1.1.tar.xz")
        self.assertEqual(item["checksums"][0]["checksumValue"], KERNEL_SHA)
        files = {entry["SPDXID"]: entry for entry in spdx["files"]}
        self.assertEqual(
            sorted(files[name]["fileName"] for name in item["hasFiles"]),
            ["./board/kernel.config", "./board/patches/a-b.patch", "./board/patches/a_b.patch"],
        )
        nested = by_ref(cyclonedx, "opendot:declared/kernel")["components"]
        self.assertEqual([(entry["name"], entry["properties"][0]["value"]) for entry in nested], [
            ("board/kernel.config", "configs"), ("board/patches/a-b.patch", "patches"), ("board/patches/a_b.patch", "patches"),
        ])
        self.assertEqual(nested[0]["hashes"][1]["content"], hashlib.sha256(b"CONFIG_A=y\n").hexdigest())
        self.assertEqual(nested[0]["hashes"][0]["content"], hashlib.sha1(b"CONFIG_A=y\n").hexdigest())

    def test_the_bootloader_carries_its_version_commit_and_configuration(self):
        spdx, cyclonedx = documents(self.root)
        item = by_name(spdx["packages"], "u-boot")
        self.assertEqual((item["versionInfo"], item["primaryPackagePurpose"], item["licenseDeclared"]), ("2026.01", "FIRMWARE", "GPL-2.0-or-later"))
        self.assertEqual(item["downloadLocation"], "git+https://example.org/u-boot.git@" + "d" * 40)
        self.assertIn("opendot:commit: " + "d" * 40, item["comment"])
        other = by_ref(cyclonedx, "opendot:declared/u-boot")
        self.assertEqual(other["externalReferences"], [{"type": "vcs", "url": "https://example.org/u-boot.git"}])
        self.assertEqual([entry["name"] for entry in other["components"]], ["boot/defconfig"])

    def test_roles_become_relationships_and_scopes(self):
        spdx, cyclonedx = documents(self.root)
        triples = {(item["spdxElementId"], item["relationshipType"], item["relatedSpdxElement"]) for item in spdx["relationships"]}
        self.assertIn(("SPDXRef-Package-declared-drivers", "PATCH_FOR", "SPDXRef-Package-declared-kernel"), triples)
        self.assertIn(("SPDXRef-Package-declared-compiler", "BUILD_TOOL_OF", "SPDXRef-Package-widget"), triples)
        self.assertIn(("SPDXRef-Package-widget", "CONTAINS", "SPDXRef-Package-declared-model"), triples)
        scopes = {item["bom-ref"]: (item["type"], item["scope"]) for item in cyclonedx["components"]}
        self.assertEqual(scopes["opendot:declared/compiler"], ("application", "excluded"))
        self.assertEqual(scopes["opendot:declared/drivers"], ("library", "required"))
        self.assertEqual(scopes["opendot:declared/model"], ("machine-learning-model", "required"))
        graph = {item["ref"]: item["dependsOn"] for item in cyclonedx["dependencies"]}
        self.assertEqual(graph["opendot:declared/kernel"], ["opendot:declared/drivers"])

    def test_a_licence_that_is_no_expression_stays_a_name(self):
        spdx, cyclonedx = documents(self.root)
        item = by_name(spdx["packages"], "blob")
        self.assertEqual((item["licenseDeclared"], item["licenseComments"]), ("NOASSERTION", "Declared as: Vendor licence (binary)"))
        self.assertEqual(by_ref(cyclonedx, "opendot:declared/blob")["licenses"], [{"license": {"name": "Vendor licence (binary)"}}])

    def test_two_paths_that_differ_in_one_sign_keep_two_identifiers(self):
        spdx, _ = documents(self.root)
        names = [entry["SPDXID"] for entry in spdx["files"] if "patches" in entry["fileName"]]
        self.assertEqual(len(set(names)), 2)

    def test_a_pin_that_left_the_tree_is_refused(self):
        self.change("build.sh", lambda text: text.replace("KERNEL=6.1.1", "KERNEL=6.1.2"))
        self.refused("build.sh no longer holds 'KERNEL=6.1.1', which pins kernel")

    def test_a_line_must_match_whole_and_a_text_in_part(self):
        self.change("build.sh", lambda text: text.replace("KERNEL=6.1.1", "KERNEL=6.1.10"))
        self.refused("which pins kernel")
        self.change("docs/upstream.md", lambda text: text.replace("drivers at", "drivers near"))
        self.change("build.sh", lambda text: text.replace("KERNEL=6.1.10", "KERNEL=6.1.1"))
        self.refused("which pins drivers")

    def test_declarations_that_say_too_little_are_refused(self):
        cases = {
            "unknown kind": lambda entry: entry.update(kind="gadget"),
            "no id, no name": lambda entry: entry.pop("name"),
            "unknown role": lambda entry: entry.update(role="spare"),
            "archive without a SHA-256": lambda entry: entry.update(archive={"url": "https://example.org/x", "sha256": "abc"}),
            "repository without a full commit": lambda entry: (entry.pop("archive"), entry.update(vcs={"url": "https://example.org/x", "commit": "abc1234"})),
            "which holds no file": lambda entry: entry.update(configs=["board/missing.config"]),
            "evidence without a path": lambda entry: entry.update(evidence=[{"path": "build.sh"}]),
            "either a line or a text": lambda entry: entry.update(evidence=[{"path": "build.sh", "line": "KERNEL=6.1.1", "text": "KERNEL"}]),
            "cannot read build.txt": lambda entry: entry.update(evidence=[{"path": "build.txt", "line": "KERNEL=6.1.1"}]),
            "unknown parent": lambda entry: entry.update(parent="ghost"),
        }
        for message, edit in cases.items():
            with self.subTest(message):
                self.declare(lambda data: edit(data["components"][0]))
                self.refused(message)

    def test_two_declarations_with_one_id_are_refused(self):
        self.declare(lambda data: data["components"].append(dict(data["components"][3])))
        self.refused("two components share a key")

    def test_a_file_without_the_lists_is_refused(self):
        write(self.root, "tools/supply-chain/components.json", json.dumps({"project": {"name": "widget"}}))
        self.refused("has no project or no components")
        write(self.root, "tools/supply-chain/components.json", "{")
        self.refused("is not JSON")


class Python(Case):
    def test_every_python_file_is_listed_with_both_digests(self):
        spdx, cyclonedx = documents(self.root)
        item = by_name(spdx["packages"], "opendot-python-tools")
        files = {entry["SPDXID"]: entry for entry in spdx["files"]}
        listed = {files[name]["fileName"]: files[name] for name in item["hasFiles"]}
        self.assertEqual(sorted(listed), ["./tools/one.py", "./tools/two.py"])
        data = (self.root / "tools/one.py").read_bytes()
        self.assertEqual([entry["checksumValue"] for entry in listed["./tools/one.py"]["checksums"]], [hashlib.sha1(data).hexdigest(), hashlib.sha256(data).hexdigest()])
        self.assertEqual(listed["./tools/one.py"]["licenseInfoInFiles"], ["GPL-2.0-or-later"])
        self.assertEqual(listed["./tools/two.py"]["licenseInfoInFiles"], ["NOASSERTION"])
        self.assertEqual([entry["name"] for entry in by_ref(cyclonedx, "opendot:python/tools")["components"]], ["tools/one.py", "tools/two.py"])

    def test_packages_installed_by_workflows_are_test_dependencies(self):
        spdx, cyclonedx = documents(self.root)
        found = {item["bom-ref"]: item for item in cyclonedx["components"] if item["bom-ref"].startswith("opendot:pypi/")}
        self.assertEqual(sorted(found), ["opendot:pypi/numpy@1.0", "opendot:pypi/py-yaml@", "opendot:pypi/requests@2.0.0"])
        self.assertEqual(found["opendot:pypi/requests@2.0.0"]["purl"], "pkg:pypi/requests@2.0.0")
        self.assertEqual(found["opendot:pypi/requests@2.0.0"]["scope"], "excluded")
        self.assertNotIn("version", found["opendot:pypi/py-yaml@"])
        self.assertEqual(found["opendot:pypi/py-yaml@"]["purl"], "pkg:pypi/py-yaml")
        self.assertIn({"name": "opendot:installed-by", "value": ".github/workflows/ci.yml"}, found["opendot:pypi/numpy@1.0"]["properties"])
        triples = {(item["spdxElementId"], item["relationshipType"], item["relatedSpdxElement"]) for item in spdx["relationships"]}
        self.assertIn(("SPDXRef-Package-pypi-numpy-1.0", "TEST_DEPENDENCY_OF", "SPDXRef-Package-python-tools"), triples)

    def test_pip_lines_are_read_word_by_word(self):
        cases = {
            "pip install aioesphomeapi==46.35.1": [("aioesphomeapi", "46.35.1")],
            "run: python -m pip install --quiet A_b.C==1 'd[extra]==2.0' e": [("a-b-c", "1"), ("d", "2.0"), ("e", "")],
            "pip3 install -r req.txt --target out x==1 ; pip uninstall y": [("x", "1")],
            "pip install -e . && echo z==1": [],
            "pip install --require-hashes -r requirements.txt": [],
            "pipx install tool": [],
            "echo pip": [],
        }
        for line, wanted in cases.items():
            with self.subTest(line):
                self.assertEqual(sbom.pip_requirements(line), wanted)


class Buildroot(Case):
    def test_target_and_host_packages_are_told_apart(self):
        spdx, cyclonedx = documents(self.root, self.legal)
        scopes = {item["bom-ref"]: item["scope"] for item in cyclonedx["components"]}
        self.assertEqual(scopes["opendot:buildroot-target/busybox"], "required")
        self.assertEqual(scopes["opendot:buildroot-host/zstd"], "excluded")
        self.assertEqual((scopes["opendot:buildroot-target/zlib"], scopes["opendot:buildroot-host/zlib"]), ("required", "excluded"))
        self.assertEqual(by_ref(cyclonedx, "opendot:buildroot-target/zlib")["purl"], by_ref(cyclonedx, "opendot:buildroot-host/zlib")["purl"])
        triples = {(item["spdxElementId"], item["relationshipType"], item["relatedSpdxElement"]) for item in spdx["relationships"]}
        self.assertIn(("SPDXRef-Package-widget", "CONTAINS", "SPDXRef-Package-buildroot-target-busybox"), triples)
        self.assertIn(("SPDXRef-Package-buildroot-host-zstd", "BUILD_TOOL_OF", "SPDXRef-Package-widget"), triples)
        self.assertIn(("SPDXRef-Package-buildroot-host-buildroot", "BUILD_TOOL_OF", "SPDXRef-Package-widget"), triples)

    def test_licences_are_mapped_or_kept_as_written(self):
        spdx, cyclonedx = documents(self.root, self.legal)
        declared = {item["SPDXID"]: item["licenseDeclared"] for item in spdx["packages"]}
        self.assertEqual(declared["SPDXRef-Package-buildroot-target-alsa-lib"], "LGPL-2.1-or-later AND GPL-2.0-or-later")
        self.assertEqual(declared["SPDXRef-Package-buildroot-target-alsa-utils"], "GPL-2.0-only")
        self.assertEqual(declared["SPDXRef-Package-buildroot-host-zstd"], "BSD-3-Clause OR GPL-2.0-only")
        self.assertEqual(declared["SPDXRef-Package-buildroot-host-buildroot"], "GPL-2.0-or-later")
        self.assertEqual(declared["SPDXRef-Package-buildroot-target-busybox"], "NOASSERTION")
        self.assertEqual(declared["SPDXRef-Package-buildroot-target-scripts"], "NOASSERTION")
        self.assertEqual(by_ref(cyclonedx, "opendot:buildroot-target/busybox")["licenses"], [{"license": {"name": "GPL-2.0, bzip2-1.0.4"}}])
        self.assertNotIn("licenses", by_ref(cyclonedx, "opendot:buildroot-target/scripts"))
        self.assertIn({"name": "buildroot:license", "value": "unknown"}, by_ref(cyclonedx, "opendot:buildroot-target/scripts")["properties"])

    def test_saved_archives_carry_their_digest_and_site(self):
        _, cyclonedx = documents(self.root, self.legal)
        busybox = by_ref(cyclonedx, "opendot:buildroot-target/busybox")
        self.assertEqual(busybox["hashes"], [{"alg": "SHA-256", "content": BUSYBOX_SHA}])
        self.assertEqual(busybox["externalReferences"], [{"type": "distribution", "url": "https://www.busybox.net/downloads/busybox-1.37.0.tar.bz2"}])
        self.assertEqual(busybox["version"], "1.37.0")
        self.assertEqual(by_ref(cyclonedx, "opendot:buildroot-host/zstd")["hashes"], [{"alg": "SHA-256", "content": ZSTD_SHA}])
        self.assertNotIn("hashes", by_ref(cyclonedx, "opendot:buildroot-target/alsa-lib"))
        self.assertNotIn("hashes", by_ref(cyclonedx, "opendot:buildroot-host/buildroot"))
        self.assertNotIn("externalReferences", by_ref(cyclonedx, "opendot:buildroot-host/buildroot"))

    def test_a_local_package_keeps_no_build_path(self):
        spdx, cyclonedx = documents(self.root, self.legal)
        stage = by_ref(cyclonedx, "opendot:buildroot-target/stage")
        self.assertEqual(stage["hashes"], [{"alg": "SHA-256", "content": STAGE_SHA}])
        self.assertNotIn("version", stage)
        self.assertNotIn("externalReferences", stage)
        self.assertNotIn("/work/board", json.dumps(cyclonedx) + json.dumps(spdx))

    def test_dependencies_point_at_packages_of_the_same_manifest(self):
        _, cyclonedx = documents(self.root, self.legal)
        graph = {item["ref"]: item["dependsOn"] for item in cyclonedx["dependencies"]}
        self.assertEqual(graph["opendot:buildroot-target/alsa-utils"], ["opendot:buildroot-target/alsa-lib", "opendot:declared/kernel"])
        self.assertEqual(graph["opendot:buildroot-target/stage"], ["opendot:buildroot-target/busybox"])
        self.assertEqual(graph["opendot:buildroot-host/zstd"], ["opendot:buildroot-host/pkgconf", "opendot:buildroot-host/zlib"])

    def test_a_pinned_package_is_merged_not_repeated(self):
        spdx, cyclonedx = documents(self.root, self.legal)
        self.assertEqual(len([item for item in spdx["packages"] if item["name"] == "linux"]), 1)
        self.assertEqual(len([item for item in spdx["packages"] if item["name"] == "blob"]), 1)
        self.assertIn({"name": "buildroot:license", "value": "GPL-2.0"}, by_ref(cyclonedx, "opendot:declared/kernel")["properties"])
        self.assertEqual(by_name(spdx["packages"], "linux")["licenseDeclared"], "GPL-2.0-only WITH Linux-syscall-note")

    def test_a_pinned_version_that_differs_is_refused(self):
        rows = [row if row[0] != "linux" else ("linux", "6.1.2", *row[2:]) for row in MANIFEST]
        self.refused("manifest.csv has linux 6.1.2, but tools/supply-chain/components.json pins 6.1.1", legal(self.base / "other", rows=rows))

    def test_a_pinned_archive_with_another_digest_is_refused(self):
        sums = [("0" * 64, name) if "linux" in name else (digest, name) for digest, name in LEGAL_SUMS]
        self.refused("saved linux-6.1.1.tar.xz with a SHA-256", legal(self.base / "other", sums=sums))

    def test_manifests_that_are_not_legal_info_are_refused(self):
        cases = {
            "does not start with the Buildroot legal-info header": lambda text: text.replace('"PACKAGE"', '"NAME"'),
            "holds a row that is not a Buildroot legal-info package": lambda text: text + '"short","1"\n',
            "holds a row that is not": lambda text: text + '"","1","MIT","","","",""\n',
            "lists a package twice": lambda text: text + '"busybox","1.36.0","GPL-2.0","","","",""\n',
        }
        original = (self.legal / "manifest.csv").read_text()
        for message, edit in cases.items():
            with self.subTest(message):
                (self.legal / "manifest.csv").write_text(edit(original))
                self.refused(message, self.legal)
        (self.legal / "manifest.csv").write_text(original)
        os.unlink(self.legal / "host-manifest.csv")
        self.refused("cannot read host-manifest.csv", self.legal)

    def test_a_digest_list_that_is_not_one_is_refused(self):
        (self.legal / "legal-info.sha256").write_text(f"{BUSYBOX_SHA} sources/busybox-1.37.0/busybox-1.37.0.tar.bz2\n")
        self.refused("holds a line that is not a SHA-256 and a path", self.legal)
        (self.legal / "legal-info.sha256").write_text("abc  sources/x\n")
        self.refused("holds a line that is not a SHA-256 and a path", self.legal)

    def test_the_digest_list_may_be_absent(self):
        os.unlink(self.legal / "legal-info.sha256")
        _, cyclonedx = documents(self.root, self.legal)
        self.assertNotIn("hashes", by_ref(cyclonedx, "opendot:buildroot-target/busybox"))

    def test_buildroot_licence_strings(self):
        cases = {
            "GPL-2.0": "GPL-2.0-only",
            "GPL-2.0+": "GPL-2.0-or-later",
            "GPL-2.0+ (programs), LGPL-2.1+ (libraries)": "GPL-2.0-or-later AND LGPL-2.1-or-later",
            "GPL-2.0+ or BSD-2-Clause (library)": "GPL-2.0-or-later OR BSD-2-Clause",
            "MIT, BSD-3-Clause or GPL-2.0": "MIT AND (BSD-3-Clause OR GPL-2.0-only)",
            "GPL-3.0+ with GCC-exception-3.1": "GPL-3.0-or-later WITH GCC-exception-3.1",
            "GPL-2.0, bzip2-1.0.4": None,
            "GPL-3.0+ with exceptions": None,
            "BSD-3-Clause, Public Domain or CC0": None,
            "pkgconf license": None,
            "unknown": None,
            "": None,
        }
        for text, wanted in cases.items():
            with self.subTest(text):
                self.assertEqual(sbom.buildroot_license(text), wanted)


class Licences(unittest.TestCase):
    def test_expressions_are_normalised(self):
        cases = {
            "MIT": "MIT",
            "MIT/Apache-2.0": "MIT OR Apache-2.0",
            "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT": "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT",
            "(MIT OR Apache-2.0) AND Unicode-3.0": "(MIT OR Apache-2.0) AND Unicode-3.0",
            "GPL-2.0": "GPL-2.0-only",
            "GPL-2.0+": "GPL-2.0-or-later",
            "LGPL-2.1-or-later": "LGPL-2.1-or-later",
            "Apache-2.0+": "Apache-2.0+",
            "  MIT   AND  ISC ": "MIT AND ISC",
            "CC-BY-NC-4.0": "CC-BY-NC-4.0",
        }
        for text, wanted in cases.items():
            with self.subTest(text):
                self.assertEqual(sbom.normalize_license(text), wanted)
                self.assertEqual(sbom.normalize_license(wanted), wanted)

    def test_what_is_no_expression_is_refused(self):
        for text in ("", "Proprietary", "MIT OR", "MIT AND AND ISC", "(MIT", "MIT)", "MIT WITH", "MIT WITH Nothing-exception", "MIT ISC",
                     "GPL-2.0-only+", "mit", "MIT, ISC", "MIT & ISC", "WITH", None, 7):
            with self.subTest(text):
                self.assertIsNone(sbom.normalize_license(text))

    def test_purls_are_encoded(self):
        self.assertEqual(sbom.purl("cargo", "serde", "1.0.0"), "pkg:cargo/serde@1.0.0")
        self.assertEqual(sbom.purl("generic", "lib c++", "1+b 2"), "pkg:generic/lib%20c%2B%2B@1%2Bb%202")
        self.assertEqual(sbom.purl("generic", "name"), "pkg:generic/name")


class Walk(Case):
    def test_build_output_and_links_are_left_out(self):
        write(self.root, "out/image.py", "x = 1\n")
        write(self.root, "local/secret.py", "x = 1\n")
        write(self.root, "tools/out/kept.py", "x = 1\n")
        write(self.root, "target/CACHEDIR.TAG", "Signature: 8a477f597d28d172789f06886806bc55\n")
        write(self.root, "target/debug/built.py", "x = 1\n")
        write(self.root, "src/target/kept.py", "x = 1\n")
        write(self.root, "tools/__pycache__/one.cpython-312.py", "x = 1\n")
        write(self.root, ".git/hooks/hook.py", "x = 1\n")
        os.symlink(self.root / "tools/one.py", self.root / "tools/link.py")
        os.symlink(self.root / "tools", self.root / "linked")
        found = [name for name in sbom.walk(self.root) if name.endswith(".py")]
        self.assertEqual(found, ["src/target/kept.py", "tools/one.py", "tools/out/kept.py", "tools/two.py"])

    def test_a_lock_file_in_build_output_is_not_read(self):
        write(self.root, "out/Cargo.lock", lock(package("left", "1.0.0", digest="0" * 64)))
        self.check_spdx(documents(self.root)[0])


class Listing(Case):
    def git(self, *arguments):
        environment = {"PATH": os.environ["PATH"], "HOME": str(self.base), "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
        subprocess.run(["git", "-C", str(self.root), *arguments], check=True, capture_output=True, env=environment)

    def python(self, use_git):
        return [name for name in sbom.listing(self.root, use_git) if name.endswith(".py")]

    def test_git_decides_what_belongs_to_the_tree(self):
        write(self.root, ".gitignore", "scratch/\n*.generated.py\n")
        write(self.root, "scratch/left.py", "x = 1\n")
        write(self.root, "tools/three.generated.py", "x = 1\n")
        write(self.root, "tools/new.py", "x = 1\n")
        os.symlink(self.root / "tools/one.py", self.root / "tools/link.py")
        everything = ["scratch/left.py", "tools/new.py", "tools/one.py", "tools/three.generated.py", "tools/two.py"]
        self.assertEqual(self.python(True), everything)
        self.git("init", "-q")
        self.git("add", "tools/one.py", "tools/two.py")
        self.assertEqual(self.python(True), ["tools/new.py", "tools/one.py", "tools/two.py"])
        self.assertEqual(self.python(False), everything)
        (self.root / "tools/two.py").unlink()
        self.assertEqual(self.python(True), ["tools/new.py", "tools/one.py"])

    def test_the_documents_follow_the_listing(self):
        write(self.root, ".gitignore", "scratch/\n")
        write(self.root, "scratch/left.py", "x = 1\n")
        self.git("init", "-q")
        with_git = sbom.generate(self.root, None, EPOCH, "1.0")[0]
        without_git = sbom.generate(self.root, None, EPOCH, "1.0", False)[0]
        self.assertNotIn("scratch/left.py", with_git)
        self.assertIn("scratch/left.py", without_git)

    def test_no_git_on_the_command_line(self):
        write(self.root, ".gitignore", "scratch/\n")
        write(self.root, "scratch/left.py", "x = 1\n")
        self.git("init", "-q")
        found = {}
        for name, arguments in (("git", ()), ("walk", ("--no-git",))):
            output = self.base / f"{name}.spdx.json"
            status, errors = self.run_main("--spdx", str(output), *arguments, environment={"SOURCE_DATE_EPOCH": EPOCH, "PATH": os.environ["PATH"]})
            self.assertEqual((status, errors), (0, ""))
            found[name] = "scratch/left.py" in output.read_text()
        self.assertEqual(found, {"git": False, "walk": True})

    def test_a_failing_git_stops_the_listing(self):
        write(self.root, ".git", "gitdir: /nowhere\n")
        with self.assertRaisesRegex(sbom.Failure, "git ls-files failed"):
            sbom.listing(self.root, True)
        with unittest.mock.patch.dict(os.environ, {"PATH": str(self.base / "empty")}):
            with self.assertRaisesRegex(sbom.Failure, "cannot list the files with git"):
                sbom.listing(self.root, True)


class Deterministic(Case):
    def test_repeated_runs_give_the_same_bytes(self):
        first = sbom.generate(self.root, self.legal, EPOCH, "1.0")
        self.assertEqual(sbom.generate(self.root, self.legal, EPOCH, "1.0"), first)

    def test_the_place_and_the_order_of_writing_do_not_matter(self):
        first = sbom.generate(self.root, self.legal, EPOCH, "1.0")
        other = tree(self.base / "elsewhere" / "deeper", reverse=True)
        rows = csv_rows(list(reversed(MANIFEST)))
        write(self.base / "legal2", "manifest.csv", rows)
        write(self.base / "legal2", "host-manifest.csv", csv_rows(list(reversed(HOST_MANIFEST))))
        write(self.base / "legal2", "legal-info.sha256", "".join(f"{digest}  {name}\n" for digest, name in reversed(LEGAL_SUMS)))
        before = os.getcwd()
        os.chdir(self.base)
        try:
            second = sbom.generate(other, self.base / "legal2", EPOCH, "1.0")
        finally:
            os.chdir(before)
        self.assertEqual(second, first)
        self.assertNotIn(str(self.base), first[0] + first[1])

    def test_the_order_of_declarations_does_not_matter(self):
        first = sbom.generate(self.root, None, EPOCH, "1.0")
        self.declare(lambda data: data["components"].reverse())
        self.assertEqual(sbom.generate(self.root, None, EPOCH, "1.0"), first)

    def test_identifiers_follow_the_content(self):
        first = documents(self.root)
        again = documents(self.root)
        later = documents(self.root, epoch="1700000001")
        self.assertEqual(first[0]["documentNamespace"], again[0]["documentNamespace"])
        self.assertEqual(first[1]["serialNumber"], again[1]["serialNumber"])
        self.assertNotEqual(first[0]["documentNamespace"], later[0]["documentNamespace"])
        self.assertNotEqual(first[1]["serialNumber"], later[1]["serialNumber"])
        write(self.root, "tools/two.py", "import re\n")
        changed = documents(self.root)
        self.assertNotEqual(first[0]["documentNamespace"], changed[0]["documentNamespace"])
        self.assertNotEqual(first[1]["serialNumber"], changed[1]["serialNumber"])

    def test_the_output_is_sorted_and_ends_with_a_newline(self):
        for text in sbom.generate(self.root, self.legal, EPOCH, "1.0"):
            self.assertTrue(text.endswith("}\n"))
            self.assertEqual(text, json.dumps(json.loads(text), indent=2, sort_keys=True, ensure_ascii=False) + "\n")
        spdx, cyclonedx = documents(self.root, self.legal)
        self.assertEqual([item["SPDXID"] for item in spdx["packages"]], sorted(item["SPDXID"] for item in spdx["packages"]))
        self.assertEqual([item["bom-ref"] for item in cyclonedx["components"]], sorted(item["bom-ref"] for item in cyclonedx["components"]))


class CommandLine(Case):
    def test_both_files_are_written(self):
        spdx, cyclonedx = self.base / "a.spdx.json", self.base / "a.cdx.json"
        status, errors = self.run_main(
            "--legal-info", str(self.legal), "--version", "1.0", "--spdx", str(spdx), "--cyclonedx", str(cyclonedx),
            environment={"SOURCE_DATE_EPOCH": EPOCH},
        )
        self.assertEqual((status, errors), (0, ""))
        self.assertEqual((spdx.read_text(), cyclonedx.read_text()), sbom.generate(self.root, self.legal, EPOCH, "1.0"))
        self.assertEqual(sorted(path.name for path in self.base.iterdir() if path.is_file()), ["a.cdx.json", "a.spdx.json"])
        self.assertEqual(spdx.stat().st_mode & 0o777, 0o644)

    def test_the_epoch_must_be_given(self):
        status, errors = self.run_main("--spdx", str(self.base / "a.json"))
        self.assertEqual(status, 1)
        self.assertIn("SOURCE_DATE_EPOCH is not set", errors)
        self.assertFalse((self.base / "a.json").exists())

    def test_an_epoch_that_is_no_number_is_refused(self):
        for value in ("", "soon", "1e9", "99999999999999999999"):
            with self.subTest(value):
                status, errors = self.run_main("--spdx", str(self.base / "a.json"), environment={"SOURCE_DATE_EPOCH": value})
                self.assertEqual(status, 1)
                self.assertIn("SOURCE_DATE_EPOCH must be a number of seconds", errors)

    def test_a_failure_writes_nothing(self):
        self.change("build.sh", lambda text: "")
        status, errors = self.run_main("--spdx", str(self.base / "a.json"), "--cyclonedx", str(self.base / "b.json"), environment={"SOURCE_DATE_EPOCH": EPOCH})
        self.assertEqual(status, 1)
        self.assertIn("generate-sbom: ", errors)
        self.assertEqual([path.name for path in self.base.iterdir() if path.is_file()], [])

    def test_an_output_is_required(self):
        with self.assertRaises(SystemExit), contextlib.redirect_stderr(io.StringIO()):
            sbom.main(["generate-sbom.py", "--repo", str(self.root)])


class Repository(Case):
    def test_the_documents_of_this_repository_hold_their_required_fields(self):
        spdx, cyclonedx = documents(REPO, version="test")
        self.check_spdx(spdx)
        self.check_cyclonedx(cyclonedx)
        crates, _ = sbom.load_locks(REPO, sbom.listing(REPO, True))
        listed = {item["bom-ref"]: item for item in cyclonedx["components"]}
        for (name, version), crate in crates.items():
            item = listed[f"opendot:crate/{name}@{version}"]
            self.assertEqual(item["hashes"], [{"alg": "SHA-256", "content": crate["checksum"]}])
            self.assertIn("expression", item["licenses"][0])
        for name in ("linux", "u-boot", "buildroot", "echo64", "mtk-snand", "rust", "okay_nabu", "opendot-python-tools"):
            self.assertTrue(by_name(spdx["packages"], name))
        self.assertTrue(by_name(spdx["packages"], "linux")["hasFiles"])
        self.assertTrue(by_name(spdx["packages"], "u-boot")["hasFiles"])
        self.assertEqual(sbom.generate(REPO, None, EPOCH, "test"), sbom.generate(REPO, None, EPOCH, "test"))


if __name__ == "__main__":
    unittest.main()
