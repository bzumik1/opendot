# Player and ALSA loopback on ARM64

The integration at `5228f19` exercises the agent's HTTP client, WAV decoder, playback worker, live gain and mute stage, DL2 converter and ALSA sink in one process. It leaves the image agent on software output. Two separate checks cover the Home Assistant side and the kernel side. No test sends audio across a live connection from Home Assistant to an Echo.

## What changed in the agent

A local 160 ms cue can finish before the first block arrives. The previous player left the PCM running while it waited. The lab queue holds at most 80 ms. A later write could therefore encounter an underrun even when the response itself was valid. The same issue arose at the boundary between two speech URLs.

The cue worker now drains the cue while the first source opens. Between speech targets, one scoped thread drains the previous stream while the job opens just the next source and decodes its first block. The next stream begins only after both operations succeed. Any excess response time is audible as a gap. A delay inside a stream can still cause an underrun.

A failed output tells the HTTP client to abandon the fetch. This signal is distinct from a stop, replacement or voice interruption. The first recorded failure is retained, and the final drain runs only if a stream is pending. Two tests hold the server silent with a ten-second response limit and require failure within two seconds of releasing a failing drain. Cancellation tests wait for entry into the drain and for the request independently, since either thread can run first.

## Running the separate lab

Use a disposable ARM64 QEMU virt guest with a trusted root, stock ALSA configuration, no physical devices, `-nic none`, IPv4 loopback up, Unix sockets, procfs, sysfs and one built-in `snd-aloop` card. The command line must contain exactly one `opendot.player_loop=1`. The lab checks the virtual device tree, the single network interface and [the sound card identity](dl2-loop.md) before opening playback. No command-line option selects a card or server. The marker records explicit opt-in. It cannot authenticate the guest.

Set `HOST` and `SYSROOT` as in the [raw PCM lab](dl2-loop.md). Use a fresh target directory for each source tree so that an older binary cannot be reused when alternating between revisions.

```sh
export CARGO_TARGET_DIR="$(mktemp -d)"
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER="$HOST/bin/aarch64-linux-gcc"
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C target-feature=-crt-static -C link-arg=--sysroot=$SYSROOT"
cargo build --locked --release --target aarch64-unknown-linux-musl --manifest-path tools/player-loop/Cargo.toml
```

The executable is under `$CARGO_TARGET_DIR/aarch64-unknown-linux-musl/release/`. It requires the same loader and shared libraries as the raw lab. Only the lab tools include `loopback-pcm.rs`. Its `Device` can move between threads because one owner holds the PCM and status pointers, no pointer escapes, and the player serializes all sink calls with a mutex. The lab waits for playback workers to join and for destruction of the sink. It checks close errors after release.

Feed 0.5 to 3 seconds of mono 48 kHz S16_LE on stdin. The lab serves the input as WAV on a temporary IPv4 loopback port. Volume is 100 percent, unmuted. For capture, start `arecord` on `hw:0,1` with fatal errors, raw interleaved stereo S16_LE at 96 kHz, period 960 and buffer 7680. Allow 200 ms before playback and leave time for silence afterwards. The lab uses `hw:0,0`. Success means the expected outcome for that mode, including expected refusals. Plain media results are inferred from the sink counters and checked against the worker log. The pair also has a speech completion ticket.

| Mode | Observed in the guest |
|---|---|
| `play` | Synthetic Assist tone and decoded stereo MP3 matched the earlier software captures byte for byte, 384000 and 1152000 bytes. One-frame mutations failed comparison. |
| `stop` | In 20 captures an exact prefix of the music was followed by silence. Each capture contained 3456 frames. The PCM had accepted 9600 to 9984 frames before the stop. |
| `halt-fault` | A simulated halt error after a real drop blocked further playback. See [the repeatable check](#repeating-the-failed-halt-test). |
| `malformed` | Invalid WAV failed before the first PCM frame. |
| `truncated` | The player reported an early end after the first half of a one-second clip. It drained the 48000 output frames it had decoded. |
| `cue-delay` | The source waited 400 ms. The full cue and one second of speech were captured in order. |
| `pair-delay` | The second response waited 400 ms. Both clips were captured and the speech ticket completed successfully once. |

The old player from d7330e0 failed both delayed cases with `Xrun` in the same lab. On the revised player all 20 runs of each delayed case matched both clips. Silence lasted 240 to 276 ms after the cue and 344 to 392 ms between speech clips. Missing marker, ALSA configuration override, invalid input lengths and missing sysfs all caused refusal. TERM during playback closed the PCM and returned failure. The following process played the full reference.

## A separate Linux loopback defect

An initial capture differed at byte 59905 of the 61440-byte cue despite clean drains. With a 250 Hz guest tick, 384 stereo frames occupy 1536 bytes. When a draining update straddles the end of playback, Linux 6.12.120 `copy_play_buf` copies the valid bytes and then calls `clear_capture_buf` at the old capture position. That can erase valid samples and leave data from the previous turn of the ring after the clip.

We isolated this with the standalone raw lab. It bypassed the HTTP player. The first 15264 bytes of the synthetic mono music produced 15264 output frames, ending three quarters of the way through a tick. Two kernels used the same configuration and the same initramfs. The unmodified driver showed a zeroed region in all 20 runs. In 16 runs the 384-byte hole was followed by valid samples and then 384 stale bytes matching the reference exactly 30720 bytes earlier. The other four also failed the silence check. The comparison against the longer music reference excludes the final 54 frames affected by filter look-ahead.

The [diagnostic patch](../tools/player-loop/aloop-drain-offset.patch) starts the silence after the copied bytes, wrapping at the ring end. All 20 patched runs matched the first 60840 bytes and had silence from byte offset 61056 onwards. Apply only to a disposable lab tree after verifying SHA-256 `75188dc9df915c21f0ccfb9a2e583d9a554874eee3a7154de837a49ae2e2cfe3` for `sound/drivers/aloop.c`. The patch uses zero context. Use `patch -p1 -F0` from that tree. It is outside the Buildroot patch list. The repeated byte comparisons above use the corrected laboratory driver. This is no evidence about the board's DMA, DAC or amplifier.

## Verification scope

The all-feature host agent passed 397 tests. Four concurrency tests passed 40 consecutive rounds. The ARM64 agent passed 127 selected tests in an isolated network namespace. A first run on the shared host had 33 address-in-use failures. An earlier revision also hit two timeouts under load. The isolated run used the same executable as the address failures. Workspace formatting and Clippy passed with warnings denied.

The separate lab passed 17 host integration tests with fake PCM. With Rust 1.100 and ALSA development libraries, run `cargo test --locked --manifest-path tools/player-loop/Cargo.toml`. Its library and binary disable unit tests because the included agent modules have unit tests that depend on the full agent. The lab workflow runs Clippy on the library, binary and integration test.

Home Assistant Core 2026.12.2 passed 261 answer checks, 237 announcement checks, 173 simulated DL2 checks and 29 control checks. HTTPS passed 159 checks with the ARM64 agent and again with the static agent extracted from the optional image. These runs used software output. The HTTPS system image was 7127040 bytes. The binding rejected mismatched systems. All 15 FIT configurations verified with a disposable signing key. Rebuilding the default profile restored the original kernel and system byte for byte.

## Output failure and shutdown

Revision `5ae3b9e` separates playback activity, worker quiescence and output health. A driver that cannot confirm a halt prevents further playback and capture for the lifetime of the process. The agent logs the failure once. A signal still requests cancellation immediately. A clean exit now requires both a healthy output and joined playback workers.

For a negative control a temporary lab build performed the real loopback drop, then returned EIO and attempted a second play in the same process. This tests the reported failure, not a physically stuck PCM. On `bf4c816` the replacement made a second HTTP request in all three trials. With the fix all three had one request, a refusal before the second fetch, a failed shutdown result and a closed playback PCM. No fault injection option ships. With a normal drop, all 20 captures contained an exact prefix of the interrupted stream followed by silence and all 384000 bytes of the second clip. The unmodified lab passed all six modes in the guest.

A separate process test sent SIGINT and SIGTERM during software playback, with and without a cue and with and without synthetic voice input. The earlier agent exited successfully without logging completion in all eight cases. The new agent logged one stopped worker before exit in all eight cases (7 to 8 ms), and in 16 further cases with a silent server or a stalled body (7 to 32 ms). All exited with status zero. These timings are observations on the test host.

The host agent passed 423 all-feature tests including the opt-in cases. The separate lab passed 17 host tests. Under ARM64 user emulation 295 selected agent tests passed. The full workspace run with umask 022 passed 728 tests. The four ignored cases passed separately, three in the 423-test invocation and the wake word reference comparison with the local models. An earlier run under umask 077 reproduced the [known supervisor report mode difference](ubi-current-results.md). The report had mode 0400 and the test expects 0444.

The two incremental ARM64 image builds produced 6647808 bytes of SquashFS by default and 7131136 bytes with HTTPS. Each accepted its own system and rejected the other system and the stock loader policy. All 15 FIT configurations per build verified with disposable test keys. Both extracted agents exited cleanly on SIGINT and SIGTERM while idle. The HTTPS build also passed all 24 active signal cases under ARM64 user emulation (7 to 32 ms) and 159 HTTPS checks with Home Assistant Core 2026.12.2.

The separate Home Assistant shutdown suite passed 329 checks with the static x86 agent. During simulated disconnects the log contained four ConnectionNotEstablishedAPIError traces, also present on the previous build. The fixture reconnected and completed the final run.

A failed halt is simulated here. Nothing in this test measures acoustic silence, amplifier behaviour, real microphone isolation or board timing. The shipped agent still uses software output.

## Repeating the failed halt test

Revision `4d8260d` makes the earlier temporary test available in the separate lab. The image agent has no fault injection mode. Run `player-loop halt-fault` under the same guest restrictions as `stop`. The PCM wrapper first requires a successful real drop. It then reports EIO once. A real error during the drop fails the test. The mode requires one stream, a permanent unhealthy state when workers become quiet, refusal of a second play before another connection, a negative shutdown result within two seconds and release of the PCM. Its zero exit status means that the expected failure was observed.

For either mode, record exactly one second using the capture settings above. Use a three-second mono input with a distinctive opening and a matching full-length software DL2 reference at unity gain. Wait for the recorder and check that the playback substream is closed. Pass the successful lab report's `frames_out` as the third argument.

```sh
check-stop capture.raw reference.raw "$frames_out"
```

This separate executable reads files only. Both inputs use stereo S16_LE at 96 kHz. It aligns the first nonzero frames, compares both channels through the last nonzero captured frame and requires enough recording for every accepted frame plus another 80 ms. The matching prefix must span at least one 250 Hz tick. The first missing nonzero reference frame must be inside the accepted range. If the stop falls in a run of zeros, `prefix_max` gives the latest possible cut. Counts are stereo frames.

On the diagnostic ARM64 kernel all 20 captures per mode passed, with one connection and a closed playback substream each time. Each injected failure logged the permanent output failure once.

| Mode | Accepted frames | Maximum matching prefix across trials (range) | Minimum accepted frames omitted |
|---|---:|---:|---:|
| `stop` | 9600–11136 | 3456–5376 | 5760 |
| `halt-fault` | 9600–11078 | 3456–3840 | 6144 |

The host passed 23 lab tests, three capture checks and 425 all-feature agent tests. A scratch build that made an extra loopback connection just before server shutdown failed with two requests. Two new agent tests also passed under ARM64 user emulation. They hold the real player's discard while a manual voice start waits. A simulated sink failure leaves the input unopened, sends no run request or audio and blocks wake and manual restart. With a healthy sink both starts work. This uses synthetic input and a test protocol client. The guest capture and the voice tests are separate experiments.
