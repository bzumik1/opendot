# Voice satellite over the ESPHome native API

`opendot-agent serve --voice synthetic` makes the agent an Assist satellite for Home Assistant's ESPHome integration: it asks for a voice run, streams 16 kHz mono PCM through the encrypted API connection, follows the events and ends the run. This is the protocol half of the roadmap step in #21. **The audio is generated; the agent opens no microphone, speaker or other audio device**, and the feature is off unless the option is given.

```sh
opendot-agent serve --encryption-key-file PATH --voice synthetic
```

`synthetic` is the only accepted value. Without `--encryption-key-file` the agent refuses to start, also on loopback, so audio never travels in plaintext. Without `--voice` the agent behaves as before: no voice feature in `DeviceInfoResponse`, voice messages ignored, and the same read loop as without this change.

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
| `SubscribeVoiceAssistantRequest` | 89 | from the client | the client takes voice runs, or stops taking them |
| `VoiceAssistantRequest` | 90 | to the client | `start` true with flag `USE_VAD`, no wake word, volume multiplier 1; or empty (`start` false) to abort |
| `VoiceAssistantResponse` | 91 | from the client | port 0: send audio over the API; `error`: refused |
| `VoiceAssistantEventResponse` | 92 | from the client | pipeline events |
| `VoiceAssistantAudio` | 106 | to the client | 1024 bytes: 512 samples, 16-bit little-endian; `end` true after the last frame |
| `VoiceAssistantAnnounceFinished` | 120 | to the client | the spoken answer is over; `success` false, because nothing was played |
| `VoiceAssistantConfigurationRequest` / `Response` | 121 / 122 | both | answered empty: no wake words |

`DeviceInfoResponse` field 17 advertises `VOICE_ASSISTANT` (1) and `API_AUDIO` (4) only. `SPEAKER`, `TIMERS`, `ANNOUNCE` and `START_CONVERSATION` are not advertised because nothing plays or rings yet; `VoiceAssistantAudio`, timer and announcement messages from the client are ignored.

**Subscribe flag.** `api.proto` names 1 as the API audio flag of message 89, while aioesphomeapi sends 4. The agent takes either. A subscription with neither flag would need UDP audio and is ignored.

## A run

`start` → *requested* → (response, port 0) → *streaming* → *awaiting the end* → (`RUN_END`) → *idle*. An aborted run goes through *aborting* (the stop still has to be sent) and *draining*.

- Frames are paced at one per 32 ms, read from the source one at a time.
- An empty source sends `end` true, which aioesphomeapi reports as a stop without abort, so the pipeline finishes with the audio it has.
- `STT_VAD_END`, `STT_END` and any later stage stop the audio; the run then waits for `RUN_END`.
- `ERROR`, a UDP port in the response, no response within 10 s, no `RUN_END` within 60 s, more than 32 s of streaming, or a connection more than 1 s behind abort the run.
- After an abort the agent waits up to 2 s for `RUN_END`, as ESPHome does, so the end of the old run does not end a new one. A `RUN_END` later than that, or a surplus one, ends whatever run is active then: events carry no run number, and ending a run is the safe side.
- A response that arrives after the stop is answered with another abort, as ESPHome does.
- `RUN_START` may come before or after the response. Unknown events and events without a run are ignored. A malformed voice message closes the connection.

### The end of a spoken answer

Home Assistant shows the satellite as *responding* from `TTS_START` on and leaves that state only when the device says the answer is over, with message 120; `RUN_END` is not enough. Without the message the satellite stayed in *responding* for good, so automations that wait for *idle* never went on.

The agent sends message 120 once for every run that had a `TTS_START`, after the run is over and before the next one is requested. Nothing plays the answer yet, so the output ends when the run does and `success` is false: the message says "not going to play any more", not "played", and the log says `answer reported as not played`. ESPHome sends the same message with `success` true when its media player has finished. Home Assistant 2026.12.2 goes to *idle* either way and does not look at `success`. Playback (#26) has to send it at the real end of the sound, with `success` true only if it was played.

If the connection is lost before the run is over, no late message follows on the next connection.

### After stop or mute

`stop` and `mute` change the state under the same lock that the connection thread holds while it checks the state and writes one frame. When the command returns, no further audio frame is handed to the socket, only the abort. The lock is not held across a blocking write: the socket must report free space first. Frames written earlier may still be in the kernel's send buffer or on the network and cannot be recalled, so the client can receive up to that much audio after the command.

### Connection loss

A disconnect, an unsubscribe, a timeout or a protocol error ends the run, and it does not resume: after a reconnect the client subscribes again and the next run needs a new `start`. The mute state survives a reconnect and not an agent restart.

One client at a time gets the runs. A new subscription takes over from the old one, whose run is aborted. ESPHome instead refuses the second client; taking over keeps a half-open connection from blocking Home Assistant until the 90 s idle timeout. Only clients that hold the key get this far.

## Privacy and memory

- The log holds phases, event names, frame counts and reasons, never audio, recognised or spoken text, URLs, error texts from the client or the key. Nothing is written to disk.
- There is no audio queue: one 1 KiB frame on the stack and its encoded copies. Connections of a voice-enabled agent ask for a 16 KiB send buffer (Linux doubles the value), so a stalled client cannot pile up audio.

## Later work

- **Microphone** (#28): a second `AudioSource` behind a new `--voice` value. The source is created at `start` and dropped at every stop, mute or end of the audio, which is where a capture device would open and close. `read` runs under the voice lock, so it must not block; a capture thread with a small ring buffer has to sit behind it. The hardware mute state has to drive `mute`, with `unknown` when it cannot be read.
- **`media_player`** (#26): Home Assistant takes the format for spoken answers from the device's media player as long as `SPEAKER` is not advertised, and the URL arrives in `TTS_END`, which is ignored today. Playback goes over HTTP, not this connection. Echo cancellation or muting the microphone during playback is undecided.
- **mDNS**: nothing in the voice protocol depends on it, and no advertisement is added here. Voice support is announced only in `DeviceInfoResponse`, so a later `_esphomelib._tcp` record needs no voice field.
- Wake word, timers, announcements and continued conversation.

## Verification

Everything ran on loopback inside a Docker container.

| Layer | Covers |
|---|---|
| `cargo test`, module `voice` (18 tests, a `snow` client over Noise) | content and order of all frames; pacing; silence after `stop`, `mute on` and `mute unknown`, with the number of received frames equal to the number sent before the command; stop before the response; refusals, UDP port, timeouts; events; disconnect and reconnect; unsubscribe; takeover; a client that stops reading; malformed messages; console; off by default |
| `tools/ha-voice-check.py` (55 checks, real aioesphomeapi over Noise) | the same from Home Assistant's client library: the advertised features, PCM compared byte for byte with an independent generator in Python, graceful end and abort as `handle_stop` reports them, nothing for 0.5 s after stop or mute, `ReconnectLogic` across an agent restart, no key and no event text in the log |

Results on 2026-12-19 (Debian 12 container, Rust 1.100.0, Python 3.11.2, QEMU 7.2.22, `noiseprotocol` 0.3.1):

| Where | aioesphomeapi | Result |
|---|---|---|
| `cargo test`, voice tests, 60 runs, and 40 runs with 28 busy loops on 14 cores | none | no failure |
| `cargo test`, all 40 tests, 60 runs | none | no failure |
| `tools/ha-voice-check.py`, x86-64 debug build | 46.35.1 and 46.30.0 | PASS |
| the same, release `armv7-unknown-linux-musleabihf` under `qemu-arm` and `aarch64-unknown-linux-musl` under `qemu-aarch64` | 46.35.1 | PASS |
| `tools/ha-api-check.py` (88 checks, voice off), all three builds | 46.35.1 | PASS |

The release binaries are 520 604 bytes (armv7) and 509 992 bytes (aarch64). No crate was added.

`noise_session_reconnect_and_concurrency` was flaky up to commit 7681068: it opened four connections right after closing another one, while the server had not yet read that close and so rightly still counted the client. One of the four was then rejected as the fifth. The server is correct; the test now waits until the server's own slot count is zero, with a 5 s limit, instead of assuming or sleeping. The limit of four and the rejection of the fifth client are still checked. Pinned to one CPU, the old test failed in 191 of 200 runs and the new one in 0 of 500; unpinned, 15 of 200 and 0 of 500; with two more busy processes on the same CPU the new one failed in 0 of 200.

## Limits

- Not tested with a real Home Assistant, a real speech pipeline or an Echo. The synthetic audio is quiet noise, not speech, so a real pipeline would recognise nothing.
- QEMU user mode runs the ARM code on the host's kernel; timing on the Echo's CPU is not measured.
- The limits above are per run. Nothing limits how often a local user may call `start`.
