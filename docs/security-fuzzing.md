# Security fuzzing

Status: [security-fuzz/](../security-fuzz) runs 71 targets over the parsers and state machines that read untrusted input. Every target runs under plain `cargo test` from committed text seeds, and the same targets run under libFuzzer. The suite runs on a build host only. No Echo, Home Assistant, radio or sound device takes part, so it shows nothing about the kernel, U-Boot or the hardware. Every target has passed at least 240 s of coverage-guided fuzzing on x86-64.

The inventory describes the tree at `b2609b8`.

## Run it

| Command | What it does |
|---|---|
| `sh tools/test-security-fuzz.sh` | the gate: fmt, clippy with `-D warnings`, seeds, mutations, properties and attack cases |
| `sh tools/test-security-fuzz.sh --libfuzzer` | fmt and clippy of the libFuzzer crate, then one replay of all seeds through it |
| `sh tools/security-fuzz-campaign.sh --seconds 240 --jobs 6` | fuzzes every target for 240 s, six at a time |
| `sh tools/security-fuzz-campaign.sh --keep --seconds 60 TARGET…` | the same for the named targets, then writes a minimal set of new inputs into `security-fuzz/corpus/` |

The gate needs Rust 1.100.0 and the locked crates; after `cargo fetch --locked` it works with `CARGO_NET_OFFLINE=true`. The [workflow](../.github/workflows/security-fuzz.yml) runs both forms with that setting and uploads nothing.

On the shared HP a campaign holds the lock for heavy work:

```sh
CARGO_BUILD_JOBS=4 flock /workspace/.opendot-heavy.lock sh tools/security-fuzz-campaign.sh --seconds 240 --jobs 6
```

These variables make the gate search longer:

| Variable | Default | Meaning |
|---|---|---|
| `SECURITY_FUZZ_ROUNDS` | 400 | mutated inputs per target |
| `SECURITY_FUZZ_SEED` | 1 | the start of the mutation sequence |
| `SECURITY_FUZZ_CASES` | 256 | cases per property |
| `SECURITY_FUZZ_STATE` | `security-fuzz/fuzz/target/campaign` | corpora, crashes and logs of a campaign |

### Reproduce a failure

The gate prints the target and the input as hex. A campaign prints `FAIL <target>` and the path of its log; the input lies in `crashes/` next to it. From `security-fuzz/`:

```sh
cargo run --release --bin corpus -- run TARGET FILE
```

Put the input into `corpus/TARGET.txt` as `<name> <hex>` with a name that says what it is. Then fix the bug and add a unit test next to the code.

## Architecture

- **No fuzzing code in a release.** `security-fuzz` is a workspace of its own and nothing depends on it. The root workspace excludes it, so `opendot-agent` has no new dependency, feature or `cfg`.
- **Production sources, unchanged.** The agent is a binary without a library. The `mount!` macro in [lib.rs](../security-fuzz/src/lib.rs) includes its source files as they are and adds a private `probe` submodule, which reaches private items. A rename in production breaks the build of the suite; it cannot silently go untested. Crates with a public API (`bootctl`, `ota`, `peripherals`, `wake-word`) are used through it where that is enough.
- **One list of targets.** `TARGETS` gives each target a name, a function, a heap limit and a maximum input length. `Target::check` runs one input and fails on a panic, a broken assertion or a heap peak above the limit. The peak is counted per thread by an allocator in [heap.rs](../security-fuzz/src/heap.rs).
- **Structure from bytes.** [source.rs](../security-fuzz/src/source.rs) turns the input into choices, numbers and near-valid text. A target therefore gets past magic values, checksums, signatures and encryption, and the same bytes always make the same case.
- **Text seeds.** `corpus/<target>.txt` holds one input per line in hex, at most 1 KiB each when a campaign adds it. Seeds named `found` come from a campaign and the next `--keep` replaces them; the others are written by hand and stay.

| Test | Content |
|---|---|
| [corpus.rs](../security-fuzz/tests/corpus.rs) | every seed of every target |
| [mutation.rs](../security-fuzz/tests/mutation.rs) | a seeded mutator over the seeds, the same sequence on every run |
| [properties.rs](../security-fuzz/tests/properties.rs) | `proptest` with a fixed seed: varints, messages, frames, DNS names, WAV chunks, HTTP heads, DER, text that is not UTF-8, any bytes for every target |
| [attacks.rs](../security-fuzz/tests/attacks.rs) | every cut and every flipped bit of a seed, varint bombs, declared lengths that allocate nothing, requests that multiply the answer, DNS pointer loops |

The libFuzzer crate [security-fuzz/fuzz](../security-fuzz/fuzz) has one binary. `SECURITY_FUZZ_TARGET` picks the target, so 71 targets need one link. It builds with the stable compiler, because the campaign script passes the coverage flags itself; `cargo-fuzz` is not needed.

The inputs are deterministic, the runs are not fully so. A Noise handshake uses a fresh ephemeral key, and the `api_*` targets use loopback sockets with short timeouts. When the ports to one loopback address run out, the probe moves to the next address, so all of `127.0.0.0/8` has to be local, as it is on Linux.

### Add a target

1. Mount the source file in `src/lib.rs`, or use the public API of its crate.
2. Write `pub fn name(data: &[u8])` in its probe. Assert what must hold, not only that it does not panic: compare with a second simple reader, encode and parse again, or check the limits.
3. Add it to `TARGETS` with the smallest heap limit that a valid input needs.
4. Add `corpus/name.txt` with at least one accepted and one refused input. The corpus test fails while the file is missing.
5. In a scratch copy, remove each check that the target guards and see the test fail. If only a rare mutation finds it, add that input as a seed named after the check, such as `queue_past_the_limit`.

## Attack surface

### Network

| Boundary | Who controls the bytes | Source | Limits | Targets |
|---|---|---|---|---|
| ESPHome frames, varints, protobuf fields | anyone who reaches the API port; with a key, a peer that holds it | [proto.rs](../agent/src/proto.rs) | 16 KiB payload | `proto_*` |
| Noise frames, handshake and transport | anyone who reaches the API port | [noise.rs](../agent/src/noise.rs) | 128-byte handshake frame, 256-byte key file | `noise_*` |
| API sessions | an API client | [api.rs](../agent/src/api.rs) | 4 clients; per client one incomplete frame plus a 1 KiB read, and no new frame is handled past 4 KiB of waiting replies | `api_*` |
| Media player and voice messages | Home Assistant | [output.rs](../agent/src/output.rs), [voice.rs](../agent/src/voice.rs) | one run at a time, 937 audio frames | `output_*`, `voice_*` |
| Time answer | Home Assistant | [session_time.rs](../agent/src/session_time.rs) | 5 s, not before December 2026 | `time_*` |
| mDNS queries | any host on the LAN | [mdns.rs](../agent/src/mdns.rs) | 32 questions, 16 pointers, 255-byte name | `mdns_*` |
| Media URL, HTTP head, chunked body | Home Assistant and the media server | [http_source.rs](../agent/src/http_source.rs) | 2 KiB URL, 8 KiB head, 256-byte chunk line | `http_*` |
| HTTPS origin, CA file, certificate dates | the media server; the CA file is local | [https_source.rs](../agent/src/https_source.rs) | 64 KiB file, 16 authorities | `https_*` |
| WAV header and samples | the media server | [wav.rs](../agent/src/wav.rs) | 64 KiB before the samples | `wav_*` |
| Volume and resampling of those samples | the media server picks rate, channels and content | [pcm.rs](../agent/src/pcm.rs), [dl2.rs](../agent/src/dl2.rs) | 8–96 kHz, 1 or 2 channels | `pcm_*` |

The agent has no MP3 decoder at `b2609b8`; it plays WAV only. TLS itself is `rustls`, and the Noise primitives are `snow`; both are only used here, not fuzzed.

### Bluetooth and Wi-Fi setup

| Boundary | Who controls the bytes | Source | Limits | Targets |
|---|---|---|---|---|
| ATT requests and GATT writes | a radio peer while the window is open | [discovery.rs](../peripherals/src/improv/discovery.rs), [gatt.rs](../peripherals/src/improv/gatt.rs) | MTU 247, 100-byte packet | `improv_requests`, `improv_server` |
| Improv settings | the same peer | [packet.rs](../peripherals/src/improv/packet.rs) | SSID 1–32, passphrase 8–63 bytes | `improv_settings` |
| Button and window states | a person at the Echo, time | [improv.rs](../peripherals/src/improv.rs) | 60 s authorization, 5 min window | `improv_gestures` |
| `wpa_supplicant` answers and scan lists | SSIDs of nearby access points | [wifi.rs](../peripherals/src/improv/wifi.rs), [wpa.rs](../peripherals/src/improv/wpa.rs) | 4 KiB reply | `improv_listing`, `improv_selection` |
| Address and lease evidence | the DHCP server, the kernel | [lease.rs](../peripherals/src/improv/lease.rs) | | `improv_evidence` |
| Bluetooth management frames | the kernel | [mgmt.rs](../peripherals/src/improv/mgmt.rs) | 64 KiB frame | `improv_frames` |
| Stored profile | local file | [store.rs](../peripherals/src/improv/store.rs) | 512 bytes | `improv_store` |

### Updates and boot records

| Boundary | Who controls the bytes | Source | Limits | Targets |
|---|---|---|---|---|
| Boot record in UBI, both copies | flash wear, a power cut, whoever writes the volume | [record.rs](../bootctl/src/record.rs), [mem.rs](../bootctl/src/mem.rs) | 64 bytes, CRC-32 | `boot_record` |
| Slot decisions, trials, commits, rollback | record contents, resets, storage faults | `seq.rs`, `slot.rs`, `txn.rs`, `uboot.rs`, `store.rs` in [bootctl](../bootctl/src) | 1–7 failed boots | `boot_decisions`, `boot_machine` |
| Release manifest, chosen and approved builds | whoever writes the build store | [identity.rs](../bootctl/src/identity.rs), [chosen.rs](../bootctl/src/chosen.rs), [approved.rs](../bootctl/src/approved.rs) | 4 KiB, 16 KiB list | `boot_manifest`, `boot_chosen`, `boot_approved` |
| Install stream and slot check | the update controller over SSH | [install.rs](../bootctl/src/install.rs), [slot_check.rs](../bootctl/src/slot_check.rs) | 256-byte header, slot sizes | `boot_install`, `boot_slot_check` |
| Signed health confirmation | the update controller | [confirm.rs](../bootctl/src/confirm.rs) | fixed length, 60 s, one nonce | `boot_statement` |
| Supervisor reports and the ledger | local processes, a power cut | [supervisor.rs](../bootctl/src/supervisor.rs), [control.rs](../bootctl/src/control.rs) | 4 KiB report | `boot_supervisor`, `boot_ledger` |
| Weekly scrub state, NAND geometry, record pair | `userdata`, sysfs | [scrub.rs](../bootctl-ubi/src/scrub.rs), [target.rs](../bootctl-ubi/src/target.rs) | | `ubi_*` |
| Answers of a device | an Echo that may be compromised | [link.rs](../ota/src/link.rs), [boot_ssh.rs](../ota/src/boot_ssh.rs) | 1 KiB line | `ota_link`, `ota_replies` |
| Journal, registry, receipts | local files, a power cut | [journal.rs](../ota/src/journal.rs), [registry.rs](../ota/src/registry.rs), [measure.rs](../ota/src/measure.rs) | 64 entries per device | `ota_journal`, `ota_entries`, `ota_registry`, `ota_receipt` |

There is no FIT parser in Rust. The device and the controller treat a FIT as bytes with an approved length and SHA-256; U-Boot parses it and checks its signature ([fit-signatures.md](fit-signatures.md)), outside this suite.

### Local files and devices

| Boundary | Source | Targets |
|---|---|---|
| Wake word model, checked by SHA-256 before use | [model.rs](../wake-word/src/model.rs) | `wake_model`, `wake_bytes` |
| Console commands | [console.rs](../agent/src/console.rs) | `console_lines` |
| Name file, ring history, ALSA card list | [name_file.rs](../agent/src/name_file.rs), [history.rs](../agent/src/history.rs), [alsa_identity.rs](../agent/src/alsa_identity.rs) | `name_file`, `ring_history`, `alsa_cards` |
| Button events and key bitmaps | [input.rs](../peripherals/src/input.rs) | `input_keys`, `input_bitmap` |
| Light, ring and thermal attributes | [light.rs](../peripherals/src/light.rs), [ring.rs](../peripherals/src/ring.rs), [thermal.rs](../peripherals/src/thermal.rs) | `sysfs_attributes` |

### Not fuzzed

These were read, or only searched where the table says so.

| Code | Input | Why |
|---|---|---|
| `ota/src/api.rs`, `ota/src/service.rs` | a local socket with mode 0600, 1 KiB line | needs a whole running service; read, and exercised by the update simulation |
| `agent/src/panel/owner.rs` | a socket pair to its own child | a fixed 6-byte request matched in full, a reply up to 64 KiB |
| `agent/src/weekly.rs`, `agent/src/tap_voice.rs` | `/proc`, a bounded local file | read |
| `peripherals/src/improv/radio.rs` | kernel replies | read; every length is checked before the first index, and `improv_frames` covers the framing below it |
| `peripherals/src/sysfs_ring.rs` | sysfs | its module path clashes with the suite; read |
| `bootctl/src/remote.rs` | the peer of a confirmation, over a TCP socket | every field has a fixed size and the exchange ends after 10 s; read, and `boot_statement` covers the signed content |
| `agent/src/announce.rs` | orders and media | its decoder, HTTP reader and sound path are targets; the threads that join them are covered by its unit tests |
| `voice-input/src/period.rs`, `voice-input/src/alsa/routes.rs` | ALSA periods and controls | read |
| `peripherals/src/improv/buttons.rs` | kernel events | only searched for risky operations; `input_keys` covers the decoder |
| `ota-sim`, `tools/micprobe` | test and bench tools | not in the image; only searched |

## Bugs found and fixed

| Bug | Effect | Found by |
|---|---|---|
| Replies to about 340 list requests in one read went into the outbox before its limit was checked | a client that does not read made the agent hold about 140 KiB instead of 4 KiB. The first fix moved the growth to the receive buffer and could leave held requests unanswered until the next report; the review found both | `api_deaf`, then the review; now also `api_slow` |
| `+200`, `+5` and a signed chunk size were accepted in an HTTP head; malformed header names were skipped | the agent and a proxy could disagree on where a body ends | `http_shaped` |
| A legacy mDNS answer wrote the root name as two zero bytes | a malformed answer to a valid question | `mdns_questions` |
| 31 April was a valid certificate date | a date in the next month | `https_dates` |
| A MAC address part `+1` was accepted | two spellings of one address | `api_identity` |
| A wake word model could declare more axes or memory than any real one, or read a variable without input | a panic or an unbounded allocation, but only after the SHA-256 check | reading, then `wake_model` |
| The controller took `okay 5` for `ok`, and `+5`, `05`, `0` or 4294967295 for a record sequence | a wrong answer passed as a valid one | reading, then `ota_replies` |
| A console command after 64 bytes of one line counted as a new command | text run as a command | reading, then `console_lines` |
| The pad byte of an odd WAV format chunk counted as its content | a parser difference | reading, then `wav_chunks` |

Each fix has a unit test next to the code. With the old sources of the agent and of `wake-word` the gate fails. The controller fixes in `ota` are covered by the tests of that crate instead.

## Accepted behaviour

These differences are known and stay:

- `proto.rs` drops the bits of a tenth varint byte above 64 and accepts longer encodings of a small number, as protobuf decoders do.
- `record.rs` ignores unknown flags and reserved bytes when it reads a record, as U-Boot does, and refuses to write them.
- The scrub state is refused while the wall clock is behind the stored time. The weekly read is then late, not lost.
- `ota/src/journal.rs` reads an error text of `-` as no error, and an error text with a space makes the journal unreadable. The controller writes neither: its own codes are fixed, and a refusal of a device is reduced to letters, digits and `_-.:` behind a fixed prefix. `ota_link` checks that reduction.
- Several readers of kernel attributes, command lines and consoles accept `+1` for `1`. The writer is the kernel or the owner.
- A media server that sends one byte per stall interval keeps a stream open. A stop or a new announcement still ends it.

## Extension points

### `mic-ipc`

Tried on 22 December 2026 in a scratch copy with the branch at `1ef8ecc`; the seed and mutation tests passed. The server `echo-micd` is a C program and stays outside this suite.

1. Add `mic-ipc = { path = "../mic-ipc" }` to `security-fuzz/Cargo.toml` and `mod mic;` to `src/lib.rs`.
2. Add `target("mic_frames", mic::frames, 64 * KIB, KIB)` and `corpus/mic_frames.txt`.
3. Add `src/mic.rs`:

```rust
use crate::source::Source;
use mic_ipc::frame::{CLEAN_BYTES, HEADER_BYTES, Kind, check_payload, check_reply_header, header};

const KINDS: [Kind; 5] = [Kind::AudioPcm, Kind::RefPcm, Kind::MuteReset, Kind::Ping, Kind::Pong];

pub fn frames(data: &[u8]) {
    let mut source = Source::new(data);
    let expected = source.pick(&KINDS);
    let sequence = source.number();
    let bytes = source.array::<HEADER_BYTES>();
    if let Ok(length) = check_reply_header(&bytes, expected, sequence) {
        assert!(length <= CLEAN_BYTES);
        let payload = vec![source.byte(); length];
        let valid = header(expected, sequence, &payload).expect("a header");
        assert_eq!(check_payload(&bytes, &payload).is_ok(), bytes == valid);
        assert_eq!(check_reply_header(&valid, expected, sequence), Ok(length));
    }
}
```

### `web-flasher`

The branch at `2ae2cd4` is TypeScript only and does not conflict. It has its own readers of the boot record, the approved list, FDT, UBI, fastboot and Improv in `web-flasher/src/core/`. The way in is a `vitest` file that reads `security-fuzz/corpus/*.txt`, which is plain text for this reason, and checks that the TypeScript and Rust readers give the same verdict. `boot_record` and `boot_approved` come first, because `decodeRecord` repeats the rules of `bootctl::record::parse`. Those two targets turn their input into a case, so the shared file needs the final record or list bytes, not the raw seed. This was read, not tried.

## Integration 2/2

Tried on 22 December 2026: this branch merged into `t3-hp/integrated-v1-candidate` at `b2b5833` in a scratch copy. After the steps below, all tests of `security-fuzz` and `ota` passed.

1. `.gitignore`: keep both sides.
2. `ota/src/boot_ssh.rs`, `control_reply`: keep `b"retained" => crate::link::sequence(body).is_some(),` from here and the `b"approve"` arm from there.
3. `security-fuzz/Cargo.toml`: the output features changed. Use `media-output = []`, `simulated-output = ["media-output"]`, `announce = ["media-output"]`, `speaker-output = ["announce"]`, and add `"cannoli-install"` to the `check-cfg` list.
4. `security-fuzz/src/lib.rs`: add `fn require_platform() -> Result<(), UbiError> { require_lab() }`.
5. `Link::new` returns an `Option` there: add `.expect("a local link")` in `security-fuzz/src/link/probe.rs` and `.unwrap()` in the new test of `ota/src/link.rs`.
6. `security-fuzz/src/boot_ssh/probe.rs`, `strict`: add the `approve` verb, a number from 1 to `u64::MAX` in digits without a leading zero. The target fails until this is done, which is its job.
7. Add a target for the new control protocol in `bootctl-ubi/src/control/wire.rs`. Mount it in `src/ubi/mod.rs` with `#[path = "../../../bootctl-ubi/src/control"] mod commands { pub mod wire; }`. An accepted line is ASCII and shorter than `MAX_LINE`, and `approve N` reads back as `N`. 256 KiB of heap and 2 KiB of input are enough. The files `listfile.rs`, `keys.rs`, `relay.rs`, `daemon.rs` and `serve.rs` next to it still need a look.

Other branches:

- `t3-hp/ha-integration-platinum` at `eb31abe` has the same conflict in `boot_ssh.rs`, and conflicts in `.gitignore` and `tools/check-observer-image.sh`.
- The `mic-ipc` branch conflicts in the `exclude` list of the root `Cargo.toml`; keep both entries. Its conflicts in `tools/build-image.sh` and `tools/test-agent-image-https.sh` come from its older base.
- A branch that adds a parser of untrusted input adds a target in the same PR. An MP3 decoder is the most important one: fuzz it before it reads from the network.
- The branches for the speaker DSP, timers, the media player sink, UBI hardening and U-Boot over Wi-Fi were not checked.

## Limits

- The suite covers Rust only: not the kernel, U-Boot, `wpa_supplicant`, C helpers or shell scripts.
- It ran on x86-64. The parsers use fixed-width types or `usize` with checks, but no ARM64 run was made.
- AddressSanitizer was not tried. The mounted parsers are safe Rust; the `unsafe` calls to the kernel are outside the targets.
- The heap limit counts allocations of the thread that runs the target. Threads that a target starts are not counted.
- Coverage-guided fuzzing for minutes per target finds shallow bugs. It is not a proof.
