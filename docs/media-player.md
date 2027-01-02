# Media player and Music Assistant (software output)

The agent's one media player entity, `Announcer`, plays media from Home Assistant and Music Assistant: play, pause, stop, volume, mute, a queue and repeat. Media steps aside for the microphone, for spoken answers and for [announcements](announcements.md), and continues afterwards.

Nothing here makes a sound. Without the Cargo feature `speaker-output` media reaches a **software output** only, and nothing below was run on an Echo. The player needs the Cargo feature `announce`, `--encryption-key-file`, an `--output` and an approved source; the image service sets none of them.

## Setup

### Home Assistant

```sh
cargo build --locked -p opendot-agent --features announce
opendot-agent serve --encryption-key-file PATH --output simulated-speaker \
  --announce-source http://127.0.0.1:8123/api/esphome/ffmpeg_proxy/ \
  --announce-source http://127.0.0.1:8123/api/tts_proxy/
```

This is for a Home Assistant on the same machine. A Home Assistant elsewhere needs [HTTPS](announcements.md#home-assistant-on-another-machine). The entity appears with the ESPHome device. `media_player.play_media`, the media browser and the transport controls work on it without more configuration, and Home Assistant converts any format it can read to the WAV the agent takes.

| `--output` | Order of the stages |
|---|---|
| `simulated` | fade, volume, output clock |
| `simulated-dl2` | fade, volume, [DL2 conversion](announcements.md#the-dl2-format), output clock |
| `simulated-speaker` | fade, volume, DL2 conversion, −31 dBFS ceiling, output clock |

### Music Assistant

Music Assistant plays through Home Assistant's entity (its provider for Home Assistant media players, `hass_players`), but the audio comes straight from its own stream server, by default plain HTTP on port 8097, not through Home Assistant's proxy. That server needs its own approval:

```sh
  --media-source http://10.0.0.2:8097/flow/ \
  --media-source http://10.0.0.2:8097/single/ \
  --media-source http://10.0.0.2:8097/source/
```

1. Add the Echo to Home Assistant and check that `play_media` works on it.
2. In Music Assistant, add the Home Assistant connection and its media player provider, and select the entity.
3. Set the *publish IP address* in Music Assistant's stream settings to one fixed address, and give exactly that address and port to the agent. A URL with another address is refused as `source not approved`.
4. Music Assistant stops a paused queue after its pause timeout, 30 s by default and at most 240 s in version 2.11.1, so the 1 h for which the agent holds a pause is not reached. The queue keeps its place: play in Music Assistant goes on from there (a radio station or live source starts live again), while play on the Home Assistant entity does nothing.

`/flow/` carries queues, `/single/` radio stations and queues without flow mode, `/source/` live inputs. These paths were read in Music Assistant 2.11.1 and may change in another version. Leave out `/announcement/`: announcements of Music Assistant arrive as Home Assistant announcements and must not come through this option.

| Rule for `--media-source` | Why |
|---|---|
| `http://`, a literal RFC 1918 or `fc00::/7` address, an explicit port, a path that is not `/` and ends in `/` | the operator names one server; no DNS |
| up to four times, always the same address and port, each time another path | one media server, not a list of hosts |
| needs `--announce-source` | the player exists only with it |
| refused: loopback, link-local and cloud metadata, shared address space (100.64.0.0/10), mapped IPv4, multicast, unspecified and public addresses | no request to the device itself, its neighbours by accident, or the internet |
| a peer that has the device's own address is refused before the request is sent | the same for the device's address in the private network |
| media only | answers and announcements cannot reach this source |

There is no encryption or authentication on that path: anyone who can change traffic in the home network can change the music. They cannot make the agent contact another address, play it louder than the ceiling, or keep the microphone open.

## The entity

The object id, name and key are those of the volume-only entity ([voice-peripherals.md](voice-peripherals.md)), so Home Assistant keeps its settings. With a player the feature flags are `0x36760d`: pause, volume, mute, play media, volume steps, stop, clear playlist, play, browse media, announce, enqueue, repeat. `supported_formats` lists WAV, 48 kHz, mono, 2 bytes, for the default and the announcement purpose.

`BROWSE_MEDIA` only makes Home Assistant show its media browser. The agent has no code for it, and a chosen item arrives as a normal URL.

| Command | Effect |
|---|---|
| a media URL | replaces the playing item and the queue |
| a media URL with `ENQUEUE` | goes to the end of the queue; starts when nothing plays; stays paused when paused |
| `PLAY`, `PAUSE`, `TOGGLE` | change what the user wants. During a voice run or an announcement they decide what happens afterwards |
| `STOP` | ends the media, the queue and a sounding answer or announcement. It does not end a recording, and it never dismisses a timer or an alarm: a ringing timer keeps ringing ([timers-alarms.md](timers-alarms.md#dismissal)) |
| `MUTE`, `UNMUTE`, volume | as before, at once |
| `REPEAT_ONE`, `REPEAT_OFF` | repeat the current item; kept until changed, also across `STOP` |
| `CLEAR_PLAYLIST` | drops what waits, not what plays |

A media URL mixed with a volume or another command is refused whole. `TURN_ON`, `TURN_OFF` and unknown commands are refused.

| Situation | Reported state |
|---|---|
| media plays, connects, changes items or is held for Assist | `PLAYING` |
| the user paused, also while an answer or announcement sounds | `PAUSED` |
| an announcement or answer from idle | `PLAYING`, then `IDLE` |
| nothing left to play, stopped, failed or paused for too long | `IDLE` |

There is no `IDLE` between two items or during a hold, because Music Assistant takes `IDLE` as the end of its session. A volume or transport command, a decoder error or a stalled stream never changes volume or mute, and an unmute never comes from the media code.

### The queue

- 16 waiting items with at most 2,048 bytes each. A longer URL or a 17th item is refused.
- A failed item is skipped after 1 s. Three failures in a row drop the queue.
- Repeat fetches the URL again after a clean end with at least 1 s of audio, never more than once a second. A failed fetch goes on to the next item. Items from `--media-source` are not repeated: Music Assistant repeats its own queue.
- Home Assistant's `enqueue: next` and `enqueue: play` are refused by Home Assistant itself.

**Queue one item at a time through Home Assistant's proxy.** Home Assistant 2026.12.2 runs at most two conversions for a device and kills the oldest when a third is requested. The killed stream ends like a complete file. Its proxy starts a conversion when the agent fetches, and a newer proxied URL can also make an older one invalid. So with several proxied items waiting, or an announcement on top, a track can end early, and a repeated one can fail with HTTP 400. The agent cannot detect the short track. A Music Assistant queue is one stream and is not affected. See [upstream.md](upstream.md).

## Assist, announcements and mute

The agent has no echo cancellation, so it never plays into an open microphone. It pauses instead of ducking: quieter music in the microphone would still reach speech recognition.

| Event | Media | Afterwards |
|---|---|---|
| button or console start | 20 ms fade out, the output plays out and is released, then the microphone opens | continues 500 ms after the run and its answer are over, 200 ms fade in |
| spoken answer | stays held | the same |
| announcement | 20 ms fade out, then the cue and the announcement | the same |
| a run that fails, is cancelled or loses its client | held | continues in the same way |
| new media during a run | accepted, nothing is fetched | starts after the run |
| `PAUSE` or `STOP` during a run | noted | stays paused or stopped |
| an announcement while the microphone is open | refused, as before | |

- **While media sounds, the wake word is not listened for.** The agent would hear itself. Use the button, or pause first: with paused media the wake word works.
- The fade takes the full 20 ms: when less audio is at hand, the media thread waits up to 20 ms for the next block. When the source stalls there is nothing to fade and the output is released after that wait, so a dead stream cannot delay the microphone further. The start of a run waits for the release as [described for announcements](announcements.md#together-with-assist).
- **A pause by the user may last 1 h, a hold by the agent 240 s.** A hold is the time that a voice command, an announcement or a ringing timer keeps the media quiet. After the limit the item ends, the queue is dropped and the state is `IDLE`; during an announcement this follows its end.
  - The pause counts from the moment the user pauses, or from the moment the sound stops for it. A hold that begins or ends during the pause neither shortens it nor starts it again.
  - The hold counts from the moment the media stopped. If the user pauses during a hold, the hour of the pause starts there. If the user then presses play while the hold is still on, 240 s start there. Play on media that is only held changes nothing.
  - For a voice command the 240 s include the wait for Home Assistant's answer, up to 180 s, and the spoken answer itself. A very slow and long answer is played to its end, and then the music ends instead of going on.
  - A timer that nobody dismisses rings for 5 minutes. Music that was playing has ended by then and does not come back; music that the user had paused before can still go on.
  - Items added to the queue of a paused player wait with it and do not end the pause.
- A paused stream keeps its connection and stops reading. If the server has closed it meanwhile, the rest in the buffer still plays. Home Assistant's own proxy keeps the connection, so a file goes on where it stopped if the server it comes from waits as well. A live radio does not wait: after a pause of some minutes, about one to two minutes of old sound follow, and then the agent [asks for the station again](#limits-and-memory) and goes on from now. A reverse proxy closes a paused stream without a proper end when it can send nothing for its time limit, for example 60 s in nginx and Nginx Proxy Manager and 50 s in the usual example for HAProxy. After `play` the buffered seconds are heard, and then the agent [asks for the address again](#a-connection-that-was-cut-during-a-pause).
- **The hardware mute switch has nothing to do with the player.** No playback, decoder, stall or time-out path reads or writes the microphone's mute state. Muting the microphone does not stop music, and muting the output does not open the microphone. The unit tests and the checks below compare both states before and after failing, stalled and stopped media.

Media goes on when the API client disconnects, as before. One limit applies to `https` URLs in an `announce-https` build: the clock that checks the certificate comes from the API connection that sent the command and closes with it. The item that is playing goes on, also after its source went silent for a while, but items it left in the queue, and a repeat, fail with a time error once that connection has closed; Home Assistant or Music Assistant has to send them again. Plain `http` items are not affected.

## How a stream is played

```text
URL ─ source policy ─ media thread ─┬─ reader thread: HTTP ─ WAV ─ 4 KiB blocks ─ queue of 320 blocks
                                    └─ claim ─ fade ─ volume/mute ─ DL2 ─ ceiling ─ output
```

- The **media thread** lives as long as there is media. It alone holds the output for media, and takes it only when no speech is current, no voice run is engaged and the user has not paused. It marks its claim first and then asks the voice input once more; if a run began in between, it gives the claim back without a sample.
- The **reader thread** belongs to one item. It reads ahead until the queue holds 320 blocks, which is 1.25 MiB or 13.7 s of the mono stream from Home Assistant. It blocks on the full queue, also while the media is held, TCP then stops the server, and the decoder keeps its position. An error or the end of the stream counts only when playback reaches it. Stop and a new item drop the queue at once; a pause, a voice run and an announcement keep it, so after a long pause a live radio has up to 13.7 s more of old sound (calculated). The next reader starts after the previous one has ended.
- **Before the first sample** the agent waits until 500 ms of audio are in the receive buffer (at most half of it), the server has finished, or 1.5 s have passed. After an underrun it does not wait again, because the output does not report one.

### Formats

The agent decodes WAV only: 16-bit PCM, one or two channels, 8 to 96 kHz. MP3, FLAC, Opus and raw PCM fail as one item with a fixed reason. Home Assistant converts everything to the advertised WAV, and Music Assistant chooses its codec from the same list, so another decoder would add code that parses data from the network without adding a source that works. The Rust decoders considered were symphonia, claxon, nanomp3, ropus, opus-decoder and unsafe-libopus. Uncompressed stereo needs 192 kB/s (1.5 Mbit/s) over Wi-Fi; if that proves too much on the Echo, FLAC is the first candidate.

### Limits and memory

| Limit | Value |
|---|---|
| connect | 3 s |
| first audio | 25 s from the request for response head, WAV header and first block together |
| response head | 8 KiB, status 200 only, no redirect |
| stall | 15 s for each block of at least 4 KiB, also when data drips in, counted only while reading; what arrived of the last block is still played |
| a source that went silent | asked again for up to 300 s, after a failed [new connection](#a-live-source-that-is-back) at most about 340 s, see below |
| a live source that closed the connection | asked again for up to 60 s, after a failed [new connection](#a-live-source-that-is-back) at most about 100 s, see below |
| length of one stream | 24 h, then a normal end |
| pause by the user | 1 h |
| hold by a voice command, an announcement or a timer | 240 s |
| media streams | one open; the queue holds URLs, not data |

Music Assistant answers before it opens its source and gives itself up to 20 s, hence the 25 s.

**A source that goes silent for a shorter time** is not heard while the queue and the receive buffer last. With a file that is up to 12 s (measured). The queue is filled only when the source sends faster than real time: a live radio has in reserve only what its server sent at the start.

**A source that goes silent for 15 s**, for example because the router restarts, no longer ends the item. The agent asks for the same URL again while it plays what it still has, and releases the output when nothing is left:

- While the source cannot be reached, it asks at most once a second. The last attempt starts within 300 s, or about 340 s after a failed [new connection](#a-live-source-that-is-back), and may take some more time, about 25 s over `http` and 40 s over `https` (calculated from the limits, not measured). Each of the returns below has its own limit. The entity stays `PLAYING`; stop, pause, a voice run and announcements work as usual, and the limits for a pause and a hold count during the wait as well.
- **Over `https`** every new connection needs a time to check the certificate. While the API connection that sent the command lives, it is asked. After it has closed, which is 70 to 90 s after the link was lost, the item uses the [last time that this connection gave it](announcements.md#the-time-of-an-item-that-returns).
- An answer without sound counts as unreachable too: a connection that is closed or cut before the place is reached, silence, or a stream that ends early. Home Assistant sends status 200 before it opens the source, so this is what the agent gets while Home Assistant itself has no internet yet. After an empty answer the agent waits 5 s, because each request starts a conversion there.
- A file goes on with the next sample. The agent has to read the part that was already played again, about 6 MB per minute of the mono stream from Home Assistant, so the return takes longer late in a long file: 50 minutes in, about 290 MB. This time counts towards the limit.
- A source that gives less than 1.5 times real time for two seconds counts as live and goes on from now, [from a new connection](#a-live-source-that-is-back). A file from a source this slow starts again at its beginning, or goes on from the place it has reached when that is 90 s or more into it; if it goes silent at the same place twice in a row, the item ends there, so the part is heard at most twice. If a file from a slow source goes silent at another place each time, or in turn at two places, each after 60 s of new sound or more, it can still repeat until the 24 h of one stream are over. The agent cannot tell a file from a slow source from a slow station that sends exactly the same sound on every connection and then goes silent, for example the same announcement each time, so such a station ends in the same way.
- The item ends when the answer is an error status or a redirect, is no WAV or has another format, when the source goes silent twice in a row after exactly the same sound from its beginning, a fourth time with less than 60 s of sound between, or when the connection is cut instead of silent, except [after a pause](#a-connection-that-was-cut-during-a-pause).
- After one return Home Assistant regards the address as used and forgets it at the next announcement or the next item. If the source goes silent once more after that, the answer is an error and the item ends.
- Items from `--media-source` end after 15 s as before, because Music Assistant keeps its own position.

**A live source that closes the connection**, for example a radio station that restarts, looks to the agent like the end of a file: Home Assistant's conversion ends and closes its answer in the normal way. After at least 60 s of sound, with nothing in the queue and repeat off, the agent therefore plays what it has, releases the output and asks for the same URL once more before the item ends:

- The same first 32 KiB of sound as at the start (0.3 s of mono at 48 kHz) mean a file. So does an answer that gives more than 90 s of sound faster than 1.5 times real time, or that ends by itself after 30 s of sound or more. The item then ends, and nothing of this answer is played.
- An answer that gives less than 1.5 times real time for two seconds is live and goes on from now, [from a new connection](#a-live-source-that-is-back).
- While the source cannot be reached or the answer has no sound, the agent asks again, with the pauses above, for up to 60 s from the end of the sound, and a request that is still open then is dropped. Only a [new connection](#a-live-source-that-is-back) that fails makes this longer, once, to about 100 s at most. The entity stays `PLAYING` for that time. An error status ends the item at once. So does a new item in the queue, or repeat, also during a request without an answer and until the source is heard again. While the user has paused the search or a voice run or an announcement is on, this waits until it is over, and after a voice run or an announcement for the usual 500 ms more.
- A file whose beginning is another one each time, for example a podcast with inserted advertising, and that arrives slower than 1.5 times real time, from the start or after less than 90 s of sound, counts as live. It starts again at its beginning, and can do so at each end until the 24 h of one stream are over.
- An announcement or another item for this Echo during the search, or after one such return, can make Home Assistant forget the address. The answer is then an error and the item ends.
- The 60 s of sound that an item needs count from the last time the source went silent or came back, not from the start of the item.
- A long file that can no longer be reached at its end, for example because its server was switched off meanwhile, keeps the entity `PLAYING` without sound until the search ends, up to 60 s. So does a file with another beginning that arrives only a little faster than 1.5 times real time (calculated). Only a source that was found to be live can get the longer search of about 100 s.
- A source that came back once may also end sooner. At the third end in a row after less than 60 s of sound the item ends.
- **Over `https`** the time for the certificate is asked from the API connection that sent the command. Once it has closed, the item ends as before; the kept time of a source that went silent is not used here.
- Every item of 60 s or more that plays alone costs one more short request at its end. The state becomes `IDLE` after its first 32 KiB, so on a slow Home Assistant by the start of a conversion later. Items from `--media-source` are not asked for again.
- A station that starts every connection with the same recording of at least 32 KiB counts as a file, and the item ends as before. So does a station that sends more than 90 s of sound at once at the start. An HLS station starts with three segments and is recognised after two or three more, within the same search of 60 s, after a failed new connection at most about 100 s. With segments of 10 s it came back after 40 s; after a longer absence, or with longer segments, the time may not be enough.

| Memory | Bound |
|---|---|
| receive buffer in the kernel, set before the connection | 192 KiB for media, 64 KiB for speech; the log says when the kernel gives less; two for media while a live source comes back |
| audio in the agent | 320 blocks in the queue, the decoder's 4 KiB, one block being collected, and at most two in the media thread; a block is 4 KiB, so this is 1.25 MiB and 16 KiB; an item that ended keeps nothing |
| beginning of an item, kept to tell a file from a live source | 32 KiB, and 32 KiB more while they are compared |
| response head and WAV header | 8 KiB; other chunks before the audio are skipped up to 64 KiB without being kept |
| queue | 16 × 2 KiB |
| [conversion to 96000 Hz](announcements.md#the-dl2-format) | one table of filter weights, at most 282 KB (22050 Hz), one shared 55 KB filter kernel and per stream a few thousand input samples |
| threads | two for media, two at most for speech |

The queue needs 1.25 MiB, and the design budget for all the rest is 1 MiB. The checks ran before the converter kept a table and before the queue was this long, so their numbers include neither; they measured 184 to 200 KiB more peak resident memory in the agent over a run with aioesphomeapi and 516 to 592 KiB over the longer run with Home Assistant, both with an endless stream, and no thread left over. The receive buffer is kernel memory and not in that number. An endless, fast source cannot raise it: the reader takes a block only when the queue has room for it.

### A connection that was cut during a pause

A paused stream takes no data, and a reverse proxy closes such a connection after about a minute. The agent notices this only after `play`, when it has read what had already arrived. It then treats the source like one [that went silent](#limits-and-memory): a file goes on with the next sample, a live source from now.

- A pause is any time of 30 s or more in which the reader could not hand over a block. A pause by the user counts, and so does a hold for a voice command, an announcement or a timer.
- The cut must come within the next 60 s of sound, and each pause excuses one cut. Any other cut ends the item, so a server that cuts again and again does not play for ever.
- If the new connection is cut at the same place without new sound, the source really ends there. The item ends after this one request.
- It counts as one of the returns of a source that went silent: a fourth one with less than 60 s of sound between ends the item.
- An announcement or another item for this Echo after the cut can make Home Assistant forget the address. The answer is then an error and the item ends after the buffered seconds.
- Items from `--media-source` are not asked for again.

### A live source that is back

To find out that a source is live, the agent reads and drops its first seconds. Then nothing is left in reserve. ffmpeg fetches each segment of an HLS station a little later than the one before, by 8 to 25 ms for segments of 4 to 10 s and by about 0.1 s for segments of 6.016 s (measured), so without a reserve the sound stops at every segment. The agent therefore asks for the URL once more and plays this second connection from its beginning, with the reserve that the source gives at every start.

- The second connection must sound within 10 s, also when less than that is left of the search. Otherwise it has failed. Over `https` the agent can notice this only after up to about 20 s (calculated), because the time for the certificate (5 s), the connection (3 s), the TLS handshake (5 s) and the answer (10 s) each have a limit of their own.
- **It is not asked for** when the first connection needed 10 s or more until its first sound, and when a source that went silent has already sent 90 s of sound again. The last one is a long file that became slow on the way; it goes on from there and not from its beginning. In these cases the first connection plays on, without a reserve.
- **Refused before it can have reached the conversion** (no connection, no time for the certificate, a failed TLS handshake, an error status such as the one for an address that Home Assistant has forgotten): the first connection plays on, without a reserve.
- **Failed in any other way:** Home Assistant ends the first conversion as soon as it accepts the second request, so the first connection is given up. The agent goes on asking. For this it has at least 30 s after the moment by which the second connection had to sound, so the search lasts at most about 100 s instead of 60 s, and about 340 s instead of 300 s for a source that went silent. This happens once in a search and not for a source that was not found at all. Stop, another item, a pause, a voice run and announcements work in this time as before. When it finds the source again, it plays that connection at once and does not ask a second time, because some stations admit a second listener only after a while. This return is without a reserve too. It comes later than the first connection would have: by about 10 s for a station that frees the place of a listener after 3 s (measured). A station that keeps the place for about 40 s or longer may not be found again in time, and then the item ends (calculated).
- **A station that sounds only some seconds after the request** needs this time twice, once for each connection. With 5 to 10 s the music comes back later by about as much (calculated).
- **An HLS station without a reserve** usually ends after one to two minutes, at the ninth underrun.
- One block of sound is enough for the second connection to count. A station that sends a second listener only a short sample and then closes can end the item.
- If the source was away only shortly after its last return, before about four segments of sound, the agent reaches the old place before it can tell that the source is live, and plays on from there with a smaller reserve.

The delay of the segments grows until ffmpeg is a whole segment late; then it takes two at once and the delay starts again. That the reserve of three segments covers this was measured over the whole cycle only for segments of 6.016 s, where it takes about 6 minutes. For 4, 6 and 10 s it is calculated; the cycle takes half an hour or more there, and 15 minutes were measured.

### Logs

`media: first block … ms after the request, … ms held back for … bytes`, and `media: ended (finished | stopped | failed: reason | paused for too long)`. As for announcements, no URL, path, query, token or session id is logged.

## Loudness

- `simulated-speaker` ends in a fixed ceiling of −31 dBFS: gain 1847/65536 (−31.0 dB) after everything else, so the largest sample is 923. There is no option, variable or command to change it. A sample above it would latch the output as failed, silence it and set `Output problem`.
- It is the last stage on purpose: a mistake in the volume, the fade or the conversion before it cannot get past it.
- `--output speaker` ends in the [speaker DSP](rust-speaker-dsp.md), which without a valid profile is flat and at most −31 dBFS, whatever `--speaker-ceiling-dbfs` asks for. No image selects it, and an Echo plays nothing before [Jakub's decision](audio.md#decision-for-jakub).

### The speaker output and the speaker DSP

`pcm::Sink` (`begin`, `write`, `drain`, `discard`, `healthy`) is the boundary where the speaker output and its DSP attach:

1. Order: fade → `Attenuated` → DSP engine (volume ramp, equaliser, 100 Hz high-pass, limiters, ceiling) → ALSA. The engine takes 48 or 96 kHz and adds 7 ms.
2. **One volume.** The DSP owns the volume: `Sink::owns_volume` tells `Attenuated` to stop scaling. The wrappers (`Capture`, `Dl2`, `Ceiling` and the `Box` that holds them) forward it. A wrapper that does not makes the output quieter, not louder.
3. **−31 dBFS for media.** The DSP is always in front of the hardware route. Only a valid profile lets `--speaker-ceiling-dbfs` go above −31 dBFS, up to −12; the DSP then keeps every sample 3 dB below the ceiling and the agent checks it once more.
4. The fade stays in front of the volume and `drain` plays the DSP's tail, because the microphone opens after `drain`.
5. A real output needs a measured lead and an underrun report; then a new wait after an underrun becomes possible.
6. One engine per process, `begin` when the queue has played or was dropped, and the volume of the engine starts at 0.

## Multi-room: Snapcast and Sendspin

Neither is part of this version. The decision was taken by two independent reviews, which both chose Sendspin for later.

| | URL player (now) | Snapcast | Sendspin |
|---|---|---|---|
| Synchronous rooms | no | yes | yes |
| Transport | HTTP from an approved server | TCP 1704, no encryption or authentication in the classic protocol | WebSocket with mandatory Noise (`KKpsk2`) and paired keys |
| Who decides about playback | Home Assistant, over the encrypted API | the server | the server, within the roles the client offers |
| Data that arrives | only what the agent reads | pushed | pushed, within the client's `buffer_capacity` |
| Clock | none | server clock | server clock with a specified Kalman filter |
| Formats | WAV | PCM, FLAC, Opus, Vorbis | PCM and FLAC required of servers, Opus optional |
| Music Assistant 2.11.1 | through Home Assistant | provider | native server |
| Client for this agent | done | a second daemon in C++ or an own one | an own one on `snow`, which the agent already has; the Rust library is work in progress, the C++ one is active (Apache-2.0) |

**Snapcast** would add an unauthenticated network path that may start sound at any time, and a second process that has to be kept away from the output and the microphone.

**Sendspin** fits the agent: encrypted, paired, a bounded buffer and one connection. What must exist first:

1. an approved speaker calibration and a hardware output;
2. a measured output latency and clock drift on the Echo: synchronous playback corrects single frames, and a software clock cannot show whether that works;
3. persistent storage for the identity key and the pairing record, with a way to delete them;
4. a stable client library, or an own client with its own tests against the specification;
5. a fixed `buffer_capacity` inside the memory budget above;
6. the same claim, hold and ceiling as here. A Sendspin player is another source in front of the fade, not another output. A hold becomes silence with a running clock, and playback joins the group again instead of continuing where it stopped.

The transport code would be new; the claim, the fades, the volume, the ceiling and the entity stay.

## Tests

```sh
cargo test --locked -p opendot-agent --features announce-https,simulated-voice-input
cargo build --locked -p opendot-agent --features announce-https,simulated-voice-input
python -B tools/ha-player-check.py target/debug/opendot-agent
tools/ha-core-check.sh STATIC_AGENT player
```

The **unit tests** (`agent/src/announce/deck_tests.rs`, `ceiling.rs`, `http_source.rs`, `output.rs`) cover the entity's bytes, commands and states; pause, hold and resume without a lost or repeated sample; a run or an announcement that begins before, during and right after a claim; stalled, dripping, endless, truncated and refused streams; the pause limit; queue and repeat; the source rules; the ceiling with every sample value; and level and mute after each failure.

**`ha-player-check.py`** drives the agent with aioesphomeapi over Noise on loopback and compares the captured samples. It includes a chunked stream like Music Assistant's (endless, stereo, sent faster than real time), a source that goes silent and closes three connections before it is back, and refused sources. A voice run and an announcement over media are only in the Home Assistant variant below. With `--media-address` it uses `--media-source`, and the item ends at the first silence after a single request. The agent refuses its own address, so a private address needs a network namespace with two of them and no other network:

```sh
unshare -Urn sh -c "ip link set lo up
ip addr add 10.77.0.1/32 dev lo
ip addr add 10.77.0.2/32 dev lo
ip route replace local 10.77.0.1 dev lo src 10.77.0.2 table local
python -B tools/ha-player-check.py AGENT --port 16274 --media-address 10.77.0.1"
```

**`ha-core-check.sh … player`** runs the same flow through a real Home Assistant Core 2026.12.2 in a container with `--network none`: its own actions, its entity state and its ffmpeg proxy, and `bypass_proxy` with a simulated Music Assistant stream. There Home Assistant and the source share the container's loopback, so `--media-source` is not part of it. `ha-core-check.sh … player-client` runs `ha-player-check.py` in the same container without Home Assistant. The `player` job in `voice-input.yml` runs both; the run with `--media-source` remains manual.

### Results

Measured on 22 December 2026 on x86-64 Linux with Rust 1.100.0. Clippy with `-D warnings` and `--all-targets` is clean for the workspace and for each feature set below.

| Test | Passed |
|---|---|
| `cargo test --locked` for the workspace | 874, 7 ignored |
| the agent with `announce` | 437 |
| the agent with `simulated-output` | 202 |
| the agent with `simulated-peripherals` | 286 |
| the agent with `announce-https` | 466 |
| the agent with `weekly-lab` | 480 |
| the agent with `announce-https,simulated-voice-input` | 500, 7 ignored |
| `ha-player-check.py` on loopback, and with `--media-source` in a namespace | 62 and 61 checks |
| `announce-check.py --runs 1` | 232 checks |
| `ha-core-check.sh … player` | 313 checks |
| `announcements`, `media`, `answers`, `stop`, `stall` | 305, 147, 263, 332 and 852 checks |
| `loss`, `reconnect`, `synthetic`, `simulated-dl2` | 199, 118, 175 and 175 checks |
| `wake-media`, `satellite`, `https` | 111, 543 and 165 checks |
| `tools/test-ha-output-failure.sh` | 70 checks |

The release binary for `aarch64-unknown-linux-musl` stays at 625,440 bytes without features, because the player is part of `announce`. With `announce` it grows from 729,952 to 775,592 bytes, by 45,640.


## Not covered

- Anything on an Echo: sound, CPU, Wi-Fi throughput, the kernel's limit for the receive buffer (`net.core.rmem_max`), and a long run.
- A real Music Assistant. Its URLs, commands and timing were read in the source of 2.11.1 and simulated.
- Seeking, position, titles and covers: the ESPHome media player has no field for them.
- Listening for the wake word while media sounds, which needs echo cancellation.
- `tools/player-loop` with ALSA loopback devices was not run with the media player: its test programs need the ALSA library, which the test machine does not have. Its Clippy check passes.
