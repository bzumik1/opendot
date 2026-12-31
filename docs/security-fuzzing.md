# Security fuzzing

Status: [security-fuzz/](../security-fuzz) runs 109 targets over the parsers and state machines that read untrusted input. Every target runs under plain `cargo test` from committed text seeds, and the same targets run under libFuzzer, with or without AddressSanitizer. The suite runs on a build host only. No Echo, Home Assistant, radio or sound device takes part, so it shows nothing about the kernel, U-Boot or the hardware. On x86-64 every target has passed at least 120 s of coverage-guided fuzzing with AddressSanitizer, and `control_loader`, `flasher_fdt`, `uboot_fit`, `pcm_whole`, `ultrasound_session`, `uboot_fdt_tree` and `uboot_receive` 360 s. Every target except the newer `way_named` also passed 35 s without it on the merged tree. The targets that the spoken answers over the connection added or changed (`voice_machine`, `voice_messages`, `way_named`, `http_response`, `http_shaped`, `http_url`, `https_site` and `https_pem`) passed 120 s with AddressSanitizer and 35 s without it after that change.

The inventory describes the tree at `799b3ab6` with the commits of the branch that brought this version of the document.

## Run it

| Command | What it does |
|---|---|
| `sh tools/test-security-fuzz.sh` | the gate: fmt, clippy with `-D warnings`, seeds, mutations, properties and attack cases |
| `sh tools/test-security-fuzz.sh --libfuzzer` | fmt and clippy of the libFuzzer crate, then one replay of all seeds through it |
| `sh tools/test-security-fuzz.sh --asan` | one replay of all seeds through the libFuzzer crate built with AddressSanitizer |
| `sh tools/security-fuzz-campaign.sh --seconds 240 --jobs 6` | fuzzes every target for 240 s, six at a time |
| `sh tools/security-fuzz-campaign.sh --asan --seconds 240 --jobs 6` | the same with AddressSanitizer |
| `sh tools/security-fuzz-campaign.sh --keep --seconds 60 TARGET…` | the same for the named targets, then writes a minimal set of new inputs into `security-fuzz/corpus/` |

The gate needs Rust 1.100.0 and the locked crates; after `cargo fetch --locked` it works with `CARGO_NET_OFFLINE=true`. The [workflow](../.github/workflows/security-fuzz.yml) runs the three forms of `test-security-fuzz.sh` and uploads nothing.

AddressSanitizer needs no nightly compiler. On the stable one the campaign script sets `RUSTC_BOOTSTRAP=1` for the fuzz build only. It builds into a directory of its own and gives each target 4 GiB of memory instead of 1 GiB.

The campaign has no time setting per target. A slow target gets more time when it is named in a run of its own:

```sh
sh tools/security-fuzz-campaign.sh --seconds 1800 --jobs 1 pcm_whole control_loader
```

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
| `SECURITY_FUZZ_STATE` | `security-fuzz/fuzz/target/campaign`, with `--asan` `security-fuzz/fuzz/target/asan/campaign` | corpora, crashes and logs of a campaign |

### Reproduce a failure

The gate prints the target and the input as hex. A campaign prints `FAIL <target>` and the path of its log; the input lies in `crashes/` next to it. From `security-fuzz/`:

```sh
cargo run --release --bin corpus -- run TARGET FILE
```

Put the input into `corpus/TARGET.txt` as `<name> <hex>` with a name that says what it is. Then fix the bug and add a unit test next to the code.

## Architecture

- **No fuzzing code in a release.** `security-fuzz` is a workspace of its own and nothing depends on it. The root workspace excludes it, so `opendot-agent` has no new dependency, feature or `cfg`.
- **Production sources, unchanged.** The agent is a binary without a library. The `mount!` macro in [lib.rs](../security-fuzz/src/lib.rs) includes its source files as they are and adds a private `probe` submodule, which reaches private items. A rename in production breaks the build of the suite; it cannot silently go untested. Crates with a public API (`bootctl`, `bootctl-ubi`, `ota`, `peripherals`, `wake-word`, `speaker-dsp`, `ultrasound-presence` and the companion `opendot-flasher`) are used through it where that is enough.
- **One list of targets.** `TARGETS` gives each target a name, a function, a heap limit and a maximum input length. `Target::check` runs one input and fails on a panic, a broken assertion or a heap peak above the limit. The peak is counted per thread by an allocator in [heap.rs](../security-fuzz/src/heap.rs).
- **Structure from bytes.** [source.rs](../security-fuzz/src/source.rs) turns the input into choices, numbers and near-valid text. A target therefore gets past magic values, checksums, signatures and encryption, and the same bytes always make the same case.
- **Text seeds.** `corpus/<target>.txt` holds one input per line in hex, at most 1 KiB each when a campaign adds it. Seeds named `found` come from a campaign and the next `--keep` replaces them; the others are written by hand and stay.

| Test | Content |
|---|---|
| [corpus.rs](../security-fuzz/tests/corpus.rs) | every seed of every target |
| [mutation.rs](../security-fuzz/tests/mutation.rs) | a seeded mutator over the seeds, the same sequence on every run |
| [properties.rs](../security-fuzz/tests/properties.rs) | `proptest` with a fixed seed: varints, messages, frames, DNS names, WAV chunks, HTTP heads, DER, text that is not UTF-8, any bytes for every target |
| [attacks.rs](../security-fuzz/tests/attacks.rs) | every cut and every flipped bit of a seed, varint bombs, declared lengths that allocate nothing, requests that multiply the answer, DNS pointer loops |

The libFuzzer crate [security-fuzz/fuzz](../security-fuzz/fuzz) has one binary. `SECURITY_FUZZ_TARGET` picks the target, so 109 targets need one link. It builds with the stable compiler, because the campaign script passes the coverage flags itself; `cargo-fuzz` is not needed.

The inputs are deterministic, the runs are not fully so. A Noise handshake uses a fresh ephemeral key, and some targets use local sockets with short timeouts, among them `api_*`. When the ports to one loopback address run out, the `api_*` probe moves to the next address, so all of `127.0.0.0/8` has to be local, as it is on Linux.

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
| Sound of an answer sent over the connection | Home Assistant | [stream.rs](../agent/src/voice/stream.rs) | 4 KiB a message, 64 KiB before the answer is ready | `voice_machine`, `voice_messages` |
| Address of an answer, from which the way of spoken answers is chosen | Home Assistant | [way.rs](../agent/src/way.rs) | 2 KiB URL, 4 addresses of a name | `way_named` |
| Timer events of a voice session | Home Assistant | [voice.rs](../agent/src/voice.rs), [timers.rs](../agent/src/timers.rs) | name and count limits of the timer set | `timer_events` |
| Time answer | Home Assistant | [session_time.rs](../agent/src/session_time.rs) | 5 s, not before December 2026 | `time_*` |
| mDNS queries | any host on the LAN | [mdns.rs](../agent/src/mdns.rs) | 256 questions (32 from a port other than 5353), 16 pointers, 255-byte name | `mdns_*` |
| Media URL, HTTP head, chunked body | Home Assistant and the media server | [http_source.rs](../agent/src/http_source.rs) | 2 KiB URL, 8 KiB head, 256-byte chunk line | `http_*` |
| HTTPS origin, CA file, certificate dates | the media server; the CA file is local | [https_source.rs](../agent/src/https_source.rs) | 64 KiB file, 16 authorities | `https_*` |
| WAV header and samples | the media server | [wav.rs](../agent/src/wav.rs) | 64 KiB before the samples | `wav_*` |
| Volume and resampling of those samples | the media server picks rate, channels and content | [pcm.rs](../agent/src/pcm.rs), [dl2.rs](../agent/src/dl2.rs) | 8–96 kHz, 1 or 2 channels | `pcm_*` |

The agent has no MP3 decoder; it plays WAV only. TLS itself is `rustls`, and the Noise primitives are `snow`; both are only used here, not fuzzed.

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
| Answers of a device | an Echo that may be compromised | [link.rs](../ota/src/link.rs), [boot_ssh.rs](../ota/src/boot_ssh.rs) | 5 KiB line | `ota_link`, `ota_replies` |
| Journal, registry, receipts | local files, a power cut | [journal.rs](../ota/src/journal.rs), [registry.rs](../ota/src/registry.rs), [measure.rs](../ota/src/measure.rs) | 64 entries per device | `ota_journal`, `ota_entries`, `ota_registry`, `ota_receipt` |

### U-Boot and the control service

| Boundary | Who controls the bytes | Source | Limits | Targets |
|---|---|---|---|---|
| Lines of the control socket in the running system | the update controller over SSH, local processes | [wire.rs](../bootctl-ubi/src/control/wire.rs) | 5 KiB line, 16 KiB list | `uboot_wire` |
| Device tree | whoever supplies a container or the tree of a running system | [fdt.rs](../bootctl/src/fdt.rs) | 16 levels, 4096 nodes, 255-byte names | `uboot_fdt`, `uboot_fdt_tree` |
| U-Boot FIT container | whoever supplies a loader image | [uboot_fit.rs](../bootctl/src/uboot_fit.rs) | 921,600-byte payload | `uboot_fit` |
| Signed U-Boot bundle | the sender of the bundle | [uboot_bundle.rs](../bootctl/src/uboot_bundle.rs), [uboot.rs](../bootctl-ubi/src/uboot.rs) | 2 KiB manifest | `uboot_bundle`, `uboot_receive` |
| Loader record of BL2 | the contents of flash | [bl2.rs](../bootctl/src/bl2.rs) | 8 bytes at a fixed offset | `uboot_bl2` |
| Status and signed statements | the update controller | [uboot_ota.rs](../bootctl/src/uboot_ota.rs) | 2 KiB statement, 840 s trial | `uboot_status` |
| Requests, their relay and the daemon | a client of the control socket | [serve.rs](../bootctl-ubi/src/control/serve.rs), [relay.rs](../bootctl-ubi/src/control/relay.rs), [daemon.rs](../bootctl-ubi/src/control/daemon.rs) | 10 s to read a request, 5 s for a write of the service and 10 s for one of the relay, 280 s for a reply | `control_serve`, `control_relay`, `control_daemon` |
| Install and confirmation of U-Boot | a loader image with an approved SHA-256, the contents of flash | [loader.rs](../bootctl-ubi/src/control/loader.rs) | | `control_loader` |
| Keys and lists in `userdata` | local files, a power cut | [keys.rs](../bootctl-ubi/src/control/keys.rs), [listfile.rs](../bootctl-ubi/src/control/listfile.rs) | | `control_keys`, `control_listfile` |

Rust reads a FIT in two places: `fdt.rs` and `uboot_fit.rs` of `bootctl` for a U-Boot container, and `fdt.rs` and `uboot.rs` of the companion. The Python checkers `check_uboot.py` and `check_fit.py` read one with `fdtget`. The device and the controller treat the FIT of a signed system as bytes with an approved length and SHA-256. U-Boot's own reader and its signature check ([fit-signatures.md](fit-signatures.md)) are outside this suite.

### Web flasher companion

[tools/opendot-flasher](../tools/opendot-flasher) runs on the user's computer.

| Boundary | Who controls the bytes | Source | Limits | Targets |
|---|---|---|---|---|
| Boot record, device tree, U-Boot image | the contents of flash, a release file | [record.rs](../tools/opendot-flasher/src/core/record.rs), [fdt.rs](../tools/opendot-flasher/src/core/fdt.rs), [uboot.rs](../tools/opendot-flasher/src/core/uboot.rs) | 32 levels, 921,600-byte loader | `flasher_record`, `flasher_fdt` |
| Report of a start | the Echo | [report.rs](../tools/opendot-flasher/src/core/report.rs) | | `flasher_report` |
| Release package and keys | files the user picks | [package.rs](../tools/opendot-flasher/src/core/package.rs), [keys.rs](../tools/opendot-flasher/src/core/keys.rs) | | `flasher_package`, `flasher_keys` |
| Backup manifest and journal | local files | [backup.rs](../tools/opendot-flasher/src/core/backup.rs), [journal.rs](../tools/opendot-flasher/src/core/journal.rs) | 4 GiB of partitions | `flasher_manifest`, `flasher_journal` |
| UBI volumes | the contents of flash | [ubi.rs](../tools/opendot-flasher/src/core/ubi.rs) | | `flasher_ubi` |
| Answers of the Echo on the serial line or SSH | the Echo | [od1.rs](../tools/opendot-flasher/src/core/od1.rs) | 64 lines of information, 65,536 lines or 1 MiB of noise | `flasher_od1` |
| Fastboot and Improv | the Echo, a Bluetooth peer | [fastboot.rs](../tools/opendot-flasher/src/core/fastboot.rs), [improv.rs](../tools/opendot-flasher/src/core/improv.rs) | 1024 `INFO` answers | `flasher_fastboot`, `flasher_improv` |
| HTTP requests | anyone who reaches the local port, a web page in the user's browser | [http.rs](../tools/opendot-flasher/src/serve/http.rs), [mod.rs](../tools/opendot-flasher/src/serve/mod.rs) | 16 KiB head, 64 headers, 32 connections | `flasher_http`, `flasher_request` |
| WebSocket messages and actions | the page | [ws.rs](../tools/opendot-flasher/src/serve/ws.rs), [api.rs](../tools/opendot-flasher/src/api.rs) | 64 KiB message | `flasher_ws`, `flasher_action` |

### Local files and devices

| Boundary | Source | Targets |
|---|---|---|
| Wake word model, checked by SHA-256 before use, and its memory limit | [model.rs](../wake-word/src/model.rs) | `wake_model`, `wake_bytes`, `wake_memory` |
| Replies of the microphone helper, their framing only | [frame.rs](../mic-ipc/src/frame.rs) | `mic_frames` |
| Speaker engine: samples, temperatures, clocks | [engine.rs](../speaker-dsp/src/engine.rs) | `speaker_engine` |
| Ultrasound configuration and session | [config.rs](../ultrasound-presence/src/config.rs), [session.rs](../ultrasound-presence/src/session.rs) | `ultrasound_config`, `ultrasound_session` |
| Stored timers, speaker profile | [timer_state.rs](../agent/src/timer_state.rs), [profile.rs](../speaker-dsp/src/profile.rs) | `timer_state`, `speaker_profile` |
| Console commands | [console.rs](../agent/src/console.rs) | `console_lines` |
| Name file, ring history, ALSA card list | [name_file.rs](../agent/src/name_file.rs), [history.rs](../agent/src/history.rs), [alsa_identity.rs](../agent/src/alsa_identity.rs) | `name_file`, `ring_history`, `alsa_cards` |
| Button events and key bitmaps | [input.rs](../peripherals/src/input.rs) | `input_keys`, `input_bitmap` |
| Light, ring and thermal attributes | [light.rs](../peripherals/src/light.rs), [ring.rs](../peripherals/src/ring.rs), [thermal.rs](../peripherals/src/thermal.rs) | `sysfs_attributes` |

The speaker engine takes no sample rate from its caller. The rate is a field of its tuning with two values, 48 and 96 kHz, so no invalid rate can reach it. `client.rs` and `helper.rs` of `mic-ipc`, around the framing, are not targets.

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
| `ota/src/loader.rs`, `ota/src/loader_journal.rs`, `ota/src/loader_tool.rs` | bundle files, the controller's journal of U-Boot, a list of BL2 | local files; read in part. The journal is accepted only if it encodes back to the same text, and a bundle goes through the reader that `uboot_bundle` covers, with a size limit |
| `tools/opendot-flasher/src/core/engine.rs` and its serial, USB and Bluetooth adapters | what the readers above return, host libraries | the order of steps is covered by the tests of the companion |
| The TypeScript of `web-flasher` | the same input as the companion | covered by `vitest` only |
| `opendot-flash`, `od1.sh` and the other shell scripts | files, the serial line | the suite covers Rust only |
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
| A backup list of an impossible size was accepted by the companion | an overflow, or a huge list of parts | writing the companion targets |
| A file size claimed by a device went into a reservation of memory | an allocation that the device chooses | writing the companion targets |
| An SSH key with a wrong inner length was accepted | a key that the SSH server ignores | writing the companion targets |
| The next sequence of a start record was added in 32 bits | a panic in a debug build, otherwise the wrong report was judged | writing the companion targets |
| A build id of another length | a panic of the companion | writing the companion targets |
| A U-Boot image was parsed before it was compared with the signed digest | the parsers ran on unsigned data | writing the `uboot_*` targets |
| The device tree reader took quadratic time | a small input held the reader for long | writing the `uboot_*` targets |
| `check_uboot.py` let a node `conf-1@1` hide `conf-1` and accepted any number of nodes | the anti-rollback check passed on another node than the one checked | work on `test_mutation.py` |
| The kit for RAM boot read FIT, cpio, gzip and ELF less strictly than Linux | the check and the kernel could read one file differently | work on `test_mutation.py` |
| The serial kit took lines without end and huge numbers | a kit that did not end, or a traceback | work on `test_mutation.py` |
| The browser flasher lacked fixes of the companion, used a file length as an offset, padded a cut identity block and took impossible backup sizes and steps | among others, a moved device could pass the check for the same Echo | comparing the twins |
| Endless `INFO` answers of fastboot | a wait without end | reading |
| The companion accepted `resume` of a step outside of the plan | a session went back where the plan does not lead | comparing the twins |
| Partitions of more than 4 GiB together and list fields of a wrong type were accepted | a flash larger than any Echo has | reading |
| Lines about MTD, ECC, the log and data had no limit; the browser read an empty or hexadecimal exit code as 0 | unbounded memory, a failed command taken as a success | comparing with the serial kit, reading |
| Noise without end kept a call open, and the companion took `0x+1f` as a number | a wait without end | reading |
| A job state that is not in the protocol, such as a bare `OK`, was polled again | a wait without end | reading |
| A file that a device announced as larger than 32 MiB was reported as a damaged answer | a message that hid the cause | review |
| A damaged size in the answer that announces the job log or the restart helper was not asked for again | one damaged line stopped the step | review |
| The browser flasher read a damaged memory size as `NaN` and a file length of 21 digits as a number; the companion cut an MTD index to 32 bits | a wrong value taken from a damaged answer | review |

No fix came from a campaign. Each fix of the first nine rows has a unit test next to the code, and with the old sources of the agent and of `wake-word` the gate fails. The controller fixes in `ota` are covered by the tests of that crate instead. Each later fix has a regression test: a Rust unit or integration test, a `vitest` case or the `test_*.py` of the module.

## Accepted behaviour

These differences are known and stay:

- `proto.rs` drops the bits of a tenth varint byte above 64 and accepts longer encodings of a small number, as protobuf decoders do.
- `record.rs` ignores unknown flags and reserved bytes when it reads a record, as U-Boot does, and refuses to write them.
- The scrub state is refused while the wall clock is behind the stored time. The weekly read is then late, not lost.
- `ota/src/journal.rs` reads an error text of `-` as no error, and an error text with a space makes the journal unreadable. The controller writes neither: its own codes are fixed, and a refusal of a device is reduced to letters, digits and `_-.:` behind a fixed prefix. `ota_link` checks that reduction.
- Several readers of kernel attributes, command lines and consoles accept `+1` for `1`. The writer is the kernel or the owner.
- A media server that sends one byte per stall interval keeps a stream open. A stop or a new announcement still ends it.
- `control_daemon` accepts that a refused request leaves no boot record only if the two copies already differed and at least three storage faults hit during the request.
- `control_loader` accepts that an armed record may stay in `misc` until the next boot after a failed write of `misc`, because the kernel guard allows no further write until then.

## Extension points

A change that adds a parser of untrusted input adds a target in the same PR. An MP3 decoder would be the most important one: fuzz it before it reads from the network.

The server `echo-micd` is a C program and stays outside this suite.

### `web-flasher`

The web flasher has two twins: TypeScript in `web-flasher/src/core/` and the Rust companion. They share `plan.json`, `od1.sh` and `report.sh` from `web-flasher/shared/`, and they keep the same rules where the two were compared. Only the companion is fuzzed; `vitest` checks the TypeScript. A `vitest` file that reads `security-fuzz/corpus/*.txt` could check that both readers give the same verdict. The targets turn their input into a case, so a shared file needs the final bytes of each case, not the raw seed. This was not tried.

## Python checkers

[test_mutation.py](../tools/usb-flasher/test_mutation.py) is not part of the suite. It uses `unittest` of the standard library, a fixed seed and fixed numbers of rounds. It mutates U-Boot containers and pairs, a small FIT payload, initramfs entries, which it compares with a model of Linux, ELF files, the base archive, the build id, the slot record, the scan and the serial answers that `transfer.py` reads, those that describe the volumes, the unit and a volume hash for its `save` command included. The answers with the contents of a volume are damaged on purpose in `test_transfer.py` instead. An input is either refused with an error that the program handles, or what is accepted keeps its promises.

It needs the container of the kit ([Dockerfile](../tools/usb-flasher/Dockerfile)). There `sh tools/usb-flasher/test-offline.sh WORK_DIR` runs it with the other offline tests, as the [workflow of the kit](../.github/workflows/usb-flasher.yml) does.

## Limits

- The suite covers Rust only: not the kernel, U-Boot, `wpa_supplicant`, C helpers, TypeScript, Python or shell scripts.
- It ran on x86-64. The parsers use fixed-width types or `usize` with checks, but no ARM64 run was made.
- AddressSanitizer finds accesses out of bounds, uses after free and leaks in the code that this build compiles. Safe Rust has none of these short of a fault in the compiler or a library. It does not instrument the shipped standard library or the C and assembly of dependencies, and it finds no logic fault or data race. The parsers are safe Rust. Some of their source files also call the kernel through `unsafe`, for files and sockets; a target runs only the calls on its way.
- Some targets are slow. With AddressSanitizer and six jobs, `control_loader`, `flasher_fdt`, `ultrasound_session`, `uboot_fit`, `pcm_whole` and `uboot_fdt_tree` ran at most about ten inputs a second, `api_slow` and `uboot_receive` about twenty-five. A campaign of minutes gives them a few thousand inputs at most.
- The heap limit counts allocations of the thread that runs the target. Threads that a target starts are not counted.
- Coverage-guided fuzzing for minutes per target finds shallow bugs. It is not a proof.
