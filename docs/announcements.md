# Announcements from Home Assistant (software output)

Home Assistant speaks through the agent's one media player, `Announcer`: `tts.speak` or `media_player.play_media` with `announce: true` sends an ESPHome media URL, the agent fetches the WAV stream, decodes it block by block, scales it by the volume and mute of the same entity and hands the samples to a **software output**. The output keeps the stream's clock and discards the samples. No build opens ALSA, a speaker, a microphone or any other device, and no result below says anything about the Echo's sound.

It is off by default, and nothing in the image, init or CI turns it on:
- it is compiled only with the Cargo feature `announce`, which includes `simulated-output`; a build without it refuses the options and the output only takes volume and mute;
- a feature build plays only with all three of `--output simulated`, `--encryption-key-file` and `--announce-source`.

```sh
cargo build --locked -p opendot-agent --features announce
opendot-agent serve --encryption-key-file PATH --output simulated --announce-source http://127.0.0.1:8123/api/esphome/ffmpeg_proxy/
```

| Option | Meaning |
|---|---|
| `--announce-source http://LOOPBACK-IP:PORT/PATH/` | the one approved origin and path prefix |
| `--announce-capture FILE` | for tests: writes the scaled samples that reach the output as raw 16-bit little-endian PCM. The file must not exist, has mode 0600 and ends at 64 MiB; playback goes on without it. It holds whatever was spoken: use it with synthetic speech only. |

The fetching, decoding and announcement control came from the branch `ha-announcements` (#21); volume, mute, the key and the simulated output from the voice satellite. The design follows WallView's media player ([docs/media-player.md](https://github.com/bzumik1/wallview/blob/main/docs/media-player.md)); no code is taken from it.

## The entity

There is one media player, as before: object id `announcer`, name `Announcer`, the same key. An output without a player offers volume and mute; a player adds three features, so Home Assistant keeps the same entity and its settings.

| Message | ID | Use |
|---|---|---|
| `ListEntitiesMediaPlayerResponse` | 63 | `feature_flags` and, with a player, `supported_formats`: WAV, 48 kHz, mono, 2 bytes, for the default and the announcement purpose |
| `MediaPlayerStateResponse` | 64 | `IDLE` or `PLAYING`, volume, mute |
| `MediaPlayerCommandRequest` | 65 | volume, mute, stop, or one media URL with `announcement` |

- An announcement is reported as `PLAYING`, not `ANNOUNCING`: the ESPHome integration of Home Assistant 2026.12.2 has no mapping for `ANNOUNCING`, so reading the entity's state would raise a `KeyError` (read in its source, not provoked).
- Refused with a fixed reason: media without `announce` (music), an announcement mixed with a volume or a command, pause and other commands. After a refusal the agent sends the state again, so Home Assistant does not keep an assumed one.
- Any authenticated API client may announce, stop and set the volume. This does not touch the voice satellite, which still has exactly one subscribed client.

## The path

Command (API thread) → the URL is checked against the approved source → a worker thread writes a local cue and reports `PLAYING` → HTTP GET → WAV header → 4 KiB blocks → volume and mute → software output → the output plays out → `IDLE`.

- **Local cue.** Every accepted announcement starts with a cue generated in memory (880 Hz for 70 ms, 1320 Hz for 90 ms, −12 dBFS), before the source answers, so even a slow or failing source has an audible start. Volume and mute apply to it as well.
- **Volume and mute** are applied to the decoded samples immediately before the output, in pieces of 5 ms that each read the current level. 100 % passes them unchanged, any other level is the linear fraction truncated to 16 bits, and 0 % and mute are zeros. While something plays, a change of volume ramps over 20 ms; mute is immediate and unmute ramps. A muted announcement still runs for its whole length.
- **Software output.** A write returns when the output's clock is within 50 ms of the end of what was written, and the end waits for the last sample. So `PLAYING` lasts as long as the audio, the stream is read at the audio rate and TCP holds the rest at the source.
- **One at a time.** A new announcement ends the running one (`replaced`) and stop ends it (`stopped`); what was queued is discarded.
- **Reconnection.** The announcement and the level belong to the agent, not to a connection. If Home Assistant disconnects, the announcement plays on as long as its HTTP source does; a new connection gets the current state, volume and mute first. A restarted agent is idle and resumes nothing.

### Together with Assist

The voice input has priority, so that the agent never plays into a listening microphone:
- a run that starts, from the console or a button, ends the announcement first (`interrupted by the voice input`);
- while a run is starting, requested or streaming, an announcement is refused (`the voice input is open`);
- once the input is closed and the satellite only waits for the end of the answer, announcements are accepted.

When the agent stops (SIGTERM or SIGINT, [voice-satellite.md](voice-satellite.md#stopping-the-agent)), the running announcement ends first (`stopped`) and every later one is refused (`the agent is stopping`). Otherwise an announcement would go on, or a new one start, for up to 2.75 s while the agent waits for the client to end the run. The agent does not wait for the player's thread before it exits: the software output loses nothing by it, but a real output will need that wait.

Announcements never start a run, and the answer of a run is not played by itself: the satellite does not advertise `SPEAKER` or `ANNOUNCE` ([voice-satellite.md](voice-satellite.md)).

## Formats and Home Assistant's own conversions

Because `supported_formats` is set, Home Assistant sends the URL of its ffmpeg proxy (`/api/esphome/ffmpeg_proxy/DEVICE/ID.wav`), which delivers a chunked WAV of unknown length (`0xFFFFFFFF` sizes). The decoder accepts 16-bit PCM WAV, 1 or 2 channels, 8–96 kHz, known or unknown sizes, and `WAVE_FORMAT_EXTENSIBLE` with the PCM subformat.

Home Assistant converts speech to **MP3 by default** before the proxy turns it into WAV, so the samples are then not those of the TTS engine: one second of 48 kHz sound arrives as 49,536 samples. `options: {preferred_format: wav}` in `tts.speak` avoids it, and one second arrives as exactly 48,000 samples.

When Home Assistant cannot read the media, its proxy still answers 200 with an empty body; the agent reports `WAV header truncated`.

## Source policy and logs

- `--announce-source` must be `http://`, an IPv4 or IPv6 **loopback literal**, an explicit port and a path ending in `/`, with no user, query or fragment; anything else stops the agent at start without echoing the value.
- A command's URL must have the same scheme, host spelling and port and a path under that prefix; a query is allowed. Refused: other hosts or ports, `localhost`, mapped IPv4, user info, fragments, `.`/`..` segments, `//`, backslashes, encoded `.`, `/` or `\`, spaces and control characters, more than 2048 bytes. A refused URL opens no connection.
- A 3xx response ends the announcement and its `Location` is not fetched. Only status 200 plays.
- The agent never logs a URL, path, query, token or sample, only fixed reasons and timings.
- **What this does not limit:** the policy covers what the agent fetches. Home Assistant fetches the media a user or automation names before its proxy passes it on, so who may call `play_media`, and with what, is Home Assistant's decision.

For each announcement the agent logs the times since the command was decoded: `cue` (first block of the cue at the output), `source response` (HTTP response header; for speech this is mostly its generation), `decode` (from there to the first decoded block) and `first block` (their sum).

## Limits

| Limit | Value |
|---|---|
| connect | 3 s |
| response header | 10 s from the request, at most 8 KiB, status line and headers |
| stall | 5 s without a byte once the body has started |
| chunk size line | 256 bytes |
| WAV header before the data chunk | 64 KiB, other chunks are skipped without buffering |
| memory per announcement | one 4 KiB PCM block, a scaled piece of 5 ms, one 1 KiB read buffer, the cue (15 KiB, shared) |
| concurrent announcements | at most two worker threads (one ending, one starting); more is refused as busy |
| cancellation | checked every 50 ms while reading and every 10 ms while the output waits |

`Content-Length` and `Transfer-Encoding: chunked` together, two different lengths, another transfer coding or a chunk not followed by CRLF end the announcement with an error; a body shorter than its length or a chunked body without its last chunk ends as `stream ended early` after the audio received; a body without length or chunking is read to the close.

## Tests

All audio is synthetic, and both scripts compare every captured sample with the expected tone at the expected level.

`cargo test -p opendot-agent --features announce` covers the WAV and HTTP parsers and their limits, the source policy, the scaled samples, changes of level, stop and replacement, failures, the voice input's priority, the media player messages encoded by aioesphomeapi, and the refused options.

### The API client

```sh
cargo build --locked -p opendot-agent && cp target/debug/opendot-agent default-agent
cargo build --locked -p opendot-agent --features announce
python -I tools/announce-check.py target/debug/opendot-agent --default-build ./default-agent
```

It needs aioesphomeapi (46.35.1 was used), listens on loopback only and speaks Noise to the agent. It checks:
- the refused options of both builds, the entity, its features and the first state;
- exact samples at 100, 50, 7 and 0 % and muted, of a prepared recording and of a generated, chunked stream;
- changes of volume and mute in a running stream: exact before, exact again at most 20 ms later;
- an endless stream: real time, steady memory, stop; replacement by a new announcement;
- a cut body, a stall, a reset, 404, a redirect, no WAV and 24-bit WAV, each followed by an announcement that plays;
- unapproved URLs and music: no request reaches the source;
- the voice input: interruption, refusal, the STT stream unchanged and a single voice client;
- a reconnection in the middle without a lost sample, and no URL, path, token or key in the log.

### Everything at once

```sh
cargo build --locked -p opendot-agent && cp target/debug/opendot-agent default-agent
cargo build --locked -p opendot-agent --all-features
python -I tools/ha-combined-check.py target/debug/opendot-agent --default-build ./default-agent
```

The other checks cover one function each. This one runs one agent with the voice input, buttons, mute and ring, output volume, announcements, sensors and mDNS together, with the source `synthetic` and with the simulated microphone array, over files and loopback only. It needs aioesphomeapi; `--runner qemu-aarch64` runs an ARM build. It checks:
- nothing turns itself on: with the options of the service both builds offer the uptime sensor only, each option turns on only its own function, the default build refuses the gated options, and the supervisor and the image build pass no such option or feature;
- an agent with everything on starts no run, fetches nothing and plays nothing until it is asked;
- an announcement while a button changes the volume and the sensors change; a run that takes over from it; an announcement refused during the run; the mute switch; an announcement while muted;
- SIGTERM when idle, SIGTERM and SIGINT then SIGTERM during an announcement, SIGTERM during a run, and SIGTERM while a run waits for its answer and an announcement plays: status 0 within 1.5 s, one abort at most, no sample, frame or request afterwards, and the ring released.

### Home Assistant itself

```sh
RUSTFLAGS="-C target-feature=+crt-static" cargo build --locked -p opendot-agent --features announce --target x86_64-unknown-linux-gnu
tools/ha-core-check.sh target/x86_64-unknown-linux-gnu/debug/opendot-agent announcements
```

This is the isolated Home Assistant of [voice-satellite.md](voice-satellite.md#real-home-assistant-core): the official 2026.12.2 image in an `--internal` Docker network with no route out, no capabilities and no published port. With `HA_IMAGE=IMAGE_ID HA_PULL=never` it uses only an image that is already there. The test TTS engine returns a 48 kHz tone for the message `tone FREQUENCY SECONDS`. The agent is approved for Home Assistant's ffmpeg proxy on loopback and nothing else.

The script calls Home Assistant's own actions and compares its entity and the captured samples: `tts.speak` at 100 and 35 % and muted, `play_media` with a media source, the default MP3 path (the capture at 25 % equals the scaled capture at 100 %), volume and mute during speech, `media_stop`, music and unreadable media, an Assist run during speech and speech during a run, the config entry disabled and enabled during speech, and a killed and restarted agent.

## Results

2026-12-19, x86_64 Linux container, one shared core at the lowest priority:

| Check | Result |
|---|---|
| `announce-check.py`, debug build, with `--default-build` | PASS, 161 checks |
| `announce-check.py --runs 10`, release build, without it | PASS, 239 checks |
| `ha-core-check.sh … announcements` | PASS, 158 checks, twice |
| `ha-core-check.sh … synthetic`, the same agent | PASS, 169 checks |
| `ha-combined-check.py`, debug and release build, and release aarch64 under QEMU | PASS, 174 checks each |
| the same on an agent that stops only the voice | fails twice of two: an announcement is accepted while the agent stops |

The rows with `ha-core-check.sh` are from before the announcements were joined with the sensors and the service; that combination has not run against Home Assistant itself.

In the release run volume changes were exact again after 20.0 ms and mute at once, both starting with the next captured samples; the output kept real time (1.000), resident memory stayed at 2.8 MiB, and stop was reported after 3 ms. Times in milliseconds, median [range] of 10:

| Source | cue | source response | decode | first block | `PLAYING` at the client |
|---|---|---|---|---|---|
| prepared recording | 0.1 [0.1–0.1] | 0.6 [0.4–3.8] | 0.0 [0.0–3.8] | 0.6 [0.5–4.2] | 2.8 [2.6–6.0] |
| generated speech (400 ms) | 0.1 [0.1–0.1] | 401.3 [400.6–401.7] | 0.0 [0.0–0.1] | 401.3 [400.6–401.7] | 2.6 [2.6–3.7] |

With Home Assistant the first decoded block came 35–52 ms after the command (debug build); nearly all of it is ffmpeg starting in its proxy. These are host numbers: the Echo's CPU and Wi-Fi are not measured.

## Not done

- A real output. `announce::Sink` is the seam for ALSA; the amplifier, its safe level, echo and the real buffer are open, and the 50 ms lead is an assumption.
- A Home Assistant on another machine: the loopback-only policy refuses its address. Playing from it needs an approved LAN origin, and certificate checks if it uses `https`.
- `assist_satellite.announce`, continued conversation and playing the answer of an Assist run.
- Music, pause and resume, and announcements over music.
- CI does not run the two scripts.
