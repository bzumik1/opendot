# Open-source audit

Status: 22 December 2026. Audited: the whole repository at `d6509d4` and its history. The branches that were in work at the same time were only read. Everything ran offline on a PC: no Echo, no live Home Assistant, nothing published.

**Result:** the repository was clean of secrets, private addresses and vendor files, passed its own checks and tests, and its links worked. Three things stood between it and a proper open-source release: the missing licence, a private way to report security problems, and a decision on how echo64's audio processing is attached. The first and the third are decided and done; the second needs one setting on GitHub.

## 1. Decisions

All nine were made on 22 December 2026.

| # | Question | Decision | State |
|---|---|---|---|
| D1 | Which licence for the parts that had none? | `MIT OR Apache-2.0`, the declared ones stay | Done: [licensing.md](licensing.md#the-decision) |
| D2 | May echo64's `dsp/` and `mic/` be compiled into the agent? | No, a separate process only | Neither is in the tree ([analysis](licensing.md#the-gpl-20-only-boundary)) |
| D3 | How are security problems reported? | [SECURITY.md](../SECURITY.md#reporting-a-problem) stays as it is | Open for the owner: turn on private vulnerability reporting |
| D4 | Which unit is the development Echo now? | The present bench unit | Done in `CLAUDE.md`, `.claude/agents/`, [buildroot.md](buildroot.md) and [mainline-uboot.md](mainline-uboot.md) |
| D5 | The e-mail address in the commits | The history is not rewritten; `refs/t3/*` is never pushed | A GitHub no-reply address for new commits is the owner's own setting |
| D6 | Which name goes into the copyright line? | "The OpenDot authors" | Done |
| D7 | Do workflows run only for pull requests, `main` and by hand? | Yes; `image.yml` only for pull requests and by hand | Done |
| D8 | One pinned Rust version for CI? | 1.100.0 as in the image, in the workflows only | Done; `tools/check-repo.py` compares it with `buildroot/Containerfile` |
| D9 | Dependabot for GitHub Actions? | Yes, monthly and grouped | Done: [repo-checks.md](repo-checks.md#workflow-rules) |

## 2. What changed on this branch

| Change | Files |
|---|---|
| Actions pinned to commits, runner images pinned to a version, a newer push cancels an older pull request run, `push` only on `main` | All ten workflows |
| Repository check with 11 tests and a workflow | `tools/check-repo.py`, `tools/test-check-repo.py`, `tools/check-repo-shellcheck.txt`, `.github/workflows/hygiene.yml`, [repo-checks.md](repo-checks.md) |
| Texts of all six licences in use | `LICENSES/` |
| Licence inventory, compatibility and options | [licensing.md](licensing.md) |
| Rewritten or new project pages | `README.md`, `CONTRIBUTING.md`, `SECURITY.md` |
| Keys, images, models, captures, build and cache directories ignored | `.gitignore` |
| Real shellcheck warnings: a missing shell name, `grep -q` that can fail a pipe, an unguarded `rm -rf` path, `cp -r` | `tools/oncecore/{build,compile,host,run}.sh`, `tools/test-stage1-inputs.sh`, `tools/test-ul9-startup.sh` |

No Rust source changed. The five crates that were free to edit had no defect worth a change.

## 3. Left open after the merge

- The pinned runners and actions have not run on GitHub yet. Run every workflow once by hand on the merged branch.
- When a branch brings a workflow, the check names each action to pin and each job without a timeout or a pinned Rust.
- The ruleset for `main` ([repo-checks.md](repo-checks.md#protecting-main)) is the owner's step.

## 4. Findings in files owned by other branches

None of these breaks anything today. **Should** means worth doing before a release, **could** means tidying.

### Rust

| Line | Finding | |
|---|---|---|
| `bootctl/src/record.rs` | 26 places index or slice. The length is checked before; `get(..)` would keep that true after a change | could |
| `ota/src/service.rs:782` | `let _unused = …`; use `drop(…)`, as line 611 does | could |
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
| `docs/mainline-uboot.md:312`, `docs/fit-signatures.md:296` | Name `tools/pack-uboot-fit.sh`, which is not in Git; say so there too |
| `docs/release-readiness.md:115` | "No test opens an Echo microphone or speaker" is older than the captures of 21 December ([ul9-energy.md](ul9-energy.md)); item 10 does not have them either |
| `docs/audio.md:150` | The heading speaks of a USB bench unit; it has no USB now |

## 5. CI, left open

- Most Python packages in the workflows have a version but no hash, and `numpy` in `voice-input.yml` has neither.
- No Cargo cache. The jobs compile everything each time; [Swatinem/rust-cache](https://github.com/Swatinem/rust-cache) or `actions/cache` with the lockfile as key would shorten them.
- `cargo-deny` for licences and known vulnerabilities. No check for known vulnerabilities ran in this audit.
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
