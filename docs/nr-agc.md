# Noise reduction and gain control: a simulation

Would noise reduction or automatic gain control in front of the wake word model and the speech recogniser help OpenDot? This page records what a simulation says, and why both stay off.

> **How far this goes.** Simulation only; nothing here ran on an Echo. All results come from one pool of sound, called `train`, that was also used while settings were still open, so they are exploratory. Commands were scored with one recogniser. None of the results passed through the echo canceller. The code and the bench are not published, so the numbers cannot be repeated from this repository.

- [Short answer](#short-answer)
- [Method](#method)
- [Wake words](#wake-words)
- [Commands](#commands)
- [Other limits](#other-limits)
- [Choice](#choice)
- [Later screening](#later-screening)
- [What is not shown](#what-is-not-shown)
- [Sources](#sources)

## Short answer

- **Wake word:** several noise reductions find more wake words in noise. Lowering the model's threshold also finds more, and costs nothing to run. Which of the two is better at the same number of false alarms is open, because false alarms were not measured.
- **Commands:** none of the 13 settings with complete results reaches the goal of 10 % fewer word errors in noise. All 13 make more errors when the recogniser hears a fixed window.
- **Choice:** both stay off.

## Method

Each scene has one microphone and one talker in a simulated room, at 1, 3 or 6 m, with speech 10 dB below normal, normal, or 10 dB above it. "Raw" is the same scene without any processing, and every setting is compared with raw on the same scenes.

| Class | Sound besides the talker | Level at the Echo |
|---|---|---|
| Quiet | Living room | 30 dB(A) |
| Steady | Fan or washing machine | 45, 55 dB(A) |
| Impulsive | Kitchen or impacts | 45, 55 dB(A) |
| Changing | A fan that switches on, off and between speeds | 45 to 55 dB(A) |
| Television | Speech and music from one side | 50, 60 dB(A) |
| Second voice | Another talker from one side | 50, 60 dB(A) |

"Noise" below means steady, impulsive and changing together. Changes are in percentage points. Brackets are 95 % intervals from a bootstrap that draws whole talkers.

Compared were a high-pass, a fixed gain, a classical noise reduction and gain control written for this test ("own stage"), and four open programs:

| Program | Version | Licence |
|---|---|---|
| [SpeexDSP](https://github.com/xiph/speexdsp) | 1.2.1 | BSD-3-Clause |
| [WebRTC audio processing](https://gitlab.freedesktop.org/pulseaudio/webrtc-audio-processing) | 2.1 | BSD-3-Clause |
| [RNNoise](https://gitlab.xiph.org/xiph/rnnoise) | commit `70f1d256` | BSD-3-Clause |
| [GTCRN](https://github.com/Xiaobin-Rong/gtcrn), streaming | commit `502ebfab` | MIT |

For noise reduction, the figure in dB gives the maximum attenuation. For fixed gain, it gives the amplification.

## Wake words

1200 scenes, 200 in each class, 430 talkers. The model is the public `okay_nabu` of microWakeWord, the same file as in [wake-word.md](wake-word.md). It was scored at two thresholds: 0.97, its released one, and 0.83.

| Raw finds | Noise | Quiet | Television | Second voice |
|---|---|---|---|---|
| at 0.97 | 45.2 % | 65.0 % | 23.5 % | 17.5 % |
| at 0.83 | 66.2 % | 82.5 % | 33.0 % | 31.5 % |

The next table is a selection. SpeexDSP at −6 dB with gain control and WebRTC low, moderate and very high with gain control were also scored; in noise none of them finds more than the best settings shown.

| Setting | Noise, 0.97 | Change | Noise, 0.83 | Change | Quiet, 0.97 | Television, 0.97 | Second voice, 0.97 |
|---|---|---|---|---|---|---|---|
| High-pass alone | 45.2 % | +0.0 [−0.9, +1.0] | 66.5 % | +0.3 [−0.3, +1.0] | −1.0 | +0.5 | −0.5 |
| Fixed gain, 12 dB | 43.8 % | −1.3 [−2.7, +0.0] | 65.3 % | −0.8 [−2.1, +0.3] | −2.0 | −0.5 | −1.0 |
| Fixed gain, 24 dB | 43.2 % | −2.0 [−3.5, −0.5] | 64.7 % | −1.5 [−3.1, +0.0] | −1.5 | −0.5 | −1.5 |
| Own stage, 0 dB | 45.7 % | +0.5 [−1.5, +2.5] | 64.7 % | −1.5 [−3.2, +0.2] | −1.0 | −0.5 | +2.0 |
| Own stage, −6 dB | 47.7 % | +2.5 [+0.3, +4.7] | 68.0 % | +1.8 [+0.0, +3.7] | −1.0 | +0.0 | +0.5 |
| Own stage, −12 dB | 50.7 % | +5.5 [+3.2, +7.9] | 68.8 % | +2.7 [+0.3, +5.0] | +2.0 | +0.5 | +0.5 |
| Own stage, −18 dB | 51.8 % | +6.7 [+4.0, +9.4] | 69.0 % | +2.8 [+0.5, +5.2] | +3.0 | +0.0 | +0.0 |
| SpeexDSP, −6 dB | 49.0 % | +3.8 [+1.4, +6.3] | 66.8 % | +0.7 [−1.2, +2.5] | −2.0 | +0.0 | +2.5 |
| SpeexDSP, −12 dB | 53.0 % | +7.8 [+5.2, +10.5] | 69.5 % | +3.3 [+1.2, +5.6] | −1.5 | +0.0 | +3.0 |
| SpeexDSP, −12 dB, gain control | 54.7 % | +9.5 [+6.7, +12.4] | 69.3 % | +3.2 [+1.0, +5.4] | +9.5 | −0.5 | +0.0 |
| SpeexDSP, −18 dB | 54.3 % | +9.2 [+6.4, +12.0] | 69.7 % | +3.5 [+1.2, +6.0] | −1.0 | +0.0 | +3.0 |
| SpeexDSP, −18 dB, gain control | 55.8 % | +10.7 [+7.8, +13.7] | 70.8 % | +4.7 [+2.1, +7.2] | +6.5 | +1.0 | +1.0 |
| SpeexDSP, −30 dB | 54.2 % | +9.0 [+6.1, +11.9] | 69.3 % | +3.2 [+0.7, +5.7] | −2.5 | +0.0 | +3.5 |
| SpeexDSP, −30 dB, gain control | 55.5 % | +10.3 [+7.3, +13.3] | 71.7 % | +5.5 [+2.9, +8.2] | +4.0 | +1.5 | +2.5 |
| WebRTC, low | 47.8 % | +2.7 [+0.7, +4.7] | 68.5 % | +2.3 [+0.6, +4.1] | +0.5 | +0.5 | +1.5 |
| WebRTC, moderate | 52.5 % | +7.3 [+4.9, +9.9] | 71.2 % | +5.0 [+2.9, +7.1] | +5.0 | −1.0 | +1.0 |
| WebRTC, high | 53.5 % | +8.3 [+5.8, +11.0] | 72.7 % | +6.5 [+4.3, +8.9] | +4.0 | +0.0 | +1.5 |
| WebRTC, high, gain control | 52.3 % | +7.2 [+4.3, +10.1] | 69.8 % | +3.7 [+1.3, +6.1] | +5.0 | −1.5 | −1.0 |
| WebRTC, very high | 53.0 % | +7.8 [+5.2, +10.5] | 71.2 % | +5.0 [+2.5, +7.6] | +3.0 | +0.5 | +1.0 |
| RNNoise | 44.2 % | −1.0 [−4.6, +2.6] | 59.2 % | −7.0 [−10.8, −3.4] | −17.5 | −10.0 | −12.5 |
| GTCRN | 54.0 % | +8.8 [+6.0, +11.8] | 70.5 % | +4.3 [+1.8, +6.9] | −2.0 | −2.0 | −3.5 |

- **SpeexDSP, WebRTC and GTCRN find more wake words in noise**, and at their stronger settings more than the own stage does.
- **The threshold matters as much.** Raw at 0.83 finds 66.2 % in noise, more than every setting at 0.97. At the same threshold of 0.83, WebRTC high finds 72.7 %, more than raw. Both a lower threshold and a noise reduction may cost false alarms, and neither cost was measured, so the comparison at equal false alarms is open.
- **Much of the gain overlaps.** SpeexDSP at −18 dB finds 69 words at 0.97 that raw misses there; raw finds 59 of them at 0.83. For WebRTC high it is 49 of 59.
- **Fixed gain did not improve wake word detection across the three noise classes at either threshold.** SpeexDSP's own gain control raises the words found in quiet at 0.97 from 63.5 to 74.5 % at −12 dB and from 64.0 to 71.5 % at −18 dB.
- **Speech below the noise stays lost.** In the 253 scenes with a signal-to-noise ratio below 0 dB raw finds 3.2 % at 0.97, and no method finds more than 7.9 %.
- **RNNoise loses words** in quiet, beside a television and beside a second voice. GTCRN loses 5.0 points in quiet and 9.0 beside a second voice at 0.83.

## Commands

360 scenes, 60 in each class, 260 voices, synthetic speech, scored with Parakeet 0.6B v2 only. Noise is 180 of these scenes. The fixed window ends 2 s after the true end of the command. The endpoint window ends where a copy of Home Assistant's rules ends the command. In 91 of the 360 raw scenes these rules find no end, and the window is then the rest of the recording.

| Raw word error rate | Noise | Quiet |
|---|---|---|
| Fixed window | 33.4 % | 16.4 % |
| Endpoint window | 35.1 % | 17.2 % |

Change in points; **more is worse**:

| Setting | Noise, fixed | Noise, endpoint | Quiet, fixed | Quiet, endpoint |
|---|---|---|---|---|
| Own stage, 0 dB, gain control | +1.8 [−0.4, +4.1] | −0.3 [−2.6, +2.0] | −0.3 [−3.6, +3.1] | +0.3 [−3.8, +3.7] |
| Own stage, −6 dB, gain control | +2.2 [−0.2, +4.7] | +0.3 [−2.7, +3.4] | +1.6 [−1.3, +4.9] | −0.3 [−4.2, +3.4] |
| Own stage, −12 dB, gain control | +5.3 [+2.5, +8.2] | +3.1 [+0.2, +6.2] | +2.9 [−0.3, +6.3] | +5.8 [+1.0, +11.3] |
| Own stage, −3 dB | +1.8 [−0.1, +3.7] | −0.8 [−2.6, +0.9] | +0.5 [−2.7, +3.9] | −1.1 [−3.4, +1.0] |
| Own stage, −6 dB | +1.2 [−1.4, +3.9] | +1.1 [−1.0, +3.2] | +3.2 [−0.3, +7.2] | +1.6 [−1.3, +5.1] |
| Own stage, −12 dB | +5.7 [+2.7, +8.8] | +5.4 [+2.4, +8.4] | +7.1 [+3.1, +11.7] | +5.0 [+1.0, +9.6] |
| SpeexDSP, −12 dB | +8.3 [+4.7, +11.9] | +6.9 [+3.4, +10.6] | +10.0 [+4.7, +16.0] | +9.0 [+4.7, +13.8] |
| SpeexDSP, −12 dB, gain control | +4.5 [+1.3, +7.8] | +4.8 [+1.3, +8.3] | +7.1 [+2.6, +12.5] | +5.5 [+1.0, +10.7] |
| SpeexDSP, −18 dB, gain control | +4.8 [+1.8, +7.8] | +6.2 [+3.0, +9.6] | +8.2 [+2.9, +14.0] | +6.3 [+1.4, +11.6] |
| WebRTC, moderate | +4.5 [+1.0, +8.1] | +2.3 [−0.7, +5.3] | +2.1 [−0.8, +5.0] | +3.2 [+0.0, +6.5] |
| WebRTC, moderate, gain control | +1.5 [−1.0, +4.0] | −0.2 [−3.1, +2.7] | +1.6 [−0.8, +4.2] | +0.5 [−2.4, +3.2] |
| WebRTC, high | +5.9 [+2.8, +9.0] | +4.9 [+1.3, +8.4] | +4.0 [+0.5, +7.5] | +3.7 [+0.3, +7.3] |
| GTCRN | +11.9 [+7.6, +16.2] | +9.1 [+5.4, +12.9] | +9.0 [+3.9, +14.6] | +11.1 [+4.7, +17.8] |

- **All 13 settings raise the word errors in noise over the fixed window.** Over the endpoint window three lower them slightly, by at most 0.8 points, and their intervals include zero.
- **What helps this wake word model can hurt this recogniser.** WebRTC high and GTCRN find 8 to 9 points more wake words in noise at 0.97 and make 5 to 12 points more word errors there. One processed signal for both would trade one against the other.
- **The end of the command** is found in time in 90 % of the noise scenes with raw sound and in 89 to 94 % with these settings. Beside a television it is 27 % with raw sound, beside a second voice 7 %.

Home Assistant can run SpeexDSP itself. In [version 2026.12.2](https://github.com/home-assistant/core/blob/2026.12.2/homeassistant/components/assist_pipeline/audio_enhancer.py) it looks for speech in the sound it received and applies SpeexDSP after that. The bench applied it before, so the endpoint column does not describe that arrangement, which was not tested.

## Other limits

Limits set before the choice, and what the simulation and a processor model say:

| Limit | Result |
|---|---|
| Speech lost: worst scene at most 1 dB in quiet and 3 dB at a signal-to-noise ratio of 0 dB | Own stage: 0.15 and 0.27 dB at 0 dB, 0.96 and 2.43 dB at −3 dB, both within. Missed from −6 dB on: 1.45 and 4.33 dB, up to 2.30 and 8.81 dB at −18 dB. Not measured for the open programs |
| Gain control brings 95 % of the scenes to the target level | Own stage: 56 to 74 % of 43 scenes, missed |
| Level stays steady while nobody speaks | Own stage: its gain control moves the gain in every setting, missed. Without gain control the spread of the level grows by up to 11.8 dB at −3 dB and 20.6 dB at −12 dB in the worst of 32 scenes; the limit is 1 dB, missed |
| Back to normal 1 s after a full-scale tone, within 1 dB | Own stage: noise reduction still 1.8 dB off at −3 dB and 15.1 dB at −18 dB, gain control 22 dB, missed |
| Delay at most 256 samples (16 ms) | Own stage, SpeexDSP and WebRTC 256; GTCRN 512 and RNNoise 520, missed |

Cost of one stream on a model of the Cortex-A55. The limit was 34 million cycles per second and 64 KiB for two streams, without allocating memory while running:

| Program | Million cycles/s | State and stack | Allocations | |
|---|---|---|---|---|
| SpeexDSP | 15.8, with gain control 16.6 | 20,784 bytes | 0 | Within; allocations of a reset not counted |
| WebRTC, high | 17.3 | 74,117 bytes | 58 | Missed |
| RNNoise | 328.7 | 115,424 bytes | 0 | Missed |
| GTCRN | Not modelled; an emulator counts 467 million instructions/s | Not measured | Not measured | Missed |

## Choice

**Do nothing, for the wake word and for the recogniser.** Under the limits above:

- **Own stage, wake word:** at −6 dB and stronger it loses too much speech. At 0 dB it finds 1.5 points fewer words in noise than raw at 0.83.
- **Own stage, recogniser:** no setting reaches 10 % fewer word errors, and every setting misses the limit on a steady level.
- **Open programs:** none passed every limit. A setting could lose at most 1 point in quiet, beside a television or beside a second voice, at both thresholds. SpeexDSP misses this at seven of eight settings, and the eighth is too imprecise to say. WebRTC misses the cost limit. RNNoise and GTCRN miss both, and the delay.

A comparison beside a stock Echo Dot 5 was planned and has not been run. This page therefore says nothing about how OpenDot compares with one.

## Later screening

Two independent reviews of these results decided on 29 December 2026 what may follow. The screening has not started.

- **One limit is dropped, for one signal.** The limit on lost speech no longer applies to a signal heard by the wake word model alone. It still applies wherever a recogniser or a person hears the sound. This was decided after the results on this page were known. The verdict "off" from this simulation therefore stands, and only new sound can answer the new question.
- **When:** after the echo canceller is merged.
- **What:** a short screening of WebRTC high and SpeexDSP at −18 dB against only lowering the threshold, all at equal false alarms. The own stage is not developed further.
- **How much sound:** Even with no false alarms in 24 h, the one-sided 95 % Poisson upper bound is 0.125 per hour. This cannot establish a limit of 0.10 per hour.
- **End:** without a gain over the lower threshold the question is closed.

## What is not shown

- False alarms, at any setting.
- Anything behind the echo canceller or on an Echo.
- Any other recogniser or wake word model.
- A result on sound that played no part in this work. A second pool was kept aside for confirming a choice and was not used, because there was none to confirm.

## Sources

Amazon has published figures for its own front end. They cover whole systems on other devices and other material, so they cannot be set beside the tables above.

- [Multichannel Audio Front-End for Far-Field Automatic Speech Recognition](https://www.eurasip.org/Proceedings/Eusipco/Eusipco2018/papers/1570431613.pdf), EUSIPCO 2018: against raw microphones 45.5 % fewer word errors at a signal-to-noise ratio of −20 to 4 dB, 27.5 % at 4 to 8 dB and 17.5 % at 8 to 30 dB, for the whole front end.
- [Amazon Science, 11 May 2018](https://www.amazon.science/blog/amazon-scientist-outlines-multilayer-system-for-smart-speaker-echo-cancellation-and-voice-enhancement): about 19 dB less noise from a system of several layers.
