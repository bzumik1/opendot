# Announcements from Home Assistant

Home Assistant speaks through the agent's one media player, `Announcer`: `tts.speak` or `media_player.play_media` (with `announce: true` for an announcement, without it for plain media) sends an ESPHome media URL, the agent fetches the WAV stream, decodes it block by block, scales it by the volume and mute of the same entity and hands the samples to a **software output**. The spoken answer of an Assist run and `assist_satellite.announce` take the same path ([below](#the-voice-satellite)). That output keeps the stream's clock and discards the samples. A build with `speaker-output` can hand the same samples to the amplifier instead ([below](#the-speaker-output)). It has played into a virtual ALSA card only, and no result below says anything about the Echo's sound.

Announcements are off by default. The voice workflow enables software output in isolated tests.
- it is compiled only with the Cargo feature `announce`; a build without it refuses the options and an output only takes volume and mute;
- an `https` source on another machine needs one more Cargo feature, `announce-https`, and its own options ([below](#home-assistant-on-another-machine)); CI compiles it but never runs it with a source;
- a feature build plays only with all three of `--output simulated` (or `--output simulated-dl2`, [below](#the-dl2-format), or `simulated-speaker`, the same with [a fixed ceiling](media-player.md#loudness)), `--encryption-key-file` and `--announce-source`. A voice satellite may leave the source out: then it [picks](#which-way-an-answer-takes) how the answers come. `--media-source` always needs one;
- a build with `speaker-output` and without `simulated-output` has no simulated output: its only choice is `--output speaker`.

```sh
cargo build --locked -p opendot-agent --features announce
opendot-agent serve --encryption-key-file PATH --output simulated --announce-source http://127.0.0.1:8123/api/esphome/ffmpeg_proxy/ --announce-source http://127.0.0.1:8123/api/tts_proxy/
```

Both sources are needed for everything: the ffmpeg proxy for `media_player` announcements and for any media or sound of `assist_satellite.announce`, the TTS proxy for spoken answers and for announced messages. With the first one only, an answer is refused and reported as not played.

| Option | Meaning |
|---|---|
| `--answer-way auto\|https\|connection` | with `--voice`: [how the answers come](#which-way-an-answer-takes). `auto`, the default, picks; `https` only downloads; `connection` takes the sound from the [encrypted connection](#answers-over-the-connection) and needs an output and `--encryption-key-file` |
| `--announce-source http://LOOPBACK-IP:PORT/PATH/` | an approved origin and path prefix; can be given more than once |
| `--announce-source https://HOST[:PORT]/PATH/` | with `announce-https` only: the same for a Home Assistant on another machine |
| `--announce-ca FILE` | with `announce-https` only: the only CA certificates that are trusted. Required with an `https` source; without any source it is used for the address Home Assistant names instead of the public authorities |
| `--announce-address NAME=IP` | with `announce-https` only, required when `HOST` is a name: the fixed address of that name |
| `--media-source http://PRIVATE-IP:PORT/PATH/` | plain media only, never announcements or answers, from one server in the home network such as [Music Assistant](media-player.md#music-assistant); up to four paths |
| `--announce-capture FILE` | for tests: writes the scaled samples that reach the output as raw 16-bit little-endian PCM. The file must not exist, has mode 0600 and ends at 64 MiB; playback goes on without it. It holds whatever was spoken: use it with synthetic speech only. |

The fetching, decoding and announcement control came from the branch `ha-announcements` (#21); volume, mute, the key and the simulated output from the voice satellite. The design follows WallView's media player ([docs/media-player.md](https://github.com/bzumik1/wallview/blob/main/docs/media-player.md)); no code is taken from it.

## The entity

There is one media player, as before: object id `announcer`, name `Announcer`, the same key. An output without a player offers volume and mute; a player adds playback, transport, queue and announcements, so Home Assistant keeps the same entity and its settings.

| Message | ID | Use |
|---|---|---|
| `ListEntitiesMediaPlayerResponse` | 63 | `feature_flags` and, with a player, `supported_formats`: WAV, mono, 2 bytes, 48 kHz for the default purpose and [no rate](#the-format-that-is-asked-for) for the announcement purpose |
| `MediaPlayerStateResponse` | 64 | `IDLE`, `PLAYING` or `PAUSED`, volume, mute |
| `MediaPlayerCommandRequest` | 65 | volume, mute, stop, [play, pause, repeat and queue](media-player.md#the-entity), or one media URL, with `announcement` true (an announcement) or unset or false (plain media) |

- An announcement is reported as `PLAYING`, not `ANNOUNCING`: the ESPHome integration of Home Assistant 2026.12.2 has no mapping for `ANNOUNCING`, so reading the entity's state would raise a `KeyError` (read in its source, not provoked).
- Refused with a fixed reason: a media URL mixed with a volume or a command (`media comes alone in its command`), unknown commands, a URL that is not approved. After a refusal the agent sends the state again, so Home Assistant does not keep an assumed one.
- The same player, origins, key and options serve both kinds; there is no second switch. A build or start without a player refuses media of either kind (`media and announcements are not supported`).
- Any authenticated API client may announce, stop and set the volume. This does not touch the voice satellite, which still has exactly one subscribed client.

### Output health

When playback is configured the agent also publishes the read-only diagnostic binary sensor `output_problem` (name `Output problem`, device class `problem`). A volume-only output omits it. The sensor is off for a fresh player. Ordinary stops and recoverable source errors leave it off. If the sink cannot confirm a halt, the sensor turns on and stays on for the life of that agent process. Each subscriber gets the current state on subscription and a change on failure, even if the media player was already idle.

Check this diagnostic before treating an idle media player as ready for another request. A failed output prevents playback, manual voice starts and wake word starts. The [panel](voice-peripherals.md) reports blocked voice control when unmuted. Changing volume or reconnecting cannot clear the failure. Shutdown returns status 1. A new process starts with fresh state. A restart alone cannot prove that a physical device has stopped emitting sound.

#### Reproducing a failed stop

Run `HA_PULL=never sh tools/test-ha-output-failure.sh` from a committed checkout on x86-64 Linux with Git, Python 3, Rust 1.100, the locked crates cached and the pinned Home Assistant image already available to Docker. The test archives HEAD in a temporary directory, makes the software sink report unhealthy after discard in that copy, and builds a static agent with all features. Its target directory and source copy are removed on exit. The ordinary agent has no option for inducing this fault. Starting `tools/ha-core-check.sh AGENT output-failure` with an ordinary agent cannot succeed: the check waits for `output failed permanently`, which the ordinary software sink never reports, and ends with `FAIL: timeout: agent reports 'output failed permanently'`. One earlier run with an ordinary agent passed 35 checks before that timeout; the number is a single observation, not a guaranteed count.

On revision `0f82422` the isolated Home Assistant Core 2026.12.2 test passed 67 checks. It stopped speech after the cue, observed the output problem while the simulated ring remained healthy, disabled and re-enabled the integration, and checked that the same diagnostic remained on. A subsequent announcement and manual start were refused. SIGTERM yielded status 1. The entity went unavailable until Home Assistant connected to a fresh agent. The same sensor then returned to off and the new agent played a one-second reference exactly.

On 21 December 2026, at `6d10586`, with `tools/ha-core-check.sh` changed to start the container with `--network none` and no Docker network created, the same test built from a private archive passed 69 checks in one run: static x86-64 release build with all features, the same software-sink change and the pinned Core 2026.12.2 image from the local cache. The container had no network, a read-only root file system, no capabilities, `no-new-privileges` and no published port. The failure stayed on the diagnostic across a reconnect, a later announcement and manual start were refused, SIGTERM yielded status 1, and a fresh agent cleared the diagnostic and played the one-second reference exactly.

Also on 21 December 2026, `wake-media:stepped` with the same wrapper, an unmodified static agent built earlier (SHA-256 `23593d43...`), the pinned Okay Nabu model and synthetic PCM passed 105 checks in one run.

Earlier runs with the same wrapper change and the same unmodified agent, made before the two tests above, passed `media` (143 checks), `stop` (332), `stall` (852), `simulated-dl2` (175), `simulated-dl2:control` (31) and `https` (161).

The unmodified all-feature agent passed 275 Home Assistant announcement checks, 141 plain media checks and 103 stepped wake and media checks with synthetic speech. The combined API test passed 202 checks. The host agent passed 435 tests including the opt-in cases, ARM64 user emulation passed 235 selected tests, and the separate playback lab passed 26 host tests. The injected failure uses a software sink. The [loopback checks](player-loop.md) exercise ALSA separately.

Incremental Buildroot builds produced 6774784 bytes of SquashFS by default and 7266304 bytes with HTTPS. Both kernels accepted their own system and rejected the other system and the stock loader policy. Each FIT had 15 configurations signed with a disposable test key. Under ARM64 user emulation both extracted agents advertised only uptime across two encrypted sessions without playback options. With the player enabled, the extracted HTTPS agent passed 159 Home Assistant checks. No physical Echo was used.

## The path

Command (API thread) → the URL is checked against the approved source → a worker thread writes a local cue and reports `PLAYING` → HTTP GET → WAV header → 4 KiB blocks → volume and mute → software output → the output plays out → `IDLE`.

- **Local cue.** Each accepted announcement with `announcement` true starts a local cue (880 Hz for 70 ms, 1320 Hz for 90 ms, −12 dBFS). The player writes and drains it while opening the source. Volume and mute apply to the cue.
- **Volume and mute** are applied to the decoded samples immediately before the output, in pieces of 5 ms that each read the current level. 100 % passes them unchanged, any other level is the linear fraction truncated to 16 bits, and 0 % and mute are zeros. During playback, volume changes and unmute ramp over 20 ms. Mute skips the ramp from the next piece that sees the change. Audio already handed to a buffered output can still play. A muted announcement still runs for its whole length.
- **Software output.** A write returns when the output's clock is within 50 ms of the end of what was written, and the end waits for the last sample. So `PLAYING` lasts as long as the audio, the stream is read at the audio rate and TCP holds the rest at the source.
- **One at a time.** A new announcement or spoken answer ends the running one (`replaced`) and stop ends it (`stopped`); what was queued at the output is discarded. Plain media is paused meanwhile and continues afterwards.
- **Reconnection.** The announcement and the level belong to the agent, not to a connection. If Home Assistant disconnects, the announcement plays on as long as its HTTP source does; a new connection gets the current state, volume and mute first. A restarted agent is idle and resumes nothing.

### Together with Assist

The voice input has priority, so that the agent never plays into a listening microphone:
- a run that starts, from the console or a button, ends the announcement first (`interrupted by the voice input`); plain media is only paused;
- while a run is starting, requested or streaming, an announcement is refused (`the voice input is open`), and plain media waits until the run and its answer are over;
- once the input is closed and the satellite only waits for the end of the answer, announcements are accepted.
- the [wake word](wake-word.md) is not listened for while an announcement, an answer or plain media sounds, so the agent does not hear itself; a button or the console can still interrupt.

**The start waits for the output.** Ending a job does not release the output: `playing` turns false at once, but the job's worker thread may still write, drain or discard, and a replaced or cancelled worker waits for the one before it. The player therefore also reports `quiet`, true when the count of active and reserved workers reaches zero, counting those of replaced and cancelled jobs, and plain media has released the output, and a run starts in this order:
1. A start (console, button, wake word) checks what does not need the input (the agent is not stopping, the mute state, the ring, the length, a subscribed client, no active run). If the player is not quiet it interrupts the playback.
2. If it is still not quiet the run enters `starting` without a source: the input is not opened, no sample is queued for it and no run request is sent. The input counts as open (`the voice input is open` for a new announcement; new media waits), so nothing new can sound meanwhile, and a second start is refused as busy.
3. The satellite looks again every frame (32 ms). Once the worker count reaches zero it checks output health again, then opens the input if healthy and sends the run request as for a start without playback; the response deadline (10 s) then runs from that moment. If the workers are not gone within the response deadline the run ends idle with `the playback did not release the output` and no source was ever opened.
4. A stop, a mute, a stopping agent, a lost ring, a new announcement, a disconnect or an unsubscribe while it waits ends the run idle at once and the source is never opened, also when the playback ends a moment later. The report for an interrupted answer or announcement (message 120, not played) is still sent first.
5. Without playback, or with a quiet player, nothing changes: the input is opened in `start`, a closed input is refused as `the input is not open`, and the player is interrupted as before. While workers are still alive the input cannot be probed without opening it, so a start with a closed input is accepted and ends idle (`not started, the input is not open`) once they are gone.

The wake word is held back by `quiet` as well as by `playing`: it is not listened for, and a wake word heard before the workers were gone is outdated. Every announcement or speech the player accepts, and every start or continuation of plain media at the output, also counts up a generation of the player, and the token that the voice satellite hands to the wake word listener is the sum of its own epoch and that generation. A wake word that was heard before a playback came and went, even one that began and ended between two hearings, finds a different token and is outdated, because the audio it was decided on may hold the sound of that playback.

When the agent stops (SIGTERM or SIGINT, [voice-satellite.md](voice-satellite.md#stopping-the-agent)), the running announcement or spoken answer ends first (`stopped`) and every later one is refused (`the agent is stopping`, for the voice satellite `the agent stops`), also the answer of a command that is already complete. Message 120 then says not played. Otherwise an announcement would go on, or a new one start, for up to 2.75 s while the agent waits for the client to end the run. The signal thread requests cancellation, closes voice and waits for both. It joins playback workers under the [shutdown deadline](voice-satellite.md#stopping-the-agent).

**Output failure.** The player records a failed PCM halt before releasing the output lock. A queued replacement checks the latch under the same lock before contacting its source. Later announcements, media and speech are refused. The wake listener loses eligibility, manual starts are refused and a waiting start returns to idle without opening the input. Voice checks health after checking worker quiescence. It never needs the PCM lock. A successful cancellation or an underrun with a successful halt allows reuse. Only a new process clears a permanent failure. See the [fault injection results](player-loop.md#output-failure-and-shutdown).

A run that waits for the end of plain media goes through the same steps. Announcements and plain media never start a run.

## Plain media

`media_player.play_media` without `announce: true` (the field left out or false) plays through the same player, volume, output and log rules, but as media: it is paused for the microphone and for speech instead of being replaced, and it has pause, a queue and repeat. It has no cue, and a media URL is accepted only without a volume or another command. [media-player.md](media-player.md) describes it, with Music Assistant, its own limits and the option `--media-source`.

## The voice satellite

With an output and a source the agent also plays what the voice satellite is given: the answer of a run (the URL in `TTS_END`, or [early](voice-satellite.md#the-end-of-a-spoken-answer) the URL in `RUN_START`) and `assist_satellite.announce` (message 119: an optional sound, then the message). Decoder, volume, mute, output, source policy, limits and logs are those above. What differs:

- **An answer has its own reader.** A second thread fetches and decodes it into a queue of at most 2 s of audio and 256 KiB, and the player writes from the queue. The sound begins when 100 ms are queued, the stream has ended or 100 ms have passed since the first decoded block.
- **A pause inside an answer** does not end in an underrun. The player always holds back the last 10 ms. When nothing more has come within about 20 ms, it fades them out and writes silence. It goes on with a 10 ms fade in when 300 ms are queued, the stream has ended or 300 ms have passed since data came again. No sample is lost or doubled, only those in the fades change. The silence does not count as audio in the report; the log says once per answer how often it paused and for how long.
- **Longer limits for an early answer**: 30 s from the request to the first decoded sound and 20 s for a pause, because the model may still think or run a tool. An answer from `TTS_END` has the [limits](#limits) below.
- **No local cue.** Home Assistant supplies its own announcement sounds. The player opens the next source while draining the previous sound. It starts that sound only after both operations succeed. A slow response can leave silence. A failed drain cancels the fetch and fails the announcement.
- **Message 120 is the end of the sound.** It is sent once, when the output has played the last sample, with `success` true. After a failure, a refusal, a stop, a new run or a replacement `success` is false, and the output is silent by then. It also waits for the end of the run; only the report of an announcement does not, because Home Assistant has already cancelled that run.
- **A new run** ends the sound, and its request is sent only after the output is silent and message 120 is out. So the microphone and the output are never open together.
- **`stop`** on the console, `media_stop`, an error of the pipeline and the loss of the voice client end the sound, even while waiting for the source or for a second try after a silent failure. `mute on` is about the microphone and lets an answer finish, also one that Home Assistant still writes; the mute of the output lets it run in silence.
- **An answer that comes after its run was aborted** is ignored while the run drains. The player accepts at most one answer per request, the early one or that of the first `TTS_END` after `TTS_START`; only an early one that failed before any sound is followed by the one of `TTS_END`, whichever came first. An answer that was stopped or replaced is never followed by another, even if nothing was heard of it. See [speech event ordering and limits](voice-satellite.md#the-end-of-a-spoken-answer).
- **An announcement ends an open run.** If it replaces a playing sound, there is one message 120 for both: Home Assistant takes the next one that arrives as the end of the announcement, whichever sound it was for.
- **Refused**: a conversation after the announcement, unless `--follow-up` offers it ([follow-up conversation](voice-satellite.md#follow-up-conversation)), and an announcement without audio. An announcement from a client that is not the voice client is answered as not played.
- The log says `answer playing`, `answer reported as played` or `not played`, and the same for an announcement.

### Which way an answer takes

Without `--announce-source`, a voice satellite with an output and an encryption key picks by itself how the answers come (`--answer-way auto`, the default). The build needs `announce-https`; without it the answers come over the connection.

- **Where the address comes from.** `RUN_START` and `TTS_END` name the address of an answer, under `/api/tts_proxy/`. The client of the voice satellite also names addresses when it announces something (message 119: the sound and the chime) and in a media player command, under `/api/tts_proxy/` or `/api/esphome/ffmpeg_proxy/`. These teach only an `https` address, and only while no address is known or the known one was refused by the check: they never replace an address that works, is being checked or is only paused after a failure, and a plain one among them changes nothing. A new connection forgets a plain address, so after Home Assistant changes to `https` an announcement or media can teach it. The agent keeps scheme, host and port in memory, never in a file or the log. So after a start the first answer comes over the connection, unless an announcement or media named the address before; an `https` announcement as the very first thing is played.
- **The check.** For an `https` address: the name is looked up (at most 5 s, in its own thread; `.local` names are not looked up), then a TCP connection and a whole TLS 1.3 handshake with the certificate check of [Home Assistant on another machine](#home-assistant-on-another-machine). Nothing is requested and no token is sent. The certificate is checked against the public certificate authorities built into the agent ([webpki-roots](upstream.md)), or with `--announce-ca` against that file only. It needs Home Assistant's [time](#the-time). The check runs at once, at every new connection and every 5 minutes. When a later check fails, the address is kept until the way has changed: every download checks the certificate itself, so an answer that starts in that moment is tried instead of being lost.
- **The way.** HTTPS while the last check passed; otherwise the connection. The addresses that passed are used under `/api/tts_proxy/` and `/api/esphome/ffmpeg_proxy/`, so announcements and media of Home Assistant play too.
- **A change needs a new connection**, because Home Assistant reads the flags of a device only when it connects. The agent closes the connection when the way it wants differs from the one in use and nothing is running, sounding, ringing or waiting for 1 s; Home Assistant connects again by itself and the satellite is *unavailable* for that moment. It closes the socket without a `DisconnectRequest`. Simulated against Home Assistant 2026.12.2 on the development machine, median of 3 changes each way, the satellite was unavailable for 6–8 ms after a closed socket and 5.008 s after a `DisconnectRequest`, because Home Assistant then waits before it connects again. For the closed socket it logs nothing above debug level. Timers stay. Towards HTTPS this happens at most once in 10 minutes, towards the connection without waiting. Paused media holds back the change to HTTPS, but not the one to the connection: paused media survives the new connection and goes on where it stopped when it is played again, over the download it already had, and a pause of 4 minutes ends it as always. The voice is given up before the socket is closed, so a button or wake word in that moment gets the usual *not connected* signal. While the voice has a second client waiting, nothing changes.
- **A new address** keeps the way in use until it is checked.
- **A sound waits for the check.** An answer, announcement or media whose address fits the learned `https` address while its check still runs is not refused. It waits, at most 8 s in all, in the player's own thread, then plays or is reported as not played. A stop, a replacement sound or shutdown ends the wait at once. Muting the microphone closes the input and lets the answer keep waiting. The wait also ends when Home Assistant disconnects, because the check needs its time.
- **Media across a new connection.** The certificate check of a download takes the time from the connection of the voice client that is in use now, whichever client sent the command, so a second client whose time does not come cannot count against HTTPS. Without a voice client, also when that client has given up the voice and stays connected, it takes the time from the connection the command came on; if that one is closed, the title fails without counting against HTTPS.
- **A command in the moment of the change is lost**, as with any new connection: what Home Assistant sends in the at most 0.5 s before it notices the closed socket does not arrive.
- **An answer that HTTPS loses stays lost**: it is reported as not played, and for 10 minutes the answers come over the connection. Each further failure in a row doubles this pause, up to 24 hours. A failure while the pause runs does not count again. A sound that came whole over HTTPS, or a new address, sets it back to 10 minutes; a passed check does not. After *it did not deliver an answer* only a whole sound from `/api/tts_proxy/` does, whatever failed since: an answer, or an announced message, which Home Assistant serves from the same path. A sound from `/api/esphome/ffmpeg_proxy/` does not, because that path can work while the one for answers does not.

Only what speaks for a fault of the way counts as a failure of HTTPS:

| What happened | From `/api/tts_proxy/`: an answer, an announced message | From `/api/esphome/ffmpeg_proxy/`: media, a converted announcement |
|---|---|---|
| no TCP or TLS connection | counts | counts |
| the connection broke before the response | counts | counts |
| the connection broke inside the sound | counts | does not count |
| a redirect, a status other than 200 and 500, a response that is not proper HTTP | counts | does not count |
| status 500, which Home Assistant gives when the speech engine failed | does not count | does not count |
| no response in time, or the sound stops coming | does not count | does not count |
| a stop, a replacement | does not count | does not count |

Status 404 counts for answers although Home Assistant also gives it for an address that has expired. A proxy that does not pass on `/api/tts_proxy/` gives the same status for every answer, and would lose all of them if it did not count. An expired address is rare and costs only a pause of 10 minutes, in which the answers come over the connection.

The two rows that do not count for answers are what a slow speech engine or language model looks like. The price is that a way that completes TLS and then never answers is not noticed: its answers are reported as not played and the device stays on HTTPS.

The diagnostic text sensor **Spoken answers** (`spoken_answers`) and the log say which way is in use and, when it is not HTTPS, why:

| Sensor | Meaning |
|---|---|
| `over HTTPS` | answers are downloaded |
| `over the encrypted connection; no https address from Home Assistant yet` | nothing has named an address since the start |
| `…; HTTPS is being checked` | the check is running |
| `…; HTTPS works, used soon` | the check passed; the change waits for quiet or for the 10 minutes |
| `…; HTTPS refused: …` | the check failed, or the address is not `https`: *Home Assistant names no https address*, *the https address Home Assistant names cannot be used*, *its name was not found*, *its name was not found, .local names are not looked up*, *it was not reachable*, *no secure connection could be set up*, *its certificate is not trusted*, *is for another name*, *has expired*, *is not valid yet*, or *the clock is not set, no time from Home Assistant* |
| `…; HTTPS failed: …` | a download failed; also *it did not deliver an answer* |

When the answers come over the connection because HTTPS was refused or failed, the text ends with `; answers still work`. Neither the sensor nor the log holds an address, token or text. `--answer-way https` only ever downloads and shows the same sensor; `--answer-way connection` only ever uses the connection. With `--announce-source`, `auto` means downloading from those addresses, and there is no sensor.

### Which certificates are trusted

| Home Assistant's address | Options | Trusted |
|---|---|---|
| `https`, named by Home Assistant | none | the public certificate authorities built into the agent (Mozilla's list, `webpki-roots`) |
| `https`, named by Home Assistant | `--announce-ca FILE` | only the certificates in the file, not the public ones |
| `https`, given with `--announce-source` | `--announce-ca FILE`, required | only the certificates in the file, not the public ones |
| plain `http` on another machine | any | nothing: speech and announcements are never fetched from it, and answers come over the encrypted connection. Only music from a server given with [`--media-source`](media-player.md) uses plain HTTP |
| plain `http` on the device itself (loopback) | `--announce-source` | no certificate is involved, nothing leaves the device |

There is no option that accepts any certificate. A home with its own certificate authority chooses it with `--announce-ca`; without that option its address is refused and the answers come over the connection.

**The built-in list ages.** It is part of the agent and changes only with an update of OpenDot. A public authority that was added later is refused, and one that Mozilla has removed stays trusted until then. So [every release](release-readiness.md#checks-that-ci-does-not-run) looks for a newer `webpki-roots`. The version and checksum are pinned in `Cargo.lock`, and the supply-chain check stops at a new version until it has been reviewed. An outdated list does not silence the device: an address it refuses means answers over the connection.

### Answers over the connection

With `--answer-way connection` the agent advertises `SPEAKER`, and Home Assistant sends the sound of an answer itself, as 16 kHz mono 16-bit PCM in message 106 on the encrypted connection. It works with any Home Assistant address, also plain HTTP, because nothing is fetched: the address in `RUN_START` and `TTS_END` only says that there is an answer. Without the option the agent [takes this way by itself](#which-way-an-answer-takes) when HTTPS does not work. Announcements still name an address and follow the rules above.

- **What is taken.** Sound is accepted only from the client that owns the voice, for the current run, from `TTS_START` and event 98 to event 99, in pieces of an even number of bytes, at most 4096. Everything else is discarded, counted in the log and never heard: before 98, after 99 or a stop, from an earlier run or another client.
- **Nothing sounds before `TTS_END`.** Home Assistant 2026.12.2 starts its sending task before it sends `TTS_END`, so event 98 and up to 384 ms of sound arrive first. The agent holds at most 64 KiB, about 2 s, and drops the whole answer's sound if more comes before `TTS_END` or `TTS_END` never comes.
- **The same player** as for an address: queue, pauses, volume, mute, output, message 120, ring and follow-up. The microphone stays closed until the last sample, although Home Assistant shows the satellite *idle* before that.
- **No blocking and no unbounded memory.** The thread of the connection never waits for the output. The queue takes at most 1 MiB, about 32 s of sound that has not been played yet. Home Assistant sends about 384 ms ahead, so this is reached only if the output stands still or a client sends much faster. Then no more is taken, what is queued is played, and the answer is reported as not played.
- **A Home Assistant that stops** sending ends the answer: after 30 s without a first sound, after 20 s without the next piece, and after 5 minutes in any case. An answer without any sound is reported as not played.
- **A cut answer can look whole.** Home Assistant ends its stream with event 99 also when the speech engine fails in the middle. The device plays what came and reports the answer as played. An engine that fails before its first sound gives an answer that is reported as not played.
- **The rate is fixed** by Home Assistant to 16 kHz, and there is no early start: the sound starts when the speech engine's answer is complete enough for Home Assistant to send it, never before `TTS_END`.
- A stop on the device does not stop Home Assistant from sending; it goes on until the next run or the end of the answer, and the agent discards it.

The log says `voice: answers come over the encrypted connection` at the start, then `sound from the connection starts`, `answer playing from the connection` and `sound from the connection ends` with the run number. It holds no text, address, token or sample.

### An announcement without a working HTTPS address

An announcement or a media command whose address is plain HTTP to another machine is refused as before: nothing is fetched, and message 120 says that it was not played. The log adds `announce: not played, there is no working HTTPS address for it`, and the diagnostic text sensor **Announcement notice** (`announcement_notice`) says `Not played: Home Assistant has no working HTTPS address`. It goes back to `none` when the next announcement has played or new media is heard; media that only goes on after a pause or an interruption leaves it. Loopback is not another machine.

On the connection way there is a second case. Home Assistant 2026.12.2 makes announcements as MP3 until the first run after it has set up the device, and as 16 kHz WAV after it. The agent has no MP3 decoder, so the sensor then says `Not played: the announcement was not WAV audio, talk to the speaker once and try again`.

The same is said, on either way, for an announcement or media from one of the two proxy paths over `https` whose address the check refused, or whose download failed because of the connection or TLS. An `https` address with another path, such as a radio station, does not set it, and neither does a stop, a replacement or a mute. If the address was still being checked when the wait ended, HTTPS may work a moment later. The log then says `announce: not played, the HTTPS address for it was still being checked`, and the sensor `Not played: the HTTPS address of Home Assistant was still being checked, try again`.

The sensor is separate from [Voice notice](voice-satellite.md#checking-a-cancelled-request): that one says that a request was cancelled and may have acted, and the next request clears it, which would hide this reason. It exists on every voice satellite with a player; a player without `--voice` does not have it.

### Why not `SPEAKER`

Home Assistant can also send the answer itself, as raw PCM in message 106, when the device advertises `SPEAKER` and `API_AUDIO`. It needs no URL, so it also works without HTTPS. `auto` takes it only when HTTPS does not work, because Home Assistant 2026.12.2 then decides the end of the answer: `_stream_tts_audio()` sends the audio 384 ms ahead and calls `tts_response_finished()` right after the last chunk. The satellite is *idle* while the device still plays, also when the device has stopped or failed, and message 120 comes too late to change it. The stream is fixed to 16 kHz, there is no early start, and announcements still need the URLs.

Measured with a throwaway build that advertised `SPEAKER` and sent no message 120: three answers of 3.000 s each left the satellite *idle* 2.593 s after the first chunk, at least 407 ms before the sound could have ended.

## Home Assistant on another machine

Speech and its token cross the network here, so the only way is HTTPS with a full certificate check. There is no plain HTTP to another machine, no redirect, no system CA store and no option that skips a check.

```sh
cargo build --locked -p opendot-agent --features announce-https
opendot-agent serve --encryption-key-file PATH --output simulated \
  --announce-source https://ha.example:8123/api/esphome/ffmpeg_proxy/ \
  --announce-source https://ha.example:8123/api/tts_proxy/ \
  --announce-address ha.example=192.0.2.10 \
  --announce-ca /path/to/ca.pem
```

- **Source.** `HOST` is an IP address in its canonical form (IPv6 in brackets, without a zone, not link-local) or a lower-case DNS name. The port is 443 when there is none; `:443` written out is refused, because Home Assistant drops it from its URLs. The URL must match the source as in [Source policy and logs](#source-policy-and-logs).
- **Address.** For an `--announce-source` the agent does no DNS lookup. An address is used as it is; a name needs `--announce-address`, and the agent connects only there, while the certificate and the `Host` header use the name. If Home Assistant's address changes, the options must change: give it a fixed one. Only an address that the agent [learned from Home Assistant](#which-way-an-answer-takes) is looked up.
- **CA file.** PEM with 1 to 16 certificates and nothing else (a private key is refused), at most 64 KiB, a regular file, not a symbolic link, not writable by group or others. It is read once at start. Only these certificates are trusted.
- **Check.** rustls with its standard WebPKI verifier: the chain to the chosen CA, the validity of every certificate in it, and the name or IP address in the *subject alternative name*; the common name does not count. The dates of the chosen CA certificates are checked too, which WebPKI leaves out for a trust anchor: one outside its dates is not used.
- **Connection.** TLS 1.3 only, a new full handshake for every URL, no resumption and no early data. The request with its token is sent only after the certificate has passed. A body must end as HTTP says; a connection cut without the TLS close is an error.
- **Noise is required**, as for every source: without `--encryption-key-file` the agent does not start with these options.

### The time

A certificate has dates, and the Echo has no time: on the test bench it starts at 1970-01-01, without an RTC and without an NTP client. The agent therefore never uses the system clock for a certificate and never sets it. It asks Home Assistant over the ESPHome API:

1. Before each `https` URL the agent sends `GetTimeRequest` (36, empty) on the connection that gave the command, or, if the [agent picks the way](#which-way-an-answer-takes), on the one of the voice client in use now. aioesphomeapi, and so Home Assistant, answers by itself with `GetTimeResponse` (37): the whole seconds of its own clock in `epoch_seconds`. The time zone in it is ignored.
2. The answer and the monotonic clock at its arrival give rustls its time (`TimeProvider`), so the time goes on during the handshake without another look at any wall clock.
3. Each sample belongs to one connection and to a request that is waiting for it. An answer that nobody asked for, that comes after 5 s or from another client is ignored; when the connection ends, its time ends with it. Several URLs of one announcement ask again each. A request that stays unanswered does not stop the later ones: before the next request the agent sends a ping and takes no time until the late answer or the answer to the ping has come, so a late time is never taken for the new request.
4. Without an answer in 5 s (`no time from Home Assistant`), or with one that cannot be read or is before 2026-12-01 (`invalid time from Home Assistant`), the agent opens no connection and the announcement fails.

So the **clock of the Home Assistant machine must be synchronised** (NTP). If it is wrong, valid certificates fail as expired or not valid yet. The time used can lag behind it by the delay of the answer and the cut fraction, about 6 s at most.

**What is trusted.** The time is as good as the Noise session: whoever holds the API key is believed. Such a client could already make the agent play any approved URL; with a false time it could also make an expired certificate of the *chosen CA* pass. It cannot do without a certificate from that CA for the right name, and someone on the network without the key can neither give the time nor change it. There is no revocation check (no CRL, no OCSP): if the key of a server certificate leaks, replace the CA as well, or keep certificates short.

### Setting up Home Assistant

Home Assistant builds the URLs it sends, so its own configuration must give exactly the approved origin. The table follows `helpers/network.py` in 2026.12.2. The [HA Core integration check](assist-https.md) exercised the first row with only the internal URL configured.

| TLS by | Use | Why |
|---|---|---|
| Home Assistant (`http: ssl_certificate, ssl_key`) | a DNS name and `--announce-address` | `get_url()` does not return a URL with an IP address when Home Assistant serves TLS itself |
| a reverse proxy in front of it | a name, or `https://` with an IP address as the internal URL | Home Assistant itself is plain then, and an IP address is allowed |

- Set *Settings → System → Network → Home Assistant URL*. When Home Assistant serves TLS itself, the **external** URL is preferred to the internal one, so either both have the approved origin or the external one is the approved one.
- The URL applies to everything else that uses it, also browsers and apps: they need the CA too.
- If the URL is another one, the agent logs `source not approved` and contacts nobody.

A CA of one's own and a certificate for one year, with OpenSSL 3:

```sh
umask 077
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 1825 -subj "/CN=Home CA" \
  -addext keyUsage=critical,keyCertSign,cRLSign -keyout ca.key -out ca.pem
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 365 -subj "/CN=Home Assistant" \
  -CA ca.pem -CAkey ca.key -addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage=serverAuth \
  -addext "subjectAltName=DNS:ha.example" -keyout ha.key -out ha.pem
```

For an IP address use `subjectAltName=IP:192.0.2.10`. `ha.pem` and `ha.key` go to Home Assistant, `ca.pem` to the device; `ca.key` to neither. Nothing renews the certificate: after its last day announcements fail with `the certificate has expired`. A server that uses an intermediate CA must send it along. These files stay out of the repository.

### Build and licences

- `announce-https` adds rustls 0.23.49 (`default-features = false`, `std` and `ring`) with rustls-webpki, rustls-pki-types and `ring`; `Cargo.lock` gains only the first three, the others were there already. Licences are in [upstream.md](upstream.md). Both image profiles include [the agent notices](agent-notices.md).
- rustls marks its `ring` provider as deprecated because it has no post-quantum key exchange. The key exchange here is X25519 or a NIST curve: a recording made today could be read by a future quantum computer. Moving to another provider is open.
- `ring` contains C and assembly. The ARM musl builds (32 and 64 bits) need a C compiler for the target, such as `clang` with `llvm-ar`; that was shown separately on a Mac with clang 15, not by the checks below. The manual image workflow can select the ARM64 HTTPS profile.
- CI compiles the feature on x86_64 through `--all-features` (voice input and peripherals jobs), with clippy; the voice workflow selects the voice, wake, panel, HTTP source and announcement tests.

## Formats and Home Assistant's own conversions

Because `supported_formats` is set, Home Assistant sends the URL of its ffmpeg proxy (`/api/esphome/ffmpeg_proxy/DEVICE/ID.wav`), which delivers a chunked WAV of unknown length (`0xFFFFFFFF` sizes). Spoken answers and announced messages come from its TTS proxy (`/api/tts_proxy/TOKEN.wav`) instead, as mono 16-bit WAV at the rate of the speech engine, because Home Assistant takes the format from the same `supported_formats`. The decoder accepts 16-bit PCM WAV, 1 or 2 channels, 8–96 kHz, known or unknown sizes, and `WAVE_FORMAT_EXTENSIBLE` with the PCM subformat.

Home Assistant converts speech to **MP3 by default** before the proxy turns it into WAV, so the samples are then not those of the TTS engine: one second of 48 kHz sound arrives as 49,536 samples. `options: {preferred_format: wav}` in `tts.speak` avoids it, and one second arrives as exactly 48,000 samples.

When Home Assistant cannot read the media, its proxy still answers 200 with an empty body; the agent reports `WAV header truncated`.

### The format that is asked for

For the announcement purpose the agent asks for WAV, mono and 16 bits, and for **no rate**. Home Assistant then hands on what the speech engine makes, and the [filter of the speaker output](#the-dl2-format) is the only rate conversion. If a rate is asked for and the engine has another one, Home Assistant sends the sound through ffmpeg, which collects several kilobytes before it gives out the first.

Time from the engine's first piece of audio to the first audio at the client, median of 20 answers, with a stand-in engine that makes 20 ms or 100 ms at a time. **Simulated**, Home Assistant 2026.12.2 in a container, `sh tools/ha-core-check.sh AGENT conversion`:

| Rate of the engine | 48 kHz asked, 20 / 100 ms pieces | No rate asked |
|---|---|---|
| 16 kHz | 63 / 34 ms | 0.6 / 0.6 ms |
| 22.05 kHz | 84 / 33 ms | 0.7 / 0.6 ms |
| 24 kHz | 84 / 27 ms | 0.4 / 0.5 ms |
| 48 kHz | 0.5 / 0.5 ms | 0.5 / 0.4 ms |

An engine that gives MP3, or stereo, still goes through ffmpeg. For media the agent asks for 48 kHz as before.

## Source policy and logs

- A source on loopback must be `http://`, an IPv4 or IPv6 **loopback literal**, an explicit port and a path ending in `/`, with no user, query or fragment; anything else stops the agent at start without echoing the value. `http://` to any other address is refused in every build; for `https://` see [below](#home-assistant-on-another-machine).
- A URL must have the same scheme, host spelling and port as one of the sources and a path under its prefix; a query is allowed. Refused: other schemes, hosts or ports, `localhost`, mapped IPv4, user info, fragments, `.`/`..` segments, `//`, backslashes, encoded `.`, `/` or `\`, spaces and control characters, more than 2048 bytes. A refused URL opens no connection.
- A 3xx response ends the announcement and its `Location` is not fetched. Only status 200 plays.
- The agent never logs a URL, path, query, token or sample, only fixed reasons and timings.
- **What this does not limit:** the policy covers what the agent fetches. Home Assistant fetches the media a user or automation names before its proxy passes it on, so who may call `play_media` or `announce`, and with what, is Home Assistant's decision.

For each announcement the agent logs the times since the command was decoded: `cue` (first block of the cue at the output), `source response` (HTTP response header; for speech this is mostly its generation), `decode` (from there to the first decoded block) and `first block` (their sum).

## The DL2 format

`--output simulated-dl2` is the same software output with one more stage in front of it: the decoded, volume-scaled samples of the cue and of the speech become 96000 Hz, 16-bit little-endian, two identical channels (dual mono) before they reach the capture and the paced sink. TECHO5 plays S16 at DL2 on the Cannoli and lets the hardware (big-endian) widen it ([docs/upstream.md](upstream.md)); this stage only produces a stream of that shape. It is off unless named, and `--output simulated` is unchanged. When both names are given, the last `--output` wins.

```sh
opendot-agent serve --encryption-key-file PATH --output simulated-dl2 --announce-source http://127.0.0.1:8123/api/esphome/ffmpeg_proxy/ --announce-source http://127.0.0.1:8123/api/tts_proxy/ [--announce-capture FILE]
```

The order is decoder → volume and mute → DL2 stage → capture → paced sink, so `--announce-capture` then holds 96000 Hz interleaved dual-mono samples and the sink paces them at that rate. The option is only accepted by a build with `announce`, and plays only with the key and an announce source like `simulated`.

- **Rates and channels.** Mono and stereo at any rate the stream format allows (8000 to 192000 Hz; the WAV decoder itself takes 8000 to 96000 Hz). Stereo becomes `(L+R)/2`, written to both channels. 96000 Hz mono is only duplicated.
- **Resampling.** A polyphase windowed-sinc filter (Kaiser window, 24 lobes on each side, cutoff at 0.9 of the lower Nyquist frequency of source and target), with the exact rational ratio and the filter weights normalised per output sample. A constant level therefore keeps its value exactly, there is no gain, and a source above 96000 Hz is low-passed before it is decimated, so it does not alias. The output does not depend on how the input was cut into writes, down to one byte. A rate up to 96000 Hz with at most 640 filter phases, which is every common one except 11025 Hz (1280), gets its weights computed once when the stream starts; every other stream computes them for each output sample. Both give the same result to the last bit.
- **Length.** Each stream produces `ceil(input frames × 96000 / rate)` frames. The player drains the filter tail at the end of the cue and each speech stream. Cancellation drops pending samples. See the [ARM64 playback measurements](player-loop.md).
- **Overflow.** Samples are rounded and saturated to the 16-bit range.
- **Mute and volume** apply before the DL2 stage. The stage checks mute on every write and before flushing the tail. It clears the filter history while muted. Samples already queued downstream remain there. See the [virtual ALSA measurements](player-loop.md#live-volume-and-mute).
- **Cancel, discard, replace, a new format.** A cancel ends the stream at the next piece of at most 240 input frames and nothing of it is written afterwards; a discard or a drain of a cancelled stream drops the tail instead of playing it, and a format change or a new announcement never plays the old stream's memory. A write or drain failure of the sink, and a stop, reach the caller as they do without the stage; a format the output does not support plays nothing and reports the failure.
- **Memory.** For each stream one 3840-byte output block (10 ms of 96000 Hz dual mono) and a few thousand input samples, whatever the length of a write. All rates below 96000 Hz share one 55 KB filter kernel; a source above 96000 Hz has its own of up to 110 KB. The playing stream may also hold its table of weights and their sums, at most 282 KB (22050 Hz). A stream that was replaced drops its table before the new one is built and computes the rest of its tail directly, so there is never more than one table.

Limits:
- `simulated-dl2` is software only: it opens no ALSA device, and the result says nothing about what the speaker would play or about the level it would reach. No full-volume hardware setting is assumed; the volume of the entity is applied before the stage like for `simulated`.
- The filter band-limits what it resamples, so a sharp edge overshoots by about 13 % (a step of 12000 reaches about 13500) and rings for a few milliseconds before and after; the overshoot is saturated to the 16-bit range. The steady state is exact. A tone of up to 0.9 of the lower Nyquist frequency passes at its own level; the part above it is not reproduced. The test signals are synthetic.
- The filter looks ahead by 27 input frames (54 for a source above 96000 Hz), 3.4 ms at 8000 Hz, so those frames of a stream are written only when more input arrives or at its end; the signal itself is not shifted and the length is as above.
- The capture holds 384000 bytes a second (96000 frames of two 16-bit samples), so its 64 MiB are full after about 175 s of audio instead of about 11 minutes for 48000 Hz mono; playback goes on after it.
- Stereo is mixed to mono; no channel is kept.

## The speaker output

`--output speaker` plays the stream of [the DL2 format](#the-dl2-format) on `hw:0,1`, the front end of the MAX98396. The kernel refuses that PCM unless the device tree has `opendot,playback-enabled`; which images may have it is decided in [audio](audio.md#decision-for-jakub).

| Feature | Adds |
|---|---|
| `speaker-output` | the speaker, `announce` and no simulated output |
| `announce-https` | sources on another machine, needed with a real Home Assistant |
| `ul9-ring` | the voice satellite of the Dot 5, see [voice input](voice-input.md) |

The build for the device needs all three, the `opendot_ul9` configuration and libasound from the Buildroot sysroot. A build without `opendot_ul9` checks the options and then refuses with `this build has no ALSA backend for --output speaker`.

```sh
RUSTFLAGS="--cfg opendot_ul9 $LINK" cargo build --locked --release --target aarch64-unknown-linux-musl \
  -p opendot-agent --features ul9-ring,announce-https,speaker-output

opendot-agent serve-ul9 LISTEN MAC KEY_FILE MODEL SKU MIC EVENT CPLD \
  --output speaker [--speaker-ceiling-dbfs N] \
  --announce-source https://HOST[:PORT]/api/esphome/ffmpeg_proxy/ \
  --announce-source https://HOST[:PORT]/api/tts_proxy/ \
  --announce-ca CA_FILE [--announce-address HOST=IP]
```

`$LINK` are the linker options of [`ci/build.sh`](../tools/player-loop/ci/build.sh). In `serve-ul9` the speaker options come after the eight arguments and start with `--output`. The dedicated button-only mode refuses them. `serve` takes the same options in any order.

- **The source.** The rules of [Home Assistant on another machine](#home-assistant-on-another-machine) apply unchanged. **With these sources, a Home Assistant that is reachable only over plain HTTP gives no spoken answers and no announcements.** The agent then logs `source not approved`, and voice commands still work. Without any source such a home [hears its answers over the connection](#which-way-an-answer-takes), and only its announcements and media are not played.
- **Ceiling.** Every buffer passes the [speaker DSP](rust-speaker-dsp.md) after the rate conversion: high-pass filter, limiters, volume and a final ceiling, so no input and no volume passes it. The agent compares every sample with the ceiling once more before ALSA. `--speaker-ceiling-dbfs` takes a whole number from −60 to −12; the default is −31. Without a valid speaker profile the engine is flat and the ceiling is at most −31 dBFS, whatever the option says; the log line `output: speaker ceiling N dBFS` names the one in force. What the values mean in volts and watts is in [audio](audio.md#levels-for-the-first-quiet-test).
- **Volume.** Home Assistant's slider works below the ceiling. **With the speaker it is 0 after every start of the agent**, so nothing sounds until Home Assistant sets it. Set it to 100 % before judging whether anything is audible: a full-scale answer then reaches about −34 dBFS at the default ceiling, because the limiters keep 3 dB of distance.
- **Start of the agent.** The routes and `Digital Volume` are written to 0 and every control is checked. This does not switch the amplifier on.
- **Start of a stream.** The amplifier switches on with the first sample, not before: the fault state is read, the controls are checked against the card and the caps (`Speaker Volume` has to be 0 and `Safe Mode` on), `Digital Volume` goes to 67, then the routes `O04 I40` and `O05 I41` open, and the PCM is opened with 960-frame periods and a 7680-frame buffer. Every written control is read back.
- **End of a stream.** 80 ms of zeros follow the last sample. The PCM is stopped and closed, the driver must report the amplifier off within 200 ms, then the routes close and `Digital Volume` returns to 0. A source that fails in the middle of an answer ends the same way. A stop, a replacement, a failed output and SIGTERM skip the zeros.
- **Gaps in the source.** An [answer](#the-voice-satellite) fills its pauses with silence. For announcements and media: the PCM buffers 80 ms. If the source delivers nothing for longer, the stream ends in an underrun. The agent notices that when the next block arrives: it then closes the stream as above, opens it again with the same checks and goes on with that block, up to 8 times in one answer. The gap is audible, and a piece of the block (at most 4 KiB of the source) can sound twice. Until the block arrives the amplifier stays on with its volume and routes set; the 5 s stall limit of the source ends the wait, but a source that sends single bytes can stretch it. The log says `output: speaker underrun, playing on`.
- **Fault.** `speaker_fault` is read before and after every write. If the amplifier reports a fault, or the stop, the close, the switch-off or the control reset is not confirmed, the speaker stops for the life of the process. In all these cases but a plain fault, for which the driver has already reset the amplifier, the agent also writes `speaker_silence`, which switches the amplifier off without the PCM. The log says `output: speaker stopped for good: REASON`, `output_problem` turns on and voice input is blocked as for [any failed output](#output-health).
- **Unusable at start.** If the property is missing, a fault is latched or the card and its controls are not exactly the expected ones, `serve-ul9` logs `output: speaker unavailable, continuing without playback: REASON` and runs without spoken answers. `output_problem` is on, media is refused and voice input works. The kernel's fault latch lasts until a reboot or a new probe of the driver, so a restart of the service after a fault ends here and not in a restart loop. `serve` exits with the reason instead.

The process needs read and write access to `/dev/snd/controlC0`, `/dev/snd/pcmC0D1p` and `speaker_fault`, `speaker_silence` and `speaker_pvdd_mv` in `/sys/bus/i2c/drivers/max98396/*-0038/`, and read access to `/proc/device-tree/sound/opendot,playback-enabled`. It refuses any `ALSA_*` environment variable. No other program may use the mixer controls named above.

Not known until the unit is measured:
- The agent expects the PCM ID `DL2 Playback (*)` and the card `mtsndcard` with name and driver `mt-snd-card`. Both follow from the kernel source. A different string refuses the PCM and does not play.
- What the AFE sends after an underrun. If it holds the last sample instead of zeros, the amplifier's data monitor (256 ms) reports a fault, and one gap in the source of about 340 ms switches the speaker off until a reboot. The first run with the agent must include an answer whose source pauses for 1 s; `speaker_fault` has to stay 0.
- The echo of an answer into the microphones. Voice input is closed during playback, so barge-in does not exist.
- The delay between the last sample and the switch-off, which has to fit in the 200 ms.

## Limits

These are the limits for announcements and answers; an [early answer](#the-voice-satellite) waits longer. Plain media has [its own](media-player.md#limits-and-memory).

| Limit | Value |
|---|---|
| connect | 3 s |
| response header | 10 s from the request, at most 8 KiB, status line and headers |
| stall | 5 s without a byte once the body has started |
| `https`: time from Home Assistant | 5 s, before the connection |
| `https`: TLS handshake | 5 s in total, also when data drips in; the response header has its 10 s after that |
| chunk size line | 256 bytes |
| WAV header before the data chunk | 64 KiB, other chunks are skipped without buffering |
| memory per announcement | one 4 KiB PCM block, a scaled piece of 5 ms, one 1 KiB read buffer, the cue (15 KiB, shared) |
| memory per answer | in addition the queue: at most 2 s of audio and 256 KiB |
| [answer over the connection](#answers-over-the-connection) | 64 KiB held before `TTS_END`, then a queue of at most 1 MiB; 30 s to the first sound, 20 s between pieces, 5 minutes in all |
| concurrent announcements | at most two worker threads (one ending, one starting); more is refused as busy |
| cancellation | checked in 50 ms slices during TCP connection and while reading and every 10 ms while the output waits |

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
- unapproved URLs, with an announcement and with plain media, and a media URL mixed with a volume or a command: no request reaches the source and the level does not change;
- plain media (announcement unset and false): exact samples at 100, 35 and 80 % muted, with no cue; volume and mute in a running stream; stop; a pause for an announcement and the other way round; a failing source; a pause for a voice run, and media sent during one;
- the voice input: interruption, refusal, the STT stream unchanged and a single voice client;
- a reconnection in the middle without a lost sample, and no URL, path, token or key in the log.

### Everything at once

```sh
cargo build --locked -p opendot-agent && cp target/debug/opendot-agent default-agent
cargo build --locked -p opendot-agent --all-features
python -I tools/ha-combined-check.py target/debug/opendot-agent --default-build ./default-agent
```

The other checks cover one function each. This one runs one agent with the voice input, buttons, mute and ring, output volume, announcements, sensors and mDNS together, with the source `synthetic` and with the simulated microphone array, over files and loopback only. It needs aioesphomeapi; `--runner qemu-aarch64` runs an ARM build. It checks:
- nothing turns itself on: with the options of the service both builds offer the uptime sensor only, each option turns on only its own function, the default build refuses the gated options, and the supervisor passes no such option. The [optional image profile](agent-image-https.md) compiles HTTPS support;
- an agent with everything on starts no run, fetches nothing and plays nothing until it is asked;
- an announcement while a button changes the volume and the sensors change; a run that takes over from it; an announcement refused during the run; the mute switch; an announcement while muted;
- SIGTERM when idle, SIGTERM and SIGINT then SIGTERM during an announcement, SIGTERM during a run, SIGTERM while a run waits for its answer and an announcement plays, and SIGTERM during a spoken answer, which the client hears of once as not played: status 0 within 1.5 s, one abort at most, no sample, frame or request afterwards, and the ring released.

### HTTPS

```sh
cargo test --locked -p opendot-agent --features announce-https
cargo build --locked -p opendot-agent --features announce-https
python -I tools/announce-https-check.py target/debug/opendot-agent
```

Everything runs on loopback with a CA made for the run. The unit tests use certificates that are valid only in 2030 and take the time from the API, so they would fail if anything read the system clock. They cover:
- a wrong CA, name or address, an expired and a not yet valid certificate, a CA outside its dates, a server without TLS, a redirect and a cut stream;
- the handshake limit with a silent server and with one that drips bytes;
- a stop while waiting for the time, the connection, the handshake and the body; the end is reported only after the last sample is out;
- no time, a late, unreadable, too old or unrequested one, one from another client and one from a lost session: no connection is opened;
- the refused options and CA files.

The script needs aioesphomeapi and `cryptography`. It runs the agent against Python's TLS server (OpenSSL) and the time answer of aioesphomeapi: the media player, an announcement with its chime and a spoken answer, each by address and by a pinned name; then a redirect, another address, a wrong CA, a wrong name and wrong dates, and the log without secrets. It sends Home Assistant's kinds of URL but is **not** Home Assistant.

### Home Assistant itself

```sh
RUSTFLAGS="-C target-feature=+crt-static" cargo build --locked -p opendot-agent --features announce --target x86_64-unknown-linux-gnu
tools/ha-core-check.sh target/x86_64-unknown-linux-gnu/debug/opendot-agent announcements
```

This is the isolated Home Assistant of [voice-satellite.md](voice-satellite.md#real-home-assistant-core): the official 2026.12.2 image run with `--network none`, so it has only loopback and no route out, no capabilities and no published port. With `HA_IMAGE=IMAGE_ID HA_PULL=never` it uses only an image that is already there. The test TTS engine returns a 48 kHz tone for the message `tone FREQUENCY SECONDS`. The agent is approved for Home Assistant's ffmpeg proxy on loopback and nothing else.

The script calls Home Assistant's own actions and compares its entity and the captured samples: `tts.speak` at 100 and 35 % and muted, `play_media` with a media source with `announce` and without it (false and left out: the capture is the tone scaled, with no cue), the default MP3 path (the capture at 25 % equals the scaled capture at 100 %), volume and mute during speech and during plain media, `media_stop` in both, plain media that Home Assistant cannot read, a run that pauses plain media and plain media sent during a run, an Assist run during speech and speech during a run, the config entry disabled and enabled during speech, and a killed and restarted agent.

`answers` instead of `announcements` approves both proxies and runs `tools/ha-core-answer-check.py`. The STT always hears "what time is it", Home Assistant's own conversation agent answers, and the test TTS engine speaks a tone in place of that answer, on request late or not at all. The script counts every message 120 that Home Assistant receives and notes the size of the capture when the satellite's state changes. It checks:
- answers at 100 and 35 % and muted, sample for sample; *responding* until the last sample is out, then *idle*, long after `run-end`; a change of volume in an answer;
- `stop` and `media_stop` in an answer, `stop` before a late answer arrives, the microphone muted in an answer;
- a new run in an answer: the old one reported first, silence before the request, the STT's audio unchanged, its own answer whole;
- a failing speech engine, and the next answer;
- `assist_satellite.announce` with a message, with media, with Home Assistant's sound and another one before it, with media that cannot be read; during a run, during an answer, two at once, stopped, and ended by a run;
- the entry disabled and enabled and the agent killed in an answer, and an answer from a source that is not approved;
- no address, token, key or text in the log.

The optional `flite` check needs Python 3 and the host libraries `libflite.so.1` and `libflite_cmu_us_slt.so.1`. With the pinned Core image cached and the same static agent as above, run

```sh
HA_PULL=never tools/ha-core-check.sh target/x86_64-unknown-linux-gnu/debug/opendot-agent flite
```

The host calls Flite through Python's `ctypes` to synthesize "The garden is sunny today." in a temporary WAV file. The launcher mounts the directory read-only and removes it on exit. Only this check needs the libraries. It needs no Flite executable or audio device.

The test STT supplies "how is the garden" to Assist. A local Home Assistant intent script answers it. The test TTS engine accepts only that exact reply and serves the synthesized speech through Core's TTS proxy. Each 16 kHz sample is repeated three times for the 48 kHz mono path. The check compares every decoded sample at full volume, verifies one successful finish and checks that the satellite returns to idle after the last sample. Output goes to a simulated capture. The check covers delivery and decoding, without measuring speech recognition, synthesis latency or speaker quality.

`simulated-dl2` runs `tools/ha-core-dl2-check.py` against an agent started with `--output simulated-dl2`, whose capture is 96 kHz, 16-bit little-endian, two identical interleaved channels, taken after the software volume and the conversion of the cue. It drives the same Home Assistant and the same test TTS engine as `answers` with a 550 Hz tone and checks only what does not depend on the resampler: the logged format of the segment, the two channels equal sample for sample, the length within 5 ms, the pitch within 0.1 %, the amplitude within 1.5 %, at most 4 % off a pure tone, no period of the tone more than 3 % off its level, and silence for a muted answer. It runs answers at 100 and 35 % and muted; 100 to 20 % and mute in the middle of a 3 s answer (the new level reached within 26 ms and not before the command); `stop` and `media_stop` in an answer, each followed by a whole answer; the satellite is *idle* only after the last sample, and the log has no key, address, text or token as in `answers`. `simulated-dl2:control` runs the same script against `--output simulated` and passes only if the check refuses it for its format. `tools/dl2_audio_test.py` tests the measurements with converters of different quality and with faults (`python3 -B tools/dl2_audio_test.py`, standard library only). The three checks read the capture and run the measurements in a thread (`Capture.aread`, `asyncio.to_thread`), so Home Assistant's loop never opens a file or computes for a whole answer; `tools/announce_audio_test.py` tests that, and the `home-assistant-api` job of `ci.yml` runs both tests. The Docker scenarios are not in CI.

`early-answers` runs `tools/ha-core-early-answer-check.py`, where a stand-in language model streams its text and a stand-in speech engine produces audio gradually, so that [streaming answers](ha-streaming.md) can be checked and measured (simulated); `--only long,pause-1s` after the mode picks cases and measurements, and an unknown name lists them all. A measurement fails when a repeat gives no result or when it misses its [target](ha-streaming.md). `memory-long` follows the agent's memory over an answer of almost 5 minutes and runs only when `--only` names it. The comparisons with the targets are in `tools/early_answer_judge.py`; `python3 -IB tools/early_answer_judge.py --self-test` (also in the `home-assistant-api` job) feeds them made-up sound and times, without a container, and fails if one accepts a wrong agent or refuses a right one. The cases that need the early start fail with an agent that asks for the answer only after `TTS_END`. `conversion` in place of it measures what Home Assistant's conversion adds, 20 times each or `--repeat N`, without starting the agent.

`follow-up MODEL RECORDINGS`, with the wake word model and the recordings of the [wake word check](wake-word.md), runs `tools/ha-core-follow-up-check.py` against an agent with the features `announce`, `simulated-peripherals` and `simulated-voice-input`, started with `--follow-up`, the simulated input, ring, button and mute switch. Home Assistant's own speech detection hears the start and the end of each reply; the language model and the speech engine are the stand-ins of `early-answers`. It covers a question with its reply in the same conversation, silence (the end after 8 s, or 14 s when Home Assistant reported no speech in the run before), the wake word right after an answer that started early, Mute and the button during the answer and during the follow-up, the button held over the end of the answer, whether the ring is lit while the follow-up listens, Mute switched on and off during an answer that started early, the limit of five, `assist_satellite.start_conversation`, and the agent without the option; it also measures the time from the last sample of the question to the open microphone, which must not open before that sample. `--only asks,limit` after the recordings picks cases. All of its results are **simulated**.

`https-choice` runs `tools/ha-core-https-choice-check.py` against a debug build of the agent with every feature and `RUSTFLAGS="--cfg opendot_test_authority"`, which lets the check put its own root certificate in place of the public authorities and shorten the two waiting times; a release build with that flag does not compile. It runs without `--announce-source` and `--answer-way` and covers the [choice](#which-way-an-answer-takes): a chain under an intermediate certificate, the refused certificates and addresses, HTTPS that breaks before and during an answer and comes back, a reconnection and a new address, with a timer running throughout. The new address comes with a reload of Home Assistant's ESPHome integration, which drops Home Assistant's own timer list, so that last step checks the timer on the device only. It then covers announcements (as the very first thing after a restart of the agent, by both ways of announcing; over the learned address; with a refused certificate, which must set the notice), the pauses after a status 502 on several answers in a row, and media that is paused while HTTPS breaks, which must play on after the change. `--measure=N` times the reconnection instead.

`connection-answers` runs `tools/ha-core-connection-answer-check.py` against an agent built with every feature and started with [`--answer-way connection`](#answers-over-the-connection), with the stand-ins of `early-answers` and a Home Assistant that answers over plain HTTP only. It covers the first announcement after a connection, a refused plain HTTP announcement and media command, answers from 2 to 20 s compared sample by sample with what the speech engine made, engines at four rates, pauses, a slow and a failing engine, stop, media stop, mute and a new run during an answer, two answers in a row, a killed and a disabled config entry, 20 delays to the first sound and the memory over an answer of almost 5 minutes. `--only` picks cases. Simulated on an x86_64 host on 2026-12-27: the first sound came 142.6 ms after Home Assistant sent `TTS_END` (median of 20, 141.9 to 144.0) and 81.3 ms after it sent the first piece, and the agent's resident memory stayed at 6.5 MiB over a 295 s answer.

`HA_CPUS` limits the container's CPUs and `HA_NICE` lowers its priority. On a busy host Home Assistant can stand still for more than a second; the agent then aborts the run as `the connection is too slow`, and the check fails with that line in its output.

## Results

2026-12-19, x86_64 Linux container, one shared core at the lowest priority:

| Check | Result |
|---|---|
| `announce-check.py`, debug build, with `--default-build` | PASS, 161 checks |
| `announce-check.py --runs 10`, release build, without it, before the voice satellite used the output | PASS, 239 checks |
| `ha-core-check.sh … announcements` | PASS, 159 checks |
| `ha-core-check.sh … answers`, the same agent | PASS, 261 checks, twice |
| `ha-core-check.sh … synthetic`, the same agent | PASS, 169 checks |
| `ha-combined-check.py`, debug and release build, and release aarch64 under QEMU | PASS, 174 checks each |
| the same on an agent that stops only the voice | fails twice of two: an announcement is accepted while the agent stops |
| unit tests with `announce-https` | PASS, 143 tests; the same five times with the process clock at 1970-01-02 |
| `announce-https-check.py`, static debug build | PASS, 32 checks, 40 times in a row, also with four busy processes on its core |
| `announce-check.py --runs 1` with the `announce-https` build | PASS |
| spoken answers, HTTPS, sensors, service and the orderly stop joined, debug build with every feature, aioesphomeapi 46.34.0 | PASS: 221 unit tests, `ha-combined-check.py` 197 checks, `announce-check.py` 161, `announce-https-check.py` 32 |

The speech event ordering change was checked separately with a static x86-64 release agent with all features. Home Assistant Core 2026.12.2 passed all 261 checks in `ha-core-answer-check.py` with a test speech engine, software output and only loopback. The combined check with aioesphomeapi 46.30.0 passed 208 checks across synthetic and simulated UL9 input. It sends an unmatched end both during capture and after voice activity detection ends. Neither fetches audio. Repeated speech events during playback leave the original stream running with just one request to the media server. Shutdown reports the interruption once.

The Home Assistant rows in this table predate the integration with sensors and the service. See [output health](#output-health) for the later checks with the integrated agent. The aarch64 run is from before the spoken answers were joined too. The clock at 1970 was a preloaded library that moves `clock_gettime`, `gettimeofday` and `time` for the test process, not a changed system clock.

The first row and the `announce-https` scripts used aioesphomeapi 46.30.0 of the Home Assistant image. `ha-voice-check.py` passes all its 131 checks with that version and then fails on an exception inside aioesphomeapi's `subscribe_voice_assistant`; the agent and the scripts before this change do the same.

In the release run volume changes were exact again after 20.0 ms and mute at once, both starting with the next captured samples; the output kept real time (1.000), resident memory stayed at 2.8 MiB, and stop was reported after 3 ms. Times in milliseconds, median [range] of 10:

| Source | cue | source response | decode | first block | `PLAYING` at the client |
|---|---|---|---|---|---|
| prepared recording | 0.1 [0.1–0.1] | 0.6 [0.4–3.8] | 0.0 [0.0–3.8] | 0.6 [0.5–4.2] | 2.8 [2.6–6.0] |
| generated speech (400 ms) | 0.1 [0.1–0.1] | 401.3 [400.6–401.7] | 0.0 [0.0–0.1] | 401.3 [400.6–401.7] | 2.6 [2.6–3.7] |

With Home Assistant the first decoded block came 35–52 ms after the command (debug build); nearly all of it is ffmpeg starting in its proxy. These are host numbers: the Echo's CPU and Wi-Fi are not measured.

## Not done

- Sound on an Echo. The [speaker output](#the-speaker-output) has run against a virtual ALSA card with stand-in controls only. The amplifier, the level in the room, the echo into the microphones and the real buffer are unmeasured ([audio](audio.md)).
- HTTPS on a physical Echo. TLS timing and memory use on the device remain unmeasured. The [x86 and ARM checks](assist-https.md) used standalone builds and a temporary CA. The [image and CA import checks](agent-image-https.md) cover the optional Buildroot profile. On-device provisioning remains open.
- Renewal of certificates, and revocation.
- [Follow-up conversation](voice-satellite.md#follow-up-conversation) on an Echo; it has run in simulation only.
- An answer from `TTS_END`, without an early start, whose speech engine needs more than 10 s for the first sound: it fails with the limit above.
- The pauses of an answer have run against a test sink only. What the amplifier does with them is not measured.
- The [choice of the way](#which-way-an-answer-takes) has run in simulation only: no public certificate, no home router's name lookup and no Echo.
- [Answers over the connection](#answers-over-the-connection) have run in simulation only. An Echo on Wi-Fi gets 384 ms of sound ahead, so a gap in the network longer than that is heard as a pause.
- Ducking and a second stream at the same time. Plain media [pauses and continues](media-player.md) instead.
- The `core` job in `voice-input.yml` runs `synthetic`, `announcements` and a separate `output-failure` build. The Core checks for spoken answers, DL2 conversion, media and HTTPS remain manual.
