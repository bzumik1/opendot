# A second opinion on the wake word

Home Assistant 2026.12 can check a wake word again before it acts on it. For that the satellite sends the sound of the word itself, together with the command. This page says what OpenDot sends, when it does not, and how that was tested.

**It is off by default and has not run on an Echo.** Everything below was measured with generated microphones, on a computer. The design is part of [wake word v2](wake-word-v2.md).

## What it gives

| | Without it | With it |
|---|---|---|
| "Okay Nabu, turn on the light" in one breath | the first half second of the command is lost | in the usual setting the start of the command is sent too. How much of it speech recognition gets depends on where the check finds the end of the word |
| A false wake word | the run starts | Home Assistant can reject it, and the ring goes dark. It can also be wrong, or give no verdict in time |
| Two satellites hear the same word | both may answer | Home Assistant picks one |
| Sound that leaves the device | from after the decision | also from before it: 1.5 s in the usual setting, up to 5 s if it is set so |

The last row is the price: a larger model on a server can only check what it hears. How much better it is than a check on the device has not been measured here.

## Switching it on

In Home Assistant: version 2026.12, the preview feature "Next-generation voice" (Settings → System → Labs), and the Voice Support app with its integration. In OpenDot one more option:

```sh
opendot-agent serve … --voice ul9 --wake-word okay_nabu.tflite --wake-audio 1500
```

`--wake-audio MS` is the longest stretch before the decision that may be sent, 100 to 5000 ms. ESPHome uses 1500. The decision comes about 480 ms after the end of the word, so a value below that cannot bring back the start of a command in one breath, and one below about 1400 does not hold the whole word. With 5000 five seconds of whatever was said before the word go to Home Assistant, also for a false wake word. It needs `--wake-word` and a `--voice` that can listen for one. On an installed satellite it goes into `/etc/opendot/satellite.args`, `--wake-audio` and `1500` on a line each ([satellite.md](satellite.md)). At the start the agent prints `wake audio: up to 1500 ms before the decision on request`.

Without the option every message of a run is byte for byte what it was. Two things are new for everyone: a client that unsubscribes during an answered run has 500 ms to subscribe again, and then [the run goes on](#a-subscription-that-comes-back); if it does not, it gets the stop for the run, if the connection still takes it. With the option, a Home Assistant that does not ask, because it is older or the preview is off, gets the same run as before; the request names the phrase, as it always did, and nothing else about the word.

On an installed satellite the option also needs the ring that shows that the microphone is open. Without one the agent offers nothing of this and says `wake audio: off, there is no ring to show it`; the wake word itself works as without the option.

## When audio is kept, and when not

The audio is kept in memory only, and only while **all** of this is true:

- the option is set;
- the client that has the voice asked for the audio in its subscription, on this connection, no other client waits for the voice, and the agent does not wait for the end of a pipeline from a [lost connection](voice-satellite.md);
- the wake word is switched on;
- on a satellite, the ring works;
- the mute gate is open and the detector may listen: no run, no answer, no sound being played.

If any of it ends, also for a moment, what was kept is overwritten with zeros, in the same step that ends the permission and before another command is handled. That does not wait for the next piece of sound from the microphone. The one exception is what a running command still has to send while it waits for its client, [below](#a-subscription-that-comes-back). One thing is noticed only with that next piece, some 20 ms later: that the loudspeaker began to play. Nothing can be sent in between, because a run checks the same conditions. It is not picked up again later: what is kept after that begins with audio captured after the moment all conditions held again. So the first word after an unmute may be sent with less than 1.5 s before it, and the request states the length it really has.

This covers the kept audio and the audio of a run that waits to be sent, because only those can reach a message. It is not a wipe of the whole process: the detector holds its last 30 ms of sound until it is reset, a piece of sound that is discarded may leave a copy in freed memory, and what was handed to the connection is on its way. None of the first two has a way into a message.

### A subscription that comes back

Home Assistant may unsubscribe the satellite and subscribe it again while a run is going on. It does so when a run starts and the Voice Support app cannot be reached, and the new subscription then leaves out the request for the audio ([upstream.md](upstream.md)). The pipeline of that run goes on in Home Assistant and still takes its audio.

So an unsubscription of a run that Home Assistant has accepted does not end it at once. The agent waits 500 ms. While it waits:

- **nothing captured leaves the device** and no new run starts;
- what the microphone hears for the running command stays in memory, in the same limited buffer as always;
- an answer that already plays goes on;
- Mute, the button, `stop`, an error from Home Assistant and every time limit of the run work as before. After a press of Mute nothing captured is sent, also when the subscription comes back.

If the same connection subscribes again with API audio in time, the run goes on where it stopped, with no sample lost or sent twice and no second request. **The audio from before the decision that had not yet left is sent then, also if the new subscription does not ask for it.** Home Assistant asked for it when the run began and counts on the announced length to find the command. This is the only audio sent without a standing request: the next run carries audio from before its decision only if the new subscription asks for it.

If the time runs out, the connection is lost, the subscription comes back without API audio or another client subscribes, the run ends as after any unsubscription and what was not sent is wiped.

Home Assistant also unsubscribes and subscribes again when Voice support is switched off during a run, and the agent cannot tell the two apart. **So a run that is going on when you switch it off is finished:** what you say still reaches Home Assistant and speech recognition. The next word is an ordinary one. This includes what the run still had to send from before the word: if you switch Voice support off in the first moment of a run, that audio may still leave after the switch.

500 ms is long enough for two messages that Home Assistant sends together, also when a lost TCP segment has to be sent again, which Linux does after about 200 ms at the earliest. It is half of the 1 s of sound that the capture queue holds and that a connection may fall behind. The time counts towards that 1 s: a run that was already more than half a second behind can end right after the subscription came back, with "the connection is too slow" in the log.

### Mute

**No sound that the mute gate holds back can reach the kept audio.** The gate releases a sample only some time after its capture (350 ms in the present profile), once the switch has been read as open throughout. The kept audio is filled only with samples that have passed this gate and that the detector was given. It lies in the same memory, under the same lock, as the audio of a run, and each thing that closes the input wipes both together: mute, an unreadable switch, a gap, a clock fault, a stall, a restart.

When a word starts a run, the kept audio and the run are joined in one step under that lock. If a mute comes first there is no run; if it comes after, the audio not yet sent is wiped and the run ends. Audio that was already handed to the connection cannot be called back: at the start of a run that can be all of the kept audio, and it may still be on its way when the mute is pressed.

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
| `WAKE_WORD_END`: accepted | goes on. This is the only event that counts; the start of speech recognition does not |
| `WAKE_WORD_REJECTED` | stops the microphone, waits for `RUN_END`, goes idle. No error sound or light |
| error `duplicate_wake_up_detected` | the same; another satellite answers |
| neither within 4 s | aborts the run: "no verdict on the wake word". An answer that comes later changes nothing |

Home Assistant itself waits 2 s for its check and then accepts the word without one. So a Voice Support that has stopped does not protect from false wake words. In the agent's log that looks like an accepted word, because the protocol does not tell the two apart. It can also delay or cut the command that runs at that moment; later words work again ([measured](#against-the-real-app)).

**How long the microphone can be open.** The 2 s are Home Assistant's. The agent's own limits do not rely on them:

| Limit | Value |
|---|---|
| response to the request | 10 s; no audio is sent before it |
| verdict | 4 s from the start of the audio, or from the moment the ring confirms the light if that is later |
| sending audio | 32 s by the clock, and at most 937 pieces of 32 ms (29.98 s). The audio from before the decision counts. The waits for the response before it and for `RUN_END` after it have their own limits |
| connection that falls behind | 1 s, plus half the length of what was sent at once: the audio from before the decision and what was recorded until the response came and the ring confirmed the light, whichever was later. About 1.7 s if both came quickly |
| client that hangs | a ping unanswered for 1 s |

So a client that answers the first ping and then hangs can have three things waiting in front of it when the agent gives up: the audio from before the decision, what was recorded until its response came and the ring confirmed the light (at most 1 s), and up to about 1.5 s of live audio after that.

**What ends a run early.** As long as one byte from before the decision waits to be sent, the run is cancelled and that audio is wiped if the client withdraws its wish, stops taking audio over the connection or switches the wake word off, if another client asks for the voice, or if the ring is lost. The one exception is a client that unsubscribes and [subscribes again](#a-subscription-that-comes-back) during the run: the run then sends that audio even if the new subscription no longer asks for it. Once all of it was sent the run is an ordinary one and goes on by the ordinary rules. If the client unsubscribes during the audio and does not [subscribe again in time](#a-subscription-that-comes-back), the agent also sends it the stop, so that Home Assistant ends the pipeline. The stop may not arrive if the connection is being taken down. If the client unsubscribes before it answered the request, the agent closes the connection: the late answer could not be told from the answer to the next request.

**After a run that an unsubscription ended** the old pipeline may still run, and its events carry no number. So a client that subscribes again gets no new run before the `RUN_END` of the old one. Everything else that still comes from the old one is ignored. If the end does not come within 2 s of the new subscription, or within 60 s if its `RUN_START` was seen, the agent closes the connection. The clock runs only while the client is subscribed, and each connection has its own wait, so another client is not held up by it. An answer or announcement that the unsubscription cut off is reported as not played (message 120) once, after the client has subscribed again and the old run has ended.

**After a new connection** the agent can wait only 2 s, because a client may never send the old end. Events of the old pipeline that come later than that can still end or change the next run. This is a [known limit](voice-satellite.md#connection-loss) of the protocol, with or without the option.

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

A change of the choice makes Home Assistant unsubscribe and subscribe again on the same connection. A repeated subscription with the same wishes changes nothing; one with different wishes wipes what was kept, also what a run has not sent yet. An unsubscription followed by a subscription [during a run](#a-subscription-that-comes-back) does not end the run.

Message 123 is taken only from the client that has the voice or waits for it. A malformed one closes the connection. Without the option the message is not read at all, and the new subscription flag changes nothing.

The events carry no number of the run they belong to. The agent takes them for the current run and relies on their order, as ESPHome does: a new run waits for the end of the previous one.

### Two channels

`MULTI_CHANNEL_AUDIO` (bit 6) sends a second microphone channel with every piece of audio. **OpenDot does not advertise it.** It has one processed channel today, and sending it twice would double the traffic for nothing. Home Assistant uses the second channel only for a speech engine that wants neither gain control nor noise suppression.

It becomes useful with the [echo canceller](audio-dsp-aec.md) of v1.1, which can give a second, less processed stream. The message has room for it (fields 3 and 10), and the kept audio would need a second ring with the same rules.

## A lower cutoff while the word is checked

A model trained for it can have two cutoffs: the normal one, and a lower one that misses fewer words but is wrong more often. The agent uses the lower one only while **all** of this holds:

- the subscribed Home Assistant has asked for the audio of the wake word, so it will check the word;
- at least 1.4 s (22,400 samples) of kept audio lies before the block that is being heard, without a gap. `--wake-audio` therefore has to cover that and one block. The microphones of the UL9 board give blocks of 320 samples, so there it is 1420 ms; with less, the lower cutoff is never used;
- no timer rings.

A word between the two cutoffs is *unsure*. It starts a run only together with its audio. If the conditions end between hearing it and starting the run, the agent refuses it and says so in the log (`it needs a second opinion and there is none`). That holds for a timer up to the last moment: the run is opened while the timers stand still, and a timer that began to ring since the word was heard, even one that has already stopped, refuses it. An unsure word never silences a timer. The agent is careful here and refuses more than it has to: a change of a timer that makes no sound can refuse an unsure word too. If the subscription changed in that moment, the log says that the decision is outdated instead.

Whether a word is unsure is decided by its score and not by the cutoff in use. A word that also passes the normal cutoff behaves as before, although the message to Home Assistant names the lower one, which was in force.

Home Assistant starts speech recognition when the check gives no answer within two seconds. An unsure word then goes through without a second opinion. So the lower cutoff costs more false starts whenever the verifier is broken but still announced.

**The normal cutoff is the default, and a model has to meet every limit with it alone.** Home Assistant 2026.12 calls its check a beta, so a good result with the check never makes up for a failure without it. Which cutoff applies when the check is missing:

| Case | Cutoff | What is shown |
|---|---|---|
| Home Assistant older than 2026.12 | normal, because it never asks for the audio | unit tests with the subscription flags of older versions; not run against a real older Home Assistant |
| Voice Support is not installed, or its switch is off | normal, because Home Assistant does not ask | unit tests, and Home Assistant 2026.12.2 with the stock model and a stand-in for the app; not with the app itself |
| Voice Support is switched off during a connection | normal from the new subscription on | unit tests |
| Voice Support has stopped or is too slow, but Home Assistant still announces it | **lower**: Home Assistant accepts the word after 2 s, and unsure words go through unchecked | the exchange of messages only |
| Voice Support still downloads its larger model | **lower**: the app checks with its smaller model alone, and by its own numbers accepts fewer real words, 69 instead of 91 % | read in the code of the app, not tried |

**This is a gap for the last two rows.** A possible remedy, neither built nor decided: each connection starts with the normal cutoff, the lower one is allowed only after an answer that came clearly before the 2 s, and one late or missing answer ends that. The message itself does not tell a real approval from one by timeout, only its time does. Until the gap is closed, no build should carry a lower cutoff. None of the published ones does.

## Limits

- The check in Home Assistant is not perfect. Its authors [report](https://github.com/OHF-Voice/app-voice-support/blob/0.4.0/voice_support/wake.yaml#L65-L71) 151 to 176 of 3,997 similar phrases accepted. Of 3,426 real wake words, each tried with two settings, 88.2 to 88.5 % were accepted with a television in the background; the two settings differed in ten of them. A word it rejects by mistake is a missed word.
- It may put the end of the word too late or too early, and then speech recognition loses the start of the command or gets a piece of the word.
- The lower cutoff above needs a model that has one. The published models have none, so for them nothing changes.
- Moving Home Assistant's switch while a request waits for its answer costs a reconnection of a few seconds.
- Voice Support knows "Okay Nabu", "Hey Jarvis" and "Hey Mycroft". For another phrase Home Assistant does not ask for the audio.
- A word right after an answer or an unmute has less audio before it, and the check may then fail.
- A word that the device does not hear is never checked. The stock detector hears a command in one breath less well than the word alone ([below](#against-home-assistant)).

## Tests

The rules above are tested at each layer, on a computer:

| Where | What |
|---|---|
| `voice-input` | the kept audio never goes beyond its limit, joins a run without a gap at any fill level, and is wiped by each reason that closes the input. The memory it lay in holds zeros afterwards |
| `agent/src/wake.rs`, with the real detector | word and command arrive in one piece for four block sizes; nine kinds of interruption leave nothing from before them; eight ways to lose the permission, some only for a moment, wipe it although no further sound comes, and stop a piece of sound that is just being heard |
| `agent/src/voice.rs` | the exact bytes of every message; each answer, each missing one and each late one; each way to withdraw the wish, after every number of sent pieces and for lengths around the size of a piece; 400 random sequences of 120 events (subscription, mute, wake word, button, answers, choices) never send the word to a client that has not asked, nor anything while mute is on; random bytes as events and choices |
| `agent/src/voice_input/satellite.rs` | the whole path of the satellite, from microphones to messages, sample by sample |

Single lines of this code were also changed or removed on purpose, to see whether a test notices. In the kept audio itself, the first row above, two changes stay unnoticed, and neither lets sound out: setting the write position back after a wipe, because in an empty buffer the position does not matter, and overwriting the queue of a run before it is dropped, because no safe Rust code can read what was dropped. The second is a precaution without a test.

### Against Home Assistant

`sh tools/ha-core-check.sh AGENT wake-audio:stepped MODEL RECORDINGS` runs the agent and an unchanged Home Assistant 2026.12.2 in one container without a network. The microphone is simulated and the detector is the real one. The verifier is a script that speaks the protocol of app-voice-support 0.4.0 and answers as the check tells it. **It is not the real app, so this shows that the exchange works, not how good the second opinion is.** The recordings come from `tools/wake-word-recordings.py`. `wake-audio` does the same with a running clock. On 27 December 2026 both passed, with 329 checks each (a word that the detector misses is said again, which adds some):

| Case | What Home Assistant and the verifier got |
|---|---|
| no verifier, or the feature is switched off | Home Assistant does not ask; the run names the phrase, as always, but no id, length, probability or cutoff, and carries nothing from before the decision |
| confirmed, six times without and once with a pause before the command | up to 1500 ms from before the decision (at most one block of 20 ms less), one unbroken stretch of microphone 0; speech recognition gets the command from its first sample. The script puts the end of the word 250 ms before the decision, and the recording has at least 100 ms of silence after the word, so this does not show where the real check would cut |
| rejected | the run ends at once, speech recognition is not called, nothing is played, no problem is reported |
| no answer | speech recognition starts 2 to 3 s after the decision, with what follows the decision |
| Mute pressed right after the word | no audio captured after the press reaches the verifier, and none at all reaches speech recognition |
| the word while muted, then again 0.4 s after the release | the first starts nothing; the second comes with less than the full 1.5 s, and nothing in it is from before the microphone opened again |
| Voice support switched off during the audio | the run is kept through [the new subscription](#a-subscription-that-comes-back) and finished, speech recognition gets what follows the decision, the next word is an ordinary run |
| Voice Support switched off before Home Assistant answered the request | the connection is closed and comes back. The agent sent no audio in that run, and neither the verifier nor speech recognition got any, also not later, after the next word. Home Assistant can have started its pipeline by then; it stops it, and at most calls speech recognition with an empty stream. The next word is an ordinary run |
| "No wake word" chosen in Home Assistant, then back | the word starts nothing, three times; then it works again |

The first sound for speech recognition came 11 ms (10–20) after the decision in five confirmed runs on a computer. The audio sent for the check reached 123 ms (110–151) past the end of the word. A verdict corrects that; without one Home Assistant skips all of it, and that much of a command in one breath is lost, instead of the 476 ms (467–504) without the option.

Two limits of the stock detector showed up, neither of them new:

- it does not hear a word that ends within a second of the microphone opening;
- **it hears a command in one breath less well than the word alone.** With the clean synthetic voice `slt` it found 1 of 6 words that were followed by the command at once, and 6 of 6 with 100 ms between them; with another voice (Piper `alba`) 0 of 6 up to 150 ms and 6 of 6 only from 300 ms. `alba` was only a test input of this measurement; it is on the list of [rejected sources](wake-word-training.md#rejected-sources), and its sound is not in the repository. The second opinion cannot help with a word that the device never heard. The check therefore leaves 100 ms after the word, and the [new detector](wake-word-v2.md) is trained and measured with commands that follow at once.

### Against the real app

`sh tools/ha-core-check.sh AGENT wake-audio-app:stepped MODEL RECORDINGS APP_DATA` runs the same agent and Home Assistant with the real Voice Support app 0.4.0 in a second container. `wake-audio-app` does it with a running clock. `APP_DATA` is a data folder of the app that holds its speech model in `models/`. `tools/ha-core-wake-audio-app.sh` runs the containers.

| Part | Version |
|---|---|
| Home Assistant | `ghcr.io/home-assistant/home-assistant:2026.12.2@sha256:03c0f60f78b6957be16883a996aca11ba3b8bb9cdde4110e6f926a85cdcb2c6d` |
| Voice Support app 0.4.0 | `ghcr.io/ohf-voice/app-voice-support-standalone@sha256:580767dfa9bcc0c7d39a56f5a31416cf4ca9022362fb88cc2a0f2bb71c930381`, with its default settings |

**Real:** the agent, the detector, Home Assistant, its Voice Support integration, the app and its speech model. **Simulated:** the microphones, the ring, the loudspeaker, the Mute button, and the speech-to-text, conversation and text-to-speech engines. The words are synthetic speech. This shows behaviour and timing, **not how well anything is recognised**.

A third container without a network holds a loopback that the app and Home Assistant share. No port is published and neither has a way out. The check asks the script around it to stop or continue the app. A hung app is one stopped with `SIGSTOP`, because this rootless Docker cannot pause. A gone app is a killed container. The check reads what Home Assistant sent to the app and what came back by wrapping functions of Home Assistant's client in the test process.

`HA_APP_CASES=a,e1` runs some of the cases, `HA_APP_REFRESH=1` waits for Home Assistant to notice a restarted app, `HA_APP_WRITABLE=1` gives the app an empty, writable data folder, and `APP_IMAGE` selects another app.

The check expects the targets of stage 2 of the [streaming plan](ha-streaming.md): the command always reaches speech recognition, at most 3 s late, and a rejected word closes the microphone within 100 ms and turns the ring dark within 200 ms. Three of these expectations fail because of how Home Assistant 2026.12.2 behaves. The check names them, measures them and prints `KNOWN LIMIT`. Any other failure makes it exit with 1, and it says when one of the three no longer fails, so that it can be taken off the list.

#### Results

From a full stepped run on 27 December 2026, which passed with 892 checks and the three known limits. Times are counted from the detector's decision. "Lost" is command missing at its start. The recording has 100 ms of silence between the word and the command, so speech recognition can start that long after the word and lose nothing. Without an app the first audio reaches speech recognition after 415 ms, the stream ends after 2716 ms and 427 ms of a command in one breath are lost.

| Case | Result |
|---|---|
| The app was never set up, or the preview is off | **Pass.** Home Assistant does not ask for the audio. An ordinary run |
| "Okay Nabu" and a command in one breath, 5 times | **Pass.** First audio after 371 ms (364–374), which is when the app answers. Nothing of the command lost. Speech recognition starts 2 ms after the true end of the word (−15 to 7), so at most 15 ms of the word are left in. The stream ends after 3048 ms (2952–3080) |
| The same with a pause before the command, twice | **Pass.** 364 ms, nothing lost. The stream ends after 3483 ms |
| A rejected word, "okay nana" and a command, 3 times | **Pass.** `run-start`, `wake_word-rejected`, `run-end`. Speech recognition is not called, nothing is played, no problem is reported, the next word works. The verdict takes 339 ms (331–340). From the rejection at the agent the microphone is closed after 0 ms and the ring is dark after 1 ms at most |
| Mute right after the word, and during the command | **Pass.** The newest sample the app got was captured 362 ms and 371 ms before the press. Speech recognition is not called. The next word works |
| App hung before the word, 3 times | **Pass.** Home Assistant gives up after 1 s and subscribes again; the agent keeps the run. First audio after 1003 to 1004 ms, 33 to 35 ms lost, the whole end. The stream ends after 2599 to 2635 ms |
| App hung before its verdict | **Known limit: too late.** The whole command, first audio after 2005 ms, 51 ms lost. The stream ends only after 15.0 s |
| App hung after its verdict | **Known limit: too late.** The whole command, but the stream ends after 14.9 s |
| App gone before the word | **Pass.** The connection is refused, Home Assistant subscribes again and the agent keeps the run. First audio after 43 ms, 27 ms lost, the whole end. The stream ends after 2663 ms |
| App gone before its verdict | **Pass.** First audio after 106 ms, 35 ms lost, the whole end. The stream ends after 2763 ms |
| App gone after its verdict | **Known limit.** The stream ends 396 ms after the decision, with 1083 ms of the command missing |
| First word while the app starts | **Pass.** The app listens 0.6 to 0.9 s after its start and is ready about 0.5 s later. A word decided in between is accepted after 52 to 77 ms, before the second opinion is loaded. First audio after 54 to 84 ms, nothing lost. The ranges are from all runs of this case that hit that moment |

A run with a running clock of the two cases with the app away before the word passed too: with a hung app the first audio came after 1004 to 1005 ms with 23 to 52 ms lost, with a gone app after 12 ms with 17 ms lost, and the whole end both times.

**The same check again on the code that is on the branch now**, with the follow-up without a wake word merged in: the full stepped run and the two cases with a running clock, on 28 December 2026. Every case went as in the table, with the same three known limits. Accepted words: first audio after 365 ms (364–374). Rejected: verdict after 336 ms (333–337). App hung before the word: 1003 to 1004 ms, up to 51 ms lost. App gone before the word: 17 and 47 ms, 36 and 5 ms lost. The stepped run ended with one failed expectation, and that was the check's fault: it also wanted a kept run from the control case, in which the check itself prevents the new subscription. The expectation was corrected and the two cases it concerns, e1 and x, passed when they ran again.

Before the agent kept its run, two full stepped runs and one with a running clock failed 11 expectations each: the three known limits, the change of the subscription during the run (which the check now only reports), and the command in the cases with the app hung or gone before the word. It was cancelled after about 1 s of audio, or speech recognition got nothing of it. The other times were close to those above.

Two other full runs with a running clock, also from before the change, went differently in places:

- **The app rejected a real "Okay Nabu"** in one, the one said after the three "okay nana" (its reason: `prefix`). The command was not run.
- In the same run, with the app gone after its verdict, speech recognition got less than 0.4 s of audio. The app had put the end of the word late, and its run stopped 0.1 s after that point.
- **In the other, the app accepted one of the three "okay nana".** Also, the agent's simulated capture ran up to 105 ms late during the first command, the agent closed the input, and that command never reached speech recognition. Why the capture was late was not found.

The app puts the end of a word late now and then: in 7 of 136 confirmed words of the six full runs it was 0.3 to 0.4 s later than usual. Then 0.2 to 0.3 s of a command in one breath can be lost.

A word after the app is back:

- **If a word found the app hung or gone,** Home Assistant runs the next words as ordinary ones, also when the app is back. It looks for the app again every 5 minutes, or when the integration is reloaded. In a run that waited for it, Home Assistant noticed the app 225 s after it was ready.
- **If the app hung or went in the middle of a run,** before or after its verdict, the next word is checked again without a reload.

#### Why three expectations fail

- **A hung app in the middle of a run** (two of them, before and after its verdict). While the app's run listens, Home Assistant runs no voice activity detector of its own. Only its limit of 15 s ends the command.
- **A gone app after its verdict.** Home Assistant ends the command where the app's run ends. Its source says so on purpose.

A word that finds the app hung or gone passes only because the agent keeps its run. Home Assistant sees at the start of the run that the app is away and [subscribes the satellite again](upstream.md) without the audio, during that run. ESPHome firmware ends a run on unsubscribing, and so did the agent ([what it does now](#a-subscription-that-comes-back)). In a control the check holds the new subscription back until the run is over, and the same command arrives whole.

#### Memory and storage

The app's two processes hold about 0.4 GB of resident memory: 290 MB in Python, with a peak of 400 MB, and 95 to 100 MB in the decoder. The memory of the whole container could not be read here.

The app has one setting that keeps wake word audio: "Keep wake word audio", a debugging switch on the app's own page. **It is off by default.** That page is served only with `--ui-port`, which the image does not set. When on, it keeps up to 500 recordings in `wake_debug/recordings/` of the data folder. With the default settings and an empty, writable data folder beside the models, a run with confirmed words and a gone app left no file in `/data` or `/tmp`.

#### Limits of this check

- A few phrases of one synthetic voice, without noise, distance or an echo. It says nothing about how often the app is right.
- The same recording is judged differently from run to run, because the simulated microphone adds noise. In two runs the app accepted one of the three "okay nana".
- The detector missed 1 of 43 words; the check says such a word again.
- A hung app is a stopped process: the computer under it still takes connections. A gone app refuses them at once. A computer that vanishes from the network is not tested.
- The times are those of a computer without a network in between. The ring and Mute are simulated, and the rejection times are between two lines of the agent's log.
