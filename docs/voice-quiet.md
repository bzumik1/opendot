# Playback release and wake history

The tests use software playback, synthetic speech and simulated UL9 input. The output worker releases the sink before the agent opens a voice source or requests a run. A stop can make the media player idle before the worker finishes. Waiting for the worker covers cancellation, replacement and discard. It cannot measure silence at the speaker or microphone.

## Checks

The baseline was 9296f7e. The previous standalone and Home Assistant announcement tests passed even though the agent logged readiness and the request before the interrupted job ended in all four cases. The new checks rejected that baseline in both suites. These observations establish message ordering only.

The merged Rust sources come from 34306d0 and bdee066. The host ran the agent with all features and ignored tests included (366 passed), and the voice input suites passed 6 and 34 tests. Formatting and all-feature Clippy including tests passed with warnings denied. An ARM64 musl release test executable under user-mode QEMU passed 50 selected tests including worker lifetime, delayed input and the Okay Nabu model.

The static x86_64 agent used `announce,simulated-voice-input,simulated-peripherals`. The clients ran inside isolated Docker environments. The HA Core checks used an internal network. The combined and standalone clients ran without external networking.

| Check | Passed | What it covers |
| --- | ---: | --- |
| Standalone announcements | 245 | Interrupt both plain media and an announcement before the next request |
| HA announcements | 237 | Speech and media interruption, playback and restart |
| HA answers | 261 | Assist response and completion ordering |
| Combined client | 202 | Synthetic and simulated UL9 input with panel, sensors and playback |
| HA wake | 189 | Real-time simulated microphone |
| HA wake:stepped | 189 | Stepped simulated microphone |

The answers, combined and two wake checks used the build before the formatting-only commit 34306d0. The release executable changed when rebuilt, so the two interruption checks ran again after formatting.

## Wake timing

Each clock mode needed one retry for a missed wake word. Each row gives the median of five successful synthetic runs in milliseconds. The final column measures how much audio following the end of the wake word was omitted, including any pause.

| Clock | Phrase | Decision to first PCM at STT | Omitted after word (range) |
| --- | --- | ---: | ---: |
| Real time | Joined | 399 | 487 (474–507) |
| Real time | Paused | 395 | 475 (465–495) |
| Stepped | Joined | 393 | 491 (478–515) |
| Stepped | Paused | 396 | 495 (460–504) |

Wait for the ready indication before speaking a command. An immediate command can lose its beginning. No audio from before the start is supplied to speech recognition.

## Limits

A start accepted during playback can end idle if the input is closed when the worker finishes. Connection cancellation and the measured panel handoff are covered in [the follow-up tests](assist-https.md). A worker still busy at the ten-second deadline prevents that start.

The simulation uses 350 ms retention, 5 ms clock error and 500 ppm rate tolerance. Real capture uncertainty, playback halt, DMA and amplifier delay, room decay and microphone leakage remain unmeasured. No physical input or output was enabled by these changes.

## Music and Okay Nabu in one HA session

At 2be3d5e the two `wake-media` modes used HA Core 2026.12.2, the Okay Nabu model, simulated UL9 and the simulated DL2 output. A synthetic MP3 played through the ESPHome proxy. The wake word produced a run before playback and again after playback stopped. For the one attempt during music per mode, the logs showed no wake decision, input start, request, STT call or pipeline run, including three seconds after stopping.

| Clock | Checks passed | Missed words retried | First matched STT sample after manual start |
| --- | ---: | ---: | ---: |
| Real time | 107 | 1 | 37.3 ms |
| Stepped | 103 | 0 | 25.6 ms |

These negative observations cannot distinguish suppression from a detector miss. In both runs the agent logged a wait for output release and the end of playback before requesting the manual run. A second playback request during speech input was refused. The last column compares synthetic frame positions with the logged start command. It does not measure acoustic delay. The initial runs logged blocking writes of speech fixtures on the HA event loop. Both reruns with 2ce4baf passed without a blocking-call warning or traceback.

## Failed output stop

The lab at ac5f9eb retains the first halt error and refuses further use of that sink. Fake PCM tests inject the failure, including during cancellation and discard. In the ARM64 Linux guest, the actual loopback driver halted successfully in both exercises. TERM during playback yielded cancellation, and pausing the process for 300 ms caused an underrun. Each process exited 1, the PCM closed, and a fresh process played all 96000 frames. Neither case injected a real driver halt failure.

The ARM64 user-mode suite passed 74 selected ALSA, identity and DL2 tests. The release agent with simulated peripherals, voice input and announcements matched the executable before the lab changes byte for byte. The host passed all 379 agent tests with all features and ignored tests included. Formatting and all-feature Clippy with tests and warnings denied passed.

## First detector samples after playback

With the model and synthetic phrase from the voice input CI job, run:

```sh
cargo test --locked -p opendot-agent --all-features -- --ignored --nocapture voice_input::tests::release
```

The two tests start with a partial wake phrase in the detector. A simulated speaker either drains for 20 periods with the microphone gate open or starts and finishes between deliveries. Only the generation counter reveals the second case. The simulated speaker releases halfway through a 1920-frame period. Channel zero switches from a positive marker to a negative one at release. The test records the PCM going into the detector and compares it against a separate pass of the decimator over the raw microphone channel. A fresh complete phrase must start one run.

On 2026-12-19, both x86-64 and ARM64 Linux in QEMU matched 3318 samples per case. Relative to the start of the crossing period, release was at frame 960 and the first filter window began at frame 3845. Without the leading skip both tests failed. Removing the playback generation from both listening and wake validation failed the between-deliveries case alone. These tests use stepped time, a simulated speaker and simulated UL9 input. They do not measure analog speaker decay or room acoustics.
