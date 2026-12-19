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

A start accepted during playback can end idle if the input is closed when the worker finishes. A blocked HTTP connect can delay a start by up to three seconds. A panel confirmation during the wait may cost another 200 ms until the next check. A worker still busy at the ten-second deadline prevents that start.

The simulation uses 350 ms retention, 5 ms clock error and 500 ppm rate tolerance. Real capture uncertainty, playback halt, DMA and amplifier delay, room decay and microphone leakage remain unmeasured. No physical input or output was enabled by these changes.
