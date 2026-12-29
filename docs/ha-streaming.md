# Streaming between the Echo and Home Assistant

How OpenDot speaks an answer while the language model still writes it, sends the sound of the wake word for a second opinion, goes on with a conversation without a wake word, and what it needs to interrupt an answer. This page is the plan: what the protocol gives, what is built, the targets, and what each stage has to prove. Results are added to it stage by stage.

**Nothing here has run on an Echo.** Every result is from a computer with simulated audio until it says otherwise.

| Stage | Content | State |
|---|---|---|
| 0 | this plan | done |
| 1 | speaking while the answer is still written | built and [simulated](#stage-1-1); not yet on an Echo |
| 2 | wake word audio for the second opinion | built in [wake word v2](wake-word-ha-nextgen.md), off by default; [simulated](#stage-2-1) with the real Voice Support app; not yet on an Echo |
| 3 | follow-up without a wake word | built, off by default, and [simulated](#stage-3-1); not yet on an Echo |
| 4 | answers without HTTPS | [compared](answers-without-https.md) and [decided](#stage-4): the device picks HTTPS or the encrypted connection. The [connection way](announcements.md#answers-over-the-connection) and the [choice by itself](announcements.md#which-way-an-answer-takes) (`--answer-way auto`, the default) are built and [simulated](#stage-4-1), not yet on an Echo |
| 5 | interrupting an answer with the wake word | built in `t3-hp/aec-engine`; here only [what it must respect](#stage-5) |

## What the protocol gives

Read on 27 December 2026 in Home Assistant 2026.12.2 (the image pinned in `tools/ha-core-check.sh`) and 2026.12.3, ESPHome 2026.12.2 `voice_assistant.cpp`, aioesphomeapi 46.30.0 and app-voice-support 0.4.0. Between the two Home Assistant versions the files used here differ in two places: an answer of only spaces is no longer spoken, and Voice Support no longer gets the phrase of a word that it cannot check. No code was copied.

### Early start of an answer

- `RUN_START` (event 1) carries the `url` of the answer, long before there is any sound.
- `INTENT_PROGRESS` (event 100) with `tts_start_streaming` = `1` means: fetch it now. Home Assistant sends it when the speech engine takes text as a stream and the model has written more than 60 characters, or has written something and then calls a tool (`assist_pipeline/default_pipeline.py`, `STREAM_RESPONSE_CHARS`).
- The request for the URL gets its response header only with the first sound. If the engine fails before that, the response is HTTP 500. If it fails later, the body ends as if it were complete, so **the device cannot see from the stream that an answer was cut**; only an `ERROR` event tells it.
- Inside the stream there can be a pause of any length, because the model thinks or a tool runs. If the model fails after the early start, the stream may never end. Again only `ERROR` tells.
- `INTENT_END` (6), `TTS_START` (7), `TTS_END` (8) and `RUN_END` (2) follow when the text is complete, which can be before or after the sound is over. `TTS_END` names the same URL again.

### Conversion

Home Assistant converts the answer to the format that the device lists for announcements. The agent listed WAV, 48 kHz, mono, 16 bits; since stage 1 it names no rate. An engine with another rate then goes through ffmpeg, which hands over its output in blocks. If the engine streams a WAV with 16 bits and the requested rate and channels, or the device names no rate, Home Assistant passes the samples on without ffmpeg (`tts/__init__.py`, `_async_convert_audio`). The agent takes WAV from 8 to 96 kHz and converts it itself, so it does not need Home Assistant's.

### Wake word audio

Described in [wake-word-ha-nextgen.md](wake-word-ha-nextgen.md). `stt-vad-waiting`, with which Voice Support reports that nobody speaks after the word, exists only on the main branch of the app, which calls its name and timing not settled. **No released Home Assistant knows it**, so there is nothing to handle on the device. Its idea is an answer that is a short sound with `continue_conversation`, which stage 3 covers.

### Follow-up

- `INTENT_END` carries `continue_conversation` = `1` when the model asks something back. The device then starts a run by itself after the answer. Home Assistant keeps the conversation.
- `START_CONVERSATION` (feature 32) lets an automation speak and then listen: message 119 with `start_conversation`. The device starts a run after the sound.

### The answer over the native API

With `SPEAKER` (2) Home Assistant sends the answer itself in `VoiceAssistantAudio`, on the encrypted connection: 16 kHz, mono, 384 ms ahead of the clock. It starts at `TTS_END`, so never early, and Home Assistant decides when the answer is over. Announcements still use a URL. See [why it is not used](announcements.md#why-not-speaker) and stage 4.

## Design

### Stage 1

1. The run keeps the URL of its `RUN_START`. `INTENT_PROGRESS` with the flag starts the answer from it, once per run. `TTS_END` of a run whose answer has started changes nothing.
2. **The present path stays as the fallback.** Without the event, or if the early request fails before its first sound, the answer plays from `TTS_END` as today.
3. **Answers get their own reader.** One thread fetches and decodes into a bounded queue, the player takes from it. When the queue runs dry inside an answer, the player fades out, writes silence and fades in again when there is enough sound to go on. Today a gap above 80 ms is an underrun, only 8 of them are survived, and what the amplifier does in one is [not known](announcements.md#the-speaker-output). A language model makes such gaps normal.
4. **Limits.** The header limit of 10 s and the stall limit of 5 s fit a finished answer, not one that waits for a model or a tool. An early answer gets 30 s for the first sound and 20 s for a pause. The run may last as long as its answer still gets sound, at most 5 minutes; without that it is aborted 180 s after the agent stops the audio.
5. **Every way out ends the same:** sound off, one message 120, the ring dark, the wake word listening. `ERROR`, stop, the button, the media stop, a lost client and a new run end the answer at once, also in a pause. An answer that breaks off after its first sound ends the run on both sides instead of leaving it to its limit.
6. The announcement format names no rate, if the measurement shows that this brings the first sound forward.

### Stage 2

The sending itself was already built. The test showed one fault that the device has to mend: when Home Assistant cannot reach the app, it unsubscribes the device and subscribes it again in the middle of the run, and the agent ended the run, so the command was lost. Now the agent [keeps the run for 500 ms](wake-word-ha-nextgen.md#a-subscription-that-comes-back), sends nothing captured in that time and goes on when the subscription is back.

The real Voice Support app runs in a container beside an unchanged Home Assistant, on a network of its own without a way out: a confirmed word, a rejected one, the app missing, switched off in Labs, killed, and stopped so that it does not answer.

### Stage 3

1. An option, off by default as everything that opens the microphone. Then `INTENT_END` with `continue_conversation` arms one follow-up, and `START_CONVERSATION` is offered.
2. The follow-up starts only if the answer was played to its end, with the last sample out of the speaker, message 120 sent, Mute open and the ring confirmed as listening, the same steps as for every run. An answer that was stopped, failed or replaced arms nothing. A mute, a lost client or the button takes the arming away for good: with an answer that started early this also holds when Home Assistant asks for the follow-up only after the mute, and when Mute is off again by then.
3. **It ends by itself.** If Home Assistant hears no speech (`STT_VAD_START`) within 8 s, the agent stops the run; 14 s if Home Assistant did not report the speech of the run before, as with a speech engine that finds the end of the speech itself. There are at most 5 follow-ups in a row; then the wake word, the button or a conversation that Home Assistant starts is needed. The button and Mute end it at once.
4. A follow-up names no wake word and carries no audio from before it began.

### Stage 4

[Spoken answers without HTTPS](answers-without-https.md) compares the ways with what each one gives away. **Decided by Jakub on 27 December 2026:** answers have to be heard in every home, with HTTPS or without it, and nobody has to set up a certificate for it. The device picks the way itself:

| | HTTPS way | Connection way |
|---|---|---|
| When | Home Assistant names an `https` address and it has passed the check below | in every other case, also right after a start |
| The sound comes | from that address | on the ESPHome connection, which is always encrypted |
| Speaks while the model still writes | yes | no, only when the text is complete |
| Sound | as the speech engine makes it | 16 kHz |

Plain HTTP to another machine stays refused. It is never the fallback.

1. **The way belongs to a connection, not to an answer.** Home Assistant reads whether a device wants the sound (`SPEAKER`) when the device connects, and from then on makes every answer in 16 kHz, also the one behind the address. So a change of the way needs a short reconnection. It happens only when nothing runs, sounds or rings, and not more often than once in 10 minutes towards HTTPS. Towards the connection way it does not wait.
2. **The address comes from Home Assistant**, on the encrypted connection: in the `RUN_START` or `TTS_END` of an answer, and, while no usable address is known, in an announcement or a media command. The device keeps its host and port in memory only. The first answer after a start therefore takes the connection way, unless an announcement named the address before. A sound that arrives while its address is still being checked waits for the check, at most 8 s.
3. **An address is used only after a check** of name, connection and certificate, with the time from Home Assistant as today and without sending a request or a token. Trusted are the public certificate authorities built into the agent or, if given, the home's own (`--announce-ca`). The check is repeated at every connection and every 5 minutes, so that a failure is mostly found before an answer needs the address.
4. **An answer that HTTPS loses stays lost.** If the address fails between two checks, Home Assistant has no second way for that one answer: it is reported as not played, or ends where it broke off, and the next one takes the connection way. Avoiding this would mean 16 kHz for every answer in every home. HTTPS is then left alone for 10 minutes, and twice as long after each further failure in a row, up to a day, so an address that passes the check but never delivers costs fewer and fewer answers.
5. **On the connection way the device decides when an answer is over.** Sound counts only between Home Assistant's start and end of the stream of the current run. The microphone stays closed until the last sample is out, although Home Assistant shows the satellite as *idle* about 0.4 s earlier. What Home Assistant still sends after a stop is thrown away.
6. The options for a fixed address stay as they are, for a home with its own certificate authority. An option chooses one way for good, for tests and for whoever wants it. Without any option the device picks.
7. A sensor in Home Assistant and the log say in plain words which way is in use and, if HTTPS was tried and refused, why.
8. An announcement that cannot play for lack of HTTPS is never silent without a reason. A sensor in Home Assistant and the log say that it was not played and why, in words like "Announcement not played: Home Assistant has no working HTTPS address". The address and the text are not shown. The next announcement that plays clears it.

**What this does not give.** Announcements, spoken timers and questions that Home Assistant starts come only as an address, so they still need HTTPS. Home Assistant alone cannot send them otherwise; a helper in the OpenDot integration could ([options](answers-without-https.md#announcements-without-https)). Timers ring in any case, because the tone is on the device. For an early start on the connection way, Home Assistant would have to send the sound from `tts_start_streaming` on instead of `TTS_END`, best at a rate that the device names. The device's side of the queue is ready for that. Proposing it upstream needs Jakub.

New against the rules of [another machine](announcements.md#home-assistant-on-another-machine): a DNS lookup, public authorities, and an address that Home Assistant names instead of one that is typed in. Whoever names it holds the key of the connection and already hears every command and makes every answer. A false DNS answer fails at the certificate. The path stays limited to Home Assistant's speech proxy, and a redirect is refused as before.

### Stage 5

A wake word during an answer stops the sound, closes the run and starts a new one. The echo canceller's branch `t3-hp/aec-engine` builds this, because the word has to survive the Echo's own sound first. It is off by default there. This branch only says what an interruption meets in the agent. All names are in `agent/src/voice.rs` as of the commit "Close the review of the early answers", unless another file is named.

**Today nothing can interrupt by voice.** `attention()` returns nothing while an answer is owed or plays, `wake_with()` refuses with `Outdated`, and `begin()` refuses with `Busy` in every phase but `Idle`.

1. **An answer that started early still has a run around it.** `answer_early()` starts it on `INTENT_PROGRESS` (100), and the phase stays `AwaitingEnd` for up to 5 minutes while the model writes. `TTS_END` (8) and `RUN_END` (2) can come during the sound, after it, or never, if the model fails. So an interruption cannot go by the phase alone:
   - with `AwaitingEnd` it first has to end the run, as `stop()` does: `cut()` closes the pipeline, `hush()` stops the sound. Only then can a new run begin;
   - with `Idle` and a sound that still plays, `begin()` already does the right thing: it calls `interrupt()` on the speaker, waits in `Quieting` and opens the microphone when the output is free.
2. **One message 120 for each answer that started, before the next request.** `advance()` sends it from `due()` and clears `responding`. Home Assistant stays in "responding" without it, and a second one would end the next answer. The test `the_report_of_an_interrupted_answer_comes_before_the_new_run` holds the order.
3. **A stop before the first sound lasts.** Between `INTENT_PROGRESS` and the first sample there can be many seconds without any sound. A stop then must not be undone when `TTS_END` arrives with the same address. `retry_answer()` plays that address only if the early request itself failed without a sound (`End::Unheard` in `agent/src/announce.rs`); a stopped or replaced one ends as `End::Broken`. An interruption has to end the ticket the same way, never as `Unheard`.
4. **Late events belong to the old run.** `INTENT_PROGRESS`, `TTS_END`, `RUN_END` and `ERROR` of the interrupted run can still arrive. `takes_answer()` and `event()` drop them as long as the old run ends through `cut()` and the new one is requested only after the old pipeline's end. A direct change of the phase would let the old answer speak in the new run.
5. **Mute during an answer closes the microphone and leaves the sound.** `change_mute()` raises `epoch` and does not cut an early answer (`speaks_early()`). With an open microphone during playback, Mute must close it at once, and a word decided before Mute must not start a run after it. `listening_epoch()` gives this: `wake_with()` compares it with the epoch at which the listening began.
6. **An interrupted answer arms no follow-up.** Only an answer played to its last sample may open the microphone without a wake word. The state is `inner.follow` in `agent/src/voice/follow_up.rs`. `intent_ended()` arms it, `reported()` lets it start once message 120 is out, and `disarm()` takes it away. An early answer can be interrupted before `INTENT_END` has come, when there is nothing armed yet to take away. Whatever stops the sound but leaves the run must therefore call `refuse_follow_up()`, as `change_mute()` does: it holds until the next request. An interruption that ends the run through `cut()` and starts an ordinary one needs nothing more, because `entered()` begins the count again.
7. **The wake word audio must not hold the Echo's own answer.** `attention().audio` says whether the audio is kept, `wake_history()` how much, and `start_with_history()` in `voice-input/src/tap.rs` hands it over. During playback it may come only from behind the echo canceller. If there is no clean audio, the run starts without it, which Home Assistant takes as a run without a second opinion. The audio is wiped by everything that raises the epoch, so an interruption must not carry sound from before its own listening began; `nothing_from_before_an_interruption_is_in_the_wake_audio` in `agent/src/wake.rs` checks this for the present causes.
8. **The ring.** `answering()` gives the ring its state for an early answer, and `confirm()` must return `Fresh` for the new run before any sound leaves the device. The step from speaking to listening may not skip it.

## Privacy

- The hardware Mute wins over everything here. A follow-up or an interruption passes the same gate as any run.
- Sound from before the wake word is described in [When audio is kept](wake-word-ha-nextgen.md#when-audio-is-kept-and-when-not). None of the stages adds another store of microphone audio.
- A follow-up cannot be silent about itself: no ring, no follow-up.
- Voice Support can keep recordings for its debug page. That is a setting of the app on the user's server, not of the device.
- Logs hold phases, times and counts, never text, sound or a URL.

## Targets

Fixed before the first measurement. The rule is that OpenDot is at least as good as Amazon's software on the same device. No source for Amazon's numbers was found that could be quoted, so the comparison is measured on two devices side by side (below); the lab targets are what a computer can show.

| Number | What | Lab target |
|---|---|---|
| E1 | early start: from the engine's first audio to the first sample at the output | at most 150 ms, median of 20 |
| E2 | what Home Assistant's conversion adds to E1 | known for 16, 22.05, 24 and 48 kHz; avoided if above 20 ms |
| E3 | first sound with a model that writes for 5 s more after the 60th character, against today's path | at least 4.5 s earlier |
| E4 | samples lost, doubled or out of order in an answer with pauses | none; only the fades of at most 10 ms around a pause differ |
| E5 | underruns of the output with pauses from 50 ms to 10 s | none |
| E6 | silence after `ERROR`, stop or button, also inside a pause | at most 100 ms |
| E7 | after every failure: one message 120, ring dark, the next wake word starts a run | always, within 1 s after the run's end |
| E8 | more memory for an answer | at most 1 MiB, no growth over a 5 minute answer |
| W1 | real Voice Support: verdict after the decision | reported, not a target of the device |
| W2 | app missing, off or stuck: speech recognition still gets the command | always, at most 3 s late |
| W3 | rejected word: microphone closed after the event, ring dark after the run's end | at most 100 ms and 200 ms, no sound |
| F1 | follow-up: last sample out until the microphone is open | at most 500 ms, never before the last sample |
| F2 | follow-up without speech ends | 8 s ± 0.5 s; 14 s ± 0.5 s if Home Assistant did not report the speech of the run before |

### Against a stock Echo

For Jakub, later, with one device at a time on the same spot; no Echo is touched for it before that. The same 20 commands for each device, two rounds, and four numbers. The [procedure and its tool](echo-comparison.md) are ready, but have only read generated recordings so far:

| Number | How it is read | Goal |
|---|---|---|
| end of speech to first sound of the answer | from the recording | median and 90th percentile not above the stock Echo |
| reaction to the wake word | a camera that sees the ring, or the start tone if both have one | the same |
| commands cut off at the end | commands with a pause of 0.5 to 1 s before the last word | not more |
| gaps in an answer | silence above 200 ms inside a sentence | not more |

The speech engine and the model on the server have a large part in the first number, so the versions and settings are written down with the result.

## What each stage has to prove

1. E1 to E8, with a stand-in for the model that writes text with set delays and one for the engine that makes sound gradually, inside an unchanged Home Assistant: normal, slow, a pause for a tool, a model that fails, an engine that fails before and after its first sound, a connection that drops, and an engine that cannot stream.
2. W1 to W3 with the unmodified app, its version and digest written down.
3. F1 and F2; and that no microphone audio leaves without a confirmed ring, for every order of answer, mute, button, disconnection and `continue_conversation`, also with random sequences.
4. The comparison, with sources and a recommendation. Then both ways and the change between them against the isolated Home Assistant: a certificate from a public-style authority, a self-signed one, a wrong name, an expired one, plain HTTP only, an address that cannot be reached, HTTPS that breaks before and in an answer and comes back, and a reconnection. In each: the right way, whole answers, no request to a plain address, no lost timer.
5. Nothing here. The proof belongs to the branch that builds it, and has to cover the eight points of [stage 5](#stage-5).

## Results

### Stage 1

27 December 2026, the commit "Close the review of the early answers" checked with the scripts of "Run the early answer check's self test in CI". **Simulated**: an unchanged Home Assistant 2026.12.2 in a container without a network, a stand-in for the language model and one for the speech engine, the agent as a debug build for x86-64 and its simulated `DL2` output. The Echo's CPU, Wi-Fi and amplifier are not in these numbers.

| Number | Result | Target |
|---|---|---|
| E1 | 81.6 ms (80.6–83.4, 20 runs) | at most 150 ms |
| E2 | Without a named rate 0.4 to 0.7 ms at 16, 22.05, 24 and 48 kHz. With 48 kHz named 63 to 84 ms with pieces of 20 ms and 27 to 34 ms with pieces of 100 ms, except for an engine that already gives 48 kHz (0.5 ms) | avoided above 20 ms: the agent names no rate |
| E3 | 4,625 ms before the end of the model's text (4,623–4,628, 20 runs), 583 ms after it began | at least 4,500 ms |
| E4 | nothing lost, doubled or out of order; compared with what the engine made, exactly outside the short fades around a pause | none |
| E5 | the output never ran dry with pauses of 50 ms, 300 ms, 1 s, 6 s and 10 s | none |
| E6 | stop during the sound: at most 0.5 ms; during a pause: at most 49 ms until the run is reported as finished (5 each) | at most 100 ms |
| E7 | exactly one message 120, an idle satellite and a next run, started by command, after each of the 31 cases. The check neither looks at the ring nor speaks a wake word: that the agent reports the answer as over is covered by its unit tests, and the start by a wake word after an early answer was shown [with stage 3](#stage-3-1). When the speech engine fails after its first sound, the message comes about 2.7 s after the last sound, because Home Assistant ends the run only when the model has finished | within 1 s after the run's end |
| E8 | 0.18 MiB more for an answer of 60 s and for one of 295 s, without growth | at most 1 MiB |

The cases and how each is judged are in [announcements.md](announcements.md). A stricter version of the check, made after the first one had passed, found five faults in the first code. All are fixed in "Close the review of the early answers": a media stop before the first sound did not last and the answer played later; Mute cut an answer before, during and in a pause of the sound; and an address that Home Assistant refused late had no second request.

Known and left as it is:

- Home Assistant writes "Error getting audio for [Streaming TTS]" in its log when an early answer is stopped. One entry for each stop, without another effect in these runs.
- An answer outside 8 to 96 kHz is refused. Home Assistant converted it before.
- An early answer needs a speech engine that takes text as a stream. With any other the answer starts at `TTS_END`, as before.

Open until there is an Echo to measure: whether the clock of the output runs so much faster than real time that a very long answer uses up its small reserve (20 ms, about 3 minutes at 100 ppm), what the amplifier does in a pause, and the comparison with a stock Echo.

### Stage 2

27 December 2026. **Simulated**: the unmodified Voice Support app 0.4.0 beside an unchanged Home Assistant 2026.12.2, synthetic words, simulated microphones and ring. [Versions, cases and all numbers](wake-word-ha-nextgen.md#against-the-real-app).

| Number | Result | Target |
|---|---|---|
| W1 | accepted words: first audio at speech recognition after 365 ms (364–374, 5 runs), which is when the app answers; rejected: verdict after 336 ms (333–337, 3 runs) | reported |
| W2 | **Met when the app is missing, switched off, or gone or hung before the word**, and when it goes away before its verdict: the whole end of the command, first audio after at most 1.0 s, at most 52 ms lost at the start. **Not met in three cases that only Home Assistant can change:** if the app hangs during a run, the command arrives whole but ends only after 15 s; if the app goes away after its verdict, the rest of the command is lost | always, at most 3 s late |
| W3 | microphone closed at once (0 ms), ring dark after 1 ms at most | at most 100 ms and 200 ms |

The three cases need an app that fails within the few seconds of a command. The next word works again. A fourth weakness is the app's own: in 7 of 136 accepted words it put the end of the word 0.3 to 0.4 s late, and then 0.2 to 0.3 s of a command said in one breath are lost.

### Stage 3

27 December 2026. **Simulated**, set up as for stage 1, with the real detector on made-up microphone sound and a stand-in for the model that asks back. How to use it and what it promises is in [voice-satellite.md](voice-satellite.md#follow-up-conversation).

| Number | Result | Target |
|---|---|---|
| F1 | from the last sample to the agent's report that the microphone stream runs 57 ms (56–58, 10 runs), to the first audio at speech recognition 459 ms (453–469) | at most 500 ms, never before the last sample |
| F2 | 8.01 s (2 runs) and 14.00 s (1 run) after the microphone opened | 8 s and 14 s, ± 0.5 s |

- **No microphone audio leaves without a lit ring and an open Mute.** Tests with 300 random sequences of answers, mutes, presses, lost clients, ring faults and requests for a follow-up look at every audio message.
- Against Home Assistant: a follow-up after a whole and after an early answer; Mute and the button during the answer and during the follow-up; a press held over the end of the answer; five in a row and no sixth; `start_conversation`; and the option off.
- An independent review of the first code found a follow-up that opened although Mute had been pressed during an early answer, one after an answer that nobody could hear, and a limit that cut people off when the speech engine finds the end of the speech itself. All are fixed.

**The wake word right after an answer.** A recorded word that starts 0.4 s or more after the end of an answer starts a run, after a whole answer and after one that started early (at 0.4, 0.7, 1.0 and 1.5 s, one try each). One that starts 0.1 s after it is missed both times, because the detector begins anew after every sound of the Echo ([limits](wake-word.md#limits)). A user who answers at once without a follow-up has to say it again.

Not shown: media that was playing before the answer, a room, and how the ring looks on an Echo.

### Stage 4

28 and 29 December 2026. **Simulated**: Home Assistant 2026.12.2 in a container without a network, a debug build of the agent on x86-64, stand-ins for the model and the speech engine, and certificates made for the test. How the device chooses is in [announcements.md](announcements.md#which-way-an-answer-takes).

| Home Assistant's address | What the device did |
|---|---|
| `https`, certificate of a public-style authority under an intermediate one | first answer over the connection, then HTTPS, with the early start |
| `https`, self-signed, unknown authority, wrong name or expired | connection; the sensor names the reason |
| `https` with a name that is not found, a closed port, or a port that never answers | connection; the sensor names the reason |
| plain `http` | connection; nothing is requested from the plain address |
| `https` that breaks before or in an answer | that answer is lost or cut and reported, the next one comes over the connection, later HTTPS is used again |
| `https` behind a proxy that gives status 502 three times in a row | HTTPS left alone for 17.3, 33.3 and 61.3 s, with the 10 minutes shortened to 15 s for the test |
| an announcement as the very first thing after a start, over `https` | played whole, after the check |
| an announcement with a refused certificate | not played; sensor and log say why |
| a speech engine that fails or stays silent for 14 s, over `https` | that answer is reported as not played; the device stays on HTTPS without a new connection |
| `https` that breaks while a second title waits in the queue | change to the connection; the title is fetched after it and plays whole |
| `https` that breaks while media is paused | change to the connection; the media goes on from the same download |

- Apart from the answers marked above and the first one after a change to a refused address, every answer was compared with what the speech engine made: less than 1 ms lost, nothing doubled or changed. A timer ran throughout and was kept.
- **A change of the way** made the satellite unavailable for 6 to 8 ms (3 changes each way).
- **Over the connection** the first sound came 142.6 ms after `TTS_END` (median of 20), and the agent's memory stayed at 6.5 MiB over an answer of almost 5 minutes. The early start is missing, as [decided](#stage-4).
- Two independent reviews of the choice were made. The first found an HTTPS address that would have cost one answer every 10 minutes for ever, `https` announcements refused without a reason after every start, and paused media that kept the device on a broken way. The second found titles in the queue that failed after a change of the way, and small cases in which the reason was missing or wrong. All are fixed. One finding was declined: [status 404 still counts as a failure of HTTPS](announcements.md#which-way-an-answer-takes).

**Known limits.** A server that completes TLS and then never answers looks like a slow model, so the device stays on HTTPS and reports those answers as not played. Announcements in a home without HTTPS still do not play and [say so](announcements.md#an-announcement-without-a-working-https-address). Real certificates, a real router with name lookup, and Wi-Fi were not part of the test.

## Other branches

This work is stacked on `t3-hp/wake-word-v2`, because stage 2 and much of the run's state machine are there. It can be merged only after or with that branch.

| Branch | Shared files | Expected conflict |
|---|---|---|
| `t3-hp/wake-word-v2` | `agent/src/voice.rs`, `wake.rs` | small: `claim()` and new tests at the same places |
| `t3-hp/aec-engine` | `voice-input/src/tap.rs`, `input.rs`; with the interruption also `agent/src/voice.rs`, `wake.rs` | none from stages 1 to 4 in `voice-input`, which they leave alone. In the agent both branches change how a run begins and ends, so joining them is a step of its own |
