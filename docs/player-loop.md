# Player and ALSA loopback on ARM64

The integration at `5228f19` exercises the agent's HTTP client, WAV decoder, playback worker, live gain and mute stage, DL2 converter and ALSA sink in one process. It leaves the image agent on software output. Two separate checks cover the Home Assistant side and the kernel side. No test sends audio across a live connection from Home Assistant to an Echo.

## What changed in the agent

A local 160 ms cue can finish before the first block arrives. The previous player left the PCM running while it waited. The lab queue holds at most 80 ms. A later write could therefore encounter an underrun even when the response itself was valid. The same issue arose at the boundary between two speech URLs.

The cue worker now drains the cue while the first source opens. Between speech targets, one scoped thread drains the previous stream while the job opens just the next source and decodes its first block. The next stream begins only after both operations succeed. Any excess response time is audible as a gap. A delay inside a stream can still cause an underrun.

A failed output tells the HTTP client to abandon the fetch. This signal is distinct from a stop, replacement or voice interruption. The first recorded failure is retained, and the final drain runs only if a stream is pending. Two tests hold the server silent with a ten-second response limit and require failure within two seconds of releasing a failing drain. Cancellation tests wait for entry into the drain and for the request independently, since either thread can run first.

## Running the separate lab

Use a disposable ARM64 QEMU virt guest with a trusted root, stock ALSA configuration, no physical devices, `-nic none`, IPv4 loopback up, Unix sockets, procfs, sysfs and one built-in `snd-aloop` card. The command line must contain exactly one `opendot.player_loop=1`. On a kernel built with `CONFIG_DUMMY=y`, add `dummy.numdummies=0` so that `lo` is the only network interface. The lab checks the virtual device tree, the single network interface and [the sound card identity](dl2-loop.md) before opening playback. No command-line option selects a card or server. The marker records explicit opt-in. It cannot authenticate the guest.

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

## Encrypted media command through ALSA

At `9e67ce7`, the agent and the test both use `player_with_sink` to construct the player, apply DL2 conversion and attach the voice speaker when supplied. The normal executable still uses the software sink. Only an agent test build with both `announce` and the explicit Rust configuration `opendot_aloop` links the loopback test. That version added no device selector to the CLI.

The test runs a single real API connection over TCP loopback using the existing Noise test client and server. It checks the initial idle state, Output problem off and volume 50 percent. The client sets 100 percent, requests a WAV over an approved loopback HTTP origin and observes playing followed by idle. This is ordinary media without a cue. The server thread exits after the peer disconnects. The test checks a healthy player shutdown and releases the PCM before checking the ALSA close result.

The ordinary host test uses a gate at drain to keep playing observable. It checks a 1 kHz signal against both direct DL2 conversion and the expected sine. The guest uses a 550 Hz sine of amplitude 6000, rounded to the nearest integer, for 48000 mono S16_LE samples. A separate `arecord` process captures three seconds from the opposite loopback endpoint. The test aligns on the first nonzero stereo frame, requires silence around the clip, and checks all 384000 bytes against the SHA-256 of the previously generated software reference. It checks the accepted frame counter and rejects any reported playback, halt or close error.

### Reproduce the encrypted test

Use the isolated guest described above with the diagnostic loopback kernel, trusted stock ALSA configuration, `/usr/bin/arecord` and `/usr/bin/sha256sum`. The kernel command line must contain exactly one `opendot.player_loop=1`. Build from the repository root with the Buildroot host path and target sysroot in `HOST` and `SYSROOT`.

```sh
cargo test --locked -p opendot-agent --features announce an_encrypted_play_command
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER="$HOST/bin/aarch64-linux-gcc"
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="--cfg opendot_aloop -Ctarget-feature=-crt-static -Clink-arg=--sysroot=$SYSROOT"
cargo test --locked --target aarch64-unknown-linux-musl --release --no-run -p opendot-agent --features announce
```

Copy the reported test executable to the disposable guest as `/test-agent`. Inside the guest only, run the exact test and check that one test ran.

```sh
/test-agent --exact encrypted_loop::encrypted_media_reaches_loopback --ignored --nocapture --test-threads=1
```

### Checks and limits

The final ARM64 run passed 20 consecutive captures with 96000 stereo frames each. Both substreams were closed after each run. A separate guest without the command-line marker refused before PCM access. All 124 default, 324 announcement and 436 all-feature agent checks passed on the host, including three opt-in tests run separately. The player lab passed 26 tests. The ordinary static ARM64 announcement executable had no dynamic dependencies or loopback test markers.

Home Assistant Core separately passed 173 simulated DL2 checks and 29 control checks. The simulated DL2 run used a software sink. The ARM64 guest used the Rust protocol client. These results leave the physical MAX98396, board mixer routing, microphone, volume limits and actual Home Assistant to Echo playback unverified.

| Artifact | SHA-256 |
| --- | --- |
| Diagnostic lab kernel | `c387ac529ff20a9f57f6db7d6a0414869b452e56c2bf952a462755e5fbf97cbd` |
| ARM64 agent test executable | `aac582974e6b68eb49c7eab7e068aef9072fb9e4d46c3f09a785e2d856997475` |
| Mono input | `7108f7754951666b53489cab3945a9ed22124b8cd767294afafd2410dac8f2cb` |
| Stereo output | `a17e10fcf835e98caadd8ce85e930281c6994c779d6c09669ef6cb91bf5e5a01` |

## Live volume and mute

Use only the isolated guest above. This test feeds a constant sample value of 12000 into the virtual cable. **Never send this signal to a speaker.** Run each capture separately inside the guest.

```sh
/test-agent --exact encrypted_loop::encrypted_live_levels --ignored --nocapture --test-threads=1
```

The encrypted client starts at full volume and waits for at least 19200, 43200 and 67200 accepted stereo frames before requesting 25 %, mute and then 100 % unmuted. Each reply must still report playback and the requested level. The recording must have identical channels, exact steady levels of 12000, 3000, 0 and 12000, and intermediate samples on both ramps. A muted interval must begin within one period beyond the application pointer observed after the reply. The test also checks the player, PCM error counters, length and surrounding silence as in the tone test.

Immediately before sending mute, the test reads the playback substream status in procfs. The hardware pointer counts consumed frames and the application pointer counts frames supplied to ALSA. Both are sampled again after the reply. The first zero in the aligned recording marks the start of silence. Subtract the initial hardware pointer from that frame number and divide by 96 for milliseconds. This estimate includes client and server scheduling and the virtual driver's 4 ms clock granularity. The reply acknowledges a control state while samples can still be queued.

To reproduce the earlier measurements at `2a1b289`, rebuild the same test from separate temporary source copies and independent Cargo target directories with only `BUFFER` in `tools/loopback-pcm.rs` changed to 3840 or 1920 frames. This also changes the playback start and stop thresholds. Keep the 960-frame period and the recorder's 7680-frame buffer in all three runs.

| Playback buffer | Completed captures | Before command to silence, range | Median | After reply to silence |
| --- | ---: | ---: | ---: | ---: |
| 7680 frames (80 ms) | 10/10 | 72.77–80.98 ms | 76.88 ms | 72.77–76.98 ms |
| 3840 frames (40 ms) | 10/10 | 36.77–40.77 ms | 36.88 ms | 32.77–37.44 ms |
| 1920 frames (20 ms) | 0/1 | unavailable | unavailable | unavailable |

The 20 ms run failed after 0.12 s of audio, before the first level change. Five further runs with a temporary print of the fault and halt fields in `Reported::record` each recorded a playback XRUN after 0.04–0.12 s with no halt error. The subsequent frame wait timed out. Both substreams closed after each attempt. These five trials count as failures even though the diagnostic runner continued to the next trial.

The 80 ms build also passed five byte-exact tone captures. Without the guest marker, the live test refused before opening the PCM. Host checks passed with the default features (124), announcements (324), all features (433 plus three opt-in tests) and the separate player lab (26).

The lab default remains 80 ms. This sample gives no guarantee of underrun tolerance, acoustic latency or mute safety on the physical board.

### CPU load in the virtual guest

Use one virtual CPU and the same isolated guest. Copy `tools/player-loop/live-load.sh` to `/live-load.sh`. Provide a writable temporary directory and the BusyBox commands `cat`, `grep`, `ls`, `mktemp`, `rm`, `sed`, `sleep` and `tr` on PATH. The following commands run only inside that guest.

```sh
sh /live-load.sh 0 2
sh /live-load.sh 1 10
```

The first argument selects zero or one busy loop. The second selects 1 to 30 trials. Each trial must run exactly one test, report a measurement and close the PCM substreams. Check both the final status and the pass count. The host workflow runs `sh tools/player-loop/test-live-load.sh` with fake inputs only.

In an initial loaded series with the original 7680-frame recording buffer, the 80 ms playback test passed 9 of 10 times. On the fourth trial playback finished but the recorder reported a fatal overrun. The 40 ms playback test passed all ten trials. To keep capture scheduling from obscuring playback faults, the new recorder buffer holds 30720 frames (320 ms). Its period is unchanged. Overruns remain fatal. A playback fault now fails the frame wait directly.

Use separate `CARGO_TARGET_DIR` values for the two source trees. An intermediate build reused the same executable for both settings. Those runs were excluded. The test now compares the kernel's playback buffer size with the compiled value before sending mute. Require `buffer=7680` or `buffer=3840` as appropriate in every successful measurement.

| Loaded playback buffer | Passed | Before mute to silence | Median | After reply to silence |
| --- | ---: | ---: | ---: | ---: |
| 7680 frames | 10/10 | 76.77–80.77 ms | 76.77 ms | 72.77–80.77 ms |
| 3840 frames | 10/10 | 32.77–44.77 ms | 36.77 ms | 28.77–40.77 ms |

Both final series used one busy loop on one virtual CPU. Every successful capture reported the expected playback buffer and both channels passed the level checks. The default build also passed two idle trials and the byte-exact tone check. The runner refused a guest without the marker. A 40 ms queue can still take more than 40 ms to go silent because the producer can submit more audio between the first pointer read and application of mute. The result supports further evaluation of that queue. It does not establish a safe physical setting.

## Agent executable in the ARM64 lab

The [voice workflow](../.github/workflows/voice-input.yml) builds a separate agent executable with `announce` and the explicit Rust configuration `opendot_aloop`. Only this combination enables `--output aloop-dl2`. Normal builds, including Cargo builds with all features, reject the option. The lab route requires a loopback listener, encryption, an approved source and no file capture. It checks the kernel marker, QEMU machine, network interfaces and ALSA Loopback identity before use. The PCM name is fixed. An open failure stops startup.

The [agent playback case](../tools/player-loop/ci/cases) starts the executable with an ALSA configuration override and checks for refusal with the PCM closed. A second launch uses the normal guest environment. A Rust ESPHome client sets full volume and requests a generated one-second WAV over the encrypted API. The agent fetches the WAV over guest-local HTTP. The test checks the request, playing and idle reports, successful SIGTERM shutdown and the captured 96,000 stereo frames against the existing DL2 digest. The guest checks both ALSA substreams after the process exits.

The `agent_cli_voice_handoff` case enables `simulated-ul9:stepped` in the same executable. Separate Noise clients control playback and receive Assist audio. The playback is an announcement, because a voice run ends an announcement and only pauses plain media. After the virtual playback pointer advances at least 9,600 frames past the local cue, a console command starts a 100-frame voice run. The agent must report the interruption before requesting the run. The test checks that playback is in ALSA SETUP when the client accepts the request, that the captured stereo signal starts with the local cue, that the expected 550 Hz tone follows after a gap and ends early, and that more than a second of silence follows. No guest case pauses plain media for a voice run on the virtual card and resumes it. Only the unit tests of `agent/src/announce.rs` do that, with a sink that records the calls.

The playback subscriber must receive the initial `voice_notice` value `none`. After three voice frames the test simulates a mute press with zero reporting delay. The client must receive a stop request before the run completes, without a normal audio end marker. A new start while muted must be refused. After release the test waits for the input gate to reopen and checks a complete three-frame run with its normal end marker. The playback subscriber must receive the exact cancellation warning followed by `none` for the fresh request. This exercises a manual trigger and generated input. It cannot measure physical mute latency or acoustic echo.

The `agent_cli_voice_answer` case uses a Rust Noise client to send the Assist text-to-speech events and run end after a three-frame voice request. The answer URL points to a generated WAV on the guest. The client sends a ping while the playback pointer advances and expects a pong without an early completion. On receipt of a successful completion it checks that ALSA is back in SETUP, then starts another three-frame request on the same connection. The captured answer must match all 96,000 stereo frames of the reference tone, with silence at both ends. Home Assistant Core and speech synthesis are outside this guest.

The `agent_cli_voice_reconnect` case drops the first encrypted connection during the answer. The virtual PCM must stop early and the capture must contain the start of the expected tone followed by silence. A second connection subscribes and checks for a quiet channel. After 1.6 seconds the test supplies a generated “Okay Nabu” once through the simulated input. The local detector must request a run with that phrase and voice activity detection. The client disconnects after three audio frames. The second client accepted audio without reporting `RUN_START`. A third connection subscribes and waits for input to reopen. Its first request must be refused while the prior pipeline is unresolved. The client sends the delayed `RUN_END`, checks that no request is replayed and then completes a fresh three-frame request. An old answer completion or unexpected audio packet on either replacement connection fails the test.

The API can accept a new subscription while input is still rearming after capture. In an initial run a manual start during that interval was refused. The test synchronizes on the input opening again. These disconnects close TCP sockets on loopback. A Wi-Fi outage without a socket close and recovery after an access point restart need separate checks.

This covers the executable and virtual PCM. Physical mixer routing, amplifier limits and acoustic output still require separate work. The workflow never opens a physical audio device.

## Shared diagnostic kernel

On 20 December 2026 the mixer guest check passed once on the shared diagnostic kernel with `dummy.numdummies=0`. The guest saw the `linux,dummy-virt` machine and the Loopback card. It printed eleven case lines (two accepted, nine refused) and `MIXER-PASS`, and every PCM substream was closed. The output matched the expected record. This is one boot of a virtual mixer and says nothing about the board.

The 27-case agent suite on the same kernel passed four of ten runs. The failures, the control with the earlier kernel and the limits of this sample are in [the voice input record](voice-input.md#repeated-runs-on-the-shared-diagnostic-kernel).
