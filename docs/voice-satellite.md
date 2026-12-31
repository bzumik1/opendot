# Voice satellite over the ESPHome native API

`opendot-agent serve --voice synthetic` makes the agent an Assist satellite for Home Assistant's ESPHome integration: it asks for a voice run, streams 16 kHz mono PCM through the encrypted API connection, follows the events and ends the run. This is the protocol half of the roadmap step in #21. **The audio is generated; the agent opens no microphone, speaker or other audio device**, and the feature is off unless the option is given.

```sh
opendot-agent serve --encryption-key-file PATH --voice synthetic
```

`synthetic` is the only accepted value in the default build; the feature `simulated-voice-input` adds a simulated microphone pipeline ([voice-input.md](voice-input.md)), and `simulated-peripherals` simulated buttons, mute switch, LED ring and output volume ([voice-peripherals.md](voice-peripherals.md)). Without `--encryption-key-file` the agent refuses to start, also on loopback, so audio never travels in plaintext. Without `--voice` the agent behaves as before: no voice feature in `DeviceInfoResponse`, voice messages ignored, and the same read loop as without this change.

## Manual trigger

Commands are lines on the agent's stdin; answers go to stderr.

| Command | Effect |
|---|---|
| `start [FRAMES]` | starts a run of 1–937 frames of 32 ms (default 94, about 3 s) |
| `stop` | aborts the active run |
| `mute on`, `mute off`, `mute unknown` | sets the mute state; everything but `off` also aborts the active run |
| `status` | prints mute state, client, run number and phase, frames sent |
| `timers`, `dismiss` | with `--timers`: prints the timers, silences the finished ones; `stop` silences them too ([timers-alarms.md](timers-alarms.md#dismissal)) |

- The mute state is `unknown` at start, and `unknown` counts as muted: `start` is refused until someone says `mute off`. A restart therefore never comes back unmuted.
- `start` is also refused without a subscribed client and while a run is active or draining.
- At the end of stdin (or a line of 64 bytes or more without a newline) the console closes, the run is aborted and the mute state becomes `unknown`; the API server goes on. With stdin on `/dev/null`, as under an init service, no run can ever start.
- There is no Home Assistant entity for start or mute, so nobody can unmute the device over the network.

## Protocol

Checked on 2026-12-19 against the message descriptors and client code of aioesphomeapi 46.35.1 (pinned in CI) and 46.30.0 (pinned by Home Assistant 2026.12.2), Home Assistant 2026.12.2 `assist_satellite.py` and ESPHome 2026.12.1 `voice_assistant.cpp`. The voice messages, their enums and `subscribe_voice_assistant` are identical in the two aioesphomeapi versions.

| Message | Number | Direction | Use |
|---|---|---|---|
| `PingRequest` / `PingResponse` | 7 / 8 | both | while audio is sent: is the client still taking it? |
| `SubscribeVoiceAssistantRequest` | 89 | from the client | the client takes voice runs, or stops taking them |
| `VoiceAssistantRequest` | 90 | to the client | `start` true with flag `USE_VAD`, the wake word phrase if one started the run ([wake-word.md](wake-word.md), only in the simulated input's build), volume multiplier 1, with `--wake-audio` four more fields about the wake word; or empty (`start` false) to abort |
| `VoiceAssistantResponse` | 91 | from the client | port 0: send audio over the API; `error`: refused |
| `VoiceAssistantEventResponse` | 92 | from the client | pipeline events; with an output also the `url` of `RUN_START` and `tts_start_streaming` of `INTENT_PROGRESS` ([the early answer](#the-end-of-a-spoken-answer)) |
| `VoiceAssistantAudio` | 106 | to the client | 1024 bytes: 512 samples, 16-bit little-endian; `end` true after the last frame |
| `VoiceAssistantTimerEventResponse` | 115 | from the client | a timer started, changed, was cancelled or finished; only with `--timers` ([timers-alarms.md](timers-alarms.md#protocol)) |
| `VoiceAssistantAnnounceFinished` | 120 | to the client | the spoken answer or the announcement is over; `success` is true only if it was played to its end |
| `VoiceAssistantAnnounceRequest` | 119 | from the client | an announcement, only with an output |
| `VoiceAssistantConfigurationRequest` / `Response` | 121 / 122 | both | answered empty: no wake words to choose from. With `--wake-audio` the wake word and whether it is on |
| `VoiceAssistantSetConfiguration` | 123 | from the client | switches the wake word on or off, only with `--wake-audio` ([wake-word-ha-nextgen.md](wake-word-ha-nextgen.md#protocol)) |

`DeviceInfoResponse` field 17 advertises `VOICE_ASSISTANT` (1) and `API_AUDIO` (4) only. With the software output of [announcements.md](announcements.md#the-voice-satellite) it also advertises `ANNOUNCE` (16), with `--timers` `TIMERS` (8), and with `--wake-audio` `WAKE_WORD_AUDIO` (128). `START_CONVERSATION` (32) is advertised only with `--follow-up` ([follow-up conversation](#follow-up-conversation)). `SPEAKER` (2) is advertised only on a connection that takes [answers over the connection](announcements.md#answers-over-the-connection), because of `--answer-way connection` or the [choice of the agent](announcements.md#which-way-an-answer-takes); without it `VoiceAssistantAudio` from the client is ignored. Announcements without that output and timer messages without `--timers` are ignored too.

**Subscribe flag.** `api.proto` names 1 as the API audio flag of message 89, while aioesphomeapi sends 4. The agent takes either. A subscription with neither flag would need UDP audio and is ignored.

## A run

`start` → *requested* → (response, port 0) → *streaming* → *awaiting the end* → (`RUN_END`) → *idle*. An aborted run goes through *aborting* (the stop is handed over in the same step) and *draining*.

- Frames are paced at one per 32 ms, read from the source one at a time.
- An empty source sends `end` true, which aioesphomeapi reports as a stop without abort, so the pipeline finishes with the audio it has.
- `STT_VAD_END`, `STT_END`, `INTENT_START`, `TTS_START` and `INTENT_PROGRESS` with `tts_start_streaming` = `1` stop the audio. The run then waits for `RUN_END`. Other `INTENT_PROGRESS` events are ignored. A standalone `TTS_END` cannot stop the microphone stream.
- `ERROR`, a UDP port in the response, no response within 10 s, no `RUN_END` within 180 s after the agent stops the audio ([longer while an early answer lasts](#the-end-of-a-spoken-answer)), more than 32 s of streaming, a connection more than 1 s behind (a run that begins with [audio from before the decision](wake-word-ha-nextgen.md) gets half the length of everything it sends at once more), or a ping unanswered for 1 s abort the run.
- After an abort the agent sends a `PingRequest` behind the stop. If a voice ping was already outstanding, the agent consumes its response first and sends a fresh ping. A response to the earlier ping cannot acknowledge the stop. Until the client answers the fresh ping or ends the run, the run stays *draining* and `start` is refused: the stop may still be on its way through a network that stands still. From the answer on it waits up to 2 s for `RUN_END`, as ESPHome does, so the end of the old run does not end a new one. If `RUN_START` of the cancelled run has been seen by then, its pipeline is known to be started and its end will come, so the run goes on to *retiring*: it still shows as *draining*, `start` is still refused, and the agent waits up to 60 s more for `RUN_END`, which ends the run as usual. Without it the agent closes the connection, which frees the voice. If neither `RUN_START` nor `RUN_END` has been seen when the 2 s are over, the client has accepted the run (a refusal ends it at once, and `RUN_END` before the response too) but the agent cannot tell a pipeline that never started from one that has not reported yet, as with a client whose events lag behind the response. Events carry no run number, so a late `RUN_END` of the cancelled pipeline would end the next command. The agent therefore does not go back to *idle* on this connection: it closes it after the 2 s, with no wait for the 60 s, which frees the voice, and `start` is refused until the client has subscribed again. Home Assistant reconnects by itself. Core can forward old pipeline events to the replacement connection (see below). A client that reports no event at all of a stopped run costs one reconnection per stop.
- If the client does not answer within 90 s after an abort, or within 10 s when another client wants the voice, the agent closes the connection. A run therefore never holds the voice without a limit.
- A response that arrives after the stop is answered with another abort, as ESPHome does.
- Responses carry no run number either, and a late one could start the audio of a run that the client has not accepted. So every request has to be answered before the next one is sent: if the response is still missing 2 s after an abort, or when the client unsubscribes, the agent closes the connection. A run whose `RUN_END` comes before the response stays *draining* until the response is there.
- A client that unsubscribes while an accepted run streams or waits for its end has 500 ms to subscribe again on the same connection, with API audio. Until then no audio leaves the device, `start` is refused and an announcement is reported as finished without being played; then the run goes on where it stopped ([why](wake-word-ha-nextgen.md#a-subscription-that-comes-back)). Otherwise, and in any other state of a run, the run ends.
- A client that unsubscribes during an accepted run and does not come back gets the stop for it. If it subscribes again on the same connection before the `RUN_END` of that run, `start` is refused until the end comes, and every other late event of the old run is ignored. The wait is 2 s from the new subscription, or 60 s once `RUN_START` has been seen; after it the agent closes the connection. It runs only while this client is subscribed and belongs to its connection, so another client does not wait for it. An end that comes while nobody is subscribed counts as well.
- A second response with `error` or a UDP port aborts a run that is already streaming.
- `RUN_START` may come before or after the response. Unknown events and events without a run are ignored. A malformed voice message closes the connection.

### The end of a spoken answer

With an output the answer can start while the language model still writes. The agent keeps the `url` of the first `RUN_START` of a run, up to 2048 bytes. `INTENT_PROGRESS` (event 100) with `tts_start_streaming` = `1` makes it fetch that address at once, one time per run, only for the client that owns the voice and only while the run is accepted and running. Home Assistant sends the event when the speech engine takes text as a stream ([ha-streaming.md](ha-streaming.md#design)). The microphone is closed before the first sample. From here on:

- `TTS_START` and `TTS_END` start nothing while the early answer runs or has sounded. Without the event, without an address, or when the early request fails before its first sound, the answer plays from `TTS_END`, once. It makes no difference whether `TTS_END` comes before or after the failure. An answer that was stopped or replaced before its first sound is not tried again.
- `RUN_END` does not end the answer. While the answer lasts, the run waits for `RUN_END` for at most 5 minutes from the early start. The answer itself has the same limit, also after `RUN_END`. When the answer is over first, the 180 s count from that moment, within the same 5 minutes.
- An answer that breaks off after its first sound while `RUN_END` is still missing aborts the run with the usual stop. `ERROR` ends the answer at once. Mute does not: the microphone is closed already, and the answer and its run go on.
- The ring shows what it shows during an answer after `RUN_END`, from the early start until the sound is over: *speaking* where it has that state, else nothing. Then it is dark, also while `RUN_END` is missing.
- The run counts as having an answer from the early start, so message 120 follows once, also without a `TTS_START`.

Home Assistant shows the satellite as *responding* from `TTS_START` on and leaves that state only when the device says the answer is over, with message 120; `RUN_END` is not enough. Without the message the satellite stayed in *responding* for good, so automations that wait for *idle* never went on.

The agent sends message 120 once for every run that had a `TTS_START` or an early answer, after the run is over and before the next one is requested. Without an output nothing plays the answer, so it ends when the run does and `success` is false: the message says "not going to play any more", not "played", and the log says `answer reported as not played`. With the output of [announcements.md](announcements.md#the-voice-satellite) the message comes at the real end of the sound, with `success` true only if it was played. ESPHome sends the same message with `success` true when its media player has finished. Home Assistant 2026.12.2 goes to *idle* either way and does not look at `success`.

Each new request starts with no speech events and no address. Only the first `TTS_START` and the first subsequent `TTS_END` count. An earlier `TTS_END` leaves the run alone. Later duplicates cannot replace an answer, retry a missing or invalid URL or earn a second report. Clients supplying only `TTS_END` must also send `TTS_START` before it to play a spoken answer.

The events have no run identifier. Ordering filters an isolated late end before a new start and repeated events within one run. It cannot distinguish an old end arriving after the new speech has started, or a complete old pair arriving in order, from the current answer. The wait for the previous pipeline to finish still applies.

If the connection is lost before the run is over, no late message follows on the next connection. If the client only unsubscribes and subscribes again on the same connection, the answer or announcement that this cut off is reported once with `success` false, after the old run has ended. A new announcement takes the place of that report, because it brings its own, and a repeated `TTS_START` of the old run does not bring the report back.

### After stop or mute

`stop` and `mute` change the state under the same lock that the connection thread holds while it checks the state and writes one frame. When the command returns, no further audio frame is handed to the socket, only the abort. No write blocks while the lock is held (see below). This divides the audio in two:

- **Before the command**: the frames counted by `frames sent` in the answer to the command. They are in the socket and cannot be recalled. What the client has not processed yet may lie in the agent's send buffer, on the network or in the client's receive buffer, so a slow client still processes it after the command.
- **After the command**: no sample. The source is dropped at once, so later samples are not read, let alone sent.

### Checking a cancelled request

Every voice profile exposes the read-only diagnostic text sensor **Voice notice** (`voice_notice`), including builds without simulated peripherals. If the agent cancels a run or loses its client after sending audio, the value changes from `none` to `The last request was cancelled, check its result`. Check the target device before repeating a command. Home Assistant may already have acted on part of the sentence.

The notice survives unmuting, a refused start and a client reconnect. A new subscriber receives the current value. The next accepted request clears it. The agent stores only a flag in memory, so a restart also clears it. A cancellation before the first frame leaves no warning. The default service without voice still exposes only uptime.

A second diagnostic text sensor, **Announcement notice**, comes with the player and says why the last announcement [could not play](announcements.md#an-announcement-without-a-working-https-address).

### A client that stops taking audio

The send buffer alone does not bound the first group. aioesphomeapi asks for a 2 MiB receive buffer, which holds a whole 30 s run, so a client whose program hangs looks fine to the socket. While it streams, the agent therefore sends a `PingRequest` at the start and then 0.5 s after the last answered one, and aborts the run if the answer has not been processed within 1 s. Clients answer pings by themselves, in order with the audio, so an answer also says that the frames before the ping were taken. At most about 1.5 s of audio can wait in front of a hanging client. In a run with audio from before the decision that audio comes on top, and so does what was recorded until the response came, at most 1 s; a network that stands still for 1 s ends the run as well.

The agent checks the deadline when processing a pong and again after reading input, just before handing the message to the output queue. A late pong cannot keep the run alive even if the connection thread processes it before the next timer check. A read that crosses the deadline loses its frame. The same checks enforce the 10 s limit when a second subscriber is waiting. The relevant time is when the agent handles the message under the voice lock. This includes scheduling delays on the agent. The timer starts when the agent schedules the probe, so an output queue that prevents sending the ping can also end a run. A timeout alone cannot identify which side stalled.

From the moment the run is aborted the agent stops taking new audio and closes the audio source on its own side. That close is local and says nothing about what Home Assistant has already received. The stop is queued in front of every message that has not started to leave, but an encrypted frame that is already partly written has to be finished first, and on a full socket nothing leaves until the socket takes data again. The connection stays open as long as the client is alive. If the network recovers, the client gets the frames that were already sent and then the stop, and Home Assistant can abort whatever it has not yet finished. Audio that reached Home Assistant before the stop may already have led to a command and an action, and the stop does not undo either (see [Limits](#limits)). Closing the connection instead would be wrong, because Home Assistant treats a lost connection as the end of the sentence.

**Order on the wire.** Noise numbers the messages, so they have to leave in the order in which they were encrypted, and an encrypted frame that is partly written has to be finished. A connection of a voice-enabled agent writes without blocking and keeps at most one encrypted frame in progress. The messages behind it wait unencrypted, and the stop goes to the front of them. So of what is still in the agent, at most the rest of one frame precedes the stop.

**Limits of what waits.** Audio is handed over only when nothing waits. Over 4 KiB of waiting messages the agent stops reading from the client, so a client that only asks cannot make the queue grow. If messages wait and the socket takes not one byte for 10 s, the connection is closed. A connection of an agent without `--voice` writes as before, blocking with the same 10 s.

### Connection loss

A disconnect, a timeout or a protocol error ends the run, and it does not resume. An unsubscribe ends it too, unless the same connection subscribes again within 500 ms, as above. The run and the voice are released before the socket closes, so a client that sees the connection end can reconnect and subscribe at once without meeting its own old connection. After a reconnect the client subscribes again and the next run needs a new `start`. The mute state survives a reconnect and not an agent restart.

When a client disappears after it accepted a run, an unfinished pipeline can still send events on the replacement connection. An accepted response lets audio flow before the agent sees `RUN_START`. The wait therefore applies even if that event never arrives, and even if no audio frame was sent yet. Only a loss before the client answered the request leaves no such wait. If the run was streaming, waiting for its end, aborting, draining or retiring, the agent holds off new speech for up to two seconds from the loss. A pong after the stop does not establish that the pipeline has ended. The agent releases the audio source immediately. The status shows `idle` with `waiting for the previous pipeline`. A manual start is refused and the wake listener clears its detection history. A second disconnect while idle does not extend the wait. Two connections lost one after the other are two waits, and each ends by its own time at the latest. A `RUN_END` has no number, so which wait it ends early depends on who sends it. A connection that itself still owes an end pays for its own run only. From the subscribed client, if it owes nothing and no run is in progress, it is taken for an event passed on from before, and it ends the wait that would have ended first. With two waits this can be the wrong one, and an event that is passed on twice ends both.

If another client is subscribed when a connection that owed an end is lost, and its run still holds audio from before the wake word, that run ends as well. No further piece of it is handed to the connection after the loss; what was already queued there can still go out. A run without such audio goes on.

Only a `RUN_END` releases the wait early: from the client that owes it, even when it is not subscribed any more, or from the subscribed client as described above. Other late events in this interval cannot start playback or advance the next command. The user must repeat a refused command. Nothing is queued. After two seconds the agent accepts a new command even if no end arrived. This allows clients that discard old events to recover, but cannot distinguish a later event from one for the new command.

### Stopping the agent

SIGTERM and SIGINT end the agent in order. Without that the connection would close with no stop, and Home Assistant could end the speech call as for a whole sentence (Limits).

Both signals are blocked in every thread, and one thread takes them with `sigwait`, so nothing runs in a signal handler. From the first signal on:

1. The player cancels a running announcement immediately and no new one is accepted ([announcements.md](announcements.md#together-with-assist)).
2. No new connection, subscription, `start` or other console command is accepted; the console answers `refused, the agent stops`. A waiting client does not move up.
3. The source is dropped. A run that still needs audio is aborted the same way as by `stop`: the stop goes out over the existing Noise connection, in front of all waiting messages and behind at most the rest of one encrypted frame. A run that was already aborted gets no second stop.
4. A complete command is left alone. Complete means that the end of the audio was sent, or that the client ended the audio itself. The agent waits for its `RUN_END` and logs no abort.
5. The connection stays open until the run is over, for at most 2.5 s; after an abort the 2 s for `RUN_END` apply as well. The player and voice have already received their close requests, so their cleanup can overlap.
6. The agent checks that all playback workers have been joined and the output is healthy. It allows 3.5 s in total from the signal, including the voice wait. It then logs `stopped` and exits.

Further signals stay pending and change nothing, so a supervisor may repeat SIGTERM. The agent sends no `DisconnectRequest`.

| Exit | Meaning |
|---|---|
| status 0 | all configured components closed cleanly within the shared deadline |
| status 1 | voice failed to close within its 2.75 s allowance, output failed permanently, or shutdown exceeded 3.5 s |
| killed by SIGALRM | nothing worked for 4 s: an `alarm` set at the first signal ends the process in the kernel |

A service that waits 5 s before SIGKILL therefore has 1 s in reserve in the worst case. SIGKILL, a crash and a power cut send no stop.

If a run is still open when the agent leaves, the log says what is known about it:

| `voice: run N …` | Known |
|---|---|
| `is complete and stays with the client, its end is open` | the client has the whole command; not cut |
| `is cut, the client took the stop, its end is open` | the client answered the ping behind the stop |
| `is cut, the stop reached the client's host, no answer` | the peer's kernel acknowledged all bytes, the program has not answered |
| `is cut, the stop was sent and not acknowledged` | the stop is in the agent's socket; the kernel goes on sending it after the exit, if the connection recovers |
| `is cut, the stop could not be sent` | the stop never left the agent |

A connection that is already lost has no run left: the log then has `idle, …` and `client gone` from the moment of the loss, and no stop is possible.

The agent drops a log line when stderr cannot take it at once, instead of waiting or panicking. Otherwise a full or closed log pipe could hold up the run and the stop.

### One client has the voice

The first client that subscribes has the voice until it unsubscribes or its connection ends; during a run it keeps it for up to 500 ms after unsubscribing, unless another client subscribes. Another client that subscribes is refused, as in ESPHome: it cannot take the voice from Home Assistant, not even for one run, and when it leaves, nothing changes for Home Assistant. The protocol has no refusal message, so only the agent's log shows it. The refused client stays connected and can use the sensor; it does not move up later and has to subscribe again once the voice is free.

ESPHome refuses at once. The agent first pings the current client, because a half-open connection, for instance after Home Assistant's host lost power, would otherwise keep the voice until the 90 s idle timeout while the new connection of the same Home Assistant stays without it for good:

- The current client answers: the new one is refused.
- It does not answer within 10 s: its connection is closed and the new client is subscribed. If the current client leaves by itself while the new one waits for the result, the new one is subscribed too. If several wait, the last one counts.

In no case does a run or its audio move to another client. The run of the closed connection is over, and the new client hears nothing before the next `start`. Every run has exactly one client from its request to its end, so a stop always goes to the client that got the audio.

## Follow-up conversation

With `--follow-up` the satellite listens again by itself, without the wake word, when Home Assistant expects a reply. **It is off by default**, and without the option the agent sends the same bytes as before and does not advertise `START_CONVERSATION`.

```sh
opendot-agent serve … --voice ul9 --announce-source https://HOME-ASSISTANT/api/tts_proxy/ --follow-up
```

It needs `--voice`, an output that can play answers, and a ring. On an installed satellite `--follow-up` goes on its own line in `/etc/opendot/satellite.args` ([satellite.md](satellite.md)). The log says `follow-up: on, …` at the start, or why it is off: `follow-up: off, there is no ring to show it`.

**When the microphone opens.** In two cases only:

- the answer asks back: Home Assistant sends `continue_conversation` with the result, in practice when the answer ends with a question;
- Home Assistant starts a conversation with `assist_satellite.start_conversation`, for example from an automation. It can do that at any time, so with this option an automation can open the microphone after it has said its message. Without a ring or without Mute being off it does not.

It opens after the answer or message has been played to its very end, never while it sounds, and only when the run is over, Mute is off, no timer rings, nothing else plays and the sound is neither muted nor at volume 0, because a question that nobody could hear must not open the microphone. If one of these does not hold at that moment, nothing happens later.

**How it shows.** The ring shows the same listening state as after the wake word. No audio leaves the Echo before the ring is confirmed to show it. There is no sound of its own.

**How to end it.** Say nothing: after about 8 s without speech the agent ends the run, without an error sound. Home Assistant needs about 0.3 s of speech before it reports it, so whoever starts in the last moment is cut off. Some speech engines find the end of the speech themselves, and Home Assistant then reports no speech at all. If it reported none in the last answered run, or there was none yet, the limit is 14 s, so that somebody who is speaking is less likely to be cut off; a reply that lasts longer than that is lost with such an engine. The action button and Mute end it at once, as they end every run. The press has to be shorter than 1 s; a longer one is not an Assist press. Pressing the button or Mute during the answer means that no follow-up starts, also when Mute is off again before the answer ends. A button that is pressed during the answer and released after the microphone has opened ends the follow-up. A message that Home Assistant starts while Mute is on is played, but opens nothing, also when Mute is switched off during it.

**Limits.**

- At most 5 follow-ups in a row. The sixth question is played and the satellite then waits for the wake word. The wake word, the button or `assist_satellite.start_conversation` starts the count again, so the limit does not cover an automation that starts one conversation after another. Such an automation opens the microphone each time, with the ring lit and never with Mute on.
- The request names no wake word, and nothing recorded before the follow-up began is sent.
- Media that was paused or turned down for the answer stays so between the answer and the follow-up.
- A conversation that ends in `ERROR`, an answer that was not played to the end, an answer without sound, or a lost client or ring opens nothing.
- Whatever is said near the Echo while the ring shows listening goes to Home Assistant, also if it was not meant for it.

The log says `voice: follow-up armed`, `voice: run N started as follow-up K of 5`, `voice: follow-up dropped, …` with the reason, `voice: follow-up ended, nobody spoke` or `voice: follow-up limit of 5 reached`, and never text or an address. It has been checked in tests and against Home Assistant Core with simulated devices ([announcements.md](announcements.md#home-assistant-itself)), not on an Echo.

## Privacy and memory

- The log holds phases, event names, frame counts and reasons, never audio, recognised or spoken text, URLs, error texts from the client or the key. Nothing is written to disk.
- The connection has no audio queue of its own (the audio input in front of it keeps [at most 1 s](voice-input.md), and more only with the [audio from before a wake word](wake-word-ha-nextgen.md)): one 1 KiB frame on the stack and its encoded copies, at most one of them partly written. Connections of a voice-enabled agent ask for a 16 KiB send buffer (Linux doubles the value), so audio does not pile up in the agent; what can pile up at the client is bounded by the pings above.

## Working checklist for the first live command

The first live command is one spoken command started by a tap on the Action button of the UL9 agent. [`serve-ul9 --button-only`](voice-input.md#optional-action-and-improv-worker) starts Assist from the button alone, loads no wake model and never listens for a wake word. As in WallView, a button tap and a local wake are separate starts, so the run request of a tap carries no wake phrase. The design is inspired by WallView at `c6a0301000ea298cf4c3430441282a2397bc5ccb` ([`agent/src/voice/pipeline.rs`](https://github.com/bzumik1/wallview/blob/c6a0301000ea298cf4c3430441282a2397bc5ccb/agent/src/voice/pipeline.rs) and [`session.rs`](https://github.com/bzumik1/wallview/blob/c6a0301000ea298cf4c3430441282a2397bc5ccb/agent/src/voice/session.rs)) and no code is taken from it. Hardware facts come from [TECHO5 Dot](https://github.com/HuskerMinion/techo5-dot) and [echo64](https://github.com/b0bs0n/echo64). No item below has run on an Echo.

### Needed for the first command

- [x] `--button-only` replaces MODEL in the `ul9-button` and `ul9-improv` builds and no detector or listener exists. Tests use a scripted panel and simulated ALSA controls. The dedicated TI build also tests demand capture and the supervised command with a local socket pair. The [encrypted loopback test](ul9-assist.md#encrypted-loopback-test) checks that a refused request produces no speech cue and the supervisor verifies rollback. Dedicated button-only mode does not support AK5704.
- [ ] A separate supervisor owns the mixer, sets up the TI converter and four capture routes, keeps playback disabled and restores the baseline on exit or failure. The agent only checks the state. The standalone diagnostic does not supervise it.
- [ ] Verified mute polarity and timing for the board in use ([mic.md](mic.md)). The evidence is unset, so both boards still stop at `Ul9::open_with_profile`. A physical mute during a run must end it.
- [ ] One Action tap on the Echo starts one run, and Home Assistant receives its audio over the encrypted connection.
- [ ] Home Assistant returns a result for the spoken command, for example a light that changes, from a real speech engine.
- [ ] The spoken answer plays through a protected output path. `serve-ul9` has [one](announcements.md#the-speaker-output) in builds with `speaker-output`. The device tree of the installed system enables the speaker; an image with it must not be flashed before the [decision in audio.md](audio.md#decision-for-jakub).

The [single Action reconnect test](../tools/oncecore/README.md) runs Home Assistant Core 2026.12.2 in isolation. On 21 December 2026 the same ESPHome entry went from one uptime entity to eight entities and back to the original uptime entity. The occupied port attempt caused zero mixer writes. After the ordinary agent exited, Core subscribed to the supervised agent in about two seconds. One synthetic tap led to one virtual light change and verified restoration of all eight simulated controls. This test uses a fixed audio fixture and test speech engines. It leaves the physical checklist unchanged.

The bench trial of 21 December 2026 ([#1 comment](https://github.com/bzumik1/opendot/issues/1#issuecomment-7911258536)) ticks none of these items. It was a separately approved standalone [four-route diagnostic](ul9-energy.md#session-wrapper). The dedicated `ul9-button` build without Improv now requires the same four routes for `--button-only tlv320adc5140`. It keeps six PCM slots with all O30 and O31 inputs off and uses no playback references. Every other supported mode retains the six-route check. The diagnostic captured about one second with no speech requested and no button pressed, and it shows no speech, no polarity, no timing and no readiness. The [evidence](ul9-energy.md#evidence) has the details.

The two mute trials of the same day ([#1 comment](https://github.com/bzumik1/opendot/issues/1#issuecomment-7912335073)) tick none of them either. They ran the same four-route diagnostic and not the live agent, and the owner tapped Mute twice while the unit was idle. The trial after the first tap read all six channels as digital zero and the trial after the second tap read nonzero microphone channels. The item on verified mute polarity and timing stays open, because the zero ch3 leaves the cause inconclusive and no latency, no polarity proof and no end of a run by a physical mute was measured.

### Deferred

- Wake tuning with the physical microphone, since [wake-word.md](wake-word.md) used simulated UL9 input only.
- Echo cancellation for interrupting an answer by voice.
- Endurance of reconnects over long runs and repeated Home Assistant restarts.
- Timers on the Echo ([timers-alarms.md](timers-alarms.md) covers the simulation) and continued conversation.
- A shared Rust voice API for WallView and OpenDot (#21).

## Later work

- **Microphone** (#28): a second `AudioSource` behind a new `--voice` value. The source is created at `start` and dropped at every stop, mute or end of the audio, which is where a capture device would open and close. `read` runs under the voice lock, so it must not block; a capture thread with a small ring buffer has to sit behind it. The hardware mute state has to drive `mute`, with `unknown` when it cannot be read.
- **`media_player`** (#26): the entity with volume and mute is described in [voice-peripherals.md](voice-peripherals.md). Home Assistant takes the format for spoken answers from the device's media player as long as `SPEAKER` is not advertised, and the URL arrives in `TTS_END`. By default playback goes over HTTP, not this connection ([the other way](announcements.md#answers-over-the-connection)), and reaches a software output only ([announcements.md](announcements.md)). The microphone and the output are never open together; interrupting an answer by voice needs echo cancellation and is undecided.
- **mDNS**: nothing in the voice protocol depends on it, and no advertisement is added here. Voice support is announced only in `DeviceInfoResponse`, so a later `_esphomelib._tcp` record needs no voice field.
- Continued conversation.

## Verification

Everything ran on loopback inside a Docker container.

| Layer | Covers |
|---|---|
| `cargo test`, module `voice` (42 tests, a `snow` client over Noise) | content and order of all frames; pacing, batches and length; silence after `stop`, `mute on` and `mute unknown`, with the number of received frames equal to the number sent before the command; stop before the response; refusals, UDP port, timeouts; events; disconnect and reconnect; unsubscribe, also with a new subscription during a run; a second subscriber, refused, also while several come during a run; a dead client that makes room, without its run; a client that stops reading; a client that takes audio without answering pings; a stalled client that gets the stop first and stays connected, after no answer, a late connection, `stop` and `mute`; one that never comes back; one that is lost; a run released before its socket closes; late, missing, early and contradictory responses; the report of a finished answer; malformed messages; console; off by default; the end of the agent before the request, before the first frame, in the middle, after a whole command, while idle, with a stalled or lost client and with a waiting one |
| `tools/ha-voice-check.py` (131 checks, real aioesphomeapi over Noise) | the same from Home Assistant's client library: the advertised features, PCM compared byte for byte with an independent generator in Python, graceful end and abort as `handle_stop` reports them, nothing for 0.5 s after stop or mute, `ReconnectLogic` across an agent restart, no key and no event text in the log |
| `tools/ha-stop-check.py` (real aioesphomeapi over Noise, real signals) | SIGTERM and SIGINT with the voice off, without a client and in the middle of a run; repeated signals; a client that reads nothing until the agent has gone and then finds whole frames and the abort; a log that nobody reads and a closed one |

Results on 2026-12-19 (Debian 12 container, Rust 1.100.0, Python 3.11.2, QEMU 7.2.22, `noiseprotocol` 0.3.1):

| Where | aioesphomeapi | Result |
|---|---|---|
| `cargo test`, all 49 tests of that time, 20 runs pinned to one CPU | none | no failure |
| `tools/ha-voice-check.py`, x86-64 debug build | 46.35.1 and 46.30.0 | PASS |
| `cargo test`, all 66 tests, 3 runs pinned to one CPU; the 57 tests before the ordered stop 12 runs | none | no failure |
| `tools/ha-voice-check.py`, x86-64 debug build, on one CPU | 46.35.1 once, 46.30.0 12 times | PASS |
| the same, release `armv7-unknown-linux-musleabihf` under `qemu-arm` and `aarch64-unknown-linux-musl` under `qemu-aarch64` | 46.35.1 | PASS |
| `tools/ha-api-check.py` (88 checks, voice off), all three builds | 46.35.1 | PASS |
| with the ordered stop: the three scripts, all three builds | 46.30.0 | PASS; `tools/ha-stop-check.py` (42 checks) under QEMU 5 times each |

The release binaries are 531 460 bytes (armv7) and 520 216 bytes (aarch64). No crate was added.

### Pace of the frames

`tools/frame_pace.py` judges the arrival times of a whole run, in `ha-voice-check.py` at the client and in `ha-core-check.py` at the STT. The earlier check looked only at the total time and accepted an agent that sends ten frames at once every 320 ms. Now a run fails if

- it is more than 5 % shorter than its audio, or more than 10 % and 0.25 s longer;
- more than 20 % of the frames come less than half a frame (16 ms) after the one before. A short stall that the agent catches up passes; batches, even of two, do not.

The receiver shares a busy machine with the agent, so it measures how long its own event loop stood still. That time, and no other, is added to the tolerance, and a run in which it exceeds half the audio plus 0.25 s fails as impossible to judge. One of the first three runs with Home Assistant, before this was measured, took 4.44 s instead of 2.98 s at the STT. At least 0.46 s of that was on Home Assistant's side, as the agent aborts when it is more than 1 s late; the rest was not measured.

The standstill covers only the event loop of the receiver. Anything else that can hold a frame back has to run outside the receiver's process, which is why the proxy of the checks with a stalled or lost connection, `tools/ha-loopback-proxy.py`, is a process of its own. It used to be a set of threads inside Home Assistant's process. At the first command Home Assistant builds its sentence matcher (`conversation/gazetteer.py`) in a worker thread, which holds Python's global lock for most of half a second to a second. The event loop still got its turns, but the proxy's thread waited for the lock for 0.17 to 0.95 s in the failing runs with frames unread in its socket. The check then counted the frames that came out together as a fault of the agent, with a standstill of 0.00 s. On GitHub's runners this happened in the first run only and depended on the processor: almost always on an EPYC 7763, never on the fastest ones. A connection without the proxy showed no such run. The case is among the made-up timelines and is still rejected.

An agent whose connection takes no data waits, and sends the frames that are due at once when it can write again, if it is less than 1 s late. A receiver that stands still therefore sees a burst afterwards. This is intended: the audio stays whole.

The rules are checked first on made-up timelines. Two agents changed on purpose, one with batches of ten and one at half speed, fail both `ha-voice-check.py` and `cargo test`; the old check passed the batches.

### Flaky reconnect tests

`noise_session_reconnect_and_concurrency` was flaky up to commit 7681068: it opened four connections right after closing another one, while the server had not yet read that close and so rightly still counted the client. One of the four was then rejected as the fifth. The server is correct; the test now waits until the server's own slot count is zero, with a 5 s limit, instead of assuming or sleeping. The limit of four and the rejection of the fifth client are still checked. Pinned to one CPU, the old test failed in 191 of 200 runs and the new one in 0 of 500; unpinned, 15 of 200 and 0 of 500; with two more busy processes on the same CPU the new one failed in 0 of 200.

That test could still miss a wrong limit. Its extra client sent nothing and only waited for the end of the connection, and a server that accepts a silent client closes it too, when the handshake deadline of 5 s passes. The client gave up after the same 5 s, so the result was a race. With `MAX_CLIENTS` set to five and one CPU it failed in 19 of 40 runs. `fifth_client_is_refused_until_a_slot_is_free` now decides it without timing: four clients hold their sessions behind a barrier, the fifth sends a valid Noise opening and must see the connection end without an answer, and after one client leaves, politely or abruptly, a new one gets its slot. The deadlines of the server are an hour there, so none of them can free a slot. `noise_session_reconnect_and_concurrency` uses the same refusal check. Pinned to one CPU, half of the runs with three more busy processes on it:

| Server | New test failed | Reconnect test failed |
|---|---|---|
| correct | 0 of 200 | 0 of 200 |
| limit of five | 100 of 100 | 60 of 60 |
| limit of three | 20 of 20 | not run |
| slot never released | 10 of 10 | not run |
| slot released 350 ms late, which is allowed | 0 of 20 | not run |

`tools/ha-api-check.py` had the same race after its refused client, hidden on an idle machine: pinned to one CPU that step failed in 27 of 100 runs. It now waits until the agent has logged the end of each connection instead of sleeping, and the agent logs `closed` only after the slot is free: 0 of 500.

`tools/ha-voice-check.py` had three races of this kind at commit 4ea672d: the report of a finished answer counted for the next run, a late `RUN_END` ended the next run, and a command came before the agent had noticed that the client was gone. Pinned to one CPU at nice 19 it failed in 22 of 24 runs. It now exchanges a request with the agent before and after it waits for the idle state, and waits for the logged end of the client: 15 of 15 runs pass, and 3 of 3 for aarch64 under QEMU. No condition or limit changed. On the production integration branch, where that fix was first taken over, the failure did not show: on one CPU, with and without load, natively and under `qemu-aarch64`, the old check passed 24 of 24 runs and the new one 33 of 33.

### Output and end of the checks

`tools/check_run.py` owns the output and the end of every Python check here; what it does and why is in [voice-input.md](voice-input.md#output-and-end-of-the-checks). `Process.end` is an addition: it sends signals to an agent that is meant to end, and returns its status and the time it took, or no status if it had to be killed.

### Real Home Assistant Core

```sh
RUSTFLAGS="-C target-feature=+crt-static" cargo build --locked --target x86_64-unknown-linux-gnu
tools/ha-core-check.sh target/x86_64-unknown-linux-gnu/debug/opendot-agent
```

The script starts the official Home Assistant 2026.12.2 image, pinned by digest, and runs `tools/ha-core-check.py` in it. A second argument, `simulated-ul9` or `simulated-ul9:stepped`, runs `tools/ha-core-input-check.py` instead; it needs an agent built with the feature `simulated-voice-input` and is described in [voice-input.md](voice-input.md). `wake` or `wake:stepped` with a model and recordings runs `tools/ha-core-wake-check.py` ([wake-word.md](wake-word.md)). `wake-media` or `wake-media:stepped` with the same arguments runs `tools/ha-core-wake-media-check.py`, which also needs the feature `announce` in the agent. `wake-audio` or `wake-audio:stepped` runs `tools/ha-core-wake-audio-check.py` ([wake-word-ha-nextgen.md](wake-word-ha-nextgen.md#tests)). `wake-audio-app` or `wake-audio-app:stepped` does that with the real Voice Support app beside Home Assistant and also needs the app's data folder ([wake-word-ha-nextgen.md](wake-word-ha-nextgen.md#against-the-real-app)). `announcements` and `answers` run `tools/ha-core-announce-check.py` and `tools/ha-core-answer-check.py`, described in [announcements.md](announcements.md). `player` runs `tools/ha-core-player-check.py` ([media-player.md](media-player.md#tests)). Everything in this document is about the default `synthetic` source. The agent has to be static because the image uses musl. `HA_IMAGE` selects another image. `HA_PULL=never` stops Docker from downloading it.

In the `reconnect` check with stock Core 2026.12.2, a lost stop during mute allowed intent processing to start on partial synthetic speech. Core showed the warning after reconnect and unmute, then showed `none` after the next command. The `loss` check with the experimental Core patch mounted inside the test container showed the same notice even though recognition was cancelled before intent processing. The notice reports what the agent sent and cannot tell whether an action occurred.

Every mode runs the test container with `--network none`, as does the container that reads the module for `loss`, so the container has only loopback and no route out. The script creates and removes no Docker network. With loopback as the only interface, the setup selects `lo` in the disposable Home Assistant network configuration. This avoids Zeroconf trying to join multicast on a missing default interface. Earlier runs of `output-failure`, `stall`, `stop`, `media`, `https`, `wake-media` and `simulated-dl2` used a temporary internal Docker network. All modes check that there is no default route and DNS resolution fails. The container runs with a read-only root file system and no capabilities. Its configuration and two random keys live in a temporary memory filesystem. No port is published on the host. Home Assistant has no human user.

| Real | Replaced |
|---|---|
| Home Assistant Core: its start-up, config entries, entity registry, state machine, `assist_pipeline`, `conversation`, `assist_satellite` | the speech engines: component `opendot_test` has an STT that records the audio and by default answers "what time is it", and a TTS that returns 0.1 s of silence |
| the `esphome` integration with its config flow, and aioesphomeapi 46.30.0 over Noise on loopback | the microphone: the agent's `synthetic` source |
| the agent's binary, as a separate process | the person: the test calls the config flow in-process instead of the web interface, and types the agent's console commands |

Not covered: mDNS discovery, the web interface, playback (nothing fetches the TTS URL here; `answers` does), a network with loss or delay.

Checks: a wrong key is refused and the right one adds the device; the exact set of entities, where the wake word selects are unavailable; nothing starts by itself after subscribing; the PCM that the STT gets, byte for byte, and the pace at which it gets it; the pipeline events from `run-start` to `run-end` in Home Assistant and in the agent; the satellite states *listening*, *processing*, *responding*, *idle*; `mute on` and `mute unknown` during a run, with no transcript; the entry disabled and enabled during a run; a second client that subscribes during a run and leaves; the agent killed and restarted during a run. After a mute, a disabled entry and a restart, 2 s without audio, an STT call or a pipeline run, and then a full run after a new `start`. Home Assistant cuts audio into 10 ms pieces and drops an incomplete last one, so 94 frames reach the STT 256 bytes shorter and 95 frames reach it whole.

Result on 2026-12-19, x86-64 debug build: PASS, 169 checks, one run with the agent as documented here.

### Spoken commands and a virtual light

`tools/ha-core-light-check.py` runs the static x86-64 agent with generated UL9 audio and the pinned [Okay Nabu model](wake-word.md#engine-and-models). The Linux container runs with no network adapter except loopback. Home Assistant Core uses the ESPHome integration over Noise and its built-in conversation agent. The satellite and two template lights are in the same area. Only one of those lights is exposed to Assist. Another exposed light is in a separate area. Each light has its own input boolean for state. Only the exposed light in the satellite's room should turn on and then off.

The test STT takes up to two seconds of incoming PCM and compares it with the two command recordings by normalized cross-correlation. It returns the best phrase only for a score of at least 0.8 and a lead above 0.15. The matcher gets audio alone. It uses the same clips that drive the microphone simulation, so it tests transport and command selection for two known recordings. It cannot transcribe arbitrary speech. The input-only modes use a silent TTS fixture. Home Assistant can still substitute a built-in acknowledgement for the spoken reply.

The test sends “lights on” alone first. It must start no pipeline. A wake phrase followed by a reversed command must stop before intent handling. Then “Okay Nabu” followed by “lights on” and “lights off” in separate runs must produce the expected transcripts, completed actions and exactly two state changes. The test compares each STT sample with a separate reconstruction of the simulated microphone and checks the wake phrase ended before the transmitted audio began. This run is separate from the [ARM64 virtual sound card test](voice-input.md#wake-phrase-and-command-on-the-guest-clock).

Each wake-phrase recording has an artificial pause between the word and the command: `PAUSE` in `tools/ha-core-light-check.py` is 12,000 samples at 16 kHz, which is 750 ms. These successes therefore do not test joined speech, where the command follows the word directly. Where the audio at the speech engine begins in that case is reported in [the command clip and the speech in it](wake-word.md#the-command-clip-and-the-speech-in-it).

Use the static release agent built with `simulated-voice-input` as in [the input checks](voice-input.md#with-a-real-home-assistant-core). Generate the recordings with flite and SoX in a dedicated directory containing only these test clips.

```sh
set -eu
mkdir -p local/light-clips
for name in word on off; do
    phrase="lights $name"
    if [ "$name" = word ]; then phrase="okay nabu"; fi
    flite -voice slt -t "$phrase" -o "local/light-clips/$name.wav"
    sox -R "local/light-clips/$name.wav" -r 16000 -c 1 -b 16 -t raw "local/light-clips/$name.pcm" gain -n -6 silence 1 0.01 0.5% reverse silence 1 0.01 0.5% reverse
done
for mode in wake-light:stepped wake-light; do
    tools/ha-core-check.sh target/x86_64-unknown-linux-gnu/release/opendot-agent "$mode" local/wake-word/okay_nabu.tflite local/light-clips
done
```

### Losing capture during a wake command

Use the same agent, model and clips as above.

```sh
for mode in wake-light-gap:stepped wake-light-gap; do
    tools/ha-core-check.sh target/x86_64-unknown-linux-gnu/release/opendot-agent "$mode" local/wake-word/okay_nabu.tflite local/light-clips
done
```

The detector starts Assist on “Okay Nabu, lights on”. After the speech engine has at least twelve audio frames, the simulator inserts a gap. The gate must close as unsynced and the stream must abort. The test reconstructs the received samples from microphone zero and checks that they include part of the command and stop before the last position reported before the gap. It requires cancellation without a transcript, intent or lamp change. After the full gate hold and two seconds of silence the usual reversed command, lights on and lights off must still work as expected. This covers the simulated capture path and the test speech engine. It does not measure physical microphone recovery or cancellation after a production speech engine has already returned a transcript.

### What the satellite plays after controlling a light

Build the same static x86-64 agent with both `simulated-voice-input` and `announce`. Keep the three clips above and add two more. The test STT now matches three commands. The test TTS accepts only “Turned on the light” and returns the prepared speech as a WAV file.

```sh
flite -voice slt -t "turn on other lamp" -o local/light-clips/remote.wav
flite -voice slt -t "Turned on the light" -o local/light-clips/spoken.wav
for name in remote spoken; do
    rate=16000
    if [ "$name" = spoken ]; then rate=48000; fi
    sox -R "local/light-clips/$name.wav" -r "$rate" -c 1 -b 16 -t raw "local/light-clips/$name.pcm" gain -n -6 silence 1 0.01 0.5% reverse silence 1 0.01 0.5% reverse
done
for mode in wake-light-answer:stepped wake-light-answer; do
    tools/ha-core-check.sh target/x86_64-unknown-linux-gnu/release/opendot-agent "$mode" local/wake-word/okay_nabu.tflite local/light-clips
done
```

For both local actions, the pipeline supplies response text but substitutes its own acknowledgement sound. The test decodes the pinned Core image's `acknowledge.mp3` separately with FFmpeg. The final command explicitly names the exposed lamp in the other room. Only that lamp should turn on, and this time Assist should send speech.

The check compares each mono sample at the simulated output at full volume. The acknowledgement arrives at its own 44.1 kHz, because the agent [asks for no rate](announcements.md#the-format-that-is-asked-for), and the spoken reply at 48 kHz. Each action must produce one playback and one successful completion report, with the last sample delivered by the time the satellite returns to idle. The command without a wake phrase and the reversed command must produce neither playback nor a report. This checks software output only. It cannot measure speaker volume, acoustic feedback or microphone isolation.

On 2026-12-19 with Core 2026.12.2, both clock modes passed 130 checks each. Each local acknowledgement contained 76,487 samples and the remote reply contained 38,316. Replacing the spoken samples with equal-length silence in the test TTS failed the sample comparison for the remote lamp.

### Wake phrase in a spoken reply

Use the same agent and five clips as above. These modes turn on the local light, turn on the remote lamp and then turn off the local light.

```sh
for mode in wake-light-feedback:stepped wake-light-feedback; do
    tools/ha-core-check.sh target/x86_64-unknown-linux-gnu/release/opendot-agent "$mode" local/wake-word/okay_nabu.tflite local/light-clips
done
```

For the remote lamp the test TTS inserts two seconds of silence, “Okay Nabu” and another two seconds of silence before the prepared response. Each 16 kHz sample of the phrase appears three times at 48 kHz. Once the output has played the phrase, the test takes every third sample from the capture and requires an exact match with the clip preloaded in the agent. It then plays that clip into the open simulated microphone while the reply continues.

The microphone must advance through the entire phrase and the gate's retention interval before the response ends. Even a detection that the agent refuses counts as a failure. The test checks for extra capture starts, requests, transcripts and Assist runs through two seconds after playback. The next fresh wake phrase must still start the local off command. This tests a delayed copy at full volume. The software sink and microphone have no acoustic coupling.

On 2026-12-19 both clock modes passed 145 checks each with Core 2026.12.2. The count includes microphone status polls and can vary with timing. A control build omitted the responding, playing and quiet checks in `Voice::listening` only. It detected the replayed phrase, then refused the request in `Voice::wake`. The test failed on that detection.

On 2026-12-20 the HP host ran the five light modes once per mode and clock with the static x86-64 agent from f2e31cb, the same five synthetic PCM clips and stock Core 2026.12.2 in a loopback-only container. The stepped and host-clock runs used separate temporary directories and logs. All ten runs passed.

| Mode | Stepped clock | Host clock |
|---|---:|---:|
| `wake-light` | 81 | 81 |
| `wake-light:age50` | 81 | 81 |
| `wake-light-gap` | 105 | 105 |
| `wake-light-answer` | 132 | 132 |
| `wake-light-feedback` | 147 | 147 |

Both `wake-light-gap` runs ended the speech call on the partial command with `CancelledError`, with no transcript, intent or light change. In both `wake-light-answer` runs the output received each reply sample for sample: 76,487 samples for each local acknowledgement and 38,316 for the remote reply. Both `wake-light-feedback` runs saw no extra transcription or pipeline run. The totals differ from those of 2026-12-19 above; the check scripts were revised after those runs and the count includes polls, so compare only the two clocks. These are synthetic clips and the test speech engine on simulated timelines. They say nothing about arbitrary speech, acoustics or hardware.

The cancellation in `wake-light-gap` reached Core and the speech call ended. This differs from the lost stop in [Mute when the cancellation cannot reach Core](#mute-when-the-cancellation-cannot-reach-core), where stock Core finished recognition on a partial stream and reached `intent-start`.

### A stalled connection with Home Assistant

```sh
tools/ha-core-check.sh target/x86_64-unknown-linux-gnu/debug/opendot-agent stall
```

`tools/ha-core-stall-check.py` runs in the same isolation. A proxy on loopback between Home Assistant and the agent, in a process of its own, stops all data for 6 s in the middle of a sentence, twenty times, and the test STT takes 1.5 s to answer after the end of the audio. Each time the STT call has to be cancelled with no `stt-end` and no `intent-start` event, the connection kept, a `start` in the stall refused, no frame sent after the stop, and the next full run has to pass. Then: `stop` and `mute on` in a stall and without one, a stall after a whole sentence, which must show exactly one `intent-start`, and a lost connection with an immediate reconnect while the old STT call runs and with 5 s offline. Whether Core starts intent processing for the cut sentence after a real loss is printed as a note and is not a failure of the agent. The check reads pipeline events: `intent-start` shows that intent processing began, not that an action was carried out.

Result on 2026-12-19, x86-64 debug build, everything on one CPU: PASS, 798 checks, 22 stalls of 6 s (20 plain, one with `stop`, one with `mute on`). The agent of commit 4ea672d fails at the first stall. A separate test harness with the same stall gave the same picture in 20 stalls each: with the old agent Home Assistant saw a lost connection every time, and in all 10 stalls where the STT took 1.5 s that harness reported the command in the cut sentence as carried out; with the fixed agent the STT call was cancelled 20 times, with no reconnect and no command reported.

After the real loss with an immediate reconnect Core started intent processing for the cut sentence; after 5 s offline it did not (Limits). The stall check does not measure whether any action was carried out.

On 2026-12-20 the deadline changes passed 798 checks with Core 2026.12.2 and generated audio. All 22 mid-sentence stalls cancelled transcription and kept the connection open. Both disconnect cases reproduced the results above. In a separate encrypted loopback test with the default timers, the first client stopped answering pings but kept reading. It received 32 frames and a stop. A waiting client took over after ten seconds and completed a new three-frame run without receiving any of the earlier run. The ARM64 tests also check late pongs during streaming and handover and a source read that crosses the deadline.

### Immediate reconnection on stock Core

```sh
sh tools/ha-core-check.sh target/x86_64-unknown-linux-gnu/release/opendot-agent reconnect
```

This network-isolated test uses stock Core 2026.12.2, encrypted synthetic audio and a test recognizer delayed by 1.5 seconds. It cuts the connection during speech. The previous call must still be active when Core subscribes again. The immediate start must be refused without another pipeline or more audio. After the old end arrives the next command must deliver its exact PCM, complete one pipeline and return the satellite to idle. The earlier agent accepted the overlapping start. The new agent passed 63 checks in each of three runs, including two with a one-CPU container limit. Stock Core still started an intent for the interrupted sentence.

The repeated disconnect check follows Voice notice across a refused start, the old `RUN_END` and another loss while idle. Core must mark the sensor unavailable during the outage and show the warning again on a new subscription. The same check after a successful command requires `none`. Neither reconnect can start another pipeline. In the 118-check run both interrupted requests reached intent processing on stock Core. These observations establish that processing started, without measuring any action on a physical device.

The separate aioesphomeapi check takes over from an unresponsive client and waits for the two-second guard to expire. On a forced reconnect the replacement sends the old end instead. Both paths must reject the first overlapping request, stay silent after release and complete a fresh command. An encrypted Rust regression also omits `RUN_START` entirely. The previous agent accepted a new request immediately in that case.

### Cancelling incomplete speech in a disposable Core

```sh
sh tools/ha-core-check.sh target/x86_64-unknown-linux-gnu/release/opendot-agent loss
```

Only `loss` and `wake-light-loss` apply the [experimental Core patch](../tools/ha-core-loss.patch). It extracts the ESPHome satellite module from the pinned Core 2026.12.2 image, checks the original and patched SHA-256 values, and mounts the modified file read-only over that module in a network-isolated test container. The scratch directory is created under `target/` in the working directory and removed on exit. The stock image, other test modes and installed Home Assistant instances remain unchanged.

On entity removal the patch marks the satellite inactive and cancels its pipeline before awaiting superclass cleanup. The original implementation queued a normal end of audio. The patch also prevents the removed satellite from sending pipeline events to a disconnected or replacement client. Without that check the cancelled pipeline raised `ConnectionNotEstablishedAPIError` on its final event when the agent was killed.

The [loss test](../tools/ha-core-loss-check.py) uses a real encrypted agent with synthetic PCM and a test recognizer. It disconnects the stream with immediate reconnection, holds it offline for five seconds, disables the entry and kills the agent. Each case must have exactly one nonempty speech call ending with `CancelledError`, with neither a transcript nor an intent. A full command must complete before the first interruption and after each recovery. During an immediate reconnect the test queries status because a replacement subscription may already exist by the time the test sees the disconnect. It attempts a refused start during the enforced offline interval.

On 2026-12-20 the stock module failed the immediate reconnect case and Core started an intent. The patched module passed 154 checks after adding the bounded wait, including all four cancellations and five full commands. This is a candidate change to Core, shared by ESPHome satellites in that test container. It can discard an otherwise complete utterance if the entity disappears during recognition. It cannot retract an action already started, and the tests do not establish behavior with every speech engine or UDP satellite. The [stock Core limitations](#limits) still apply to users.

### Mute when the cancellation cannot reach Core

Both `reconnect` and `loss` also exercise a local mute during an encrypted request. After the test recognizer receives more than ten frames, a loopback proxy pauses forwarding in both directions. The agent mutes, aborts and enters draining while recognition is still active. The proxy closes both sockets before it resumes forwarding. This prevents delivery of the stop. After reconnection the agent must still refuse a start because it is muted. Neither reconnection nor unmuting may start another request. A fresh command must then work.

On 20 December 2026 the stock Core 2026.12.2 test passed 94 checks and the disposable patched Core test passed 185. Stock Core finished recognition and reached `intent-start` on a partial stream. The stock test records this outcome and checks agent recovery. The patched test requires cancellation without a transcript or intent and observed `CancelledError`. These tests use synthetic PCM and a recognizer that returns a fixed sentence on normal completion. Reaching the intent stage demonstrates a risk without establishing what a particular speech service would infer or whether a real appliance would act. One later run with delayed synthetic recognition saw stock Core turn on a template lamp after such a lost stop ([third virtual lamp experiment](#mute-with-a-lost-stop-in-a-third-virtual-lamp-experiment)).

A separate encrypted Rust test holds back the response to a streaming ping until after Mute. It requires another ping after the stop and checks the reconnect wait both with and without a response to that second ping. The previous implementation treated the delayed response as evidence of stop delivery and skipped the wait. Ping responses have no request ID. This check relies on ordered, single responses and cannot prove that Core discarded earlier speech.

### Two fixes for the voice check

`tools/ha-voice-check.py` was flaky on one CPU: "the answer that comes later finds no run" failed in 8 of 12 runs. The test and the agent each had a part in it, and they are fixed in separate commits. All numbers are from `x86_64` debug builds on one CPU; "loaded" means two more busy processes on that CPU.

| Agent | Check of 4ea672d | Check with the test fix |
|---|---|---|
| 4ea672d | 8 of 12 failed | 0 of 12 |
| with only the release before the socket closes | 0 of 12, loaded 2 of 10 | 0 of 12, loaded 0 of 10 |
| with both agent fixes | 0 of 12, loaded 2 of 10 | 0 of 12, loaded 0 of 10 |

- The agent closed the socket before it gave up the run, so a client that saw the end of the connection could still find the old run. This is a defect of the agent; the test fix only hides it, by waiting for the log line.
- The loaded failures are a fault of the check itself: it sent `RUN_END` for a finished run and started the next one while that message was still on its way. Events carry no run number, so no agent can tell the two apart, and the check has to wait.

Neither of the two changes does anything about the stalled connection, which needs the agent to send the stop.

### Stopping the agent with Home Assistant

```sh
tools/ha-core-check.sh target/x86_64-unknown-linux-gnu/debug/opendot-agent stop
```

`tools/ha-core-stop-check.py` runs in the same isolation and behind the same proxy. The test STT answers 1.5 s after the end of the audio. The check sends real signals, starts a new agent at once, and looks at the STT call, the pipeline, the exit status, the time and the log. It reads pipeline events: `intent-start` shows that intent processing began, not that an action was carried out.

| Signal comes | Home Assistant | Agent exits with 0 after |
|---|---|---|
| while idle | no pipeline | under 0.1 s |
| in the middle: SIGTERM five times, SIGINT, SIGTERM three times at once with SIGTERM and SIGINT again | STT cancelled, no `intent-start` | under 0.2 s |
| before the first frame, with the request still on its way | no audio, no `intent-start` | 2.0 s |
| right after a whole sentence | exactly one `intent-start` | 1.6 to 1.9 s, with the answer |
| the same with a 4 s STT | all audio taken; the check allows at most one `intent-start`, and the command can be lost (Limits) | 2.5 s |
| after and together with `stop` and `mute on` | STT cancelled, no `intent-start`, one abort | under 0.1 s |
| in a stall that ends after 1 s | STT cancelled, no `intent-start`; `start` refused meanwhile | 1.0 s |
| in a stall that outlasts the agent, also after the agent had aborted by itself | gets the stop from the kernel's buffers after the agent has gone: STT cancelled, no `intent-start` | 2.5 s |
| in a stall after which the connection dies | no stop arrives; the check prints whether intent processing started and does not assert it (Limits) | 2.5 s |
| after the connection is lost | no stop is possible; what happens with the sentence depends on the moment of the reconnect | under 0.1 s |

Result on 2026-12-19, x86-64 debug build, everything on one CPU: PASS, 329 checks, twice; no exit took longer than 2.6 s. The agent of commit c5a7b0c fails in each of the 13 scenarios (`--only` runs one) and in each of the 6 of `tools/ha-stop-check.py`, always ended by the signal itself. In the middle of a sentence Home Assistant then ended the STT call as `finished` instead of cancelling it, and with a stuck client intent processing started for the cut command.

The 4 s limit was tried once with an agent changed on purpose so that its ordered stop hangs: killed by SIGALRM after 4.0 s, in spite of repeated signals. Status 1 has not been seen. Not tested: the supervisor and the init service that send the signals, and an Echo.

### Premature end of the stream in two virtual lamp experiments

Two separate controlled experiments on 2026-12-20 asked what Core 2026.12.2 does when the audio of a request ends early. Both ran offline in a disposable Core container with the simulated `wake-light` fixture (wake phrase, a 0.75 s pause, "lights on"), template lamps and the test recognizer that matches the phrase. Each case is one trial without retries. No physical lamp, microphone or network took part. Every run except the complete-stream positive control was interrupted when the recognizer had received 1.4 s of a 2.0 s request. In each interrupted run the received audio by then already held the complete 671 ms command, and its last sample lay about half a second after the command ended. The cut was therefore not inside the phrase.

The first experiment ended the stream with a stop:

| Case | Core | Action at 1.4 s | Speech call | Pipeline events | Test lamp |
|---|---|---|---|---|---|
| Complete stream (positive control) | stock | none | finished, all 2.0 s | transcript, intent, `action_done` | off to on once |
| Local mute (control) | stock | mute: stop sent, agent stays alive | cancelled | no transcript, no intent | unchanged |
| SIGTERM | stock | agent stops, exit 0 | cancelled | no transcript, no intent | unchanged |
| SIGTERM | overlay | agent stops, exit 0 | cancelled | no transcript, no intent | unchanged |

In the three interrupted cases the agent sent a stop and the recognizer was never called. After SIGTERM the agent then exited with status 0, after mute it stayed alive. The other lamps stayed untouched. Neither mute nor SIGTERM had an effect on a lamp, although the received audio held the whole command; only the complete stream turned the test lamp on. The overlay is the disposable patch from the section Cancelling incomplete speech in a disposable Core. Its result did not differ from stock, so this experiment does not separate the two.

In the second experiment the agent was killed with SIGKILL at the same point, so no stop was sent:

| Core | Speech call | Recognizer | Pipeline events | Lamps |
|---|---|---|---|---|
| stock | finished | called once, returned "lights on" | `run-start`, `stt-start`, `stt-vad-start` | no lamp transition in the 8 s after the STT outcome |
| overlay | cancelled | not called | the same, then `run-end` | no lamp transition in the 8 s after the STT outcome |

On stock Core the stream ended normally and the recognizer matched the complete phrase after the agent was gone. The recorded events stop after `stt-vad-start`, with no `stt-end`, no `intent-start` and no `run-end`; these metrics do not show why. With the overlay Core ended the run and cancelled the speech call before recognition. The stock outcome depends on timing: this experiment recorded no `intent-start`, while in the `reconnect` check above, stock Core started intent processing when the satellite came back before recognition had ended.

These experiments establish only what the tables show. They say nothing about a stream cut inside the phrase, another speech engine, or the safety of any appliance. The lamps are template lamps, and `intent-start` is a Core pipeline event, not an executed action.

### Mute with a lost stop in a third virtual lamp experiment

A third controlled experiment on 2026-12-21 asked what happens when the recognizer already holds the complete phrase, the mute follows and the stop cannot reach Core. It ran offline in a disposable Core 2026.12.2 container with the simulated `wake-light` fixture and template lamps. The test recognizer matches the phrase and answers 5 s after its audio ends. Intent processing was live but could act only on template lamps. The `test_lamp` lamp is in the room of the satellite. The other two lamps, one in another room and one not exposed to Assist, stayed off in every case. No physical lamp, button, microphone, real speech engine or network took part.

Times are in seconds after T0, the moment the recognizer held 1.4 s (44,800 bytes) of the 2.0 s request. T0 is not the moment of a physical press. The mute was the simulated switch of the fixture, pressed with `press 100` right after T0. By T0 the audio already held the complete phrase. It matched "lights on" with a score of 0.98 against 0.60 for the other command and ended 0.448 s before the 1.4 s point.

| Case | Core | After T0 | Speech call | Recognizer | Pipeline events after T0 | Test lamp |
|---|---|---|---|---|---|---|
| Complete stream (control) | stock | nothing | finished at 5.610, 2.0 s of audio | called once at 5.616 | `intent-start` at 5.624, `intent-end` (`action_done`) at 5.685 | off to on at 5.676 |
| Stop delivered (control) | stock | mute pressed, proxy forwarding | cancelled at 0.134, 1.53 s of audio | not called | `run-end` at 0.134 | unchanged |
| Lost stop | stock | proxy paused, mute pressed, connection cut | finished at 5.119, 1.4 s of audio | called once at 5.130 | `intent-start` at 5.141, `intent-end` (`action_done`) at 5.198 | off to on at 5.188 |
| Lost stop | overlay | the same | cancelled at 0.124, 1.4 s of audio | not called | `run-end` at 0.124 | unchanged |

In both lost-stop runs the proxy between agent and Core stopped forwarding at T0, before the press. The agent logged its abort at 0.106 s after sending 47 frames (1.504 s of audio). The proxy closed both sockets at 0.115 s on stock and 0.114 s on overlay, and the Core client resubscribed at 0.120 s and 0.122 s. No agent bytes were forwarded on the old connection after T0, so the stop was undelivered. One chunk of 1,050 bytes from the agent was unread at the cut and failed to send. The record does not show whether it held a stop.

On stock Core the speech call finished normally about 5 s after the cut and the recognizer returned "lights on". Intent processing started at 5.141 s and the test lamp turned on at 5.188 s although the mute was on at both recorded checks. With the overlay, Core cancelled the speech call at 0.124 s, never called the recognizer and left every lamp unchanged for 8.009 s after the cancellation. The overlay is the [disposable patch](#cancelling-incomplete-speech-in-a-disposable-core). The delivered stop also cancelled the call on stock Core, while the complete stream turned the lamp on.

Mute stayed on wherever it was recorded. That was after the reconnect and at the end of the window in the stock lost-stop run, and at the end of the window in the overlay run and the delivered-stop control. The agent made no new request and Core opened no second speech call in any case. Every run was watched for at least 8 s after its speech call ended.

- Each reported case comes from a single run, so no result has a repeat to compare with.
- The first delivered-stop run is discarded as invalid. It sent `mute on`, which the fixture console refuses, so no mute happened. It behaved like the complete stream, with all 2.0 s received, the speech call finished at 5.606 s and the lamp on at 5.675 s. The case was rerun with `press 100` and only that rerun is reported above.
- The automatic verdict stored for the delivered-stop control was inconclusive. A race in the outcome detection of the check script reported the speech call as still listening at the 30 s limit, so the window ran 38.008 s. The same record holds the direct speech-call entry (cancelled at 0.134 s after 48,960 bytes), no recognizer call and no lamp change in the state events, the polling and the helper switches. Its re-analysis gives "no lamp change" over 37.874 s after the cancellation. The race was fixed for later cases, and both lost-stop runs received conclusive automatic verdicts, "acted" on stock and "no lamp change" on overlay.

These runs establish only what the table shows. They used synthetic PCM, a fixed 5 s recognizer delay, a simulated mute switch and template lamps. They say nothing about hardware, a physical button, a real speech engine, a stream cut inside the phrase or the safety of any appliance. Mute cannot retract speech that was already delivered to Core. After muting around a spoken command, check whether the action happened before repeating the command.

### Repeating the lost stop with a lamp in a check

The [third experiment](#mute-with-a-lost-stop-in-a-third-virtual-lamp-experiment) was a single run of a separate experiment script that is not in the repository. Its table stays as it was and the runs below do not add to it. Two modes of `tools/ha-core-check.sh` now repeat its lost-stop case from the repository.

```sh
for mode in wake-light-reconnect wake-light-loss; do
    tools/ha-core-check.sh target/x86_64-unknown-linux-gnu/release/opendot-agent "$mode" local/wake-word/okay_nabu.tflite local/light-clips
done
```

Use the agent, model and clips of the [spoken commands check](#spoken-commands-and-a-virtual-light) and run the command from the repository root. `wake-light-loss` mounts the [experimental Core patch](../tools/ha-core-loss.patch) in the same way as `loss`. It creates its scratch directory under `target/` in the working directory, so `target/` must exist there. The directory is removed on exit.

Both modes build the simulated `wake-light` fixture with a proxy between the agent and Core. Two complete commands, "lights on" and "lights off", must first switch the test lamp on and off. The test first runs a group of three interrupted requests, and the held cases described in [A stop against a recognizer that is still working](#a-stop-against-a-recognizer-that-is-still-working) follow. Each request presses the simulated mute with `press 100` once the recognizer holds a set amount of audio, and the recognizer answers 5 s after its audio ends. The first request waits for 1.4 s of audio and the proxy forwards the stop. After an unmute the second request waits for 0.6 s and the third waits for 1.4 s. In both of them the proxy is paused before the press and closes both sockets once the agent is draining, so the stop is lost.

The 1.4 s of audio covers the whole synthetic command clip and the 0.6 s is a prefix that ends inside it. The checks measure this on the synthetic samples. Before the mute the test recognizer must match the first 1.4 s to "lights on" and must match no command in the first 0.6 s. The STT must hold at least the audio waited for and no more than the agent sent, and its last sample must precede the press. For a lost stop that sample must lie inside the command clip for the 0.6 s request and at or beyond the end of the clip for the 1.4 s request. This measures a clip and does not judge speech, since a real engine might treat a different amount of audio as a complete phrase.

Both modes require the delivered stop to cancel the speech call. After each interrupted request the mute must still be on, the agent must start no further wake or request, Core must open exactly one speech call, the lamp in the other room and the unexposed lamp must stay off, and the test lamp must turn on exactly when intent processing started. An event observer and a polling observer must agree on every lamp. The polling observer must also still be running at each comparison, so a failed poller fails the run even when no lamp changed. A service observer records the `light` and `input_boolean` service calls. The test waits for the speech call to end and, when it finished, for the recognizer to return, because the speech call can report finished before the recognizer has returned. It then waits for the pipeline run to end, and each wait lasts at most 15 s. The recognizer must not be called unless the speech call finished, and then once, returning "lights on" for the whole clip and no text for the 0.6 s prefix. The pipeline must show `stt-end` exactly when the phrase was recognized and an error exactly when no text came back. Intent must start once, with a `light.turn_on` for the test lamp and an `input_boolean.turn_on` for its helper, when the phrase was recognized, and with no intent and no service call otherwise. The modes differ only for the lost stop.

`wake-light-reconnect` runs on stock Core and records the lost-stop outcome. The speech call may have finished or been cancelled and any other end fails the run. A cancelled call must show no `stt-end`, no intent, no service call and no lamp change. A finished call must follow the recognizer result, which means the recognized phrase with its intent and light service calls and the test lamp on for the whole clip, and an error with no intent, service call or lamp change for the 0.6 s prefix. The check prints whether intent processing started and what the test lamp did. `wake-light-loss` runs the same three requests with the overlay and requires cancellation in each. The speech call must end with `CancelledError` and show no `stt-end`, no intent and no lamp change.

On 21 December 2026 the HP host ran each mode once without retries with the first version of these checks, which had one lost-stop request and came before the 0.6 s request and the recognizer result, service call and endpoint checks. It used the static x86-64 agent from `f2e31cb`, the pinned Core 2026.12.2 image and a container with no network. `wake-light-reconnect` passed 101 checks and recorded that the speech call finished, intent processing started and the test lamp turned on. `wake-light-loss` passed 101 checks and cancelled the speech call with no intent and no lamp change. Both outcomes agree with the table of the third experiment, and each rests on a single run.

A later pair of runs on 21 December 2026 used the three-request checks above, once per mode and without retries. `wake-light-reconnect` passed 167 checks and `wake-light-loss` passed 165. On stock Core the delivered stop cancelled the speech call. In both lost-stop requests the speech call finished and the recognizer returned after it. The 0.6 s prefix ended in an error with no intent, no service call and no lamp change, and the 1.4 s request recognized "lights on", started intent processing and turned the test lamp on. With the overlay all three speech calls were cancelled and the recognizer was not called, with no `stt-end`, no intent, no service call and no lamp change. The STT held 19,200 bytes in the 0.6 s request and 44,800 bytes in the 1.4 s lost-stop request in both modes. In the delivered stop it held 48,960 bytes on stock and 48,000 bytes with the overlay. These runs came from the scratch copy that preceded a later change of check labels only. The change reworded the cancellation, clip extent and recognizer labels, an AST comparison found the logic identical, and the committed script was not run again.

These runs show only that the checks pass in this setup. They use synthetic PCM, a test recognizer that matches templates after a fixed 5 s delay, a simulated mute switch, template lamps and a proxy that cuts the connection. The clip extents are measurements of that synthetic audio. They say nothing about where a real speech engine would hear a phrase end or what it would make of a partial phrase. Stock cancellation is recorded and allowed, so `wake-light-reconnect` would also pass if another Core version or different timing cancelled the call. A finished call must now give the recognized phrase and its actions for the whole clip and an error with no action for the prefix. The overlay is a disposable patch and not a fix in any supported Core. Each result rests on one run per mode. Nothing here covers hardware, a physical button, a real speech engine or a cut inside a real phrase.

### A stop against a recognizer that is still working

Both modes of `tools/ha-core-check.sh` also ask what a stop can still change once Core has handed the audio to the recognizer. They run these cases after the interrupted requests above, with the same agent and proxy. The speech call of Core is a coroutine that can be cancelled. The test recognizer runs in a worker thread that the check holds and releases itself, so these cases do not depend on a fixed recognizer delay. In the muted cases the audio collection has reached its 64000-byte cutoff before the simulated mute switch is pressed with `press 100`, and the coroutine is still waiting on the held worker. The worker answers "lights on" and the test lamp is in the room of the satellite.

- **Control.** No mute is pressed. The worker is released, the coroutine returns and intent processing turns the test lamp on.
- **Delivered.** The proxy forwards the stop. Core cancels the coroutine while the worker is still held. After the release the worker returns its text, but no intent starts, no service call is made and the test lamp does not change.
- **Lost.** The proxy pauses before the press and then closes both sockets, so the stop is lost and the Core client resubscribes to the agent. The worker stays held for 3 s after the resubscription. On stock Core the coroutine was still waiting at the release, then returned, and the test lamp turned on. With the overlay it was cancelled and nothing happened. The check accepts a waiting or a cancelled coroutine on stock Core and requires cancellation with the overlay.
- **Standing still, early.** The proxy stops forwarding in both directions without closing a socket. After 1 s it forwards again while the worker is still held. The stop reaches Core on the same connection and Core cancels the coroutine with no action, in both modes.
- **Standing still, late.** The proxy stands still in the same way, but the worker is released before it forwards again. For 3 s the agent hears no event and keeps its connection. In the recorded runs of both modes, the coroutine returned in that time, the pipeline reached `stt-end`, one intent started, the `light.turn_on` and `input_boolean.turn_on` calls were made and the test lamp turned on. When the proxy then forwarded the stop, it added no recognition result, intent, service call or lamp change.

The late action was observed in the recorded runs, but the assertion does not demand it. Before the restoration the check requires either no intent, no service call and no lamp change, or exactly one intent with both service calls and the lamp turning on. A Core that cancels the coroutine safely would therefore pass as well. After the restoration the check requires that nothing is added, so the stop neither completes nor undoes anything. In both standing-still cases the mute stayed on. After an unmute a fresh command switched the lamp over the same connection, with no loss and no new subscription. Stock Core and the overlay behaved alike in both standing-still cases and differed only in the lost case.

On 21 December 2026 the HP host ran each mode once without retries and recorded the results apart from the earlier runs, which keep their own counts. The runs used the pinned Core 2026.12.2 image, an agent built from the older commit `f2e31cb`, a container with no network, synthetic speech and the simulated mute switch. `wake-light-reconnect` on stock Core passed 440 checks and `wake-light-loss` with the overlay passed 408. The cases use a held test recognizer, template lamps and a proxy. They say nothing about a real speech engine, another Core version, pauses much longer than a few seconds, hardware or a physical button.

## Limits

- Not tested with Jakub's Home Assistant, a real speech engine, playback or an Echo. The synthetic audio of the noise fixture is quiet noise, not speech, so a real engine would recognise nothing there. The light tests use known Flite clips and a test recognizer, so they say nothing about how a real engine hears speech.
- **A sentence cut by a lost connection may still reach intent processing. This is a defect of Home Assistant.** Home Assistant 2026.12.2 ends the audio stream normally when the device disconnects, so the speech engine takes the cut sentence as a whole one. Intent processing started when the device was back while the speech engine was still working. With the entry disabled in the middle of a run, the conversation agent processed the transcript once as well. The agent cannot prevent it, because the connection that would carry the stop is gone.
- This holds for a connection that is really lost, a disabled entry and an agent that is killed. Intent processing does not always start, and the SIGKILL experiment above recorded none. If the connection is dead at the moment of the stop, the stop cannot be delivered and intent processing may start for the sentence.
- **A stop on a connection that only stands still can come too late.** The connection is still there when the network recovers, so the agent can send the stop then. On a healthy connection the stop arrives promptly, as it does for `stop`, `mute` and an agent that is stopped with SIGTERM or SIGINT. After a standstill it reaches Home Assistant behind the audio that was sent before it.
- A stop cannot take back audio that Home Assistant already has or an action that Home Assistant has already started from it. After muting around a spoken command, check whether the action happened before repeating the command.
- In the [synthetic checks](#a-stop-against-a-recognizer-that-is-still-working) on Home Assistant 2026.12.2, a stop that reached Core while the recognizer was still working cancelled the speech call with no action. In the recorded runs, when the recognizer finished while the network stood still, Core ran intent processing and turned the test lamp on before the stop arrived, and the stop added nothing afterwards. The assertion would also accept a safe cancellation there. Those checks used known Flite clips, a test recognizer and one run per mode, so they say nothing about a real speech engine or hardware.
- **A complete command can be lost when the agent stops.** If the speech engine needs longer than the agent waits (2.5 s), Home Assistant 2026.12.2 cannot pass its next event to the device, and the exception ends the pipeline before intent processing starts. With a 4 s engine this happened in the check. The agent cannot wait for every engine within the 5 s of the service, and it does not report such a command as cut.
- **After a real loss, the old pipeline can end the next run.** If the old STT call is still running after the reconnect and a new run starts, the events of the old pipeline go to the new connection. They carry no run number, so the agent ends the new run without a stop, while Home Assistant keeps waiting for its audio; the satellite can stay in *listening* after the next start too. The two-second wait covers the tested immediate reconnect. Events arriving after that window or after an agent restart can still affect another run.
- A network that stands still longer than the idle timeout of the agent (90 s) or than Home Assistant's own keepalive allows ends as a lost connection, with the same consequence.
- QEMU user mode runs the ARM code on the host's kernel; timing on the Echo's CPU is not measured.
- The limits above are per run. Nothing limits how often a local user may call `start`.
