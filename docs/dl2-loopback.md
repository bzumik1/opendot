# Assist output and Cannoli PCM loopback

## Source comparison

TECHO5 at `eb3b958` (Cannoli speaker paths and ALSA playback) and echo64 at `c5a3c40` (`dsp/board.h` and `dsp/cannoli_dsp.h`) agree on the 96 kHz S16_LE playback interface. Two interleaved samples per frame feed DL2. The 32-bit slots on the ETDM2 link are a separate format. OpenDot averages a stereo input and duplicates the result. Opposite-phase channels can cancel. The filter can overshoot at sharp edges and saturates at the signed 16-bit limits.

For capture, compare [the TECHO5 measurements](mic.md) with echo64's `mic/echo_mic_hw.c` at the same echo64 revision. Both point to six interleaved S32_LE channels at 96 kHz. The TI route is I42 through I45 in ascending order and the AK5704 route reverses them. The canonical layout takes three microphones, skips slot 3, then takes slots 4 and 5 for playback reference. Echo64 requests 960 frames per period and eight periods via ALSA's nearest-value calls. Its TI setup includes four ASI enables and digital volumes of 201. These are source observations. No mixer settings, DSP implementation or amplifier protection settings were imported. The [four-period timing probe](ul9-timing.md) remains separate.

## ARM64 transport

Linux 6.12.120 under QEMU virt, Cortex-A55, one CPU, no NIC, ALSA Loopback only. The guest used Buildroot ALSA utilities with raw interleaved samples, fatal errors, 960 frames per period and 7680 frames per buffer. It started capture on loopback device 1 before playback on device 0, recorded 144000 frames, then compared the entire fixture at offsets spaced by 384 frames. For each match, changing one frame in a separate expected file had to fail at that same offset. Offsets include startup silence and do not measure hardware latency.

A separate one-second six-channel `micprobe synth --scenario double-talk` fixture matched all 2304000 bytes. The ARM64 analyzer found zero dropouts, slot shifts or missing frames. With mute unknown, the gate admitted zero of 96000 frames. The analyzer kept the reference origin unproven. The synthetic channels cannot verify routing, hardware mute, acoustic delay or cancellation on a board.

## Assist and DL2

The integrated sources at `019c2b4` combine `6b25839` and `9f46af1`. Build the static x86_64 agent with `announce,simulated-voice-input`. Run [the announcement checks](announcements.md) with the pinned Home Assistant Core 2026.12.2 container, which the script starts with `--network none`. The results below were recorded earlier on an internal network. Only synthetic requests, credentials and TTS were used. The four modes of `tools/ha-core-check.sh AGENT MODE` produced these results.

| Mode | Checks | Scope |
| --- | ---: | --- |
| simulated-dl2 | 173 | Levels, mute, changes during speech, two stop paths, new answers, final sample before idle |
| simulated-dl2:control | 29 | Require a refusal of the original format |
| answers | 261 | Existing Assist path |
| announcements | 159 | Existing announcement path |

A separate 173-check run saved the first second of the synthetic 550 Hz response at full volume. Both output channels were identical. The peak was 6000. Comparing every other sample of one channel with the original 48 kHz mono response gave a maximum absolute difference of 11 counts, zero after excluding the first and last 32 source frames. Three independent boots replayed the same 384000 bytes through the ARM64 loopback above. Each returned an exact match and rejected a one-frame mutation.

A review of `72ecd58` found that a mute between the last write and final flush could still release up to 324 frames at an 8 kHz input rate. The revised adapter checks mute before flushing and carries at most one previous tail to the next cancellable write or drain. ARM64 user-mode QEMU passed 33 selected tests including both tail paths, a cancelled or failed transition, cue and speech, and volume. Two separate isolated CLI runs reversed the output arguments and confirmed that the last option selected the mode.

All 297 agent tests passed on the host with all features and ignored tests included. The two Python measurement suites passed 36 and 3 tests. Formatting and all-feature Clippy with warnings denied passed. The HA runs used the build before a test-only assertion fix. Rebuilding the release binary after the fix produced identical bytes.

The HA and replay stages ran separately. The agent still writes to a paced software sink. This exercise cannot validate an MT8519 PCM open, live duplex timing, clipping at the amplifier, gain, speaker protection or acoustic quality. It does not enable physical audio.
