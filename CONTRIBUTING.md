# Contributing

Thank you for looking at OpenDot. Bug reports, corrections to the documentation, tests and hardware facts are all welcome. Automated agents also work in this repository; the additional rules for them are in [CLAUDE.md](CLAUDE.md).

## Safety first

- **Do not write to an Echo because of something in this repository.** There is no supported installation. Read [recovery limits](docs/recovery-limits.md).
- Work that needs an Echo belongs to the owner's units and follows [the rules for the Echos](CLAUDE.md#the-echos). Pull requests are tested without one.
- Do not describe a lab result as a hardware result. Say what ran, how many times, on what, and what it does not show.
- Report security problems as [SECURITY.md](SECURITY.md) says, not in a public issue.

## Before you start

1. Search the open issues and pull requests for the same work, and comment there when you find it.
2. For more than a small fix, open an issue first and say what you want to change.
3. Changes to the boot path, the slot record, the flash, the Mute gate or key handling need a description of what happens when each step fails.

## Rules for changes

- **One problem per pull request.** Keep commits small, with a subject that says what changed and a body that says why.
- **English everywhere.**
- **No comments in code, scripts, configuration or patches.** Put explanations in `docs/` and commit messages. SPDX lines, shebangs and `shellcheck` directives are allowed. Files from other projects keep theirs.
- **Update the guide** in `docs/` when behaviour changes, in the same pull request.
- **Name the origin.** Code from another project keeps its licence and attribution and gets a line in [upstream.md](docs/upstream.md). So does every patch to Linux, U-Boot, Buildroot or echo64.
- **Push named branches only.** Never use `git push --mirror` and never push `refs/t3/*`: those local refs hold build output.
- **Pin what you download** to a version and a SHA-256 or commit, and GitHub Actions to a commit.

Never commit:

- Amazon's firmware, bootloaders or DSP images, wake word models, backups, dumps or any other binary file
- keys, tokens, passwords or certificates, also not expired or for tests; tests make their own at run time
- Wi-Fi names, MAC addresses, serial numbers, LAN addresses, host names or home directory paths

Use `02:00:00:…` for a MAC address and `192.0.2.0/24` for an IPv4 address in tests and examples.

## Checks

You need Git, Python 3, Rust 1.100.0 and shellcheck. The Rust version is the one in `buildroot/Containerfile`; CI selects it with `rustup toolchain install 1.100.0` and `rustup default 1.100.0`. Everything here runs without an Echo.

```sh
python3 -IB tools/check-repo.py --shell
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

Read your own diff as well, new files included. The script finds many private values but not a Wi-Fi name or a person's name ([what it checks](docs/repo-checks.md)).

Some parts have more tests:

| Change in | Also run |
|---|---|
| `tools/micprobe/` | The first three `cargo` commands in that directory, without `--workspace`. Its simulation record is bound to the source; see [the kernel guest](docs/mic.md#the-driver-against-a-simulated-cpld) |
| `tools/accel/`, `tools/room-temp/` | The first three `cargo` commands in that directory, without `--workspace` |
| `buildroot/board/cannoli/accelerometer/`, `buildroot/board/cannoli/room-temp/`, the device tree | `tools/test-sensor-patches.sh` |
| `tools/echo-comparison.py` | `python3 -IB tools/test-echo-comparison.py` ([procedure](docs/echo-comparison.md)) |
| `bootctl-ubi/` | `cargo test --locked` there, and [the lab](docs/bootctl-ubi-lab.md) |
| Agent features | `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings`, and the check named in the guide of the feature |
| `custom_components/` | `tools/ha-ota-check.sh` ([guide](docs/ota-home-assistant.md)). It uses its own Home Assistant; never test on one that somebody lives with |
| `buildroot/` | `tools/build-image.sh` ([guide](docs/buildroot.md)) |
| `bootloader/u-boot/` | `tools/build-bootloader.sh` ([guide](docs/mainline-uboot.md)) |

The workflows in [.github/workflows/](.github/workflows) run on pull requests that touch their files. Say in the pull request what you ran, what failed and what you could not run.

### Cross toolchain

Some guides build a program for the Echo by hand. They need:

- Rust 1.100.0 with the target `aarch64-unknown-linux-musl` (`rustup target add aarch64-unknown-linux-musl`),
- `aarch64-linux-gnu-gcc` in `PATH` and `CROSS_COMPILE=aarch64-linux-gnu-` for lab kernels,
- for programs that link ALSA, the finished Buildroot output of `tools/build-image.sh`: its `build/host` directory has the compiler `bin/aarch64-linux-gcc` and the sysroot.

## Licence of contributions

A contribution is under the licence of the part it changes: `MIT OR Apache-2.0` unless the `Cargo.toml`, an SPDX line or [REUSE.toml](REUSE.toml) says otherwise ([licensing](docs/licensing.md)). There is nothing to sign. Only send work that you wrote or may pass on. A new file that is not under `MIT OR Apache-2.0` needs a line in `REUSE.toml` in the same pull request.

Patches for Linux, U-Boot, Buildroot or echo64 are sent upstream only by the maintainer, who adds the sign-off.
