# Notices for the ARM64 agent

At `00353e9a` the Cannoli image installs the agent's third-party notices under `/usr/share/licenses/opendot-agent/` in both profiles. The satellite profile (`OPENDOT_SATELLITE=1`, [satellite.md](satellite.md)) adds `satellite-crates.txt` and the wake word model notices. Its binary has the features `satellite`, `announce-https` and `speaker-output`, so it has the local package `opendot-speaker-dsp` more than the UL9 profiles and lists the 37 registry packages of the HTTPS profile and the [wake-word NOTICE](../wake-word/NOTICE). Keep this directory with the binary when copying it out of an image. For profile selection see [the HTTPS build](agent-image-https.md).

| File | Contents |
| --- | --- |
| `crates.txt` | Package names, versions, declared licence expressions, Cargo.lock checksums, licence texts and additional attributions |
| `observer-crates.txt` | Separate dependency notices for the optional read-only boot observer, present only in images that include it |
| `datastore-crates.txt` | The same for `opendot-data-save` (profile `datastore`), present only in images built with [`OPENDOT_WRITABLE_DATA=1`](writable-userdata.md) |
| `COPYRIGHT-library.html` | Standard library copyright document from the Rust sysroot used for the build |
| `licenses/*.txt` | Companion Rust distribution texts, including the LLVM and GCC exceptions |
| `musl-COPYRIGHT` | musl 1.2.5 COPYRIGHT and the Arm and Sun notices for linked string and math objects. See [the upstream register](upstream.md). |

## How the list is built

The same Cargo invocation that produces the executable writes JSON diagnostics to the agent build directory. [The generator](../tools/agent-notices.py) reads compiler artifacts including cached units, checks the selected feature against the requested profile, and compares the set of registry packages with the reviewed versions. This includes build dependencies to avoid omitting a notice on account of host and target classification. The list is deliberately broader than the linked code. The default and HTTPS profiles expect only the local agent, peripherals and ultrasound presence packages.

The [optional boot observer](bootctl.md#optional-read-only-cannoli-observer) has a separate Cargo workspace. Its `observer` profile uses `bootctl-ubi/Cargo.lock`, the `opendot-bootctl` and `opendot-bootctl-ubi` packages in the build tree and exactly the `cannoli-read-only` feature on the binary. The generator checks 17 registry packages including build dependencies and 33 notice files. The Rust distribution and musl notices are shared with the agent. Keep the whole directory when distributing either executable. The observer log and generated text in the build directory are `observer-cargo.json` and `observer-crates.txt` respectively.

The generator matches each registry package to the lockfile and reads its unpacked manifest and reviewed notice files. It relies on Cargo to verify the fetched package. The checksum printed in the text is the archive checksum from the lockfile. It does not authenticate a subsequently edited cache. Use trusted build inputs. Keep the Cargo log private because paths can identify the build machine.

The curve25519-dalek acknowledgements include the Go Authors BSD terms and the Bas Westerbaan notice. The build requires the acknowledgements in both profiles. For ring the six files include both nested once_cell licences and the fiat licence. The generator also collects source copyright lines for ring, rustls-webpki and untrusted, including ring's assembly generators. A version change requires checking the reviewed files, source grants and holder lines again. The scanner handles single-line attributions. It cannot determine licence obligations automatically. The fiat licence refers to an AUTHORS file absent from the ring archive. No list from another release was substituted.

The Rust toolchain contributes code outside Cargo's package list. Link maps for both profiles showed self-contained libc, libunwind and compiler builtins. The libc archive in the pinned ARM64 target reported 1.2.5. Review the toolchain notices and linked objects again on a Rust upgrade. A change to the set of Rust distribution texts requires reviewing the post-build checks and their fixtures.

## Standalone UL9 ring build

The tested `ul9-ring` profile uses the workspace `Cargo.lock` and the Cargo JSON log for the standalone `opendot-agent` build. The checked log records 31 crates.io packages including build dependencies and five local packages (`opendot-agent`, `opendot-peripherals`, `voice-input`, `micprobe`, and `wake-word`); since then `opendot-ultrasound-presence` has become the sixth. No image has been built with it yet. The binary targets `aarch64-unknown-linux-musl` with exactly `ul9-button`, `ul9-improv`, `ul9-input`, and `ul9-ring`.

From the repository root, use the build log and its unpacked Cargo sources to generate the notice file.

```sh
python3 -I -B tools/agent-notices.py ul9-ring /path/to/build.json /path/to/crates.txt
```

The generator includes [the wake-word NOTICE](../wake-word/NOTICE) and the Apache-2.0 and BSD-3-Clause texts for the TensorFlow microfrontend and KISS FFT code adapted into the Rust frontend. Check the provenance and licence terms of wake models separately.

Review the Rust toolchain notices and the runtime components separately from the Cargo report. The checked binary dynamically requires musl (`libc.so`), ALSA (`libasound.so.2`), and GCC's runtime (`libgcc_s.so.1`). Verify notices against the toolchain and libraries used for the build, and check corresponding source availability and redistribution terms separately.

## Standalone UL9 button build

The `ul9-button` profile checks the 25 crates.io packages of the default agent and the same local packages as `ul9-ring`, and adds the same wake-word notices. The binary must list exactly `ul9-button` and `ul9-input`. The `ul9-improv` feature adds the Improv writer and with it the `ring` crate and its build dependencies, so a log that enables `ul9-improv` or `ul9-ring` or lacks either required feature is refused. The ring profile likewise refuses a button log, and either profile refuses a package set that differs from its reviewed one.

```sh
python3 -I -B tools/agent-notices.py ul9-button /path/to/build.json /path/to/crates.txt
```

`post-build.sh` runs this generator for `OPENDOT_UL9_BUTTON=1` and installs the result as `ul9-button-crates.txt`. The binary requires the same musl (`libc.so`), ALSA (`libasound.so.2`) and GCC runtime (`libgcc_s.so.1`) as the ring build. Review the runtime components and the wake model provenance separately, as for the ring build.

## Reproduction and limits

Run `python3 -I -B tools/agent-notices-test.py` with Python 3.11 or later and `sh tools/test-agent-image-https.sh` before either image build. For an independent check use the Buildroot host's unsquashfs to extract the directory from each SquashFS. Compare the licence texts with the locked sources and the compiler sysroot. The build refuses missing required inputs and replaces stale files when switching profiles.

| Measured on ARM64 builds | Default | HTTPS |
| --- | ---: | ---: |
| Registry packages for target | 23 | 31 |
| Registry packages including build dependencies | 25 | 36 |
| Complete crate licence files | 50 | 75 |
| Notice text bytes in `crates.txt` | 292383 | 419696 |
| SquashFS bytes | 6774784 | 7266304 |
| Increase over the previous system in KiB | 124 | 132 |

A separate negative test removed the curve25519-dalek acknowledgements from a copy of the verified sources. Both profiles refused the incomplete input and kept the previous output intact.

The generator passed 76 tests. The post-build and profile suite passed 99 checks each under sh, dash and bash. ShellCheck passed at warning level. No GitHub workflow ran.

The offline check used Buildroot 2026.02.3, Rust 1.100.0 and the ARM64 musl target. Each extracted directory contained 15 regular files, mode 0644. The crate text matched a second generation using sources unpacked from the original archives after checking all 36 archive hashes against Cargo.lock. Removing ring's nested fiat licence stopped generation and preserved the preceding output. A cached default rebuild after HTTPS produced the same notice bytes. The two profiles were also built in succession against the same incremental Buildroot tree. The two static agent executables matched their pre-notice counterparts.

Both kernels accepted their own system and rejected the other profile and the stock loader policy. All 15 FIT configurations per profile passed verification with disposable test keys. The extracted HTTPS agent passed 159 checks with Home Assistant Core 2026.12.2 under ARM64 user emulation. Both images were signed again under a shared disposable key for the [supervised QEMU lab](ubi-current-results.md). Twelve alternating transfers and four trial confirmations passed on synthetic NAND. No device was written.

These checks cover the agent and its build inputs. They do not clear a complete firmware distribution. The local packages had no licence declaration at the time of these checks; since 22 December 2026 they declare `MIT OR Apache-2.0` ([licensing.md](licensing.md#the-decision)). The rest of the system, corresponding sources, firmware terms and redistribution policy require separate review. The optional HTTPS workflow still skips uploads.
