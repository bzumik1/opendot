# Voice satellite over the ESPHome native API

`opendot-agent serve --voice synthetic` makes the agent an Assist satellite for Home Assistant's ESPHome integration: it asks for a voice run, streams 16 kHz mono PCM through the encrypted API connection, follows the events and ends the run. This is the protocol half of the roadmap step in #21. **The audio is generated; the agent opens no microphone, speaker or other audio device**, and the feature is off unless the option is given.

```sh
opendot-agent serve --encryption-key-file PATH --voice synthetic
```

`synthetic` is the only accepted value in the default build; the feature `simulated-voice-input` adds a simulated microphone pipeline ([voice-input.md](voice-input.md)), and `simulated-peripherals` simulated buttons, mute switch and LED ring ([voice-peripherals.md](voice-peripherals.md)). Without `--encryption-key-file` the agent refuses to start, also on loopback, so audio never travels in plaintext. Without `--voice` the agent behaves as before: no voice feature in `DeviceInfoResponse`, voice messages ignored, and the same read loop as without this change.

## Manual trigger

Commands are lines on the agent's stdin; answers go to stderr.

| Command | Effect |
|---|---|
| `start [FRAMES]` | starts a run of 1–937 frames of 32 ms (default 94, about 3 s) |
| `stop` | aborts the active run |
| `mute on`, `mute off`, `mute unknown` | sets the mute state; everything but `off` also aborts the active run |
| `status` | prints mute state, client, run number and phase, frames sent |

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
| `VoiceAssistantRequest` | 90 | to the client | `start` true with flag `USE_VAD`, no wake word, volume multiplier 1; or empty (`start` false) to abort |
| `VoiceAssistantResponse` | 91 | from the client | port 0: send audio over the API; `error`: refused |
| `VoiceAssistantEventResponse` | 92 | from the client | pipeline events |
| `VoiceAssistantAudio` | 106 | to the client | 1024 bytes: 512 samples, 16-bit little-endian; `end` true after the last frame |
| `VoiceAssistantAnnounceFinished` | 120 | to the client | the spoken answer or the announcement is over; `success` is true only if it was played to its end |
| `VoiceAssistantAnnounceRequest` | 119 | from the client | an announcement, only with an output |
| `VoiceAssistantConfigurationRequest` / `Response` | 121 / 122 | both | answered empty: no wake words |

`DeviceInfoResponse` field 17 advertises `VOICE_ASSISTANT` (1) and `API_AUDIO` (4) only. With the software output of [announcements.md](announcements.md#the-voice-satellite) it also advertises `ANNOUNCE` (16). `SPEAKER`, `TIMERS` and `START_CONVERSATION` are never advertised; `VoiceAssistantAudio` and timer messages from the client are ignored, and so are announcements without that output.

**Subscribe flag.** `api.proto` names 1 as the API audio flag of message 89, while aioesphomeapi sends 4. The agent takes either. A subscription with neither flag would need UDP audio and is ignored.

## A run

`start` → *requested* → (response, port 0) → *streaming* → *awaiting the end* → (`RUN_END`) → *idle*. An aborted run goes through *aborting* (the stop still has to be sent) and *draining*.

- Frames are paced at one per 32 ms, read from the source one at a time.
- An empty source sends `end` true, which aioesphomeapi reports as a stop without abort, so the pipeline finishes with the audio it has.
- `STT_VAD_END`, `STT_END` and any later stage stop the audio; the run then waits for `RUN_END`.
- `ERROR`, a UDP port in the response, no response within 10 s, no `RUN_END` within 60 s, more than 32 s of streaming, a connection more than 1 s behind, or a ping unanswered for 1 s abort the run.
- After an abort the agent waits up to 2 s for `RUN_END`, as ESPHome does, so the end of the old run does not end a new one. A `RUN_END` later than that, or a surplus one, ends whatever run is active then: events carry no run number, and ending a run is the safe side.
- A response that arrives after the stop is answered with another abort, as ESPHome does.
- Responses carry no run number either, and a late one could start the audio of a run that the client has not accepted. So every request has to be answered before the next one is sent: if the response is still missing when the 2 s after an abort are over, or when the client unsubscribes, the agent closes the connection. A run whose `RUN_END` comes before the response stays *draining* until the response is there.
- A second response with `error` or a UDP port aborts a run that is already streaming.
- `RUN_START` may come before or after the response. Unknown events and events without a run are ignored. A malformed voice message closes the connection.

### The end of a spoken answer

Home Assistant shows the satellite as *responding* from `TTS_START` on and leaves that state only when the device says the answer is over, with message 120; `RUN_END` is not enough. Without the message the satellite stayed in *responding* for good, so automations that wait for *idle* never went on.

The agent sends message 120 once for every run that had a `TTS_START`, after the run is over and before the next one is requested. Without an output nothing plays the answer, so it ends when the run does and `success` is false: the message says "not going to play any more", not "played", and the log says `answer reported as not played`. With the output of [announcements.md](announcements.md#the-voice-satellite) the message comes at the real end of the sound, with `success` true only if it was played. ESPHome sends the same message with `success` true when its media player has finished. Home Assistant 2026.12.2 goes to *idle* either way and does not look at `success`.

If the connection is lost before the run is over, no late message follows on the next connection.

### After stop or mute

`stop` and `mute` change the state under the same lock that the connection thread holds while it checks the state and writes one frame. When the command returns, no further audio frame is handed to the socket, only the abort. The lock is not held across a blocking write: the socket must report free space first. This divides the audio in two:

- **Before the command**: the frames counted by `frames sent` in the answer to the command. They are in the socket and cannot be recalled. What the client has not processed yet may lie in the agent's send buffer, on the network or in the client's receive buffer, so a slow client still processes it after the command.
- **After the command**: no sample. The source is dropped at once, so later samples are not read, let alone sent.

### A client that stops taking audio

The send buffer alone does not bound the first group. aioesphomeapi asks for a 2 MiB receive buffer, which holds a whole 30 s run, so a client whose program hangs looks fine to the socket: the agent went on sending until the end of the run. While it streams, the agent therefore sends a `PingRequest` at the start and then 0.5 s after the last answered one, and aborts the run if the answer takes more than 1 s. Clients answer pings by themselves, in order with the audio, so an answer also says that the frames before the ping were taken. At most about 1.5 s of audio can wait in front of a hanging client; a network that stands still for 1 s ends the run as well. If the client recovers, it gets these frames and the abort; the connection stays.

### Connection loss

A disconnect, an unsubscribe, a timeout or a protocol error ends the run, and it does not resume: after a reconnect the client subscribes again and the next run needs a new `start`. The mute state survives a reconnect and not an agent restart.

### One client has the voice

The first client that subscribes has the voice until it unsubscribes or its connection ends. Another client that subscribes is refused, as in ESPHome: it cannot take the voice from Home Assistant, not even for one run, and when it leaves, nothing changes for Home Assistant. The protocol has no refusal message, so only the agent's log shows it. The refused client stays connected and can use the sensor; it does not move up later and has to subscribe again once the voice is free.

ESPHome refuses at once. The agent first pings the current client, because a half-open connection, for instance after Home Assistant's host lost power, would otherwise keep the voice until the 90 s idle timeout while the new connection of the same Home Assistant stays without it for good:

- The current client answers: the new one is refused.
- It does not answer within 10 s: its connection is closed and the new client is subscribed. If the current client leaves by itself while the new one waits for the result, the new one is subscribed too. If several wait, the last one counts.

In no case does a run or its audio move to another client. The run of the closed connection is over, and the new client hears nothing before the next `start`. Every run has exactly one client from its request to its end, so a stop always goes to the client that got the audio.

## Privacy and memory

- The log holds phases, event names, frame counts and reasons, never audio, recognised or spoken text, URLs, error texts from the client or the key. Nothing is written to disk.
- There is no audio queue: one 1 KiB frame on the stack and its encoded copies. Connections of a voice-enabled agent ask for a 16 KiB send buffer (Linux doubles the value), so audio does not pile up in the agent; what can pile up at the client is bounded by the pings above.

## Later work

- **Microphone** (#28): a second `AudioSource` behind a new `--voice` value. The source is created at `start` and dropped at every stop, mute or end of the audio, which is where a capture device would open and close. `read` runs under the voice lock, so it must not block; a capture thread with a small ring buffer has to sit behind it. The hardware mute state has to drive `mute`, with `unknown` when it cannot be read.
- **`media_player`** (#26): Home Assistant takes the format for spoken answers from the device's media player as long as `SPEAKER` is not advertised, and the URL arrives in `TTS_END`. Playback goes over HTTP, not this connection, and reaches a software output only ([announcements.md](announcements.md)). The microphone and the output are never open together; interrupting an answer by voice needs echo cancellation and is undecided.
- **mDNS**: nothing in the voice protocol depends on it, and no advertisement is added here. Voice support is announced only in `DeviceInfoResponse`, so a later `_esphomelib._tcp` record needs no voice field.
- Wake word, timers and continued conversation.

## Verification

Everything ran on loopback inside a Docker container.

| Layer | Covers |
|---|---|
| `cargo test`, module `voice` (27 tests, a `snow` client over Noise) | content and order of all frames; pacing, batches and length; silence after `stop`, `mute on` and `mute unknown`, with the number of received frames equal to the number sent before the command; stop before the response; refusals, UDP port, timeouts; events; disconnect and reconnect; unsubscribe; a second subscriber, refused, also while several come during a run; a dead client that makes room, without its run; a client that stops reading; a client that takes audio without answering pings; late, missing, early and contradictory responses; the report of a finished answer; malformed messages; console; off by default |
| `tools/ha-voice-check.py` (131 checks, real aioesphomeapi over Noise) | the same from Home Assistant's client library: the advertised features, PCM compared byte for byte with an independent generator in Python, graceful end and abort as `handle_stop` reports them, nothing for 0.5 s after stop or mute, `ReconnectLogic` across an agent restart, no key and no event text in the log |

Results on 2026-12-19 (Debian 12 container, Rust 1.100.0, Python 3.11.2, QEMU 7.2.22, `noiseprotocol` 0.3.1):

| Where | aioesphomeapi | Result |
|---|---|---|
| `cargo test`, all 49 tests, 20 runs pinned to one CPU | none | no failure |
| `tools/ha-voice-check.py`, x86-64 debug build | 46.35.1 and 46.30.0 | PASS |
| the same, release `armv7-unknown-linux-musleabihf` under `qemu-arm` and `aarch64-unknown-linux-musl` under `qemu-aarch64` | 46.35.1 | PASS |
| `tools/ha-api-check.py` (88 checks, voice off), all three builds | 46.35.1 | PASS |

The release binaries are 524 244 bytes (armv7) and 511 544 bytes (aarch64). No crate was added.

### Pace of the frames

`tools/frame_pace.py` judges the arrival times of a whole run, in `ha-voice-check.py` at the client and in `ha-core-check.py` at the STT. The earlier check looked only at the total time and accepted an agent that sends ten frames at once every 320 ms. Now a run fails if

- it is more than 5 % shorter than its audio, or more than 10 % and 0.25 s longer;
- more than 20 % of the frames come less than half a frame (16 ms) after the one before. A short stall that the agent catches up passes; batches, even of two, do not.

The receiver shares a busy machine with the agent, so it measures how long its own event loop stood still. That time, and no other, is added to the tolerance, and a run in which it exceeds half the audio plus 0.25 s fails as impossible to judge. One of the first three runs with Home Assistant, before this was measured, took 4.44 s instead of 2.98 s at the STT. At least 0.46 s of that was on Home Assistant's side, as the agent aborts when it is more than 1 s late; the rest was not measured.

The rules are checked first on made-up timelines. Two agents changed on purpose, one with batches of ten and one at half speed, fail both `ha-voice-check.py` and `cargo test`; the old check passed the batches.

### Flaky reconnect tests

`noise_session_reconnect_and_concurrency` was flaky up to commit 7681068: it opened four connections right after closing another one, while the server had not yet read that close and so rightly still counted the client. One of the four was then rejected as the fifth. The server is correct; the test now waits until the server's own slot count is zero, with a 5 s limit, instead of assuming or sleeping. The limit of four and the rejection of the fifth client are still checked. Pinned to one CPU, the old test failed in 191 of 200 runs and the new one in 0 of 500; unpinned, 15 of 200 and 0 of 500; with two more busy processes on the same CPU the new one failed in 0 of 200.

`tools/ha-voice-check.py` had three races of this kind at commit 4ea672d: the report of a finished answer counted for the next run, a late `RUN_END` ended the next run, and a command came before the agent had noticed that the client was gone. Pinned to one CPU at nice 19 it failed in 22 of 24 runs. It now exchanges a request with the agent before and after it waits for the idle state, and waits for the logged end of the client: 15 of 15 runs pass, and 3 of 3 for aarch64 under QEMU. No condition or limit changed.

`tools/ha-api-check.py` had the same race after its refused client, hidden on an idle machine: pinned to one CPU that step failed in 27 of 100 runs. It now waits until the agent has logged the end of each connection instead of sleeping, and the agent logs `closed` only after the slot is free: 0 of 500.

The output of these checks, and what makes them fail at the very end, is in [voice-input.md](voice-input.md#output-and-end-of-the-checks).

### Real Home Assistant Core

```sh
RUSTFLAGS="-C target-feature=+crt-static" cargo build --locked --target x86_64-unknown-linux-gnu
tools/ha-core-check.sh target/x86_64-unknown-linux-gnu/debug/opendot-agent
```

The script starts the official Home Assistant 2026.12.2 image, pinned by digest, and runs `tools/ha-core-check.py` in it. A second argument, `simulated-ul9` or `simulated-ul9:stepped`, runs `tools/ha-core-input-check.py` instead; it needs an agent built with the feature `simulated-voice-input` and is described in [voice-input.md](voice-input.md). `announcements` and `answers` run `tools/ha-core-announce-check.py` and `tools/ha-core-answer-check.py`, described in [announcements.md](announcements.md). Everything in this document is about the default `synthetic` source. The agent has to be static because the image uses musl. `HA_IMAGE` selects another image. `HA_PULL=never` stops Docker from downloading it.

Isolation: a temporary Docker network made with `--internal`, with no default route and no working DNS server (both checked at the start); a read-only root file system; no capabilities; the configuration and two random keys in a `tmpfs` that disappears with the container. Nothing is published on the host. Home Assistant has no human user. `--network none` is not possible: `zeroconf` needs an interface with multicast.

| Real | Replaced |
|---|---|
| Home Assistant Core: its start-up, config entries, entity registry, state machine, `assist_pipeline`, `conversation`, `assist_satellite` | the speech engines: component `opendot_test` has an STT that records the audio and always answers "what time is it", and a TTS that returns 0.1 s of silence |
| the `esphome` integration with its config flow, and aioesphomeapi 46.30.0 over Noise on loopback | the microphone: the agent's `synthetic` source |
| the agent's binary, as a separate process | the person: the test calls the config flow in-process instead of the web interface, and types the agent's console commands |

Not covered: mDNS discovery, the web interface, playback (nothing fetches the TTS URL here; `answers` does), a network with loss or delay.

Checks: a wrong key is refused and the right one adds the device; the exact set of entities, where the wake word selects are unavailable; nothing starts by itself after subscribing; the PCM that the STT gets, byte for byte, and the pace at which it gets it; the pipeline events from `run-start` to `run-end` in Home Assistant and in the agent; the satellite states *listening*, *processing*, *responding*, *idle*; `mute on` and `mute unknown` during a run, with no transcript; the entry disabled and enabled during a run; a second client that subscribes during a run and leaves; the agent killed and restarted during a run. After a mute, a disabled entry and a restart, 2 s without audio, an STT call or a pipeline run, and then a full run after a new `start`. Home Assistant cuts audio into 10 ms pieces and drops an incomplete last one, so 94 frames reach the STT 256 bytes shorter and 95 frames reach it whole.

Result on 2026-12-19, x86-64 debug build: PASS, 169 checks, three runs in a row with the agent as documented here.

## Limits

- Not tested with Jakub's Home Assistant, a real speech engine, playback or an Echo. The synthetic audio is quiet noise, not speech, so a real engine would recognise nothing.
- **A sentence cut by a lost connection may still be acted on.** Home Assistant 2026.12.2 ends the audio stream normally when the device disconnects, so the speech engine takes the cut sentence as a whole one. With the entry disabled in the middle of a run, the conversation agent even processed the transcript. The agent cannot prevent this: the connection that would carry the abort is gone. `stop` and `mute` on a working connection do abort the pipeline before a transcript.
- QEMU user mode runs the ARM code on the host's kernel; timing on the Echo's CPU is not measured.
- The limits above are per run. Nothing limits how often a local user may call `start`.
