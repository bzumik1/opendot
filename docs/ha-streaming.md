# Streaming between the Echo and Home Assistant

How OpenDot speaks an answer while the language model still writes it, sends the sound of the wake word for a second opinion, goes on with a conversation without a wake word, and what it needs to interrupt an answer. This page is the plan: what the protocol gives, what is built, the targets, and what each stage has to prove. Results are added to it stage by stage.

**Nothing here has run on an Echo.** Every result is from a computer with simulated audio until it says otherwise.

| Stage | Content | State |
|---|---|---|
| 0 | this plan | done |
| 1 | speaking while the answer is still written | planned |
| 2 | wake word audio for the second opinion | built in [wake word v2](wake-word-ha-nextgen.md); the test against the real Voice Support app is open |
| 3 | follow-up without a wake word | planned |
| 4 | answers without HTTPS | [compared](answers-without-https.md); the answer over the native API is planned, Jakub decides on the rest |
| 5 | interrupting an answer with the wake word | prepared only, off by default |

## What the protocol gives

Read on 27 December 2026 in Home Assistant 2026.12.2 (the image pinned in `tools/ha-core-check.sh`) and 2026.12.3, ESPHome 2026.12.2 `voice_assistant.cpp`, aioesphomeapi 46.30.0 and app-voice-support 0.4.0. Between the two Home Assistant versions the files used here differ in two places: an answer of only spaces is no longer spoken, and Voice Support no longer gets the phrase of a word that it cannot check. No code was copied.

### Early start of an answer

- `RUN_START` (event 1) carries the `url` of the answer, long before there is any sound.
- `INTENT_PROGRESS` (event 100) with `tts_start_streaming` = `1` means: fetch it now. Home Assistant sends it when the speech engine takes text as a stream and the model has written more than 60 characters, or has written something and then calls a tool (`assist_pipeline/default_pipeline.py`, `STREAM_RESPONSE_CHARS`).
- The request for the URL gets its response header only with the first sound. If the engine fails before that, the response is HTTP 500. If it fails later, the body ends as if it were complete, so **the device cannot see from the stream that an answer was cut**; only an `ERROR` event tells it.
- Inside the stream there can be a pause of any length, because the model thinks or a tool runs. If the model fails after the early start, the stream may never end. Again only `ERROR` tells.
- `INTENT_END` (6), `TTS_START` (7), `TTS_END` (8) and `RUN_END` (2) follow when the text is complete, which can be before or after the sound is over. `TTS_END` names the same URL again.

### Conversion

Home Assistant converts the answer to the format that the device lists for announcements. The agent lists WAV, 48 kHz, mono, 16 bits. An engine with another rate then goes through ffmpeg, which hands over its output in blocks. If the engine streams a WAV with 16 bits and the requested rate and channels, or the device names no rate, Home Assistant passes the samples on without ffmpeg (`tts/__init__.py`, `_async_convert_audio`). The agent's own converter takes 8 to 192 kHz, so it does not need Home Assistant's.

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

Nothing new on the device is planned. The real Voice Support app runs in a container beside an unchanged Home Assistant, on a network of its own without a way out: a confirmed word, a rejected one, the app missing, switched off in Labs, killed, and stopped so that it does not answer.

### Stage 3

1. An option, off by default as everything that opens the microphone. Then `INTENT_END` with `continue_conversation` arms one follow-up, and `START_CONVERSATION` is offered.
2. The follow-up starts only if the answer was played to its end, with the last sample out of the speaker, message 120 sent, Mute open and the ring confirmed as listening, the same steps as for every run. An answer that was stopped, failed or replaced arms nothing. A mute, a lost client or the button takes the arming away.
3. **It ends by itself.** If Home Assistant hears no speech (`STT_VAD_START`) within 8 s, the agent stops the run. There are at most 5 follow-ups in a row; then a wake word is needed. The button and Mute end it at once.
4. A follow-up names no wake word and carries no audio from before it began.

### Stage 4

[Spoken answers without HTTPS](answers-without-https.md) compares the answer over the native API, a proxy with HTTPS, a pinned certificate and an explicit choice for plain HTTP, with what each one gives away. The rule against plain HTTP to another machine stays as it is.

Built is only what stays on the encrypted connection: an option, off by default and refused together with an approved address, with which the agent advertises `SPEAKER`. The sound goes into the reader of stage 1. The microphone stays closed until the last sample is out, whatever Home Assistant says about the end of the answer.

### Stage 5

A wake word during an answer would stop the sound, close the run and start a new one. The state machine and its tests are built behind an option that is off and says that it is experimental. The microphone stays closed during playback in every build without it. Turning it on needs proof from the [echo canceller](audio-dsp-aec.md) that the word survives the Echo's own sound, and that the Echo does not wake itself.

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
| F2 | follow-up without speech ends | 8 s ± 0.5 s |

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
4. The comparison, with sources and a recommendation.
5. That the default build and default options behave byte for byte as before, and the state machine's tests.

## Other branches

This work is stacked on `t3-hp/wake-word-v2`, because stage 2 and much of the run's state machine are there. It can be merged only after or with that branch.

| Branch | Shared files | Expected conflict |
|---|---|---|
| `t3-hp/wake-word-v2` | `agent/src/voice.rs`, `wake.rs` | small: `claim()` and new tests at the same places |
| `t3-hp/aec-engine` | `voice-input/src/tap.rs`, `input.rs` | none from stages 1 to 4, which leave `voice-input` alone. Stage 5 meets it at the point where the microphone may stay open during playback, so it only touches the agent |
