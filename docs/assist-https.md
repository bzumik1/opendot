# Assist input, ring confirmation and HTTPS playback

The local integration at 444bc55 contains the agent from ee1a56b and the HA checks from f989b33 and 41e2bb6. The test scripts and Rust sources were compared with the integrated tree. All audio came from synthetic fixtures. No Echo or home instance was involved.

## Ring timing

A panel iteration reads its clock before processing input events. A start during that iteration can therefore open the voice source after the timestamp that accompanies the blue indication. The old code accepted that timestamp for the same run. Tests with the old behaviour failed both the panel and voice checks for stale confirmations. This demonstrates a bookkeeping error. It does not show that pre-indication samples reached speech recognition.

A confirmation older than the opening is now ignored. The panel schedules the next check immediately. The first current confirmation discards earlier samples. Tests cover a timestamp 1, 100 or 400 ms before opening, silence until confirmation, and a failed indication after interrupting playback. Neither the 500 ms deadline nor the 250 ms freshness limit changed.

The proposed extra 200 ms delay during a switch from playback did not reproduce. While the worker is still releasing the output, capture is waiting and the panel shows no ready indication. A change to running capture already notifies the panel. In the combined test the first confirmations after playback took 0 and 1 ms on the baseline, and 0 and 3 ms after integration, for synthetic and simulated UL9 input respectively. These are individual observations from the agent log. The wake word still has the [earlier timing limitation](voice-quiet.md).

The old latency harness occasionally inspected the ring log as soon as the voice client went idle, before the panel thread reported release. The updated check waits up to five seconds for the release after the current ready indication. A missing release or failed indication still fails. Eight offline regression cases cover the log check. The selected `accepted`, `dark` and `late` parts of `ha-wake-latency-check.py` passed 109 checks across LP5036 and IS31FL3246 with stepped UL9. All twelve accepted runs passed the sample boundary and ring release checks. One LP5036 wake attempt needed a retry. The full latency suite was not repeated.

The separate HA Core panel scenarios passed 140 checks per simulated chip. They covered output and microphone mute, a fault during a run, refusal until recovery, a new request and reconnects. The expanded CI filter passed 168 tests locally. Those tests are also in the 385-test agent suite. Formatting and all-feature Clippy with tests and warnings denied passed.

## Interrupting media connections

Approved loopback HTTP and HTTPS now use the same nonblocking TCP connection code. The worker checks cancellation before opening a socket, at each poll (50 ms slices) and on successful connection. A Linux test holds the loopback accept queue full and cancels a connection with a ten-second test deadline. It requires a cancellation response within 500 ms. A separate test checks that a pre-cancelled fetch never reaches the listener. These bounds cover the connection phase only.

Linux and Android set nonblocking and close-on-exec flags when creating the socket. On macOS those socket constants were unavailable with libc 0.2.191. The first shared implementation failed to compile there. The corrected version sets the flags before connecting. Six HTTP source tests passed on Apple silicon with each of `announce` and `announce-https`. The backlog test runs on Linux.

## Home Assistant serving HTTPS

Run `HA_PULL=never HA_CPUS=1 HA_NICE=19 sh tools/ha-core-check.sh AGENT https` with the pinned HA image available locally and a static x86_64 agent built with `announce-https`. HA Core 2026.12.2 served TLS itself on an internal Docker network. The agent mapped the approved DNS name to loopback. The first draft certificate lacked an authority key identifier and failed Python 3.14 verification. The final fixture adds key identifiers and usage extensions without weakening verification.

| Test | Result |
| --- | ---: |
| Agent on Linux, all features including ignored tests | 385 passed |
| AArch64 musl under user-mode QEMU, selected HTTP, HTTPS, panel and ring tests | 83 passed |
| Standalone HTTPS client with x86_64 agent | 32 passed |
| HA Core HTTPS with x86_64 agent | 159 passed |
| HA Core HTTPS with AArch64 agent under user-mode QEMU | 159 passed |
| HA Core stereo MP3 through its HTTP conversion proxy with emulated AArch64 agent | 141 passed |
| Combined client, sensors, panel, speech and playback | 202 passed |

The two HTTPS runs used the same HA container image and a release agent with all features. The ARM run used a static QEMU executable in the container to start the ARM agent. HA itself ran natively on x86_64. Neither run logged a traceback or a blocking-call warning. Both exercised these paths.

- HA converted a synthetic local WAV through its FFmpeg proxy. The original source was a loopback HTTP server. The agent retrieved only the HTTPS proxy URL.
- An Assist run retrieved a spoken answer through the HTTPS TTS proxy. For each path the capture matched all 48000 samples at full level, 35% and muted. The final sample preceded the idle state.
- With another trusted CA the agent rejected both paths for the expected issuer error. No output was produced. Trusting the original CA again restored both.
- Successful requests exercised the agent's requirement for an HA time sample. The integration test checks the outcome and time errors. It does not count native API time messages or simulate a device booting in 1970. Unit tests cover missing, invalid and stale answers.

These checks do not measure Wi-Fi, amplifier or microphone behaviour, real ARM speed, a reverse proxy, certificate renewal or provisioning the CA on an installed system.
