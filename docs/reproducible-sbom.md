# Reproducible builds, SBOM and supply-chain policy

What makes an OpenDot build repeatable, what still stands in the way, and two offline tools: `tools/generate-sbom.py` writes the software bill of materials as SPDX 2.3 and CycloneDX 1.5, and `tools/check-supply-chain.py` checks the workflows, the scripts, the Rust lock files and the licences against `tools/supply-chain/policy.json`. Both use only the Python standard library and never open a network connection. The finding numbers (`E7-01`, `E8-01`, ...) and decisions (`D1`, `D8`, `D10`) are those of the audit report, `docs/mega-audit-report.md` on `t3-hp/repo-opensource-polish`.

## Build determinism

The table is a reading of the build scripts at `42cc947` and of one existing image build. On 24 December 2026 the release image was built twice from a clean clone of `635bbed3` with `OPENDOT_OTA=1`, each time into its own new output directory, with the package sources copied from an earlier download, once with 6 jobs and once with 5. All nine files in `images/` are identical, and they are also the files of the v1.0 release image, which was built earlier in another work tree from `141cf5c3` (`system-cannoli-base.sqfs` `c2aea616...`, `Image` `13b2fd8d...`). All three builds ran on one host with the same build container image and the same sources, so they do not show what another host or a newly made container gives (`E7-02`).

| Part | What fixes it | Where |
| --- | --- | --- |
| Buildroot source | Release `2026.02.3` cloned by tag, then compared with commit `679b9ead7620bbf193620d1ebf56f53c1764d37a`; since this branch also a clean work tree and the version that Buildroot itself reports | `tools/build-image.sh` |
| Package sources | `BR2_DOWNLOAD_FORCE_CHECK_HASHES=y`: a source without a hash file stops the build; the kernel hash is in `buildroot/patches/linux/linux.hash` | `buildroot/configs/opendot_cannoli_defconfig` |
| Time, time zone, locale | `BR2_REPRODUCIBLE=y` exports `TZ=UTC`, `LC_ALL=C` and `SOURCE_DATE_EPOCH`, taken from the date of the Buildroot commit | Buildroot `Makefile` |
| Kernel banner | `KBUILD_BUILD_USER=buildroot`, `KBUILD_BUILD_HOST=buildroot`, `KBUILD_BUILD_VERSION=1` and a timestamp from `SOURCE_DATE_EPOCH`. The built image prints `6.12.120-echo64 (buildroot@buildroot) ... #1 SMP Tue Jun 16 21:01:40 UTC 2026`, the date of the Buildroot release | Buildroot `linux/linux.mk` |
| Kernel version string | `CONFIG_LOCALVERSION="-echo64"` and `CONFIG_LOCALVERSION_AUTO` off, so the kernel adds no commit and no `-dirty` | `buildroot/board/cannoli/echo64/configs/mt8519-612-base.config` |
| SquashFS | Buildroot sets the time of every file in the target tree to `SOURCE_DATE_EPOCH` and packs it under fakeroot with its own owner and device tables; `mksquashfs` takes the same time for the file system | Buildroot `fs/common.mk`, `fs/squashfs/squashfs.mk` |
| Rust programs in the image | `cargo build --locked` or `--frozen`, `SOURCE_DATE_EPOCH` set, `--remap-path-prefix` for the repository and the cargo home. The agent binaries hold no build path except the remapped `/cargo/registry` | `buildroot/board/cannoli/post-build.sh` |
| Rust toolchain | Rust `1.100.0` and rustup `1.29.4` in the build container, the container on `ubuntu:24.04` by digest | `buildroot/Containerfile` |
| U-Boot | Commit `5508406582f6f7120dce0c4b3059819a41788db2` (`v2026.10`), `TZ=UTC`, `LC_ALL=C`, `KBUILD_BUILD_USER` and `KBUILD_BUILD_HOST` set to `opendot`, `SOURCE_DATE_EPOCH` from the U-Boot commit | `tools/build-bootloader.sh` |
| FIT images | `mkimage` runs with `SOURCE_DATE_EPOCH`; the kernel and the ramdisk are packed with `gzip -n -9`, which leaves name and time out of the gzip header | `tools/make-ram-linux-fit.sh`, `tools/make-ota-package.sh`, `tools/sign-fit.sh` |
| Archives | `tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner` for the key bundle; `find \| LC_ALL=C sort \| cpio --reproducible -R 0:0` for the lab ramdisks | `tools/ota-keys.sh`, `bootctl-ubi/lab/*.sh` |
| Lab and probe kernels | `KBUILD_BUILD_TIMESTAMP=@0`, a fixed user, host and build number | `bootctl-ubi/lab/build-kernel*.sh`, `tools/*/build-kernel.sh` |

### Fixed on this branch

| Defect | Fix | Test |
| --- | --- | --- |
| `E7-01`: `tools/build-image.sh` compared only the commit of the Buildroot checkout. A checkout with local changes passed, and Buildroot then wrote a version with `-dirty` into `/etc/os-release` and built from sources that no pin describes. | After the commit check the script stops when `git status --porcelain` prints anything, and after `opendot_cannoli_defconfig` it stops when `make print-version` is not the pinned version. | `sh tools/test-build-image-pin.sh` (11 checks) |
| `bootctl-ubi/lab/cannoli/ota.py` packed the lab ramdisk in the order in which `find` returned the files, which depends on the file system. The other lab scripts already sorted. | `find . -mindepth 1 \| LC_ALL=C sort \| cpio`, the form of the line above it. | None of its own. Case `s10` of the Cannoli lab ([ota-device-lab.md](ota-device-lab.md)) ran with it on 24 December 2026 and passed; the other cases were not run again. |

### Open

| Finding | State |
| --- | --- |
| `E7-02` | Two builds in the same container are identical, see above. Still open: the apt packages of `buildroot/Containerfile` carry no versions, so the host tools can change between two container builds, and no build on a second host was compared. |
| `E7-03` | `ota/container/Containerfile` starts from `debian:trixie-slim`, a tag. The verifier reports it as `image-not-pinned`; the policy accepts it with this reason. |
| `E7-05` | Buildroot's `legal-info` knows neither the echo64 patches nor OpenDot's own programs. The SBOM takes both from `tools/supply-chain/components.json` and the lock files. |
| `E7-12` | CI installs Python packages by version, without hashes: `pip-unhashed`, accepted. |
| `serialport` 4.10.1 | MPL-2.0, in `tools/opendot-flasher` only: `license-not-allowed`, accepted because the program is built from source by its user and no binary is published. A published binary has to say where the source of `serialport` is. |
| Note | `tools/linux-fit-inputs.sh` writes the date of the fetch into a README next to the inputs. The README is in no image. |

## SBOM

```sh
SOURCE_DATE_EPOCH=$(git log -1 --format=%ct) python3 -IB tools/generate-sbom.py \
	--version "$(git rev-parse HEAD)" --legal-info out/build/legal-info \
	--spdx out/opendot.spdx.json --cyclonedx out/opendot.cdx.json
```

| Input | What the documents get from it |
| --- | --- |
| Every `Cargo.lock` | One package per crate and version with the SHA-256 of the lock file, the crates.io download address and `pkg:cargo/...`; the dependency edges of the lock; OpenDot's own crates with the licence of their `Cargo.toml` and their role (`rust_roles` in `components.json`: a program of the image, or a test program). |
| `tools/supply-chain/crate-licenses.json` | The licence expression of every locked crate, keyed by name, version and checksum, and its `use` on the device target (below). Neither is in the lock file, so the table is made from the cargo cache and `cargo metadata` and checked in. |
| `tools/supply-chain/components.json` | What no package manager describes: Buildroot, Linux with its configuration files and patch directories, the echo64 patches, U-Boot with its configuration and patches, the mtk-snand driver, the Rust toolchain, the build container, the Wi-Fi firmware and the wake word model, and the Rust target of the device (`rust_target`). Every entry names lines of the repository as evidence (a version, a commit, a hash), and the generator stops when such a line is gone, so the table cannot outlive a version change. |
| `--legal-info DIR` | The rows of `manifest.csv` and `host-manifest.csv` of Buildroot's `make legal-info`: name, version, licence, source archive, source site and dependencies, with the SHA-256 of the saved archive from `legal-info.sha256`. A row for Linux or another declared component must carry the pinned version. Without the option the documents hold no Buildroot package. |
| Python files and `pip install` lines of the workflows | One component for OpenDot's Python tools with the SHA-256 of every file, and one test component per installed package and version. |

Like the verifier, the generator reads the files that Git tracks or would track, so the build output and the scratch files of a work tree stay out of the documents; `--no-git` walks the directory instead, and a tree without `.git` is always walked.

Both documents are a function of the inputs, `--version` and `SOURCE_DATE_EPOCH`: keys are sorted, the creation time is `SOURCE_DATE_EPOCH`, the SPDX namespace and the CycloneDX serial number are UUIDs derived from the content, and files are written through a temporary file. The generator refuses to run without `SOURCE_DATE_EPOCH`. On the merge into `t3-hp/integrated-v1-next`, without `--legal-info`, the SPDX document holds 254 packages, 360 files and 619 relationships and the CycloneDX document 253 components, 81 of them `required` and 172 `excluded`.

A licence that is no SPDX expression (the MediaTek firmware licence, a Buildroot `unknown`) becomes `NOASSERTION` in SPDX and a named licence in CycloneDX, with the original text in a comment or property, never a made-up identifier. The wake word model is in the documents with the note on its training data (`D10`), although no model is in the repository or in a default image.

### How a crate is used

A lock file lists every crate that any target and any feature could need: the agent's lock holds `windows-sys` and proc-macro crates that never reach an Echo. The table therefore records a `use` for every crate, for the target that `rust_target` names (`aarch64-unknown-linux-musl`, with `RUST_TARGET` of `buildroot/board/cannoli/post-build.sh` as its evidence):

| `use` | Meaning | SPDX | CycloneDX |
| --- | --- | --- | --- |
| `runtime` | Linked into a program of the image | `opendot:use` in the package comment | `scope` `required` |
| `build` | Never runs on an Echo: a build dependency, a proc-macro, a dependency of one, or a crate of the programs for the owner's computer or server (`opendot-flasher`, `opendot-ctl`, `opendot-ota-controller`) | the same | `excluded` |
| `test` | Reached only through a test program or a dev-dependency | the same | `excluded` |
| `unused` | In the lock, but not in the dependency graph of this target | the same | `excluded` |

The generator asks `cargo metadata --locked --offline --all-features --filter-platform` for the graph of every lock file and walks it from the workspace members. A crate reached in several ways gets the use nearest to the image. All features are on because the image is built from several feature sets, so a crate behind a feature that no image build enables still counts as `runtime`: the table errs towards shipping. It holds 207 crates from 15 lock files: 63 `runtime`, 77 `build`, 9 `test` and 58 `unused`. The dependency edges in both documents stay those of the lock, whatever the use.

```sh
cargo fetch --locked --manifest-path Cargo.toml
python3 -IB tools/generate-sbom.py --update-crate-licenses
python3 -IB tools/generate-sbom.py --check-crate-licenses
```

`--update-crate-licenses` reads `Cargo.toml` from the `.crate` archives in the cargo cache, after it has compared each archive with the checksum of the lock, runs `cargo metadata`, and rewrites the table; run `cargo fetch --locked` for every lock file first. `--check-crate-licenses` does the same and fails when the table differs. Both need the pinned cargo on the path (`CARGO` names another one; on a machine with mise, `mise exec rust@1.100.0 -- python3 ...`). Writing the documents needs no cargo and no cache: the generator reads the table and stops when a row has no `use` or the table was made for another target. The verifier only requires one table row for every locked crate and checksum.

`tools/agent-notices.py` ([agent-notices.md](agent-notices.md)) stays what it is: it writes the notice file that ships in the agent image. The SBOM describes the whole build and ships nowhere by itself.

The documents were validated once against the published JSON schemas, outside the repository because the tools must work offline: `spdx-schema.json` of SPDX 2.3 (SHA-256 `239208b7ac287b3cf5d9a9af23f9d69863971102a5e1587a27a398b43490b89b`) and `bom-1.5.schema.json` of CycloneDX (`067f7824b08653839ea050ae9e09ca48375eadc2652b0e2a299476e7db90335b`) with its `spdx.schema.json` and `jsf-0.82.schema.json`, using `jsonschema` 4.26.0: no error in either document. That was before the `use` column; the change adds no field and no value outside the schemas (a `scope`, a property, a comment line), and the validation was not repeated. The unit tests check the required fields, the identifier formats and the references themselves.

The unit tests use fixture files in the layout of Buildroot's manifest. The tools were also run on the output of `make legal-info` of the pinned Buildroot for the release image: 13 target and 23 host packages. The generator took it without a change. The verifier reported eight licence names that are no allowed SPDX expression; each was compared with the licence text that `legal-info` saves, and accepted with a reason. The generator stops at a header or a row it does not know.

## Supply-chain policy

```sh
python3 -IB tools/check-supply-chain.py
python3 -IB tools/check-supply-chain.py --legal-info out/build/legal-info --show-accepted
```

The verifier reads the files that Git tracks or would track, so an untracked file counts before its first commit (`--no-git` walks the directory instead). It prints one `FAIL` line per open finding and ends with 1 when there is one, with 2 when it cannot read its input. `--report FILE` writes the findings as JSON. A workflow that the built-in YAML reader does not understand is an error, not a pass: this includes a tab after a dash or a colon, `steps` that are not a list and `services` that are not a mapping.

| Rule | Reports |
| --- | --- |
| `action-not-pinned` | A `uses:` that is not `owner/repository@` and a 40-digit commit. Local actions (`./`) pass. |
| `workflow-permissions` | A job without `permissions` in a workflow that sets none either, `read-all` or `write-all`, or any scope above `read`. |
| `workflow-trigger` | `pull_request_target` or `workflow_run`: they run a pull request's code with the repository's token. |
| `artifact-upload` | An `actions/upload-artifact` path that does not end in one of `artifact_suffixes` (`.log`, `.config`, `.manifest`, `SHA256SUMS`: `E8-01`), an upload without a path, another action whose name says that it uploads, releases, publishes or deploys, or `gh release create` and `gh release upload` in a script. |
| `image-not-pinned` | A job container, a service, a `docker://` action, a `FROM` line, a `docker pull` or `podman pull`, or the name of an image on a public registry in a script, without `@sha256:` and 64 digits. A pulled variable passes when every value assigned to it in the file has a digest. |
| `download-unverified` | A `curl` or `wget` whose file no later line of the same file or job checks: `sha256sum`, `sha512sum`, `shasum -a 256` or `openssl dgst -sha256` that names the downloaded file, together with a comparison on that line, or on a later line that uses the variable which took the hash. A comparison is `-c`, `--check` or `--status` of the hash command, or the hash (the hash command or that variable) inside a `[`, `[[` or `test` with `=`, `==` or `!=`, or inside or piped into a `grep` for a variable or a hash, a `cmp` or a `diff`; a comparison of something else on the line is none, and neither is what `echo` or `printf` prints. A download to standard output is checked in its own line. Also an `ADD` of an address without `--checksum=sha256:` in a container file. |
| `download-piped` | A download piped into a shell or an interpreter. It cannot be accepted. |
| `clone-unpinned` | A `git clone` of a remote address, given directly or through a variable, with no later comparison of its `rev-parse` (in the same line, as for a hash) and no `checkout` of a 40-digit commit in the cloned directory: named by `-C`, `--git-dir` or `--work-tree` of that git command, or, when the command has none of them, entered by the last `cd` or `pushd` before it. |
| `pip-unhashed` | `pip install` without `--require-hashes`. |
| `cargo-not-locked` | A cargo command that resolves dependencies without `--locked`, `--frozen` or `--offline`, also behind `env`, `nice`, `timeout`, variable assignments or `mise exec ... --`. |
| `toolchain-unpinned` | `rustup toolchain install`, `default` or `update` with `stable`, `beta` or an undated `nightly` instead of a version. |
| `cargo-config` | A `.cargo/config.toml` with `source`, `registries`, `registry`, `patch` or `paths`. |
| `manifest-patch` | `[patch]` or `[replace]` in a `Cargo.toml`. |
| `lock-version` | A `Cargo.lock` whose format version is not 3 or 4. |
| `lock-source` | A locked crate from anywhere but crates.io. |
| `lock-checksum` | A crates.io crate without a SHA-256, or one name and version with two checksums in two lock files. |
| `lock-duplicate` | The same package twice in one lock file. |
| `lock-dependency` | A dependency entry that names no package of the lock, or more than one. |
| `lock-member` | A local package in a lock file that no `Cargo.toml` declares. |
| `lock-missing` | A `Cargo.toml` package that is in no lock file. |
| `lock-stale` | A `Cargo.toml` dependency that the lock entry of the package does not list. |
| `license-table` | A locked crate without a row in `crate-licenses.json`, a row with another checksum, or a row that no lock needs. |
| `license-unknown` | A licence that is empty, that is not a licence expression, or that is `unknown`, `NOASSERTION`, `NONE`, `UNLICENSED` or `proprietary`. |
| `license-non-commercial` | An `NC` licence in an expression that has no alternative free of findings. It cannot be accepted: a statement about such terms is a `disclosures` entry, a component under them is not. |
| `license-no-derivatives` | The same for an `ND` licence. |
| `license-not-allowed` | A licence outside the allowlist in such an expression: `licenses.dependencies` for crates, `licenses.project` for OpenDot's own packages, `licenses.buildroot` for `legal-info` rows. |
| `license-undeclared` | An OpenDot crate without `license`, or a repository without a `LICENSE`, `LICENCE` or `COPYING` file at its root (`D1`). |
| `disclosure-unlisted` | A line that mentions a non-commercial or no-derivatives licence (`BY-NC`, `BY-ND`, "non-commercial", "no derivatives") and is not listed under `disclosures`. |
| `disclosure-missing` | A listed disclosure whose text is no longer in its file. It cannot be accepted: the disclosure is the point. |
| `forbidden-file` | A tracked file with one of `forbidden_suffixes`: models, images, dumps, device trees, kernel modules, keys. It cannot be accepted. |
| `accepted-stale` | An `accepted` entry that matches no finding any more. It cannot be accepted, so the list only shrinks by hand and never hides a fixed problem's return. |
| `accepted-evidence` | An `accepted` entry whose `evidence` line is gone from the file it names. It cannot be accepted. |

An `OR` in a licence expression is satisfied by one alternative without a finding, an `AND` needs both sides, and `WITH` is allowed for the listed `exceptions`. `MIT OR CC-BY-NC-4.0` therefore passes, `MIT AND CC-BY-NC-4.0` is `license-non-commercial`, and an expression with no clean alternative reports every finding of every alternative. Buildroot writes its licences as a list with commas; the verifier reads the list as `AND`.

### The policy file

`tools/supply-chain/policy.json` holds the allowlists and three lists that keep the verifier honest about what it does not enforce yet.

| Key | Meaning |
| --- | --- |
| `accepted` | Findings that are known and stay open: `rule`, `path`, `subject` (as printed in the `FAIL` line) and a `reason`. An entry covers one line; for a Buildroot package it is the name with the version, so a new version is looked at again; a subject on several lines of the file needs their number as `count`, and one line more or fewer opens the finding again. `download-unverified` and `clone-unpinned` also need `evidence`: a `path` and the exact `text` of the line that does the check elsewhere, for example the script that a later step hands the archive to. |
| `disclosures` | Intended statements about non-commercial or no-derivatives terms: `path`, the `text` of the line and a `reason`. This is how the notes on the WHAM! training data (`D10`) in the README, the documents and the scripts stay in the tree without failing the check, and how the removal of one is noticed. |
| `disclosure_exempt` | Files that the mention scan skips whole: the two tools and their tests, which hold the patterns, this document, which describes them, and the training notes, corpus list and licence code of `tools/wake-word-train`, which are about such terms throughout. The policy file and the crate licence table are always skipped. A listed file that does not exist is a `disclosure-missing`. |

The verifier reports 0 open and 19 accepted findings: 7 `pip-unhashed`, 6 `download-unverified` with evidence, 3 `image-not-pinned` and 3 `license-not-allowed`. Two entries carry a `count`. With `--legal-info` eight more are accepted: `autoconf`, `flex`, `pkgconf` and `xz`, which only run on the build host, and `busybox`, `dropbear`, the MT7663 firmware and the prebuilt toolchain, which are in the image or have a part in it. Their licence names in Buildroot are no SPDX identifiers. The policy knows them by version. The three licences are Zlib (`foldhash`, below `serde_json` in `opendot-flasher`), NCSA (`libfuzzer-sys`, in the fuzz targets) and MPL-2.0 (`serialport`); no crate of the image is among them.

### Limits

The script rules read shell text, they do not run it. A check is tied to its download or clone by the name of the file or directory, as text: a check of a file with the same name in another directory passes, and so does one that a condition skips. A list of checksums (`sha256sum -c SHA256SUMS`) names no downloaded file, so such a download is reported and needs an `accepted` entry with the line of the check as `evidence`. The directory of a clone check is followed through `cd`, `pushd` and `popd` as they are written, not through the end of a subshell or a function, and a `popd` always counts as leaving. What a hash or a revision is compared with is not read: a comparison with an empty string passes. Two findings of one subject on the same line count once. A command behind a wrapper with a valued option (`sudo -u user curl`), inside a quoted string or built from variables is not seen. The verifier does not check that a job selects a Rust version (`D8`) or that apt packages are pinned (`E7-02`). A crate without a usable checksum is reported under `lock-checksum` and again under `license-table`, and an OpenDot crate with a non-commercial licence under `license-non-commercial` and `disclosure-unlisted`. Licences come from the checked-in table and from `legal-info`; the verifier does not read licence texts.

## CI

`.github/workflows/supply-chain.yml` runs the three test files, the verifier, the crate licence table check and the generator twice, and compares the two SBOM pairs byte for byte. It has read-only `permissions` and uploads two files: `supply-chain.log`, the verifier's output, and `SHA256SUMS`, the checksums of the two SBOM documents of that commit. It uploads no binary and no SBOM (`E8-01`): anyone gets the same documents from the commit with the command at the top of the SBOM section, and can compare them with the checksums. The job has no Buildroot output, so its documents are those without `--legal-info`; the SBOM of a release is made where the image is built.

## Tests

| Command | Checks |
| --- | --- |
| `python3 -IB tools/generate_sbom_test.py` | 77 tests on fixture trees: lock files, licence normalisation, the use of a crate from fixture dependency graphs and a stand-in cargo, the component table and its evidence, `legal-info` rows, the file listing with and without Git, both document formats, equal output on repeated runs and with files created in another order, and the repository's own tables |
| `python3 -IB tools/check_supply_chain_test.py` | 166 tests: the YAML reader, every rule with a passing and a failing case, the policy file, accepted and stale entries, the command line, and the repository itself (0 open findings, every rule named in this document, the upload paths of the workflow above) |
| `sh tools/test-build-image-pin.sh` | 11 checks of the Buildroot pin in `tools/build-image.sh` with stand-ins for docker, git and make |

## Integration 2/2

Branch `t3-hp/reproducible-sbom`, based on `t3-hp/integrated-v1-candidate` at `42cc947`.

| File | Change |
| --- | --- |
| `tools/build-image.sh` | The Buildroot checkout must be clean and report the pinned version |
| `bootctl-ubi/lab/cannoli/ota.py` | Sorted ramdisk |
| `tools/test-build-image-pin.sh` | New |
| `tools/generate-sbom.py`, `tools/generate_sbom_test.py` | New |
| `tools/check-supply-chain.py`, `tools/check_supply_chain_test.py` | New |
| `tools/supply-chain/components.json`, `crate-licenses.json`, `policy.json` | New |
| `.github/workflows/supply-chain.yml` | New |
| `docs/reproducible-sbom.md` | New |

Test merges with `git merge-tree`, 23 December 2026. No conflict comes from this branch: where a merge conflicts, the same files conflict when the base alone is merged.

| Branch | Conflicts | Verifier on the merged tree |
| --- | --- | --- |
| `t3-hp/integrated-v1-complete` at `434747ce` | none | 38 open, all expected |
| `t3-hp/usb-flasher-kit` | none | 0 open |
| `t3-hp/mega-audit-perfection` | none | 2 `disclosure-unlisted` in `docs/mega-audit-report.md` |
| `t3-hp/repo-opensource-polish` | `README.md`, `.github/workflows/image.yml` (the base's, with that branch) | after the conflicts are resolved; contained in `t3-hp/integrated-v1-complete` |
| `t3-hp/security-fuzzing` | `.gitignore`, `README.md`, `ota/src/boot_ssh.rs` (the base's) | 1 `action-not-pinned`, 12 `license-table` |
| `t3-hp/uboot-wifi-ota` | `docs/bootctl.md`, `ota/src/service.rs` (the base's) | 1 `action-not-pinned` (one use more than the `count` of its entry), 2 `license-table` |
| `t3-hp/web-flasher` | `README.md` (the base's) | 2 `action-not-pinned`, 108 `license-table` |
| `t3-hp/wake-word-open-dataset` | `.gitignore`, `tools/check-observer-image.sh` (the base's) | 2 `disclosure-missing`, 31 `disclosure-unlisted` |

The branch at `ceb0c4f8` was merged into `t3-hp/integrated-v1-next`, which starts at `t3-hp/integrated-v1-complete` `799b3ab6`. That commit is newer than the one in the table and already held the flasher, the fuzz suite, the U-Boot updates and the wake word training, so the merge needed more than the test merge above:

1. `tools/build-image.sh` conflicted. Both sides stay: first the check of the version that Buildroot reports, then the list of kernel fragments.
2. 32 of 48 `accepted` entries are gone. The integrated branch pins every action (14), uploads no binaries (12) and declares the licences (6). Three `license-not-allowed` entries are new.
3. `disclosures` has the GPL texts in `LICENSES/`, `echo64/mic/LICENSE`, the README, `docs/licensing.md`, `docs/satellite.md` and the scripts that fetch or check the wake word models. The files of the wake word training are in `disclosure_exempt`.
4. The crate table was made again for all 15 lock files. `rust_roles` in `components.json` names the programs that are not in the image.
5. `project.license` is `MIT OR Apache-2.0`, and the evidence lines for the wake word model follow the current `tools/wake-word-models.sh`.

Any later branch follows three rules. A new or changed `Cargo.lock`, or a changed feature or dependency kind in a `Cargo.toml`, needs `--update-crate-licenses`. A new statement about non-commercial terms needs a `disclosures` entry, and a document that is about such terms throughout (the training notes of `t3-hp/wake-word-open-dataset`) goes into `disclosure_exempt`. A finding is fixed, or accepted with a reason that names the audit finding or the script that does the check, and with a `count` when it is on several lines.

After the merge run:

```sh
sh tools/test-build-image-pin.sh
python3 -IB tools/generate_sbom_test.py
python3 -IB tools/check_supply_chain_test.py
python3 -IB tools/check-supply-chain.py
python3 -IB tools/generate-sbom.py --check-crate-licenses
```

The last command needs cargo `1.100.0` and the fetched crates, as above.
