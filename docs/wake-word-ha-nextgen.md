# A second opinion on the wake word

Home Assistant 2026.12 can check a wake word again before it acts on it. For that the satellite sends the sound of the word itself, together with the command. This page says what OpenDot sends, when it does not, and how that was tested.

**It is off by default and has not run on an Echo.** Everything below was measured with generated microphones, on a computer. The design is part of [wake word v2](wake-word-v2.md).

## What it gives

| | Without it | With it |
|---|---|---|
| "Okay Nabu, turn on the light" in one breath | the first half second of the command is lost | the whole command arrives |
| A false wake word | the run starts | Home Assistant can reject it, and the ring goes dark |
| Two satellites hear the same word | both may answer | Home Assistant picks one |
| Sound that leaves the device | from after the decision | also up to 1.5 s from before it |

The last row is the price. Nothing on the device can check a word as well as a large speech model on a server, but the server has to hear it.

## Switching it on

In Home Assistant: version 2026.12, the preview feature "Next-generation voice" (Settings → System → Labs), and the Voice Support app with its integration. In OpenDot one more option:

```sh
opendot-agent serve … --voice ul9 --wake-word okay_nabu.tflite --wake-audio 1500
```

`--wake-audio MS` is the longest stretch before the decision that may be sent, 100 to 5000 ms. ESPHome uses 1500. It needs `--wake-word` and a `--voice` that can listen for one. On an installed satellite it goes into `/etc/opendot/satellite.args`, `--wake-audio` and `1500` on a line each ([satellite.md](satellite.md)). At the start the agent prints `wake audio: up to 1500 ms before the decision on request`.

Without the option every message is byte for byte what it was. With it, a Home Assistant that does not ask, because it is older or the preview is off, gets the same run as before.

## When audio is kept, and when not

The audio is kept in memory only, and only while **all** of this is true:

- the option is set;
- the client that has the voice asked for the audio in its subscription, on this connection;
- the wake word is switched on;
- the mute gate is open and the detector may listen: no run, no answer, no sound being played.

If any of it ends, what was kept is overwritten with zeros. It is not picked up again later: what is kept after that begins with audio captured after the moment all conditions held again. So the first word after an unmute may be sent with less than 1.5 s before it, and the request states the length it really has.

### Mute

**No sound that the mute gate holds back can reach the kept audio.** The gate releases a sample only some time after its capture (350 ms in the present profile), once the switch has been read as open throughout. The kept audio is filled only with samples that have passed this gate and that the detector was given. It lies in the same memory, under the same lock, as the audio of a run, and each thing that closes the input wipes both together: mute, an unreadable switch, a gap, a clock fault, a stall, a restart.

When a word starts a run, the kept audio and the run are joined in one step under that lock. If a mute comes first there is no run; if it comes after, the audio not yet sent is wiped and the run ends. Audio already sent to Home Assistant cannot be called back.

### The choice in Home Assistant

The device page in Home Assistant now shows a "Wake word" selection: "Okay Nabu" or "No wake word". "No wake word" stops the detector and wipes what was kept. The button still works.

**This choice is not a privacy control.** It is kept in memory, so it survives a reconnection but not a restart of the agent or the device; after that the wake word is on again. The Mute button is the control that counts.

Home Assistant shows the selection only if the device can also make announcements, because only then does it ask for the list of wake words. The same is true for the audio: without `ANNOUNCE` it never asks for it.

## A run with a check

```
 word ends        decision                        verdict
    │   ≈ 480 ms     │  request, ring, response       │
────┴────────────────┴────────────────────────────────┴──────────▶
 kept audio ≤ 1.5 s ─┘ sent at once, then live audio
                       at the pace of speech
```

1. The detector hears the word. The request names the phrase, the length of the audio before the decision in bytes, the probability and the cutoff.
2. The ring shows the listening light, and the agent confirms that before any audio leaves. This is the rule for every run.
3. The client accepts. The kept audio goes out at once, then the live audio at its usual pace. There is no gap and no repeated sample between the two.
4. Home Assistant answers with one of these:

| Answer | What the agent does |
|---|---|
| `WAKE_WORD_END`: accepted | goes on |
| `WAKE_WORD_REJECTED` | stops the microphone, waits for `RUN_END`, goes idle. No error sound or light |
| error `duplicate_wake_up_detected` | the same; another satellite answers |
| neither within 4 s | aborts the run: "no verdict on the wake word" |

Home Assistant itself waits 2 s for its check and then accepts the word without one. So a Voice Support that has stopped does not stop the voice, but it also does not protect from false wake words. In the agent's log that looks like an accepted word, because the protocol does not tell the two apart.

**How long the microphone can be open.** The 2 s are Home Assistant's. The agent's own limits do not rely on them: 10 s for the response, 4 s for the verdict from the start of the audio, 32 s of audio, and a connection that falls more than 1 s behind.

If the client withdraws its wish while kept audio still waits to be sent, the run is cancelled and that audio is wiped.

## Protocol

Behaviour taken from ESPHome 2026.12.2, Home Assistant 2026.12.3 and app-voice-support 0.4.0. No code was copied.

| Message | Field | Content |
|---|---|---|
| Device information, field 17 | bit 7 (128) | `WAKE_WORD_AUDIO`, only with the option |
| 89 subscribe | flags, bit 3 (8) | the client wants the audio |
| 90 request | 6 / 7 / 8 / 9 | id of the word / bytes before the decision / probability / cutoff, both 0 to 1 |
| 92 event | type 13 | `WAKE_WORD_REJECTED` |
| 122 configuration | 1 / 2 / 3 | the word on offer / the active one / at most 1 |
| 123 set configuration | 1 | the active word, or none |

A change of the choice makes Home Assistant unsubscribe and subscribe again on the same connection. A repeated subscription with the same wishes changes nothing; one with different wishes wipes what was kept.

Message 123 is taken only from the client that has the voice or waits for it. A malformed one closes the connection.

### Two channels

`MULTI_CHANNEL_AUDIO` (bit 6) sends a second microphone channel with every piece of audio. **OpenDot does not advertise it.** It has one processed channel today, and sending it twice would double the traffic for nothing. Home Assistant uses the second channel only for a speech engine that wants neither gain control nor noise suppression.

It becomes useful with the [echo canceller](audio-dsp-aec.md) of v1.1, which can give a second, less processed stream. The message has room for it (fields 3 and 10), and the kept audio would need a second ring with the same rules.

## Limits

- The check in Home Assistant is not perfect. Its authors report 151 to 176 of 3,997 similar phrases accepted, and 88.2 to 88.5 % of 3,426 real wake words accepted with a television in the background. A word it rejects by mistake is a missed word.
- With the check agreed, the device could use a lower cutoff, to miss fewer words. That is not done yet; it belongs to the new model.
- Voice Support knows "Okay Nabu", "Hey Jarvis" and "Hey Mycroft". For another phrase Home Assistant does not ask for the audio.
- A word right after an answer or an unmute has less audio before it, and the check may then fail.
- A word that the device does not hear is never checked. The stock detector hears a command in one breath less well than the word alone ([below](#against-home-assistant)).

## Tests

The rules above are tested at each layer, on a computer:

| Where | What |
|---|---|
| `voice-input` | the kept audio never goes beyond its limit, joins a run without a gap at any fill level, and is wiped by each reason that closes the input |
| `agent/src/wake.rs`, with the real detector | word and command arrive in one piece for four block sizes; seven kinds of interruption leave nothing from before them |
| `agent/src/voice.rs` | the exact bytes of every message; each answer and each missing one; 400 random sequences of 120 events (subscription, mute, wake word, button, answers, choices) never send the word to a client that has not asked, nor anything while mute is on; random bytes as events and choices |
| `agent/src/voice_input/satellite.rs` | the whole path of the satellite, from microphones to messages, sample by sample |

### Against Home Assistant

`sh tools/ha-core-check.sh AGENT wake-audio:stepped MODEL RECORDINGS` runs the agent and an unchanged Home Assistant 2026.12.2 in one container without a network. The microphone is simulated and the detector is the real one. The verifier is a script that speaks the protocol of app-voice-support 0.4.0 and answers as the check tells it. **It is not the real app, so this shows that the exchange works, not how good the second opinion is.** The recordings come from `tools/wake-word-recordings.py`. `wake-audio` does the same with a running clock. On 26 December 2026 both passed, 274 checks each:

| Case | What Home Assistant and the verifier got |
|---|---|
| no verifier, or the feature is switched off | Home Assistant does not ask; the run says nothing about the word and carries nothing from before the decision |
| confirmed, six times without and once with a pause before the command | up to 1500 ms from before the decision (at most one block of 20 ms less), one unbroken stretch of microphone 0; speech recognition gets the command from its first sample |
| rejected | the run ends at once, speech recognition is not called, nothing is played, no problem is reported |
| no answer | speech recognition starts 2 to 3 s after the decision, with what follows the decision |
| Mute pressed right after the word | no audio captured after the press reaches the verifier, and none at all reaches speech recognition |
| the word while muted, then again 0.4 s after the release | the first starts nothing; the second comes with less than the full 1.5 s, and nothing in it is from before the microphone opened again |
| "No wake word" chosen in Home Assistant, then back | the word starts nothing, three times; then it works again |

The first sound for speech recognition came 10 ms (9–20) after the decision in five confirmed runs on a computer. The audio sent for the check reached 121 ms (93–147) past the end of the word. A verdict corrects that; without one Home Assistant skips all of it, and that much of a command in one breath is lost, instead of the 475 ms (446–504) without the option.

Two limits of the stock detector showed up, neither of them new:

- it does not hear a word that ends within a second of the microphone opening;
- **it hears a command in one breath less well than the word alone.** With the clean synthetic voice `slt` it found 1 of 6 words that were followed by the command at once, and 6 of 6 with 100 ms between them; with another voice (Piper `alba`) 0 of 6 up to 150 ms and 6 of 6 only from 300 ms. The second opinion cannot help with a word that the device never heard. The check therefore leaves 100 ms after the word, and the [new detector](wake-word-v2.md) is trained and measured with commands that follow at once.
