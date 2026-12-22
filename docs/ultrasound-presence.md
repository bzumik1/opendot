# Presence from ultrasound

Amazon's software on the Echo Dot 5th gen can tell that somebody moves in the room: it plays a tone nobody hears and listens to how the echoes change. This page asks whether OpenDot can do the same with the same parts, describes a detector written for it from scratch, and says what has to happen before a tone may leave the speaker.

**No sound has been played and no Echo has been touched for this.** The detector was tested on synthetic sound only. In this version the agent has no code that opens the speaker or the microphones for it: with the option on, a real Echo reports "unknown" and the reason.

Facts below carry their origin: **datasheet**, **published** (with a link), **OpenDot** (source or an earlier measurement in this repository), **calculated**, **estimated** or **unknown**.

- [Short answer](#short-answer)
- [What the hardware can do](#what-the-hardware-can-do)
- [Safety](#safety)
- [Living with other sound](#living-with-other-sound)
- [The detector](#the-detector)
- [When it may play](#when-it-may-play)
- [In Home Assistant](#in-home-assistant)
- [Tests](#tests)
- [Bench procedure](#bench-procedure)
- [Integration 2/2](#integration-22)
- [Sources](#sources)

## Short answer

- **The electronics allow it.** Playback and capture both run at 96 kHz, so the digital path ends at 48 kHz. The amplifier passes 21 kHz unchanged and is sold for ultrasound; the converter is flat to 43 kHz.
- **Two parts are unknown: the speaker and the microphones above 20 kHz.** Nobody has published either. That Amazon ships the feature on this model shows that the pair is good enough at some frequency from 32 kHz up, with Amazon's level and calibration. It shows nothing about 21 kHz or about our level.
- **It detects motion, not people.** Somebody who sits still disappears after the hold time. A fan is motion.
- **It must stay off for now.** The mute switch cannot be read with certainty yet, playback is not enabled on any image, and the level at the ear and at a pet's ear has not been measured.

## What the hardware can do

```
agent → DL2 (hw:0,1, S16, 96 kHz) → ETDM2_OUT → MAX98396 → one 1.73-inch driver
                                                                   ↓ air
agent ← UL9 (S32, 6 channels, 96 kHz) ← ETDM1_IN ← TLV320ADC5140 ← 3 microphones
```

| Part | Fact | Origin |
|---|---|---|
| Sample rate | Playback and UL9 capture are both fixed at 96 kHz and use the same audio clock; UL9 also carries the two playback channels, in step with the microphones | OpenDot, [mic.md](mic.md) |
| MAX98396, 96 kHz, wide band off | Passband to 0.227·fS = 21.8 kHz, −3 dB at 0.314·fS = 30.1 kHz, stopband from 0.49·fS | datasheet p. 14–15 |
| MAX98396, 96 kHz, wide band on | Passband to 0.325·fS = 31.2 kHz, −3 dB at 0.463·fS = 44.4 kHz | datasheet p. 14–15 |
| MAX98396, 48 kHz | Passband to 0.454·fS = 21.8 kHz, −3 dB at 22.0 kHz | datasheet p. 14–15 |
| MAX98396 and ultrasound | "enables ultrasound applications by providing support for sample rates up to 192kHz, a higher passband […] and a bypass path for the ultrasound signals" | datasheet p. 1 |
| TLV320ADC5140 | Flat within 0.05 dB to 0.454·fS: 43.6 kHz at 96 kHz, 21.8 kHz at 48 kHz; dynamic range 108 dB, 120 dB with its range enhancer | datasheet p. 3 and 39 |
| Speaker | One driver, no tweeter; its response, impedance, power and excursion limits are not published | published ([teardown](https://briandorey.com/post/echo-dot-5th-gen-smart-speaker-teardown)); limits unknown |
| Microphones | Response above 20 kHz unknown | unknown |

### Nyquist and the choice of the carrier

At 48 kHz the limit is 24 kHz, but the filters of both chips end at 21.8 kHz. The upper Doppler sideband needs room too, 0.4 kHz with the settings here, so 21.4 kHz is the highest carrier that keeps both sidebands in the flat region. Between 24 and 27.8 kHz the converter's filter attenuates only partly, so a sound there can fold back to 20.2–24 kHz.

At 96 kHz none of this matters below 40 kHz. **OpenDot should run the detector at 96 kHz**, because that is the rate both ends already have. The 48 kHz setting exists for tests and for a stream that somebody else has already resampled.

| Carrier | For | Against |
|---|---|---|
| 18–20 kHz | the speaker most likely still radiates | audible to children and many young adults: refuse for normal use |
| 20–22 kHz | in the amplifier's flat passband without changing a register | a few people hear loud tones here; dogs and cats hear them well |
| 25–30 kHz | above human hearing | falls into the amplifier's roll-off with wide band off |
| 32–40 kHz | where Amazon works (from 32 kHz) | needs the wide-band filter, which changes the reviewed register profile; the speaker is an unknown; the same speed gives twice the Doppler shift of 16–20 kHz |

The crate accepts 18–22 kHz at 48 kHz and 18–40 kHz at 96 kHz. The default is **21 kHz**, the only region that needs no change to the amplifier. The bench decides whether it stays.

A steady tone was chosen over a chirp (FMCW). A chirp would give the distance, but it occupies several kilohertz, so its lower edge comes closer to hearing, and it needs a speaker with a known flat response. A steady tone has one frequency to keep quiet and one level to measure. Its cost is that it can only see things that move.

### Speaker roll-off

A driver this size is a rigid piston only up to a few kilohertz. At 21 kHz the wavelength is 16 mm, less than the cone, so the sound leaves in a narrow, uneven pattern and most likely much weaker than at 1 kHz (estimated; the amount is unknown). The echo of a person arrives weaker still. The detector therefore checks before anything else that it hears the direct sound: below −100 dBFS at a microphone, or less than 30 dB above the noise next to it, the answer is "the microphones do not hear the ultrasound" or "too much noise", and never "nobody is here".

The Doppler shift is 2·v·f/c: **122 Hz for 1 m/s at 21 kHz**. The detector looks at 15–401 Hz, which is 0.12 to 3.3 m/s at 21 kHz and up to 2.1 m/s at 32 kHz (calculated).

## Safety

### Speaker

There is no tweeter that a high tone could burn. Heat in the voice coil is the only limit that matters at 21 kHz; the cone hardly moves. The electrical power into 3.2 Ω, the lowest load assumed so far, for the three analog gains that fit the evidence (calculated from the datasheet as in the audio work of `t3-hp/integrated-v1-candidate`, `docs/audio.md`):

| Level of the tone | Safe Mode | +4 dB gain | +15 dB | +21 dB |
|---|---|---|---|---|
| −36 dBFS, default | on | 0.007 mW | 0.09 mW | 0.37 mW |
| −24 dBFS, hard ceiling | on | 0.12 mW | 1.5 mW | 5.8 mW |
| −36 dBFS | off, a fault | 0.5 mW | 5.8 mW | 23 mW |
| −24 dBFS | off, a fault | 7.3 mW | 91 mW | 365 mW |

Mains power at full volume is 3.9 W (published, same teardown). The driver's impedance at 21 kHz is higher than at 1 kHz because of the coil's inductance, so the real power is lower. The tone is continuous, though, and music is not. That is why the default is 12 dB under the ceiling and the gate refuses the carrier unless the caller states that Safe Mode is on.

The ceiling of −24 dBFS is a last line, not a target. The amplifier's data monitor stops playback when the signal stays above **−30.1 dBFS** for 256 ms, so a carrier has to stay at −31 dBFS or lower in practice, and the speaker sink of the candidate branch has the same number as its default ceiling.

### People

| Question | Answer | Origin |
|---|---|---|
| Can it be heard? | The threshold rises steeply from 14 to 20 kHz and reaches about 80 dB SPL at 20 kHz, at least 88 dB SPL at 24 kHz. Young people hear better at 18 kHz | published (Ashihara 2006) |
| Limit for the public | 70 dB SPL in the third-octave band around 20 kHz (17.8–22.4 kHz), an interim value from 1984. Occupational limits go up to 105 dB and do not apply in a home | published; read only as quoted by Leighton 2020 and an ICA 2019 paper |
| Expected level | At −36 dBFS in Safe Mode 33 to 51 dB SPL at 1 m and 53 to 71 at 10 cm, depending on the gain | estimated from an assumed mid-band sensitivity of 85 dB SPL at 1 m for 1 W into the 3.2 Ω load; if the figure means 2.83 V instead, 4 dB less. At 21 kHz probably lower still |

The target for OpenDot is stricter than the limit: **at most 60 dB SPL at 10 cm** in the 20 kHz band, measured with a microphone that is specified there. With the highest gain the default level could exceed both numbers, so the default is not proven safe: the bench starts at −60 dBFS and the measured level decides. A phone app is not such a microphone. Children put an ear to things, and 10 cm is about where that happens.

A tone that is switched hard clicks, because its spectrum is wide for a moment. The carrier rises and falls along a raised cosine, 200 ms by default and never under 50 ms. In the tests everything below 16 kHz stays at least 130 dB under full scale during a 50 ms ramp. That is the generator's floating-point output; the 16-bit output adds its rounding noise.

The exception is an emergency. On mute, a fault or a stopped safety check the next sample is zero, without a ramp. That can click. Silence comes first.

### Pets

Dogs hear 44 kHz at 60 dB SPL and cats hear up to 85 kHz at 70 dB SPL (published, Heffner). **Every carrier this hardware can play is audible to them**, and at 21 kHz both hear far better than a human. There is no frequency that solves this; only the level does, and a switch. Nobody has shown that a quiet steady tone harms a pet, and nobody has shown that it does not bother one. The option therefore needs a warning wherever it is offered, and it is off by default.

## Living with other sound

**Wake word.** The voice path takes the same capture and filters it down to 16 kHz with a 241-tap low-pass at 8 kHz, so a 21 kHz tone is far in its stopband. Two things remain to be measured: whether the tone takes headroom from the converter, and whether the microphones mix it with speech into the audible band. The detector uses the wideband tap in front of that filter ([mic.md](mic.md#ultrasonic-presence-later-and-optional)), so the voice path does not change.

**Playback.** Amazon writes that bass and ultrasound through one speaker give distortion that disturbs the detection. The same cone also moves the tone's source, which is phase modulation at the frequency of the bass. The rule here is simple: **while the speaker plays anything else, the tone ramps out and the presence is unknown.** It returns 2 s after the end at the earliest and learns the room again, which takes about 4 s in a quiet room and longer with noise or movement. Mixing the two is left for later, if ever.

**Mute.** The button has to stop the listening, whatever its purpose. Muted means: no tone, no detection, presence unknown, everything learned forgotten. Amazon's motion detection also stops with the button (published). If the switch cannot be read, the state counts as muted. There are two independent paths:

1. The switch: the kernel debounces it twice by 50 ms, so user space learns of it after about 100 ms ([mic.md](mic.md)), and the tone ends in the next rendered block.
2. The data: a muted converter delivered digital zeros in one bench trial. When the frame of all microphones repeats unchanged for 100 ms, the capture counts as dead and the tone stops too.

"Immediately" ends at the output buffer. What was already handed to ALSA still plays, so the integration has to drop the queue (`snd_pcm_drop`) and keep it short.

**Privacy.** The detector keeps about 0.3 s of a 3 kHz band around the tone in memory, from which speech cannot be reconstructed. It stores and logs nothing but its status. Whether somebody is at home is personal data all the same: it goes to Home Assistant and nowhere else.

## The detector

The crate [`ultrasound-presence`](../ultrasound-presence/src/lib.rs) (`opendot-ultrasound-presence`) is plain Rust with no dependencies and no `unsafe`. It opens no device; the caller gives it samples and takes samples. After its construction it allocates nothing, which a test with a counting allocator checks.

It is a clean-room design from textbook signal processing and public papers. No Amazon software was run, read, disassembled or copied for it, and it contains no Amazon data. The idea of a tone and its Doppler sidebands is public, for example in Microsoft's SoundWave (2012).

| Stage | What it does |
|---|---|
| Mix | Multiplies each microphone with a complex oscillator at the carrier, so the carrier lands at 0 Hz |
| Filter | Kaiser low-pass and decimation to 3 kHz; flat within 0.1 dB to 880 Hz, −78 dB from 2.1 kHz. Speech and music at audible frequencies are gone here |
| Clutter | Subtracts the weighted mean of the window: walls, furniture and the direct sound do not move, so they are a constant |
| Spectrum | 1024 points, Kaiser window (β 8.5), 341 ms long, every 85 ms |
| Energy | Sum over 15–401 Hz on both sides, compared with the carrier, against a guard band at 0.5–0.88 kHz and an adaptive floor |
| Symmetry | A moving body shifts the tone up **or** down. A change of the level or a shaking speaker gives the same on both sides: rejected when both match by more than 0.7 |
| Vote | At least two microphones must agree |
| Time | On after 6 of 8 hops at 8 dB over the floor; stays on while 2 of 8 are at 4 dB; then holds for 60 s |

The floor follows a falling noise within 2 s and a rising one within 20 s, but only while nothing is detected. During a detection it creeps up by 3 dB per minute, so a fan that was switched on is forgotten in the end instead of holding the presence for ever.

**Learning.** After every start the detector needs 3 s of measured sound without movement for its first floor. Movement starts the count again; a hop that noise hides only pauses it, so in the simulation the room is also learned through speech (4 s) and bursts of hiss (6 s). While at least two microphones see one-sided energy at 8 dB over the guard band, it keeps learning and the presence stays unknown, so somebody who walks through the room after a mute or an announcement is not learned as an empty room. After 60 s of measured sound it takes the average of all of it as the floor, because a fan would otherwise keep it learning for ever.

**Nothing measured is not "off".** A hop is skipped when a microphone clips or when fewer than two hear the tone 30 dB over the noise next to it. Skipped hops do not run down the hold time. When they outnumber the good ones by 5 s, the answer is "too much noise near the ultrasound" and unknown. The tone goes on for a while, and the detector learns again when the noise has gone. After 20 s of this without an answer in between the tone stops for 60 s, because a tone that measures nothing has no reason to sound: a speaker too weak at the carrier or a steady ultrasonic source would otherwise keep it on for ever. No tone sounds longer than 150 s without an answer, whatever the mix of noise and movement. When the tone itself is missing for 1 s, the answer is "the microphones do not hear the ultrasound" and the tone stops.

Broken input never becomes a result. A sample that is not a finite number, or microphones that deliver the same frame for 100 ms, are a fault that stops the tone.

### What it cannot do

- **A person who sits still is not seen.** The hold time is the only bridge. Do not switch off a light on "off" alone.
- **Movements much smaller than a wavelength** (16 mm), such as typing or breathing, look like phase modulation and are rejected by the symmetry test.
- **Somebody who never pauses for 3 s during the first 60 s** is learned as part of the room, like a fan, and the presence reads "off" with them in it. The floor falls within about 2 s once they pause, and the next movement is found.
- **Loud noise near the tone hides everything.** In the simulation shouting close to the microphones makes the presence unknown. Speech 30 dB quieter hides nothing, at either rate. Bursts of hiss leave 54 % of the time measured at 48 kHz and 58 % at 96 kHz. How much energy real speech has at 21 kHz has to be measured.
- **A person who never stops moving** may be absorbed by the creeping floor, like a fan. An echo of 45 times the floor falls below the limit after about 4 minutes. A short pause is enough to lower the floor again.
- **A fan, a curtain, a robot vacuum and a pet are motion.** In the simulation a slow fan is occupied until it is absorbed, within 15 minutes. A fast fan can also fill the guard band and hide a person. Amazon uses a trained classifier for this reason and says that plain signal processing is not enough in general.
- **A new tone within 400 Hz of the carrier**, for example from another Echo in the room, looks like motion. Two units need carriers more than 2.1 kHz apart.
- Ultrasound does not pass through walls and doors, and only partly round corners.

## When it may play

`check()` in [`gate.rs`](../ultrasound-presence/src/gate.rs) answers with the first reason against the tone. Every default is "no": a condition nobody has set blocks.

| Condition | Must be | On an Echo today |
|---|---|---|
| Option | given explicitly | off |
| `opendot,playback-enabled` in `/sound` | there, without data | missing in every image |
| `--playback-disabled` | not given; a RAM or flasher system passes it | – |
| Board | one `tlv320adc5140` and one `lp5036` bound to their drivers, nothing else of their kind | known |
| Mute switch | read, and not muted | **cannot be read with certainty yet** ([mute-evidence.md](mute-evidence.md)) |
| Capture | running and healthy | **not connected in this version** |
| Speaker | no fault, playing nothing else | **not connected in this version** |
| Safe Mode of the speaker | stated to be on | **not connected in this version** |

The [session](../ultrasound-presence/src/session.rs) ties the gate, the tone and the detector together and adds what a condition cannot express:

- The conditions have to be renewed at least every 250 ms, and so does the capture. The limit counts the clock the caller passes in and the frames it renders, so neither a long block nor a writer that stalled can stretch it. If either stops, the tone is cut in the middle of the block.
- A capture that only trickles is a fault too: in every second of output the microphones have to deliver at least half as many frames as were played.
- After any stop it waits 2 s before it starts again, so a flickering condition cannot make the tone chatter.
- If the microphones do not hear the tone, it stops and tries again after 60 s. The same happens after 20 s of too much noise, counted since the last answer, and after 150 s without any answer.
- The last step before the output replaces everything that is not a normal number by zero and clamps to the ceiling. The 16-bit result cannot exceed ±2067.

## In Home Assistant

```sh
opendot-agent serve --sensors /sys --ultrasound-presence hardware
```

Without `--ultrasound-presence` none of the entities below exist. The option needs `--sensors`. The service on the Echo passes neither.

| Name | Platform, object id | Properties | Value |
|---|---|---|---|
| Occupancy | `binary_sensor`, `ultrasound_presence` | device class `occupancy` | on or off only while the detector works; otherwise unknown |
| Ultrasonic presence available | `binary_sensor`, `ultrasound_presence_available` | diagnostic, `mdi:motion-sensor` | on while the occupancy means something |
| Ultrasonic presence status | `text_sensor`, `ultrasound_presence_status` | diagnostic, `mdi:information-outline` | `Ready`, `Learning the room` or the reason, for example `The microphones are muted` |

"Unknown" and "off" are different on purpose. An automation that turns the heating down on "nobody is here" must not do it because somebody pressed mute.

`hardware` looks once per second at the device tree and at the names of the I²C clients in sysfs, and opens nothing else: no PCM, no mixer, no input device. It always ends in a reason, the best case being `The state of the mute switch is unknown`. A state older than 5 s becomes unknown.

`--playback-disabled` takes no value. It keeps announcements, answers and timer sounds from the output as well, and wins over every other option.

### The simulated room

A build with the feature `simulated-ultrasound` also takes `--ultrasound-presence simulated:FILE`. It runs the real session against a computed room, without a sound device. The satellite build refuses the feature. The file holds one scene and optional faults, read every 100 ms:

| Word | Meaning |
|---|---|
| `still`, `walk`, `fan`, `speech`, `shout`, `hiss`, `music`, `deaf`, `faint` | the scene, first word; `shout` is speech 30 dB louder and hides the tone, `deaf` means the tone does not reach the microphones, `faint` that it arrives 20 dB weaker in steady noise |
| `muted`, `mute-unknown`, `unknown-board`, `playback-not-enabled` | conditions |
| `capture-fault`, `bad-samples`, `speaker-fault`, `safe-mode-off`, `speaker-busy` | faults |

A missing or malformed file blocks. The hold time is 4 s there instead of 60 s.

## Tests

```sh
cargo test --locked -p opendot-ultrasound-presence
cargo test --locked -p opendot-agent --features simulated-ultrasound presence
RUSTFLAGS="-C target-feature=+crt-static" cargo build --locked --target x86_64-unknown-linux-gnu -p opendot-agent --features simulated-ultrasound
tools/ha-core-ultrasound-check.sh target/x86_64-unknown-linux-gnu/debug/opendot-agent
```

The room in [`simulation.rs`](../ultrasound-presence/src/simulation.rs) has a direct path at −26 dB, four fixed echoes, a walker with a torso and a limb at about −34 dB below the direct sound, and noise at −100 dBFS. These numbers are assumptions. **The tests show that the arithmetic is right, not that it works in a room.**

| Area | Result on synthetic sound |
|---|---|
| Motion | found at 0.3–2 m/s and carriers of 18–40 kHz, both rates; energy 45–100 times the floor |
| Still room | at most 1.5 times the floor, the trigger is 6.3 |
| Learning while somebody walks | stays unknown for 50 s of walking, then off once the walker stops; a fan is learned after 60 s |
| Speech | never on, always off, measured all the time at both rates; at most 1.8 times the floor on one side of the tone |
| Bursts of broadband hiss | never on, always off; 54 % of the time could be measured at 48 kHz, 58 % at 96 kHz; at most 1.7 times the floor |
| Speech or hiss after a walk | the presence ends 6 to 11 s after the walk with a hold of 5 s |
| Too little of the tone, noise that comes and goes | unknown, and the tone rests after 150 s at the latest |
| A capture that delivers 4 % of the sound or less | a fault within 2 s |
| Shouting, clipped microphones | unknown after 5 to 10 s, never on, and an occupied room does not turn to off |
| Music that modulates the tone | up to 71 times the floor, rejected because both sides match by 0.97; a person is found within 3 s after 60 s of it |
| Tone | ceiling, ramps, no NaN, infinity or subnormal number for any setting |
| Stops | the first sample after mute, fault, unknown board or a stalled check is zero, also with random call order, block sizes, stalls and bad samples |

`tools/ha-core-ultrasound-check.sh` starts the agent and Home Assistant Core 2026.12.2 in one container without a network, isolated as in [home-assistant.md](home-assistant.md#with-a-real-home-assistant-core). It checks that nothing appears without the option, the registry entries, off, on and off again for a walk, quiet scenes, noise over the tone, every stop, a killed agent, a walk during the learning, `--playback-disabled` and the reasons of the hardware mode on a made-up sysfs.

## Bench procedure

This is a plan. **Nothing in it is approved.** Each session needs its own review, Jakub's approval in the thread that runs it and the Echo lock, on the bench unit only.

**Sessions 2 to 4 are blocked.** The bench unit has no USB since 19 December 2026, so there is no RAM boot and no repair path, and no working rollback has been shown ([recovery-limits.md](recovery-limits.md#current-bench-access)). No image carries `opendot,playback-enabled`, so a tone needs a new image in a slot. That installation is not part of this plan. It needs its own reviewed procedure with a way back that works over Wi-Fi alone. Session 1 only reads, with the system that is already installed, and writes nothing to NAND; it runs only if that system has the capture device and `micprobe` can run from RAM.

The way back from a tone is always the same: end the player, write to `speaker_silence`, cut the power. It restores silence, not a broken image.

### Before a session

Session 1 needs only item 1, because nothing sounds in it. **Sessions 2 to 4 need all five:**

1. The mute switch can be read with certainty: `micprobe`'s hardware gate opens and closes with the button on this unit ([mic.md](mic.md#before-any-device-step)).
2. The eight conditions for speaker playback in `docs/audio.md` of the candidate branch are met, and its first quiet test at audible frequencies has passed on this unit.
3. A measurement microphone and interface specified to at least 40 kHz, with a calibration for 20 kHz.
4. No pets and no children in the room or next door, and nobody within 1 m of the Echo while a tone plays.
5. A person at the plug.

### Session 1: listening only, no playback

1. Take the lock, note the kernel, the slot and the failure counter.
2. Pipe 60 s of UL9 at 96 kHz into `micprobe analyze`, room quiet. Keep the text report, never the sound.
3. Write down the noise of each microphone in 18–22, 25–30 and 32–40 kHz.
4. Repeat with speech at 1 m, and with the kitchen fan, the television and a USB charger near by, because many of them emit at 20–40 kHz.
5. Release the lock.

**Go on if** the noise next to 21 kHz is at least 40 dB below the level that session 2 expects at the microphones.

### Session 2: does the tone get out and back?

Safe Mode on, gain as in the first quiet test, the amplifier's monitors on. One tone at a time, at most 5 s, 200 ms ramps, at least 10 s of silence between two.

1. Digital silence for 10 s. Read PVDD, the fault file and the amplifier's temperature flags.
2. 21 kHz at **−60 dBFS**. Read the measurement microphone at 10 cm and the three microphones on UL9.
3. Still at the lowest level the measurement microphone can follow, at most −48 dBFS: press mute during a tone and measure the time from the press to silence, at least five times. Expect about 150 ms; more than 300 ms ends the session.
4. At the same level, kill the player during a tone. The amplifier has to be off within the time the candidate's document states. **No louder tone before steps 3 and 4 have passed.**
5. Raise by 6 dB per step to −36 dBFS. **Stop at the first of:** 60 dB SPL at 10 cm, anything audible, a fault, a click at the ramps, any line in the kernel log.
6. The level has to rise by 6 ± 1 dB per step at every microphone. If it does not, something limits or distorts: stop.
7. Look for lower tones that the 21 kHz tone creates, 100 Hz to 16 kHz. Anything above the room's noise ends the session.
8. At the highest level that passed: 20, 20.5, 21, 21.5 and 22 kHz, 5 s each. Write down the response.
9. Repeat steps 3 and 4 at that level.

Carriers from 25 kHz need the wide-band filter, a register outside the reviewed profile. That is a kernel change with its own review and a session of its own.

**Go on if** the direct sound at two microphones is at least 40 dB above the noise next to it at a level that keeps 60 dB SPL at 10 cm.

### Session 3: motion

Ten minutes per run at most, the tone at the level from session 2, a written log of who moved when. The detector prints its status and three numbers per microphone (carrier, energy, symmetry); no sound is stored.

| Run | Expected |
|---|---|
| Empty room, 10 min | never on |
| One person walks at 1, 2, 3 and 5 m, towards and across, 10 times each | on within 2 s; note the distance where fewer than 9 of 10 are found |
| Person sits and reads, 10 min | write down how often it is on; no target |
| Door, curtain, fan at each speed | write down |
| Speech, clapping, keys, television | never on without a movement |
| Wake word with and without the tone, 50 times each | the same rate within 2 of 50 |
| Mute for 1 min in the middle | unknown at once, no tone, learns again afterwards |

### Session 4: eight hours

One night in an empty room and one day in a used one, after the sessions before have passed and a new review. Compare with a door or infrared sensor. Read the amplifier's temperature flags and the speaker's surface every hour; more than 5 °C over the room ends it.

Only then does it make sense to talk about switching the option on anywhere else, and a pet owner has to be able to say no.

## Integration 2/2

For the thread that merges the audio branches. Base of this work: `dbe8ac8` (`t3-hp/sensors-ha-entities`). It adds files and touches few shared lines.

**Textual conflicts to expect**

| File | What to do |
|---|---|
| `Cargo.toml` | keep all members and all `[profile.dev.package.*]` entries, ours next to `speaker-dsp` |
| `Cargo.lock` | regenerate offline, then build with `--locked` |
| `agent/src/main.rs` | `--playback-disabled` is also in `t3-hp/timers-alarms-chimes` with the same behaviour. Keep one parser branch and one variable, and the longer help text from here, which names the ultrasound |
| `agent/src/main.rs` | the player is not created when playback is disabled. The timer branch has to keep its own handling for timer sounds; both use the same variable |
| `agent/src/api.rs` | one field, one attach, one report and two list blocks after those of `ambient`; the order does not matter |
| `tools/agent-notices.py` and its test | keep every local package of both sides; the crate is part of every agent build, and an image build fails without its entry in `LOCAL` |
| `.github/workflows/*.yml` | keep both sides |

**What the merge must not do**

- Add `--ultrasound-presence` to `S60opendot-agent` or to an image, or turn on `simulated-ultrasound` in one.
- Add `opendot,playback-enabled` because of this feature. A RAM or flasher system passes `--playback-disabled` and its device tree deletes the property.
- Put the tone behind the ceiling. The rule of the speaker work stands: the ceiling stays the last step and no ultrasound may join after it.

**What is missing for a real tone**, in this order, each with its own review:

1. **Mute.** Map micprobe's hardware gate to `Mute`: open is `Unmuted`, closed by the switch is `Muted`, everything else is `Unknown`.
2. **Capture.** Feed `Output.wideband` of `split::Pipeline` to `Session::capture`, 96 kHz, three microphones. Report `Absent` before the stream runs and `Fault` after an overrun, a fault or a slot mismatch. Never open UL9 a second time.
3. **Speaker state.** `Fault` for anything in `speaker_fault`, `Busy` from the moment another sound asks for the output until it has ended. `safe_mode` is true only when the amplifier's Safe Mode was read back as on; a value that was only written, or could not be read, is false.
4. **Output.** Render into the speaker sink ahead of `Ceiling`, so both limits apply. `Ceiling::scale` multiplies: with its default of −31 dBFS a tone of −36 dBFS would leave at −67 dBFS. The sink needs a second input that is clamped instead of scaled, and that change belongs to the speaker's owner. The sum of both stays at −31 dBFS or lower.
5. **One clock.** `update`, `capture` and `render` take the same monotonic time. Pass the time of the call, taken after any wait, never a time computed from frames.
6. **A short queue.** The sink buffers 7680 frames, 80 ms at 96 kHz. For the tone use 20 ms or less, and drop the queue on a hard stop instead of draining it.
7. **One writer.** `hw:0,1` belongs to the sink. The tone ramps out before another sound starts; the other sound waits for the ramp, 200 ms, or cuts it.
8. **Replace `hardware()`** in [`agent/src/presence.rs`](../agent/src/presence.rs), which today answers `Unknown`, `Absent`, `Fault` and Safe Mode off, and the loop around it.
9. **Processor time** for three microphones at 96 kHz on the Echo has not been measured.

The echo canceller needs no change: the reference contains the tone and the voice filter removes it from both. The speaker DSP (`t3-hp/rust-speaker-dsp`) must not process the tone, because its limiter and equaliser would modulate it.

**Check after the merge:** the commands in [Tests](#tests), the Home Assistant checks of the sensors, and `opendot-agent serve` without the option listing exactly the entities it had before.

## Sources

- MAX98396 datasheet 19-101016 Rev 1, [archived copy](https://web.archive.org/web/20220317223147id_/https://datasheets.maximintegrated.com/en/ds/MAX98396.pdf), SHA-256 `fd7721269d730732f6ded6f10f43a911bdbd5d0871ab17541cc95b346b8d96fa`
- TLV320ADC5140 datasheet [SBAS892A](https://www.ti.com/lit/ds/symlink/tlv320adc5140.pdf), SHA-256 `9e96492341cf62de129e773bf3edcca1573010d125d3a6b13257fe32b98ccafc`
- Amazon, [The science behind ultrasonic motion sensing for Echo](https://www.amazon.science/blog/the-science-behind-ultrasonic-motion-sensing-for-echo), 2022, and its [help page](https://digprjsurvey.amazon.com/csad/help/node/GSR22RYDWS3KBUYW)
- [SoundWave: using the Doppler effect to sense gestures](https://www.microsoft.com/en-us/research/publication/soundwave-using-doppler-effect-sense-gestures/), CHI 2012
- Ashihara and others, [Hearing threshold for pure tones above 20 kHz](https://www.jstage.jst.go.jp/article/ast/27/1/27_1_12/_article), 2006
- Leighton, [Public Exposure to Airborne Ultrasound and Very High Frequency Sound](https://eprints.soton.ac.uk/444416/1/Public_Exposure_to_Airborne_Ultrasound_and_Very_High_Frequency_Sound_Timothy_G._Leighton.pdf), *Acoustics Today* 2020, and [ICA 2019, paper 472](https://www.pub.dega-akustik.de/ICA2019/data/articles/000472.pdf): only excerpts were read, the exposure limits come from them
- Heffner, [hearing of dogs](https://www.utoledo.edu/al/psychology/research/psychobio/newaudiograms/dog2.html), 1983, and [cats](https://pubmed.ncbi.nlm.nih.gov/4066516/), 1985
- Dorey, [Echo Dot 5th gen teardown](https://briandorey.com/post/echo-dot-5th-gen-smart-speaker-teardown)

Nothing is copied from these, so `docs/upstream.md` has no entry. No upstream project is patched.
