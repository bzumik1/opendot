# Local "Stop"

Saying "Stop", without a wake word, silences a ringing timer or alarm and stops what the device plays. It works on the device alone, without Wi-Fi and without Home Assistant.

**Off by default.** Without `--local-stop` no second detector is loaded and nothing changes.

```sh
opendot-agent serve --encryption-key-file KEY --voice ul9 --timers memory --local-stop stop.tflite
```

The command alone does not give an audible device or, on an Echo, a listening one:

- the speaker starts at volume 0, and while the microphones are muted a timer or an alarm gives neither sound nor light; music and media go on;
- sounds and media need a player, so a build with an output and `--announce-source`;
- the evidence that the mute switch of the hardware is read correctly is absent, so on an Echo the production path refuses to open the microphone and nothing listens `[S]`;
- `serve-ul9` has no `--local-stop`.

**Status: built, off by default, not tested on hardware. The open model misses targets 1, 2, 3, 6 and 8, so the option must stay off.** Labels: `[P]` proven on hardware, `[S]` shown by reading code or files, `[M]` measured on a computer with simulated or recorded input, `[U]` untested, `[A]` assumed. `[M]` is never proof for the Echo. Nothing here is `[P]` today.

## Targets

The rule is: at least as good as a stock Echo Dot 5. Stock figures are not published, so the [comparison](#comparison-with-a-stock-echo) measures both devices. The computer figures only decide whether it is worth going to hardware; only the last column can pass the feature. Rates are judged by the one-sided 95 % limit, not by the count: zero events in *h* hours show only that the rate is below 3/*h*.

| # | Property | On a computer | On the Echo, against stock |
|---|---|---|---|
| 1 | "Stop" in a quiet room, melody in its pause | ≥ 95 % of utterances of the evaluation voices | not inferior: lower limit of the paired difference above −5 points, against stock's better phrase |
| 2 | "Stop" over the sounding melody, no echo canceller | ≥ 90 % at a speech-to-echo ratio of 0 dB; every ratio is reported | as 1 |
| 3 | A ringing timer is silenced by one of at most two attempts | ≥ 99 % at 0 dB | as 1 |
| 4 | Time from the end of the word | to the order to silence, 95th percentile ≤ 300 ms | to silence in the recording: 95th percentile ≤ 700 ms, and the median is not above stock by more than 100 ms |
| 5 | The melody dismisses itself | 0 in 30 hours of ringing over all levels (limit 0.1 per hour) | 0 in 10 hours (limit 0.3 per hour) |
| 6 | Speech without the word dismisses a ringing timer | limit ≤ 1 per hour of continuous speech | limit of the difference to stock ≤ 0.5 per hour. With no event on either device that takes 6 hours each |
| 7 | Played music or speech stops itself | limit ≤ 0.1 per hour, 30 hours or more | 0 in 30 hours, which several nights give |
| 8 | Speech in the room without the word stops the playback | limit ≤ 0.3 per hour, 10 hours or more | limit of the difference to stock ≤ 0.3 per hour, 10 hours each or more |
| 9 | "Stop" over an answer, an announcement and music | reported per speech-to-echo ratio | as 1. Expected to fail without an echo canceller |
| 10 | Detector runs while nothing sounds | exactly 0 inferences | 0 inferences, no measurable CPU |
| 11 | Detector runs, or acts, while the mute is on or unknown | exactly 0 | 0 |
| 12 | Cost while it runs | ≥ 50 times faster than real time per detector on the host | ≤ 5 % of one A55 core, no capture overrun; longest wait of a mute change for the detector ≤ 10 ms, longest input callback ≤ half the period |
| 13 | Works without a client, without Wi-Fi and after a restart | yes | yes, **audibly**. Not met today: the speaker starts at volume 0 ([alarms](timers-alarms.md#alarms)) |

A stock Echo needs "Alexa" before "stop" for music `[A]`; whether it accepts a bare "stop" for a ringing alarm has no public source and is measured as its own case. A target that is missed or not measured keeps the feature off by default.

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

All of this is read under the lock of `Voice`. If one item fails there is no permission, the detector and its input buffer are cleared, and no sample reaches the model:

1. the mute is `Off`, for the switch and for the input; `On` and `Unknown` refuse
2. the ring can show the state (`ring_ready`), as for the wake word
3. the agent is not closing and the output is healthy
4. the voice input is not open and is not being opened
5. there is a target
6. no mute change is announced and waiting for the lock (the flag below); this counts when a hit acts, too

| Target | Present while | Identity |
|---|---|---|
| `Ringing` | a timer or alarm rings, the pauses of the melody included, with sounds or without | none; see the time rule below |
| `Speech` | an answer or an announcement sounds, also one of the media player that `Voice` does not know | the player's job |
| `Media` | media sounds; not while it is paused | the media session |

`Ringing` wins over the others. No client is needed for any of them.

**The mute wins over a running step.** The model runs on steps of 10 ms, and each step runs while the lock of `Voice` is held, after the permission was read under the same hold. A mute change that is not `Off` first sets an atomic flag and then takes the same lock. The permission reads that flag last, after it has asked the timers and the player, which have locks of their own and can make it wait. Before each step the listener asks for the freshness of the switch reading, which can wait for the lock of the input, and only then reads the flag once more; if either fails it stops and clears. So once a mute is announced no further step starts, and the change waits for one step at most. No other lock is held during a step. A step is 10 ms of audio, not 10 ms of work. How long it takes on the A55, and how long mute, API and playback wait for it, is not known `[U]`; measuring it on the Echo is part of target 12.

The wake word's listener asks for the same three things, its token, the freshness and the flag, before each step of 10 ms and under one hold of the lock of `Voice`, so no mute completes between the three answers. The run it starts asks for them once more under that lock. The step itself does not hold it: a mute can be announced, and even complete, after the permission and before that one step has ended. The step works on audio from before the mute, and what comes out of it is refused.

**A hit is not acted on inside the capture callback.** The input checks once more after the callback that the reading of the switch is still fresh (`finish_release`). Only when it says `Open` does the listener act on the hit; otherwise the hit is dropped with everything else.

The permission is a token of the target and the voice epoch. The epoch changes with every mute change, so a word that began before a mute cannot act after it. The playback generation is not part of a `Ringing` token: the detector stays warm from one pass of the melody to the next. Samples captured before the token was given are dropped, as for the wake word.

The microphone's detector needs 1 s of input before it can hit. A sound shorter than that cannot be stopped by voice.

## What a hit does

`Voice::stop_word(token, spoken)` takes the lock, computes the permission again and compares it with the token. The target itself can still change at that moment, because timers and player have locks of their own. So the last comparison and the change happen under the lock of the owner, in the existing order `Voice`, timers, player:

| Target | Action | Guard under the owner's lock |
|---|---|---|
| `Ringing` | `Timers::dismiss_before(Dismissal::StopWord, spoken)`: silences what rings, running timers stay, the acknowledge sound plays, waiting media goes on | only what began to ring before `spoken`. One that starts to ring during or after the word goes on |
| `Speech` | the job ends (`hush(job)`). If it is the speech of an Assist run or an announcement that `Voice` tracks, that run ends as with `stop`: no new run, no follow-up input, no second start from `TTS_END`. Another run is not touched, and completion is reported as always | the job identifier |
| `Media` | pause. A wrong hit costs one "play", not the queue, and it is what a tap does | the session identifier |

If the guard fails nothing happens; there is no second choice.

**Where a mute and an action are ordered.** The owner of the target reads the mute flag and the freshness of the switch reading once more, under the lock under which it makes the change and immediately before the change. That read is the commitment point. A mute announced before it wins and nothing is changed. A mute announced after it is ordered after the action: the ring is already dismissed, the speech ended or the media paused, and the mute then takes effect as usual. A tap reads the flag at the same point.

**When the word was spoken** is taken from the audio, not from the clock at the hit. `spoken` is 500 ms before the capture time of the 10 ms step that hit. That time is counted back from the capture time of the last sample of the delivery, by the samples that follow the step and by those that the privacy gate and the decimator hold back, about 100 to 350 ms. A hit older than 2 s counts as outdated, and one without a usable time is dropped.

**The capture thread can wait** for the locks of `Voice`, of the timers, of the player and of the input's reading. No file is read or written while the lock of the timers is held on these paths. The longest wait on the Echo is not measured (target 12, `[U]`). A refused hit writes one log line, at most once a second of audio. The logger skips a line when the pipe is full, but it asks first and writes afterwards, so a line can still wait if another thread fills the pipe in between or holds the lock of the output. The capture then stands still, the reading of the switch expires and the input closes: nothing is heard, and nothing is heard wrongly. A logger that never waits is a change of `agent/src/log.rs` for the whole agent and is left as a follow-up.

After a hit the detector is reset and is deaf for 1 s.

The dismissal does not wait for the network. If a client is connected, Home Assistant sees the state change of the player as always; for a timer the protocol has [no message](timers-alarms.md#protocol).

## Not hearing itself

**Melody.** It is computed from sine partials and has no speech. Target 5 checks it at every level.

**Speech and media** can contain the word, and they can sound while a timer rings: an announcement replaces the melody, or the melody waits for it. So the veto depends on what was played, not on the target. A second instance of the same model listens to the reference: what the agent writes to the output, as 16 kHz mono.

- A wrapper around the player's `Sink` copies each block that the agent writes into preallocated storage for more than 1 s, with the job's kind. The storage is a lock-free ring with one writer and one reader, so the wrapper never waits; if it cannot store a block it marks a gap. It is built only with `--local-stop`.
- The copy is made before the sink accepts the block, and on the hardware output before the real speaker volume, limiter and DSP. What sounds can differ from what is scored, so the veto on that path is `[U]`.
- After a gap the reader discards everything that is queued, resets the detector and the resampler, and counts only what follows.
- The capture thread converts and scores the reference of speech and media, at most 40 ms of it per 10 ms of input. Blocks of the melody are not scored.
- A reference score at or above 0.5, the model's own cutoff, refuses hits of the microphone for the next 2 s. It is lower than the cutoff for the microphone on purpose, because the room can raise the score of a word a little. Playing speech or music, that refuses hits 0.3 to 0.5 % of the time `[M]`. A block is written at most the 160 ms of the output buffer before it sounds `[S]`, as long as the output runs; if it stands still, a written block sounds later and the 2 s, which count delivered input, can end before it. A hit comes within about 0.3 s of the word `[M]`; the rest is room for reverberation.
- A hit is also refused while the reference is not known: after the start of the agent and after a gap, until 2 s of speech or media have been scored. That detector has no warm-up of its own, its score counts from the first step, but its first second is not trusted, and one more second covers a word that was played in it and reaches the microphone's detector later. A new playback without a gap does not start this again, the reference goes on where it stopped.
- The reference must have been scored up to the time of the hit. Blocks that wait to be scored refuse it.
- For `Ringing` both rules apply only if speech or media was written in the last 2 s. With the melody alone nothing can refuse the word.

The storage holds more than a second of sound at 48 kHz stereo, less the few cells that each written block needs for itself. It overflows if the capture thread stands still for longer than that, or if the input delivers nothing for so long while sound is written, as with a closed gate; both count as a gap. The refused hits, not the time in which they would be refused, are counted by reason and printed by the console command `stop-word`. Refusing is the safe side: button, tap and app still work.

**When the second detector runs.** Its only input is the storage of what the agent wrote: no microphone sample reaches it, and it never acts, it only refuses. It runs in the capture thread with each delivery of the input, with or without a permission to listen, on blocks of speech and media, until the storage is empty. Without written output it runs no inference. It does not depend on the permission, because then the first two seconds of every answer could not be stopped. After the end of playback it runs for at most 12.5 s of delivered input: the storage holds 400,000 samples, which at the lowest format, 8 kHz mono, are 50 s, and it is read four times as fast as the input arrives. While the input delivers nothing, what waits stays and is scored afterwards.

The price: who says "stop" within 2 s of a played "stop" must repeat it, and a recording that says it all the time cannot be stopped by voice.

**Echo canceller.** It is not needed for this design and not part of it. The listener takes the 16 kHz stream that the input delivers. When the canceller of the [echo work](mic-ipc.md) is merged, its output can replace that stream at one place, and the targets for speech over loud playback are measured again. Until then "Stop" over loud media is expected to be worse than stock.

## Cutoffs

Two constants, one for `Ringing` and one for `Speech` and `Media`. The rule was fixed before the measurement:

- `Ringing`: the lowest of the tested cutoffs that meets targets 5 and 6.
- `Speech` and `Media`: the lowest of the tested cutoffs that meets targets 7 and 8.
- If none does, the highest one is used, the target is reported as missed, and the feature stays off for that target.

### Measured

**The open model misses the targets, so the feature stays off.** `[M]`, on a computer, 27 December 2026: Piper voices (LibriTTS, VCTK and seven single ones; the model may have been trained on some of the same speakers, which would flatter it), simulated rooms, the real melody of the agent, LibriSpeech `test-clean`. A percentage is the share of the utterances with a hit between the start of the word and 1 s after its end; the ratio is speech to echo at the microphone.

| Cutoff | Quiet room | In the pause, 0 dB | Over the melody, 10 / 0 / −10 dB | 95th percentile of the delay | False hits per hour of speech (one-sided 95 % limit) |
|---|---|---|---|---|---|
| 128 (0.50, the model's own) | 99.7 % | 98.5 % | 94.5 / 82.5 / 41.5 % | 250 ms | 16.7 (19.8) |
| 166 (0.65) | 99.5 % | 97.5 % | 91.5 / 79.0 / 38.0 % | 270 ms | 10.2 (12.6) |
| 204 (0.80) | 99.2 % | 97.0 % | 87.5 / 73.0 / 32.0 % | 290 ms | 6.0 (8.0) |
| 242 (0.95) | 97.0 % | 88.0 % | 81.5 / 54.0 / 14.5 % | 270 ms | 1.9 (3.1) |

602 utterances in the quiet room, 200 for each other figure, 5.8 hours of speech. The delay is the worst of all conditions. The model also takes similar words for "stop": at 242 still "stock" in 40 of 40, "shop", "step" and "top" in 36, "drop" in 35 and "start" in 28. The sentence "stop the timer" it finds in 34 of 40 at 128 and in 15 at 242.

- **By the rule both cutoffs are 242**, because no tested one meets target 6 or 8.
- Target 1 is met in the quiet room (97.0 %) and missed in the pause of the melody (88.0 %). Targets 2 (54.0 %) and 3 are missed. Target 4 is met for the detector alone. Target 6 is missed (limit 3.1 per hour against 1), and target 8 (against 0.3) as well.
- Target 5 is met at every cutoff: no hit in 32.6 hours of ringing with random room, level (100 to 20,000 RMS) and noise, limit 0.09 per hour. The highest score was 107, below the lowest cutoff. The Echo's own speaker distortion is not in it.
- Target 7 is met with the veto of the [reference](#not-hearing-itself) at 0.5: nothing got through in 40.7 hours of simulated playback (LibriSpeech 36.6, music clips of FSD50K 4.1; random room, level, noise and delay), limit 0.07 per hour. The microphone's detector had 10 hits, all in speech. With the veto at 242, as first designed, 3 of them would have stopped the playback. The music is little and the clips are short, and the speaker's distortion is not in it.
- Lower cutoffs reach the recall and make many more false stops, so no cutoff repairs this. It needs a model trained against similar words and with the melody mixed in, by an open recipe like that of the [wake word](wake-word.md), and probably an echo canceller for the low ratios.

## Parts

| Part | Where |
|---|---|
| Pin, load, changeable cutoff | `wake-word/src/detector.rs` |
| Listener, veto, reference | `agent/src/stop_word.rs` |
| Permission and action | `agent/src/voice/stop.rs` |
| `dismiss_before`, `Dismissal::StopWord`, `Dismissal::TopTap` | `agent/src/timers.rs` |
| Reference wrapper, job and session identifiers, `pause_session` | `agent/src/announce.rs`, `agent/src/announce/deck.rs` |
| Option | `--local-stop FILE`, needs `--voice` with a microphone |

The listener is fed next to the wake word's from the same input period, works without `--wake-word`, and holds at most one step of audio, which is overwritten with zeros after use. Audio and scores are never logged. A hit logs the target and the action.

## Failure and safety

| Case | Result |
|---|---|
| Mute pressed during the word | no further step runs, the epoch changes, the hit is refused, and muting silences the melody anyway |
| Mute state unknown | no permission |
| Output fails | no permission for speech and media; the ringing light has no sound and is dismissed by button |
| Model file wrong or missing | feature off, agent runs |
| Detector slower than real time | the capture has its own overrun handling; the listener is cleared after a gap |
| Agent crashes with the option | the supervisor drops the extra options after three quick failures ([timers-alarms.md](timers-alarms.md#service)). A crash later than five seconds after the start is not a quick one and does not count |
| False dismissal of an alarm | the worst case, because someone sleeps on. Targets 5 and 6 bound it. An alarm is not snoozed or rung again |

## Tests

| Kind | What it covers | What it does not show |
|---|---|---|
| Unit and property tests with a fake model and fake input | the permission table over mute, ring, input, client and target; a token outdated by mute, new job, new session; a timer that starts to ring during or after the word, with held-back and late audio; a mute announced while a step or an owner waits, and at the commitment point; a word that is too old or has no time; a played word at offsets around the end of the reference's warm-up; a gap in the reference; an announcement with the word while a timer rings; random event sequences without an action that was not permitted; no inference of either detector while idle | anything about the model or the audio |
| Listener with fake input and the real model (`the_real_model_hears_the_word_over_the_melody_and_not_in_the_output`, ignored without the files) | one synthetic word mixed over the melody silences a ring and pauses media, and the same audio played as media does not | recall, false hits, any hardware |
| Home Assistant Core check `local-stop` with `--network none` ([timers-alarms.md](timers-alarms.md#verification)) | the path with the real model and synthetic speech in the simulated input: a ringing timer, the connection cut, a restart, the mute, speech without the word, music, no option | how often the word is heard; any hardware |
| Hardware | none | everything |

## Comparison with a stock Echo

`tools/stop-comparison.py` makes the plan and evaluates the results; the procedure will be in [`docs/stop-comparison.md`](stop-comparison.md). It never contacts a device. The plan is fixed before the first trial: seed, cases, number of trials, margins and the voices, which were not used to choose the cutoffs.

- **One device at a time** at the same marked place, in alternating random blocks, because two ringing devices would cover each other. The other one is unplugged.
- **Equal levels.** Word and alarm are set with a sound level meter at the microphones and written down. The OpenDot speaker is limited to −31 dBFS today, which is a whisper, so a valid comparison needs Jakub's separate approval of a louder ceiling. Without it the tool labels the result "not comparable".
- **Cases:** bare "stop" and "Alexa, stop" for stock, bare "stop" for OpenDot, over an alarm, music, an answer and an announcement; 1 m and 3 m; three levels.
- **Pairs:** the same recording at the same level and place on both devices. 200 pairs per case are needed for a margin of 5 points if about one pair in ten differs. The tool computes the interval and answers "shown", "not shown" or "worse", never "passed" from too few trials. Where the target allows no event at all, a single one is "target missed".
- **False stops:** hours of speech and music as in the targets, for both devices.
- **Wi-Fi off:** the alarm and the word again.

The tool finds the word and the end of the sound in the recording. No test plays or stores Amazon's sounds or uses Amazon's software; the stock Echo is only listened to, and recordings stay out of Git.
