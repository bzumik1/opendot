# Open-source audit

Status: 22 December 2026. Audited: the whole repository at `d6509d4` and its history. The branches that were in work at the same time were only read. Everything ran offline on a PC: no Echo, no live Home Assistant, nothing published.

**Result:** the repository is clean of secrets, private addresses and vendor files, passes its own checks and tests, and its links work. Three things stand between it and a proper open-source release: **the missing licence, a private way to report security problems, and a decision on how echo64's audio processing is attached.**

## 1. Decisions for Jakub

| # | Question | Suggestion | Why |
|---|---|---|---|
| D1 | Which licence for the parts that have none? | `MIT OR Apache-2.0`, leave the declared ones | [The table](licensing.md#options-for-the-root-licence). Nobody else may reuse the code until this is chosen. The steps after it are [listed](licensing.md#after-the-choice) |
| D2 | May echo64's `dsp/` and `mic/` be compiled into the agent, as `docs/audio-dsp-aec.md` on its branch recommends? | No. Run them in a separate program, or ask echo64's author for other terms | GPL-2.0-only cannot be combined with the wake word or `ring` in one binary, whatever D1 says ([analysis](licensing.md#the-gpl-20-only-boundary)) |
| D3 | How are security problems reported? | Turn on "Private vulnerability reporting" in the repository settings | [SECURITY.md](../SECURITY.md#reporting-a-problem) points to it and has only a weak fallback |
| D4 | Which unit is the development Echo now? | Rewrite the rules around the present bench unit | `CLAUDE.md` lines 27 and 30, `.claude/agents/` and `docs/buildroot.md` line 20 still protect `echo1`, which [is gone](recovery-limits.md#current-bench-access) |
| D5 | Is it acceptable that your e-mail address is the author of most commits? | Leave the history. For new commits use GitHub's no-reply address if you prefer | Changing it means rewriting the history and every open branch |
| D6 | Which name goes into the copyright line? | One spelling of your name, or "The OpenDot authors" | Commits have two spellings and `bzumik1`; two commits are by "Codex". Coding agents wrote a large part, and how far that is protected by copyright differs by country |
| D7 | Is it fine that workflows now run only for pull requests, `main` and by hand? | Yes | A branch without a pull request gets no CI any more; `workflow_dispatch` starts one |
| D8 | One pinned Rust version for all of CI? | Yes, 1.100.0 as in the image, after the branches are merged | Most jobs use whatever stable the runner has, so a new clippy can break `main`. A root `rust-toolchain.toml` would also reach the Buildroot container, so test that build |
| D9 | Dependabot for GitHub Actions? | Yes, monthly and grouped | The actions are pinned to commits now and do not update themselves |

## 2. What changed on this branch

| Change | Files |
|---|---|
| Actions pinned to commits, runners pinned to `ubuntu-26.04`, a newer push cancels an older pull request run, `push` only on `main` | All nine workflows |
| Repository check with 11 tests and a workflow | `tools/check-repo.py`, `tools/test-check-repo.py`, `tools/check-repo-shellcheck.txt`, `.github/workflows/hygiene.yml`, [repo-checks.md](repo-checks.md) |
| Texts of all six licences in use | `LICENSES/` |
| Licence inventory, compatibility and options | [licensing.md](licensing.md) |
| Rewritten or new project pages | `README.md`, `CONTRIBUTING.md`, `SECURITY.md` |
| Keys, images, models, captures, build and cache directories ignored | `.gitignore` |
| Real shellcheck warnings: a missing shell name, `grep -q` that can fail a pipe, an unguarded `rm -rf` path, `cp -r` | `tools/oncecore/{build,compile,host,run}.sh`, `tools/test-stage1-inputs.sh`, `tools/test-ul9-startup.sh` |

No Rust source changed. The five crates that were free to edit had no defect worth a change.

## 3. After the branches are merged

Each branch tip was combined with the check and with this branch's text files, and merged on trial against this branch, one at a time. Merges between the other branches were not tried.

### Merge conflicts

| Branch | File | Solution |
|---|---|---|
| `ota-nand-write` | `README.md` | Keep this branch's page. Then change three sentences: "it mounts the flash read-only and contains no writer" under Two slots, and the rows Flash in `SECURITY.md` and Updates in the README. After that branch the kernel can write the inactive slot and the slot record; link `docs/buildroot.md#writes-to-nand` |
| `ota-cannoli-installer` | `README.md` | Keep this page. Add `docs/ota-device.md`, `docs/ota-keys.md` and `docs/ota-controller-placement.md` to "Boot and updates", and change "A device installer" in the status table |
| `satellite-service` | `README.md` | Keep this page. Add `OPENDOT_SATELLITE=1` and `docs/satellite.md` to "Optional features" |
| `satellite-service` | `.github/workflows/image.yml`, twice at `upload-artifact` | Keep the pinned commit and the new `if:` line with `env.SATELLITE == '0'` |

The other eight branches merge without a conflict: `speaker-output`, `audio-dsp-aec`, `mt8519-hifi4-adsp`, `uboot-upstream-prep`, `improv-ble`, `room-temperature`, `speaker-tuning-research` and `non-usb-update-plan`. When a branch brings a new workflow job with `uses: …@v…`, the check names the line to pin.

### Findings on the branches

| Branch and tip | Line | Fix |
|---|---|---|
| `ota-cannoli-installer` `5d40870` | `ota/src/registry.rs:318` | Private IPv4 address in a test; use `192.0.2.x` |
| | `bootctl-ubi/lab/cannoli/guest/{loader,provision-keys,provision,system}.sh:1` | SC2148: add `# shellcheck shell=sh` |
| `satellite-service` `b2609b8` | `tools/check-observer-image.sh:165` | SC2043: the loop runs once |
| | `tools/wake-word-models.sh` | The image then contains a model: ship its licence and notice too, and decide about [the training data](wake-word.md) |
| `audio-dsp-aec` `29a2477` | `tools/test-audio-dsp-aec.sh:302` | SC2010: `ls` piped into `grep` |
| | `docs/audio-dsp-aec.md`, "Speaker" step 2 and "Microphones" | Depends on D2 |
| `mt8519-hifi4-adsp` `396f14d` | `buildroot/patches/linux/0031-dt-bindings-mt8519-adsp.patch:17` | Add `LICENSES/BSD-2-Clause.txt` |
| `improv-ble` `8a1069e` | `tools/improv-ble-check/init-test.sh:33` | SC2115: use `"${var:?}"` |
| | `improv-ble/Cargo.toml` | `license` after D1 |
| `room-temperature` `381b5ca` | `tools/room-temp/Cargo.toml` | `license` after D1 |

### Checklist

1. Merge, solve the conflicts above, and run `python3 -IB tools/check-repo.py --shell --rust`.
2. Apply the fixes of the table above and of sections 4 and 5.
3. Update the status table in the README and `docs/upstream.md`.
4. After D1, do [the seven steps](licensing.md#after-the-choice).
5. Run all workflows once by hand on the merged branch. The pinned runners and actions have not run on GitHub yet.

## 4. Findings in files owned by other branches

None of these breaks anything today. **Should** means worth doing before a release, **could** means tidying.

### Rust

| Line | Finding | |
|---|---|---|
| `ota/src/service.rs:414`, `:444`, `:611` | `unwrap()` on a lock and two waits: a panic in one thread makes every later request panic too. Decide between ending the process and `PoisonError::into_inner` | should |
| `bootctl/src/record.rs` | 26 places index or slice. The length is checked before; `get(..)` would keep that true after a change | could |
| `ota/src/service.rs:782` | `let _unused = …`; use `drop(…)`, as line 611 does | could |
| `agent`, `peripherals`, `voice-input`, `tools/micprobe`, `tools/player-loop` | No `license`, and `publish = false` should be set so that nobody uploads one by mistake | should, D1 |
| `voice-input/Cargo.toml:11` | Cargo 1.100 warns that `libc` is unused. It is used with `--cfg opendot_aloop` and `opendot_ul9`, so do not remove it; it could move to a `target.'cfg(…)'` table. The image build and the notices read this file, so test both | could |
| `tools/micprobe/src/mute.rs`, about line 613 | `#[allow(clippy::needless_range_loop)]` can go. Not changed here, because `tools/micprobe/uml/evidence.txt` records the hash of the source, so it belongs to the next recorded run | could |

### Shell and Python

| Line | Finding | |
|---|---|---|
| `buildroot/board/cannoli/rootfs-overlay/etc/init.d/S41wifi:89`, `:111` | SC2174: `mkdir -p -m` sets the mode only on the last directory | could |
| `buildroot/board/cannoli/rootfs-overlay/usr/sbin/opendot-agent-supervise:96` | SC2010: `ls` piped into `grep` | could |
| `tools/build-image.sh`, `tools/build-bootloader.sh` | No warning. Both refuse unknown option values and pin their sources | |
| `tools/check-repo-shellcheck.txt` | 25 accepted warnings, most of them variables that a test reads through `eval` or a sourced file. The two above are in it too. Not harmless in every case: `bootctl-ubi/lab/build-guest.sh:7` (SC2115) deletes a path built from a variable; use `"${var:?}"`. Remove a line from the list when its script is fixed | could |
| `tools/build-ul9-assist.py:114`, `tools/check-system-binding.py:22`, `:66` | `raise` inside `except` without `from` | could |

### Home Assistant integrations

`tools/ha-ota-check.sh all` passed 445 checks with Home Assistant 2026.12.2 in a container without a network. `ruff` with strict rules has only style findings; `mypy --strict` has 9 errors.

| Priority | Line in `custom_components/` | Finding |
|---|---|---|
| 1 | `opendot_ota/services.py:78` | The event listener applies `TARGET_SCHEMA` without catching the schema's `Invalid` error, so another integration's odd event raises an error in the log |
| 2 | `opendot_ota/client.py:78` | A malformed list of devices raises `KeyError` or `TypeError`, which neither the coordinator nor the config flow catches; turn it into `Unavailable` |
| 3 | `opendot_ota`, `opendot_boot` | No `pytest` suite; the check script runs a real Core but measures no coverage |
| 4 | Both `client.py`, `_exchange` | `writer.close()` without `await writer.wait_closed()` |
| 5 | `opendot_ota/services.py:8`, `:63`, `:104` | Uses private parts of Home Assistant, which can change in any release |
| 6 | `opendot_ota/update.py` | English text in the release summary instead of a translation |
| 7 | `opendot_ota/reports.py:84`, `:85`, `:93`, `:101`; `client.py:74`; `services.py:57`, `:74`, `:82` | The type errors |

Against Home Assistant's [quality scale](https://developers.home-assistant.io/docs/core/integration-quality-scale/):

| Level | Missing |
|---|---|
| Bronze | Brand images, tests for the whole config flow; the documentation rules were not checked |
| Silver | Test coverage above 95 % |
| Gold | Diagnostics, a reconfiguration flow, removal of devices that are gone |
| Platinum | Strict typing |

For HACS, add `hacs.json`, and `loggers` to both manifests. `hassfest` and the HACS check were not run.

### Documentation

761 relative links in 46 files and 39 environment variables were compared with the tree. No link was broken.

| Line | Finding |
|---|---|
| `docs/mainline-uboot.md:280` | `bootloader/Containerfile` is now `bootloader/u-boot/Containerfile` |
| `docs/mainline-uboot.md:312`, `docs/fit-signatures.md:296` | Name `tools/pack-uboot-fit.sh`, which is not in Git; say so there too |
| `docs/release-readiness.md:115` | "No test opens an Echo microphone or speaker" is older than the captures of 21 December ([ul9-energy.md](ul9-energy.md)); item 10 does not have them either |
| `docs/audio.md:150` | The heading speaks of a USB bench unit; it has no USB now |
| `docs/agent-notices.md:70` | "The local packages have no licence declaration": change after D1 |

## 5. CI, left open

- Most Python packages in the workflows have a version but no hash, and `numpy` in `voice-input.yml` has neither.
- No Cargo cache. The jobs compile everything each time; [Swatinem/rust-cache](https://github.com/Swatinem/rust-cache) or `actions/cache` with the lockfile as key would shorten them.
- `cargo-deny` for licences and known vulnerabilities, after D1. No check for known vulnerabilities ran in this audit.
- `actionlint` 1.7.12 does not know `ubuntu-26.04` yet; the [command to use](repo-checks.md) ignores that message.

## 6. Checks and results

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | clean |
| `cargo clippy --workspace --all-targets -- -D warnings`, also with `--all-features` | clean, apart from Cargo's note about `libc` in section 4 |
| `cargo test --locked --workspace` | 866 passed, 0 failed, 7 ignored |
| `tools/micprobe`: fmt, clippy, tests | clean; 286 passed |
| `bootctl-ubi` with its features and `pair`: fmt, clippy, tests | clean; all passed |
| Agent and peripherals features | builds, clippy and tests passed |
| `sh -n` or `bash -n` on 146 scripts, BusyBox 1.37 `ash -n` on 137 | clean; `tools/ul9-e2e.sh` is Bash and only Bash reads it |
| `shellcheck -S warning` 0.9.0, 0.11.0 and 0.12.0 | clean apart from the accepted list |
| `ruff` (errors) on 101 Python files | clean |
| 13 Python test programs that need nothing else | passed |
| `actionlint`, `zizmor` on the workflows | clean; `zizmor` had 30 findings about unpinned actions before |
| `tools/check-repo.py --shell` and its tests | 0 problems; 11 passed |

Privacy and binary files, in the tree and in the history:

- No private key, token, password, Wi-Fi name, MAC address of a device, serial number, LAN address or home path was found.
- No image, model, recording, archive or other binary file was ever committed, and no file is larger than 400 KB.
- No code comment besides SPDX lines and `shellcheck` directives. echo64's files keep theirs.
- Commit metadata has the author's e-mail address (D5).

A pattern search cannot prove that nothing is left, above all for names and passwords in prose.

Not run:

- the image and boot loader builds, and the labs that need root, QEMU or several gigabytes of downloads
- the 32-bit and 64-bit musl builds, except where a check above includes one
- the tests of `tools/player-loop` and the ALSA tests of `voice-input`, because this machine has no `libasound`
- `tools/test-ul9-startup.sh`, which needs a built image, and the `tools/oncecore` scripts, which need its Docker image; after the edit they were only checked for syntax and with shellcheck
- `yamllint`, `hassfest`, HACS and any workflow on GitHub
