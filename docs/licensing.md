# Licensing

Status: 22 December 2026. The inventory was measured at `d6509d4`; crates added since are in [Own crates](#own-crates). This is an engineering analysis, not legal advice. Where it says "compatible", it follows the published positions of the [FSF](https://www.gnu.org/licenses/license-list.html#apache2) and the [ASF](https://www.apache.org/licenses/GPL-compatibility.html).

## The decision

Jakub decided on 22 December 2026:

- **`MIT OR Apache-2.0`** for every part that declared no licence. Parts with a declared licence keep it.
- **`Copyright (c) 2026 The OpenDot authors`** as the holder line. The authors are the people in the Git history. Coding agents wrote a large part at their direction; how far that part is protected by copyright differs by country, and the licence covers whatever is.
- echo64's audio processing (GPL-2.0-only) is **not linked** into an agent that contains the wake word or `ring` (Apache-2.0). It may only run in its own process. See [The GPL-2.0-only boundary](#the-gpl-20-only-boundary).

Where it is written down:

| What | Where |
|---|---|
| The two texts with the holder line | [LICENSE-MIT](../LICENSE-MIT), [LICENSE-APACHE](../LICENSE-APACHE) (unchanged from apache.org) |
| The licence of a crate | `license` in its `Cargo.toml`; `tools/check-repo.py` fails without one |
| Every file without an SPDX line, and the exceptions from the default | [REUSE.toml](../REUSE.toml) |
| The licence of a contribution | [CONTRIBUTING.md](../CONTRIBUTING.md#licence-of-contributions) |

There is no root `NOTICE`: Apache-2.0 asks for one to be kept, not to be made. `wake-word/NOTICE` and echo64's `NOTICE` stay where they are.

`REUSE.toml` was read with the [REUSE tool](https://reuse.software/) (`reuse lint`). It finds a licence and a holder for every file. The project still fails the lint as a whole for one reason: files from Linux and echo64, and a few test programs, use the old identifier `GPL-2.0`, for which REUSE wants a text of its own. It means `GPL-2.0-only`, and `tools/check-repo.py` treats it so.

## Options for the root licence

The comparison behind the decision, kept for the next time the question comes up.

| Choice | With the crates and the wake word (Apache-2.0 parts) | With OpenDot's GPL-2.0-or-later crates in one binary | With GPL-2.0-only code in one binary, wake word and `ring` left out | What others may do | Assessment |
|---|---|---|---|---|---|
| **`MIT OR Apache-2.0`** | yes | yes, the binary is GPL | yes, through MIT | Anything, with the notice; Apache-2.0 adds a patent grant | **Chosen.** The usual choice for Rust. Code can move to the kernel, U-Boot, echo64, ESPHome or WallView |
| `MIT` | yes | yes, the binary is GPL | yes | Anything, with the notice | Good. The same as WallView and TECHO5. No explicit patent grant |
| `Apache-2.0` | yes | yes, the binary is GPL-3.0 | **no** | Anything, with the notice; patent grant | Avoid. It would put the agent's own code on the wrong side of the GPL-2.0-only boundary |
| `GPL-2.0-or-later` | yes, the binary is GPL-3.0 | yes | yes, the binary is GPL-2.0 | Changes that are distributed must be published under the GPL | Good when copyleft is the goal. The same as `bootctl` and `ota` today |
| `GPL-3.0-or-later` | yes | yes, the binary is GPL-3.0 | **no** | As above, and a device sold with a signed image needs the information to install a changed one | Possible, but no code can go to Linux or U-Boot, and echo64's processing cannot be linked under its present licence |
| `GPL-2.0-only` | **no** | yes | yes | As GPL-2.0-or-later | Not possible with the wake word or `ring` |

No row changes the wake word (a rewrite of Apache-2.0 code) or echo64 (GPL-2.0-only). Neither belongs to OpenDot, so neither can be relicensed here.

The choice also does not have to be the same for all parts. The GPL-2.0-or-later crates can keep their licence under every row. Jakub can also relicense them later, as far as Jakub is their only author.

## Before publishing an image

CI uploads no image, kernel or U-Boot binary: a published artifact is a distribution and would need all of this. `tools/check-repo.py` allows uploads of logs, `.config` files, manifests and `SHA256SUMS` only. A release that contains binaries has, **in the same release**:

1. The complete output of Buildroot's `make legal-info` for the exact build, with the corresponding source of every GPL and LGPL part: Linux with all patches, BusyBox, `mtd-utils`, alsa-lib, alsa-utils and the rest. `tools/make-source-bundle.sh NEW_DIR` makes it from a clean tree after a finished image build with the same options, checks that nothing of the list is missing, and adds the repository at that commit and the notices of the image. U-Boot is built outside Buildroot, so its source with the patches is a separate archive. The build configuration and signing instructions belong to it; the private key does not.
   The Linux source comes in two layers. Unpack the archive, copy `drivers`, `include` and `sound` from `echo64-mt8519-612/` over it, apply the numbered patches of that directory, and then the patches that `series` lists. Buildroot does not know the first layer, because a hook in `buildroot/external.mk` adds it, and a second hook puts it next to the archive. The Rust programs of the image are built outside Buildroot's packages; their source is the repository archive and the crates of `Cargo.lock`.
2. `LICENCE.mediatek` with the Wi-Fi firmware, after a check of its redistribution terms.
3. The notices of the agent, of the other Rust programs and of the observer ([agent-notices.md](agent-notices.md)).
4. No wake word model. The stock wake word models are Apache-2.0, © Open Home Foundation. The training data their publisher documents includes [WHAM!](https://wham.whisper.ai/), which is licensed CC BY-NC 4.0 (non-commercial). Whether that term reaches the weights is not settled law, and OpenDot takes no position on it. `OPENDOT_WAKE_WORD=local` builds an image with a model you trained yourself, only from CC0, CC BY 4.0, MIT and Apache-2.0 data; the shipped recipe does not reach its own limits yet ([wake-word-training.md](wake-word-training.md)). An image with a model is for the person who built it, and CI uploads nothing from such a build.
5. For a binary under GPL-3.0, look at section 6 (installation information). It matters when a device is sold or handed over with the image, because production images start only with OpenDot's signature.

## The GPL-2.0-only boundary

echo64 has `dsp/` (speaker equalizer, compressor, limiter) and `mic/` (echo cancellation). Both are GPL-2.0-only; files without an SPDX line fall under echo64's `NOTICE`, which says GPL version 2. OpenDot carries only `mic/`, as [a program of its own](mic-ipc.md) that is off by default; `dsp/` [stays out completely](audio-dsp-aec.md#speaker-dsp-excluded). An earlier proposal was to compile both into the agent. This section says why that is not possible.

GPL-2.0-only allows no added conditions. Apache-2.0 has some, among them its patent clause, so one program cannot satisfy both. GPL-3.0 accepts them, which is why "or later" is safe and "only" is not. The Apache-2.0-only parts are:

| Part | Where it is linked | Can it be replaced? |
|---|---|---|
| `wake-word/src/frontend.rs`, a rewrite of the TensorFlow microfrontend | Every agent that captures: `simulated-voice-input`, `ul9-input`, `ul9-button`, `ul9-improv`, `ul9-ring` | Only by a front end written without that source, which the models may not accept |
| `ring` 0.17.14, `Apache-2.0 AND ISC` | `announce-https`, `weekly-lab`, `ul9-improv`, `ul9-ring` and the programs `opendot-improv` and `opendot-improv-ble` | `rustls` takes other providers; the Improv store would need another cipher crate |

Every other Rust package in an agent can be taken under MIT, BSD-3-Clause or ISC. The UL9 agents also load alsa-lib (LGPL-2.1-or-later) and GCC's runtime (GPL-3.0-or-later with the runtime library exception) as shared libraries, which is allowed on both sides. The LLVM parts of the Rust runtime carry an exception made for GPL-2.0.

| How the processing runs | One program? | Result |
|---|---|---|
| Compiled into the agent through FFI | yes | **Not distributable** with the wake word or `ring`. The default agent without them could do it, and the whole binary would then be GPL-2.0-only |
| As an ALSA plugin that the agent opens (`libasound_module_pcm_*.so`) | yes: `libasound` loads the plugin into the agent | **The same problem.** An ALSA name in between does not separate the programs. A static agent cannot load it anyway |
| As an ALSA plugin that only `aplay` or `echo-dsp-play` opens | yes, but without agent code | Fine |
| As a separate program with a pipe, a socket, shared memory or an ALSA loopback card in between, exchanging plain audio blocks and simple settings | no | **Fine.** Each program keeps its licence, and both can be in one image |

The FSF [draws the line](https://www.gnu.org/licenses/gpl-faq.html#MereAggregation) at separate programs that exchange simple data, not at the mechanism alone. Sharing echo64's headers or complex internal structures over shared memory would weaken the separation, so OpenDot should define the format itself.

**Design.** `echo-micd` and its client `mic-ipc` implement it for the microphones; the agent does not use them yet. The speaker has OpenDot's own processing in `speaker-dsp`, which needs no helper.

1. The agent keeps the microphone device, the Mute gate and the speaker device.
2. A small helper, `GPL-2.0-only` with echo64's code, gets only audio that the gate has released, over a socket, and returns the cleaned channel.
3. The helper opens no device and needs no privileges. When the gate closes, the agent stops sending, discards what comes back and restarts or resets the helper. When the helper dies or is late, the client reports it and the block it returns is silent.
4. The added delay and CPU time have to be measured; nothing about them is known yet.

Other ways, in order: ask echo64's author for "GPL-2.0-or-later" or an exception for the files in `dsp/` and `mic/` (Jakub has to ask), or write the processing independently. With "or later", the library could be linked and the agent binary would be GPL-3.0.

Lab binaries that never leave the machine are not distributed, so they are not affected. That includes tests that link both sides. A published CI artifact is a distribution, which is why CI publishes none.

## Licences in the repository

[LICENSES/](../LICENSES) has the text for every identifier used in a file, in `REUSE.toml` or in a `Cargo.toml`, taken from the [SPDX list](https://github.com/spdx/license-list-data) 3.27.0. `tools/check-repo.py` fails when one is missing. The texts there show which licences occur; [LICENSE-MIT](../LICENSE-MIT) and [LICENSE-APACHE](../LICENSE-APACHE) are the ones that license OpenDot's own code. [CDLA-Permissive-2.0](../LICENSES/CDLA-Permissive-2.0.txt) is there for the certificate list in the agent and is an unchanged copy of the file in the package `webpki-roots` 1.0.12.

### Own crates

| Crate | Declared licence | Links GPL code | Links Apache-2.0-only code |
|---|---|---|---|
| `agent` | `MIT OR Apache-2.0` | `bootctl` and `bootctl-ubi`, only with `weekly-lab` and in tests | `ring` and the wake word, by feature |
| `peripherals` | `MIT OR Apache-2.0` | no | `ring`, only with `improv-store` |
| `improv-ble` | `MIT OR Apache-2.0` | no | `ring` |
| `ultrasound-presence` | `MIT OR Apache-2.0` | no | no |
| `voice-input` | `MIT OR Apache-2.0` | no | no |
| `mic-ipc` | `MIT OR Apache-2.0` | no: it starts `echo-micd` as a separate program | no |
| `speaker-dsp`, `tools/speaker-cal` | `MIT OR Apache-2.0` | no | no |
| `tools/micprobe` | `MIT OR Apache-2.0` | no | no |
| `tools/accel` | `MIT OR Apache-2.0` | no | no |
| `tools/room-temp` | `MIT OR Apache-2.0` | no | no |
| `tools/acoustic-emi-diag` | `MIT OR Apache-2.0` | no | no |
| `tools/opendot-ctl` | `MIT OR Apache-2.0` | no | no |
| `tools/player-loop` | `MIT OR Apache-2.0` | no | no |
| `datastore` | `MIT OR Apache-2.0` | no | no |
| `tools/wake-word-train/harness` | `MIT OR Apache-2.0` | no | the wake word |
| `wake-word` | `Apache-2.0 AND BSD-3-Clause` | no | is itself |
| `bootctl`, `ota`, `ota-sim` | `GPL-2.0-or-later` | is itself | no |
| `tools/opendot-flasher`, and the page in `web-flasher/` | `GPL-2.0-or-later` | is itself; its Bluetooth part builds in libdbus (`AFL-2.1 OR GPL-2.0-or-later`) | no |
| `security-fuzz`, `security-fuzz/fuzz` | `GPL-2.0-or-later` | `bootctl` | `ring` and the wake word; a test program that is never distributed in an image |
| `bootctl-ubi`, `bootctl-ubi/pair` and its four members | `GPL-2.0-or-later` | is itself | no |

The feature `weekly-lab` puts GPL-2.0-or-later code and `ring` into one binary. That is allowed, and the binary is then GPL-3.0. If a production agent links `bootctl` one day, the same holds for it. Asking the `opendot-bootctl` program or the controller socket keeps the agent under its own licence.

Outside the crates, `custom_components/`, the scripts in `tools/`, the init scripts, the Buildroot files and the documentation carry no header, except files with an SPDX line; `REUSE.toml` gives them `MIT OR Apache-2.0`. Kernel and U-Boot patches change or add files that carry one. 27 C, header and device tree files outside echo64's folder have none, and for some of them the choice was not free:

- `buildroot/board/cannoli/mt8519-amazon-cannoli-ro.dts` and `-ram.dts` include echo64's GPL-2.0-only device tree, so they are GPL-2.0-only.
- Test code built into a Linux kernel needs a licence that GPL-2.0 accepts, which MIT is: `tools/amp-probe/workqueue.c`, `tools/input-probe/keys.c`, `tools/led-probe/{bus,probe,ring}.c`, `tools/light-probe/bus.c` and `tools/watchdog-restart/monitor.c`.
- `stage1/init`, `stage1/assemble.sh` and `post-image.sh` in `buildroot/board/cannoli/` contain parts adapted from echo64's GPL-2.0-only scripts and follow that licence. The package `opendot-stage1` already says so.
- The rest are test programs in `tools/`, `bootloader/u-boot/tests/test_opendot_key.c` and `tools/micprobe/uml/board.dts`, and have the root licence.

### Third-party parts

| Part | Licence | What OpenDot has of it | Notice |
|---|---|---|---|
| echo64 `c5a3c40e`: kernel patches, drivers, device trees, kernel config | GPL-2.0-only; some files GPL-2.0-or-later, `GPL-2.0 OR MIT` or ISC | Copied to `buildroot/board/cannoli/echo64/`; hardware data rewritten for U-Boot; the Stage 1 `init` and image checks adapted from its scripts | `LICENSE`, `NOTICE` and `LICENSES/MIT` there; complete |
| echo64 `f42fe4ed`: `mic/` | GPL-2.0-only | Copied to `buildroot/board/cannoli/echo64/mic/` without its daemon, ALSA plugin and control program; built only as the separate program `echo-micd`, off by default | `LICENSE` and `SOURCE` there, installed with the program, and the same `NOTICE` |
| Linux 6.12.120 | GPL-2.0-only | Patches in `buildroot/patches/linux/`; source fetched | In each file |
| Dropbear 2026.91 | MIT | Patch in `buildroot/patches/dropbear/`; source fetched | `REUSE.toml` and the package's `LICENSE` |
| U-Boot v2026.10 | GPL-2.0-or-later as a whole. Nine OpenDot files and parts of `mtk-snand` are GPL-2.0-only, so the built loader is too | Patches and new files in `bootloader/u-boot/`; source fetched | SPDX lines |
| mtk-openwrt/u-boot `99042fe2`, `mtk-snand` | `GPL-2.0 OR BSD-3-Clause` for five files, GPL-2.0 for the others | Patches; source fetched at build time | In the fetched files |
| TensorFlow v2.19.0 microfrontend | Apache-2.0 | Rewritten in `wake-word/src/frontend.rs` | `wake-word/NOTICE` with the changes named, and the text; complete |
| KISS FFT | BSD-3-Clause | Its fixed-point transform, rewritten in the same file | The same; complete |
| micro-wake-word-models `40ff33f5` | Apache-2.0 | Nothing in Git; three models downloaded with SHA-256 checks. The training data the publisher documents includes WHAM! (CC BY-NC 4.0) | `LICENSE` and `NOTICE` are fetched with SHA-256 checks and installed unmodified beside the model, with `PROVENANCE.json` |
| micro-wake-word `4665173c` | Apache-2.0 | Nothing in Git; nine files downloaded with SHA-256 checks when somebody trains a model | Not in an image |
| musl 1.2.5 | MIT, with BSD parts | Linked into the static agent | `agent/licenses/musl-COPYRIGHT`; complete |
| Rust 1.100.0 standard library | `MIT OR Apache-2.0`, LLVM parts with exception | Linked into every Rust binary | Installed by the image build |
| alsa-lib and GCC's runtime | LGPL-2.1-or-later; GPL-3.0-or-later with the runtime library exception | Shared libraries of the UL9 agents; fetched or from the toolchain | Buildroot `legal-info`; check the toolchain's part by hand |
| MediaTek MT7663 firmware | `LICENCE.mediatek` | Nothing in Git; fetched at build time | Buildroot `legal-info` |
| Buildroot 2026.02.3 and its packages | Each its own; Buildroot itself GPL-2.0-or-later | Fetched | Buildroot `legal-info` |
| WallView | MIT, also Jakub's | Agent rules, `tools/echo-lock.sh` and `tools/coord-digest.sh`, adapted | The adapted files were written by the same holder. Any other file from WallView keeps its MIT notice |
| TECHO5 and TECHO5 Dot | MIT | Facts and behaviour, no code | None needed; credited in the README |
| ESPHome | GPL-3.0 for the C++ runtime, MIT for the rest | Protocol behaviour, no code | None needed |
| aioesphomeapi, Home Assistant | MIT; Apache-2.0 | Behaviour, no code; used by the tests | None needed. `tools/ha-core-loss.patch` changes a Home Assistant file and stays under Apache-2.0 |

[upstream.md](upstream.md) is the register with commits, files and what was sent upstream.

### Registry crates

The repository has 15 lock files with 208 packages from crates.io. [`tools/supply-chain/crate-licenses.json`](../tools/supply-chain/crate-licenses.json) lists every one with its licence and its use, and [reproducible-sbom.md](reproducible-sbom.md) describes how that table is made and checked. All declare a licence, and none is under the GPL or LGPL without another choice. One is under the MPL without another choice: `serialport` 4.10.1 (MPL-2.0) in `tools/opendot-flasher`, a program for the owner's computer. It is not in the image. Whoever publishes a binary of that program has to say where the source of `serialport` is.

The table below covers the crates of the root workspace, `bootctl-ubi` and its lab programs: 91 packages. "Linked into" was read with `cargo tree --target aarch64-unknown-linux-musl -e normal`: "agent" means every agent, "HTTPS" the feature `announce-https`, "Improv" `ul9-improv` and `ul9-ring`, and "observer" the read-only boot observer. The rest serve builds, tests, the update controller or other systems.

| Licence | Linked into | Packages |
|---|---|---|
| (MIT OR Apache-2.0) AND Unicode-3.0 | build, test or other target | unicode-ident 1.0.27 |
| Apache-2.0 AND ISC | HTTPS, Improv | ring 0.17.14 |
| Apache-2.0 OR ISC OR MIT | HTTPS | rustls 0.23.49 |
| Apache-2.0 OR MIT | HTTPS | zeroize 1.9.2 |
| Apache-2.0 OR MIT | agent | chacha20poly1305 0.11.0, cmov 0.5.4, ctutils 0.4.9, poly1305 0.9.1, snow 0.10.3 |
| Apache-2.0 OR MIT | build, test or other target | autocfg 1.5.2, base16ct 1.0.0, base64ct 1.8.3, const-oid 0.10.3, crypto-bigint 0.7.12, der 0.8.3, ecdsa 0.17.1, elliptic-curve 0.14.3, p256 0.14.0, pkcs8 0.11.0, primefield 0.14.0, primeorder 0.14.0, sec1 0.8.1, serdect 0.4.3, spki 0.8.1, wnaf 0.14.1 |
| Apache-2.0 OR MIT | observer | ed25519 3.0.0, signature 3.0.0 |
| Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | build, test or other target | wasi 0.11.1+wasi-snapshot-preview1 |
| BSD-3-Clause | agent, observer | curve25519-dalek 5.1.0, subtle 2.6.1 |
| BSD-3-Clause | observer | ed25519-dalek 3.0.0 |
| CDLA-Permissive-2.0 | HTTPS | webpki-roots 1.0.12 |
| CC0-1.0 OR Apache-2.0 OR Apache-2.0 WITH LLVM-exception | build, test or other target | blake3 1.8.9 |
| CC0-1.0 OR MIT-0 OR Apache-2.0 | build, test or other target | constant_time_eq 0.6.2 |
| ISC | HTTPS | rustls-webpki 0.103.17 |
| ISC | HTTPS, Improv | untrusted 0.9.0 |
| MIT OR Apache-2.0 | HTTPS | once_cell 1.21.4, rustls-pki-types 1.16.0 |
| MIT OR Apache-2.0 | HTTPS, Improv | getrandom 0.2.17 |
| MIT OR Apache-2.0 | agent | aead 0.6.1, base64 0.22.1, chacha20 0.10.2, cipher 0.5.2, inout 0.2.6, universal-hash 0.6.1 |
| MIT OR Apache-2.0 | update programs | sha1 0.11.0 |
| MIT OR Apache-2.0 | agent, observer | block-buffer 0.12.3, cfg-if 1.0.5, cpufeatures 0.3.2, crypto-common 0.2.2, digest 0.11.3, getrandom 0.4.4, hybrid-array 0.4.16, libc 0.2.191, sha2 0.11.3, typenum 1.20.1 |
| MIT OR Apache-2.0 | build, test or other target | arrayvec 0.7.9, blake2 0.11.0, cc 1.15.0, cpubits 0.1.1, curve25519-dalek-derive 0.1.1, ff 0.14.0, find-msvc-tools 0.1.18, group 0.14.0, hkdf 0.13.0, hmac 0.13.0, num-traits 0.2.19, proc-macro2 1.0.107, quote 1.0.47, rand_core 0.10.1, rustc_version 0.4.1, rustversion 1.0.23, semver 1.0.28, serde 1.0.230, serde_core 1.0.230, serde_derive 1.0.230, shlex 2.0.1, syn 2.0.119, syn 3.0.10, windows-sys 0.52.0, windows-targets 0.52.6, windows_aarch64_gnullvm 0.52.6, windows_aarch64_msvc 0.52.6, windows_i686_gnu 0.52.6, windows_i686_gnullvm 0.52.6, windows_i686_msvc 0.52.6, windows_x86_64_gnu 0.52.6, windows_x86_64_gnullvm 0.52.6, windows_x86_64_msvc 0.52.6 |
| MIT OR Apache-2.0 OR BSD-1-Clause | build, test or other target | fiat-crypto 0.3.0 |
| MIT OR Apache-2.0 OR LGPL-2.1-or-later | build, test or other target | r-efi 7.2.0 |

Three points to know:

- `ring` is the only package in an agent that forces Apache-2.0 on the binary. Its ISC part needs its own notice.
- `unicode-ident` adds Unicode-3.0, but only the compiler uses it.
- `webpki-roots` is the list of Mozilla's public certificate authorities and is under a data licence, CDLA-Permissive-2.0, which asks that its text goes with the data. The image notices and [LICENSES/](../LICENSES/CDLA-Permissive-2.0.txt) hold it. The supply-chain policy accepts it as an exception for version 1.0.12 of this one package only and does not allow the licence in general: another version, or another package under it, is an open finding until it has been reviewed. [Which certificates are trusted](announcements.md#which-certificates-are-trusted) says when the list is used.
- The notices for the agent and the observer come from the packages that Cargo really compiled ([agent-notices.md](agent-notices.md)), not from this table.

`tools/accel` and `tools/player-loop` have only `libc`, and `tools/room-temp`, `tools/micprobe` and `tools/acoustic-emi-diag` have no registry package (the tests of `tools/room-temp` bring `libc`). To make the table again, run `cargo metadata --locked --format-version 1` in the root, `bootctl-ubi`, `bootctl-ubi/pair`, `tools/accel`, `tools/room-temp`, `tools/micprobe` and `tools/player-loop`, and read `name`, `version` and `license`. [cargo-deny](https://github.com/EmbarkStudios/cargo-deny) can refuse a new licence in CI.
