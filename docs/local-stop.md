# Local "Stop"

Saying "Stop", without a wake word, silences a ringing timer or alarm and stops what the device plays. It works on the device alone, without Wi-Fi and without Home Assistant.

**Off by default.** Without `--local-stop` no second detector is loaded and nothing changes.

```sh
opendot-agent serve --encryption-key-file KEY --voice ul9 --timers memory --local-stop stop.tflite
```

**Status: design.** Labels: `[P]` proven on hardware, `[S]` shown by reading code or files, `[M]` measured on a computer with simulated or recorded input, `[U]` untested, `[A]` assumed. `[M]` is never proof for the Echo. Nothing here is `[P]` today.

## Targets

The rule is: at least as good as a stock Echo Dot 5. Stock figures are not published, so the [comparison kit](#comparison-with-a-stock-echo) measures both devices in the same place. The computer targets decide whether it is worth going to hardware; only the last column can pass the feature.

| # | Property | Target on a computer | Target on the Echo, side by side |
|---|---|---|---|
| 1 | "Stop" in a quiet room, melody in its pause | ≥ 95 % of utterances by unseen voices | not worse than stock with "Alexa, stop" or with a bare "stop", whichever is better there |
| 2 | "Stop" over the sounding melody, no echo canceller | reported per speech-to-echo ratio; ≥ 90 % at 0 dB | as 1 |
| 3 | A ringing timer is silenced by one of at most two attempts | ≥ 99 % at 0 dB | ≥ 99 %, and not worse than stock |
| 4 | From the end of the word to the order to silence the output | 95th percentile ≤ 300 ms | end of the word to silence, 95th percentile ≤ 700 ms and not slower than stock |
| 5 | The melody dismisses itself | never in 4 hours of ringing, at every level | never in 1 hour |
| 6 | Other speech without the word dismisses a ringing timer | ≤ 1 per hour of continuous speech | ≤ stock + 1 per hour |
| 7 | Music or speech that is played stops itself | ≤ 0.1 per hour | ≤ 0.1 per hour |
| 8 | Speech in the room without the word stops the playback | ≤ 0.3 per hour of continuous speech | not worse than stock |
| 9 | Detector runs while nothing sounds | exactly 0 inferences | 0 inferences, no measurable CPU |
| 10 | Detector runs, or acts, while the mute is on or unknown | exactly 0 | 0 |
| 11 | Cost while it runs | ≥ 50 times faster than real time per detector on the host | ≤ 5 % of one A55 core, no capture overrun |
| 12 | Works without a client, Wi-Fi and after a restart | yes | yes |

A stock Echo needs "Alexa" before "stop" for music `[A]`; whether it accepts a bare "stop" for a ringing alarm has no public source and is measured as its own case.

## Model

`stop` by Kevin Ahrendt, published as a [microWakeWord release](https://github.com/OHF-Voice/micro-wake-word/releases/tag/stop) and used by Home Assistant Voice Preview Edition for the same purpose.

| Property | Value |
|---|---|
| File | `stop.tflite`, 45,744 bytes, SHA-256 `b5a18c4ad681a89950dfade31011e1631bdcb333e93c84519a1a63ff4f071146` |
| Manifest | `stop.json`, 375 bytes, SHA-256 `bd13aeb1b83852649dc4fb6135cb160ff68716d14612b06f6a405342c57447aa` |
| Parameters | version 2, step 10 ms, window 5, cutoff 0.5, English |
| Licence | Apache-2.0, the licence of the repository at the tag. The release carries no licence file of its own `[S]` |
| Training data | "stop" of Google Speech Commands (CC BY 4.0) and synthetic speech. The negative sets that microWakeWord documents include non-commercial ones; the same caveat as for the [wake words](wake-word.md) applies |
| Its publisher says | not for listening all the time; about one false accept per hour on DipCo at 0.5; meant for moments such as a ringing timer |

The file is downloaded by `tools/wake-word-models.sh --stop DIR` with a size limit and the SHA-256 above. It is never committed. The detector accepts exactly this file for `--local-stop` and refuses it for `--wake-word`; the reverse holds for the wake words. A missing or wrong file turns only this feature off, with one log line; the agent starts.

## When it listens

The wake word listens only while the device is silent. "Stop" needs the opposite, so it gets a permission of its own, `Voice::stop_target()`, and does not weaken `Voice::listening()`.

All of this is read under the lock of `Voice`. If one item fails there is no permission, the detector and its input buffer are cleared, and no sample reaches a model:

1. the mute is `Off`, for the switch and for the input; `On` and `Unknown` refuse
2. the ring can show the state (`ring_ready`), as for the wake word
3. the agent is not closing and the output is healthy
4. the voice input is not open and is not being opened
5. there is a target

| Target | Present while | Identity |
|---|---|---|
| `Ringing` | a timer or alarm rings, the pauses of the melody included, with sounds or without | the ringing episode: a number that changes when the set of ringing timers goes from empty to not empty |
| `Speech` | an answer or announcement sounds | the job |
| `Media` | media sounds; not while it is paused | the media session |

`Ringing` wins over the others. No client is needed for any of them.

The permission is a token of the target and the voice epoch. The epoch changes with every mute change, so a word that began before a mute cannot act after it. The playback generation is not part of a `Ringing` token: the detector stays warm from one pass of the melody to the next. Samples captured before the token was given are dropped, as for the wake word.

A detector needs 1 s of input before it can hit. A sound shorter than that cannot be stopped by voice.

## What a hit does

`Voice::stop_word(token)` takes the lock, computes the permission again and compares it with the token. If they differ nothing happens. Otherwise exactly one thing happens:

| Target | Action |
|---|---|
| `Ringing` | `Timers::dismiss(Dismissal::StopWord)`: every ringing one is silenced, running ones stay, and the acknowledge sound plays. Media that waited goes on |
| `Speech` | the answer or announcement ends as with `stop`. No run starts, no follow-up input opens, and `TTS_END` of the same run does not start it again |
| `Media` | pause. A wrong hit costs one "play", not the queue, and it is what a tap does |

After a hit the detector is reset and is deaf for 1 s.

The dismissal does not wait for the network. If a client is connected, Home Assistant sees the state change of the player as always; for a timer the protocol has [no message](timers-alarms.md#protocol).

## Not hearing itself

**Melody.** It has no speech and its partials are known. Target 5 checks it at every level. No veto is used while something rings, so nothing can delay a dismissal.

**Speech and media** can contain the word. While one of them is the target, a second instance of the same model listens to the reference: what the agent writes to the output, as 16 kHz mono.

- A wrapper around the player's `Sink` copies each written block into a bounded queue without waiting. It is built only with `--local-stop`. A full queue marks a gap and drops the block; the playback never waits for the detector.
- The capture thread converts and scores the reference. A score at or above the lowest cutoff closes the veto window: a hit of the microphone in the next 2 s is refused. The reference is ahead of the sound by up to the 160 ms output buffer, and a hit comes within about 0.3 s of the word, so 2 s covers both with room for the reverberation.
- A hit is also refused if the reference is not known for the last 1.5 s: a gap, a start, or no wrapper. Refusing is the safe side here because the button, the tap and the app still work.

The veto means that a person who says "stop" within 2 s of a played "stop" must repeat it.

**Echo canceller.** It is not needed for this design and not part of it. The listener takes the 16 kHz stream that the input delivers. When the canceller of the [echo work](mic-ipc.md) is merged, its output can replace that stream at one place, and the targets for speech over loud playback are measured again. Until then "Stop" over loud media is expected to be worse than stock.

## Cutoffs

Two constants, one for `Ringing` and one for `Speech` and `Media`. The rule was fixed before the measurement:

- `Ringing`: the lowest of the tested cutoffs that meets targets 5 and 6.
- `Speech` and `Media`: the lowest of the tested cutoffs that meets targets 7 and 8.
- If none does, the highest one is used, the target is reported as missed, and the feature stays off for that target.

### Measured

Pending.

## Parts

| Part | Where |
|---|---|
| Pin, load, changeable cutoff | `wake-word/src/detector.rs` |
| Listener, veto, reference | `agent/src/stop_word.rs` |
| Permission and action | `agent/src/voice.rs` |
| Episode, `Dismissal::StopWord`, `Dismissal::TopTap` | `agent/src/timers.rs` |
| Reference wrapper | `agent/src/announce.rs` |
| Option | `--local-stop FILE`, needs `--voice` with a microphone |

The listener is fed next to the wake word's from the same input period, works without `--wake-word`, and holds at most one step of audio, which is overwritten with zeros after use. Audio and scores are never logged. A hit logs the target and the action.

## Failure and safety

| Case | Result |
|---|---|
| Mute pressed during the word | the epoch changes, the hit is refused, and muting silences the melody anyway |
| Mute state unknown | no permission |
| Output fails | no permission for speech and media; the ringing light has no sound and is dismissed by button |
| Model file wrong or missing | feature off, agent runs |
| Detector slower than real time | the capture has its own overrun handling; the listener is cleared after a gap |
| Agent crashes with the option | the supervisor drops the extra options after three quick failures ([timers-alarms.md](timers-alarms.md#service)) |
| False dismissal of an alarm | the worst case, because someone sleeps on. Targets 5 and 6 bound it. An alarm is not snoozed or rung again |

## Tests

- Unit and property tests: permission table over all combinations of mute, ring, input, client and target; token outdated by mute, new job, new episode; random event sequences where no action may happen without a permission at that time; veto window, gap, start and full queue; reset and zeroing; both pins refuse each other's files.
- Simulated satellite with the real model and synthetic speech (ignored without the files, as for the wake word): dismissal over the melody and in the pause, muted, unknown, without a client.
- Home Assistant Core check `local-stop` with `--network none`: a timer rings, the word is played into the simulated input over the melody, the output falls silent; the same with the connection cut and after a restart; the mute refuses it; music and speech without the word keep playing; without the option the word does nothing.

## Comparison with a stock Echo

`tools/stop-comparison.py` makes the plan and reads the results; the procedure will be in `docs/stop-comparison.md`. It never contacts a device. Two devices stand side by side at equal distance from a loudspeaker, one microphone records both, and the tool plays a seeded random order of cases:

- bare "stop" and "Alexa, stop" (stock) against bare "stop" (OpenDot) over an alarm and over music, 1 m and 3 m, three levels
- an hour of speech and an hour of music without the word
- Wi-Fi off

The tool finds the word and the end of the ringing in the recording, and reports hits, latency and false stops with confidence intervals. A target passes only if the interval supports it. The OpenDot speaker is limited to −31 dBFS today, which is a whisper; a comparison at equal loudness needs its own approval.

No test plays or stores Amazon's sounds or uses Amazon's software; the stock Echo is only listened to.
