# Announcements from Home Assistant (software output)

First pass of the announcement path from Home Assistant to the agent (#21): an ESPHome media player that accepts `media_player.play_media` with `announce: true`, fetches a streamed WAV over HTTP, decodes it block by block and hands the PCM to a **software output**. Nothing reaches a speaker, ALSA or any audio device: the software output keeps the stream's clock and discards the samples. It exists so that the API, the stream handling, the limits and the timing can be tested before audio output (S45audio, `docs/audio.md` on the audio-output branch) is joined to it.

It is off twice over:
- it is compiled only with the Cargo feature `announce`, which is not a default feature; the default build has no media player, no `--announce-source` option and no new code (the release binary at f127b31 and with this change are the same size, 386,688 bytes on macOS arm64);
- even in a feature build it runs only with `serve --announce-source http://LOOPBACK-IP:PORT/PATH/`, the one approved test source.

The image, `S41`, mDNS, init and CI are unchanged. The design follows WallView's media player ([docs/media-player.md](https://github.com/bzumik1/wallview/blob/main/docs/media-player.md)); no code is taken from it.

```sh
cargo build -p opendot-agent --features announce
opendot-agent serve --mac 02:00:00:00:00:01 --announce-source http://127.0.0.1:8000/announce/
```

## What the API requires

From aioesphomeapi 46.35.1 (`api.proto`, `model.py`, `client.py`) and WallView's notes on Home Assistant 2026.11:

| Message | ID | Use |
|---|---|---|
| `ListEntitiesMediaPlayerResponse` | 63 | object id `announcer`, key FNV-1 of the object id, name `Announcer`, `feature_flags`, `supported_formats` |
| `MediaPlayerStateResponse` | 64 | key, `state`, `volume` |
| `MediaPlayerCommandRequest` | 65 | key, `has_command`/`command`, `has_media_url`/`media_url`, `has_announcement`/`announcement` |

- With API 1.11 or later aioesphomeapi takes `feature_flags` as is (older versions derive them from `supports_pause`); the agent answers 1.12, so it sets `PLAY_MEDIA | STOP | MEDIA_ANNOUNCE` (`0x101200`). Without `PLAY_MEDIA` Home Assistant does not offer `play_media`, without `MEDIA_ANNOUNCE` it does not pass `announce`.
- `supported_formats` lists `wav`, 48 kHz, mono, 2 bytes per sample, once for purpose default and once for announcement. Home Assistant (2024.10 or later) then sends not the source URL but a URL of its ffmpeg proxy (`/api/esphome/ffmpeg_proxy/…`) that transcodes to that format as a **chunked WAV with unknown sizes** (`0xFFFFFFFF` in the RIFF and data sizes, as ffmpeg writes to a pipe). The decoder accepts any 16-bit PCM WAV, 1 or 2 channels, 8–96 kHz, known or unknown sizes, and `WAVE_FORMAT_EXTENSIBLE` with the PCM subformat.
- An announcement is reported as `PLAYING`, not `ANNOUNCING`: WallView saw Home Assistant 2026.11.3's ESPHome integration raise a `KeyError` on `ANNOUNCING`. Not checked against a live Home Assistant here.
- `play_media` without `announce` is refused with a log line (only announcements are handled in this pass), as are pause, volume and mute; `STOP` stops the announcement.

## The path

`MediaPlayerCommandRequest` (API thread) → the player checks the URL against the approved source → a worker thread plays the local cue to the software output and reports `PLAYING` → HTTP GET → WAV header → 4 KiB PCM blocks to the software output → the output drains at the stream's clock → `IDLE`.

- **Local cue.** Every accepted announcement starts with a short cue generated in memory (880 Hz for 70 ms, then 1320 Hz for 90 ms, 48 kHz mono, −12 dBFS peak, 5 ms raised-cosine fades), before any network access, so an announcement has an audible start even when the source is slow or fails. It goes to the same software output.
- **Software output.** It is paced: a write returns when the output's clock is within 200 ms of the end of what was written, as a device buffer would, and the end of a stream waits until the last sample's time. So `PLAYING` lasts as long as the audio would, the HTTP stream is read at the audio rate (TCP backpressure holds the rest at the source), and stop and stall behave as they will with a real device.
- **States.** The API connection checks the player's state every 20 ms while it is subscribed and sends the latest state when it has changed; two changes within 20 ms reach Home Assistant as one (a source that fails within a few milliseconds shows only `IDLE`).
- **One announcement at a time.** A new announcement cancels the running one (`replaced`), `STOP` cancels it (`stopped`) and the state is `IDLE` at once; at most two worker threads exist (one ending, one starting), further commands are dropped with `busy`.

## Prepared recording and generated speech

The agent cannot tell a prepared file from text-to-speech, but its timing separates them. For every announcement it logs, measured from the moment the command was decoded:

```
announce: first block 406.2 ms after the command (cue 0.0 ms, source response 402.6 ms, decode 3.7 ms), 16000 Hz 1 ch
```

- `cue`: when the first block of the local cue reached the output;
- `source response`: when the HTTP response header arrived; for TTS this is Home Assistant generating the speech (and the ffmpeg proxy starting), for a prepared recording only the connection and the file opening;
- `decode`: from the response header to the first decoded PCM block, the agent's own share;
- `first block`: from the command to the first decoded block of the stream.

## Source policy and logs

- `--announce-source` must be `http://`, an IPv4 or IPv6 **loopback literal**, an explicit port and a path ending in `/`, with no user, query or fragment; anything else stops the agent at start (exit 1) without echoing the value.
- A command's URL must have the same scheme, host spelling and port and a path under that prefix; a query is allowed (Home Assistant's URLs carry a signature there). Refused: other hosts or ports, `localhost`, mapped IPv4, user info, fragments, `.`/`..` segments, `//`, backslashes, encoded `.`, `/` or `\`, spaces and control characters, more than 2048 bytes. A refused URL opens no connection.
- No redirects: a 3xx response ends the announcement (`redirect refused`) and its `Location` is not fetched. Only status 200 plays.
- The agent never logs a URL, path, query, token or audio, only fixed reasons (`HTTP status 404`, `stream stalled`, `not a WAV stream`, …) and the timings above.

## Limits

| Limit | Value |
|---|---|
| connect | 3 s |
| response header | 10 s from the request, at most 8 KiB, status line and headers |
| stall | 5 s without a byte once the body has started |
| chunk size line | 256 bytes |
| WAV header before the data chunk | 64 KiB, other chunks are skipped without buffering |
| memory per announcement | one 4 KiB PCM block, one 1 KiB read buffer, the cue (15 KiB, shared) |
| cancellation | checked every 50 ms while reading and every 10 ms while the output waits |

`Content-Length` and `Transfer-Encoding: chunked` together, two different lengths, another transfer coding or a chunk not followed by CRLF end the announcement with an error; a body shorter than its length or a chunked body without its last chunk ends as `stream ended early` after the audio received; a body without length or chunking is read to the close.

## Tests

`cargo test --features announce` (42 tests, 21 new for this; `cargo test` without the feature runs the 21 old ones unchanged):
- WAV: byte-by-byte input, unknown and known sizes, trailing partial frame, `LIST` chunks, extensible PCM, refused formats (MP3, AVI, float, 24-bit, 3 channels, 4 kHz and 192 kHz, data before fmt), every truncation of the header, the header limit, 64 MiB through one 4 KiB block;
- HTTP: the source policy, chunked bodies split at awkward places, length, read-to-close, short bodies, redirect, 404, malformed heads, the header limit, the response and stall limits, connection refused, cancel during a stalled read;
- player: the first block reaches the output while the source still holds the rest, response time kept apart from decoding, stop and replace within 200 ms, four failures each followed by a good announcement, a body that ends early, a stall, refused URLs open no connection, the worker bound, the software output's pacing and cancel;
- media player: commands decoded from bytes that aioesphomeapi's own protobuf encodes, the entity and state encoding.

`tools/announce-check.py BINARY [--default-binary BINARY] [--runs N]` runs the agent against aioesphomeapi and a local HTTP test source on loopback serving synthetic tones only:
- the default build refuses `--announce-source` and lists no media player; bad sources stop a feature build at start;
- the entity, its features and formats; the state starts `IDLE`;
- prepared recording (`Content-Length`, 2 s at 48 kHz): the source holds the body after 8 KiB until the agent has logged its first block; the API answers `DeviceInfoRequest` within 100 ms while it plays; it finishes with exactly 2.00 s of stream audio;
- generated speech (400 ms before the response, then chunked, unknown sizes, 16 kHz, 1 s delivered at real time): response time ≥ 400 ms, finishes with 1.00 s;
- an endless chunked stream for 6 s: RSS steady (1744 → 1408 KiB), the source's lead over the output bounded by socket buffers, the output's audio matches wall time; `STOP` gives `IDLE` within 2 ms and the source sees the connection close;
- a new announcement replaces a running one, which ends as `replaced`; the new one plays to its end;
- 404, redirect (not followed), MP3, 24-bit WAV and a stall (5.17 s) each end `IDLE`, each followed by an announcement that plays;
- six unapproved URLs (other port, other prefix, `localhost`, `https`, `..`, user info with the token): no request reaches the source and no state changes; `play_media` without `announce` is refused;
- neither the token, nor `http://`, `/announce/` or `localhost` appear in the agent's log.

Results on 2026-12-19, macOS arm64 host, release build, aioesphomeapi 46.35.1, 10 runs each, median [range], milliseconds:

| Source | cue | source response | decode | first block | `PLAYING` at the client |
|---|---|---|---|---|---|
| prepared recording | 0.1 [0.0–0.3] | 0.7 [0.5–1.5] | 0.0 [0.0–0.1] | 0.7 [0.5–1.5] | 22.0 [21.1–23.8] |
| generated speech (400 ms) | 0.0 [0.0–0.1] | 402.6 [400.7–404.4] | 3.7 [3.6–4.2] | 406.2 [404.7–408.0] | 22.2 [20.7–23.7] |

`PLAYING` at the client is the time from `media_player_command` to the state message in aioesphomeapi; about 20 ms of it is the state check interval. The 3.7 ms decode for generated speech is the test source sending the WAV header and the first audio as separate chunks. A debug build gives 3.6 ms and 408 ms first block. These are host numbers: the Echo's CPU and Wi-Fi are not measured.

The script ran with 84 checks (`--runs 10`) and passed; `tools/ha-api-check.py` passes unchanged (88 checks) against both the default build and a feature build without `--announce-source`.

## Not done, and what the next step needs

- An audio device: the software output is the seam (`announce::Sink`) for an ALSA output once S45audio and the speaker path (audio-output branch) are ready; volume, mute and a real buffer-fill measurement come with it.
- A live Home Assistant: its proxy URLs point at Home Assistant's own address, which the loopback-only policy refuses. Playing from Home Assistant needs an approved Home Assistant origin (and `https` with certificate checks if its URL is `https`), and encryption, since the API then listens on the LAN.
- Whether `tts.speak` and `assist_satellite.announce` pass `announce: true` to this entity, and the `ANNOUNCING` `KeyError`, are not verified against Home Assistant here.
- Music (non-announcement `play_media`), pause and resume, and announcements over music.
- CI does not build the feature yet; `cargo test --features announce` and `tools/announce-check.py` are run by hand.
- The Noise transport is not exercised by `announce-check.py`; the media player messages travel over the same `send` path as the other messages.
