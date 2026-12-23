# opendot-ctl

`opendot-ctl` runs on your computer, not on the Echo. It checks the computer before a USB session, checks an update package, shows the state of an Echo, builds Improv packets and prints the recovery checklist.

It **never writes to an Echo** and never installs anything. It has no default address and opens no network connection unless you give it one.

- [Build it](#build-it)
- [Commands](#commands)
- [Exit codes and JSON](#exit-codes-and-json)
- [What it does not prove](#what-it-does-not-prove)
- [Integration 2/2](#integration-22)

## Build it

You need Rust 1.90 or newer.

```sh
cd tools/opendot-ctl
cargo build --release --locked
./target/release/opendot-ctl doctor
```

Cargo downloads the dependencies once. To build on a computer without internet, run `cargo fetch --locked` while you are online, then `cargo build --release --locked --offline`.

The program has its own `Cargo.lock` and is not part of the workspace in the repository root, like `tools/micprobe`. It is licensed `MIT OR Apache-2.0`.

| | Linux | macOS | Windows |
|---|---|---|---|
| Compiles without warnings | Yes | Yes | Yes |
| Tests run | Yes | Not yet | Not yet |
| `--serial` | Yes | Not tried | Not available |
| udev rules in `doctor` | Yes | Not needed | Not needed |

## Commands

`opendot-ctl help COMMAND` shows every option with examples. Every command takes `--json`.

| Command | Use it to |
|---|---|
| [`doctor`](#doctor) | Check this computer |
| [`verify-package`](#verify-package) | Check an update package offline |
| [`status`, `diagnostics`](#status-and-diagnostics) | See the state of an Echo |
| [`improv`](#improv) | Build and read Improv packets |
| [`recovery-guide`](#recovery-guide) | Print the checklist for the USB session |

### doctor

```sh
opendot-ctl doctor
opendot-ctl doctor --udev-rules | sudo tee /etc/udev/rules.d/70-opendot.rules
```

It looks for `fastboot`, `ssh`, a browser with WebUSB, serial ports, known USB devices and, on Linux, the udev rules. It opens no device and changes nothing. `--udev-rules` prints only the rules file.

### verify-package

```sh
opendot-ctl verify-package ./package
opendot-ctl verify-package ./approved --approver-key-file approver.pub
```

It recognises three kinds of directory:

| Kind | Recognised by | What is checked |
|---|---|---|
| Approved | A file named `approved` | The files that the approval names, and its Ed25519 signature if you give a key |
| Build | `system-cannoli-base.manifest` next to the other files, as in `out/build/images` | The system image against its manifest, and every file in `SHA256SUMS`. Without that list nothing binds the other files to a digest |
| Release | `SHA256SUMS` and one directory for each version | The list, every file in it, both slots and their manifests |

The first row that fits decides.

Without a key the result says that the files are complete. It does not say who made them. Get the public key from somewhere other than the package.

### status and diagnostics

`status` is short. `diagnostics` adds every line of the report and is meant for a bug report. Both need exactly one source:

| Source | Meaning |
|---|---|
| `--ssh root@ECHO` | Runs the probe over SSH. The host key must already be in `known_hosts` |
| `--serial /dev/ttyUSB0` | Runs the probe on a root shell of the USB console |
| `--http http://…/report.txt` | Fetches a report that you saved on a web server of your own. The Echo has no such server |
| `--file report.txt` | Reads a saved report. `-` reads standard input |

The probe is a small shell script that only reads. `--print-probe` shows it. To save a report and look at it later:

```sh
opendot-ctl status --print-probe > probe.sh
ssh root@ECHO sh -s < probe.sh > report.txt
opendot-ctl diagnostics --file report.txt
```

**The report has to come from an Echo Dot 5.** If it does not name the board `amazon,cannoli`, `result.identified` is `false` and the exit code is 1. `--ssh` gives up after 60 seconds.

The write guard of the kernel is compared with the boot reason. If it allows more than this start should have, that is a `[problem]`.

The report has no password, no API key and no MAC address. Read it before you publish it anyway.

The microphone state is always `unknown`. The polarity of the mute switch is not proven, so the tool never says that the microphone is off ([mute evidence](mute-evidence.md)).

### improv

```sh
opendot-ctl improv info
opendot-ctl improv wifi --ssid Home --password-stdin --out packet.bin
opendot-ctl improv parse state 02
```

The command has no Bluetooth. It builds the bytes for another program and explains the bytes that come back.

An Improv packet holds the Wi-Fi password in readable form. So the command takes the password only from standard input or a file, never as an argument, and prints the packet only with `--show-packet`. Delete the packet file after use.

`improv parse` accepts hexadecimal bytes with or without `0x`, spaces, colons and commas. Give a **command** packet with `-` from standard input: as an argument it would leave the password in the history of your shell.

### recovery-guide

```sh
opendot-ctl recovery-guide
opendot-ctl recovery-guide --section way-back
```

It prints the checklist for the one USB session and the way back. It is a short form of `docs/non-usb-update-plan.md` on the branch `t3-hp/usb-flasher-kit`; if they differ, the plan is right, except for the U-Boot steps of the way back: `opendot-flash` always asks for them. The same checklist is explained in [getting started](getting-started.md#3-the-usb-session).

## Exit codes and JSON

| Code | Meaning |
|---|---|
| 0 | Done, no problem found |
| 1 | Done, and a problem was found |
| 2 | Wrong command or option |
| 3 | The command could not do its work, for example no connection or no such file |

With `--json` standard output holds exactly one object, also when the command fails:

```json
{
  "tool": "opendot-ctl",
  "schema": 1,
  "command": "status",
  "ok": true,
  "result": {}
}
```

- `ok` is `false` for exit codes 1, 2 and 3.
- For codes 2 and 3 there is no `result` but an `error` with `kind` (`usage` or `failed`) and `message`.
- `doctor` and `status` list their checks in `result.findings`. Each has `level` (`ok`, `info`, `warning`, `problem`), `id`, `message` and `fix`. Only `problem` changes the exit code.
- `schema` goes up when a field changes its meaning or disappears. New fields can appear at any time.

`message` and `fix` are for people and can change. In a script use `id` and `level`.

## What it does not prove

- **The signature of a boot image.** `verify-package` finds no fault in a FIT that somebody else signed. [tools/approve-package.sh](../tools/approve-package.sh) and the boot loader check the RSA signature.
- **A real Echo.** All tests use saved reports, invented packages and simulated connections. No command has run against an Echo.
- **Light and sound.** The ring values are what the driver remembers, not light that somebody saw.

## Integration 2/2

These notes are for the person who merges this branch with the other finished branches.

### Order

Merge this branch **after** the branches that it describes:

1. `t3-hp/integrated-v1-candidate`: updates, write guard, Improv
2. `t3-hp/ota-ubi-ebch-hardening`: the block writer that never changes the volume table. The candidate does not have it
3. `t3-hp/usb-flasher-kit` and `t3-hp/web-flasher`
4. `t3-hp/speaker-output`: the candidate has everything except the commit "Allow speaker playback". That one needs the decision of the owner first

It adds new files and two rows at the end of `docs/upstream.md`; if that table conflicts, keep both sides. The guides already describe the other parts and mark them "Integration 2/2".

### Link in the README

This branch does not touch `README.md`. Insert this block directly before the heading `## Development evidence and open work`, or before `## Repository` if the README of `t3-hp/repo-opensource-polish` was merged first:

```markdown
## Guides

- [Getting started](docs/getting-started.md): what you need, the USB session, Wi-Fi, Home Assistant and the way back
- [Troubleshooting](docs/troubleshooting.md): from the symptom to the fix
- [Architecture](docs/architecture.md): boot, updates, sound and Home Assistant in diagrams
- [Hardware variants](docs/hardware-variants.md): which chips exist and what is tested
- [opendot-ctl](docs/opendot-ctl.md): the helper for your computer

These guides are a preview. There is no supported installation yet.
```

### CI

This branch does not touch the workflows. Add this job to `.github/workflows/ci.yml`:

```yaml
  onboarding:
    runs-on: ubuntu-24.04
    timeout-minutes: 10
    steps:
      - uses: actions/checkout@v6
        with:
          persist-credentials: false
      - run: rustup component add clippy rustfmt
      - run: cargo fmt --check
        working-directory: tools/opendot-ctl
      - run: cargo clippy --locked --all-targets -- -D warnings
        working-directory: tools/opendot-ctl
      - run: cargo test --locked
        working-directory: tools/opendot-ctl
      - run: tools/test-onboarding-docs.sh
```

If the other workflows pin their actions to a commit by then, pin this one too.

### After the merge

1. Run `tools/test-onboarding-docs.sh`. It fails when a link points nowhere. Empty its list `OTHER_BRANCH` when `docs/non-usb-update-plan.md` has arrived.
2. Search the guides for `Integration 2/2`. For each part that has arrived, remove the label and turn the file name into a link.
3. Compare the package format with `tools/make-ota-package.sh`. `tools/opendot-ctl/src/package.rs` was written from the scripts on this branch and on `t3-hp/integrated-v1-candidate`.
4. Compare the recovery checklist with `docs/non-usb-update-plan.md`, section 3.6, and the speaker test in the guide with `docs/speaker-first-test.md`. Those are the source; `tools/opendot-ctl/src/recovery.rs` and the guide follow them. No test compares them. One known difference: the plan rolls U-Boot back "if either copy was changed", but `opendot-flash rollback begin` always asks for `uboot_a` and `uboot_b` first. The checklist follows the program; correct the plan.
5. With the block writer, define a safe signal for the power cut in step 16 of the session. Until then the checklist leaves the power cut out.
6. Keep the sentence "There is no supported installation yet" until [release readiness](release-readiness.md) says otherwise.

### Decisions made here

| Question | Decision | Why |
|---|---|---|
| Can the tool flash or install? | No | Writing is the job of the reviewed flasher. A helper that only reads is safe to run at any time |
| Own crate or part of the workspace? | Own crate | Its licence and its lock file stay separate, and the image build does not see it |
| Command-line and HTTP libraries? | None | Three direct dependencies are easy to review and to build offline |
| HTTPS? | No | It would need a TLS library. Use `--file` with a report that you fetched yourself |
| Bluetooth? | No | Each system needs its own library. Packets can be tested without a radio |
| Unknown SSH host key? | Refused | Accepting it silently would hide a different device at the same address |
