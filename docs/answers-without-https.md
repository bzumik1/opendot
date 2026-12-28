# Spoken answers without HTTPS

With Home Assistant on another machine, OpenDot speaks only if Home Assistant's address is HTTPS ([announcements.md](announcements.md#home-assistant-on-another-machine)). Many homes run Home Assistant over plain HTTP. There, voice commands work, but nothing is ever spoken. This page compares the ways out. **The rule against plain HTTP stays.** [Decided](#decision) is A for every home without HTTPS, chosen by the device itself.

State of Home Assistant: 2026.12.2 and 2026.12.3, read in `esphome/assist_satellite.py`.

## Why plain HTTP is refused

It is a decision, not a gap. The microphone's sound and all commands travel on the native API, which is encrypted and authenticated with the device's key. The spoken answer does not: Home Assistant only sends an address, and the device fetches the sound from there. Over plain HTTP

- **anyone who can read the home network's traffic hears the answers**: calendar entries, messages, who is at home. The address holds a token, which is visible too, and with it the same sound can be fetched again;
- **anyone who can change the traffic decides what the Echo says.** A foreign voice can ask for something, and with a [follow-up](ha-streaming.md#stage-3) the microphone then opens after its question.

On Wi-Fi with a shared password that is every device and guest that knows the password, not only an attacker outside. An ESPHome voice device accepts this; it fetches answers over whatever address Home Assistant has.

## The ways

| | A. Sound on the native API | B. HTTPS as today | C. HTTPS from a small proxy, Home Assistant stays as it is | D. A pinned certificate | E. Plain HTTP by explicit choice |
|---|---|---|---|---|---|
| Others can listen | no | no | no | no | **yes** |
| Others can change it | no | no | no | no | **yes** |
| Home Assistant needs | nothing | a certificate, and its address changes for every browser and app | an app or container with a certificate beside it | HTTPS, as in B or C | nothing |
| The Echo needs | the key that it has | the CA file, a name and its address | the same | the fingerprint of the key | the address |
| Speaks while the model still writes | **no**, only when the text is complete | yes | yes | yes | yes |
| Sound | **16 kHz, so nothing above 8 kHz** | as the speech engine makes it | as B | as B | as B |
| Announcements, timers with speech, "ask the user" | **no**, Home Assistant sends them only as an address | yes | yes | yes | yes |
| End of the answer in Home Assistant | about 0.4 s early | exact | exact | exact | exact |
| Correct clock needed | no | yes | yes | no | no |
| Work in OpenDot | medium | none | small | small | very small |
| Can be built without weakening anything | yes | exists | yes | yes | **no** |

### A. Sound on the native API

A device that advertises `SPEAKER` and `API_AUDIO` gets the answer in message 106 on the connection that is already encrypted. What Home Assistant does then:

- It starts sending when the pipeline reaches `TTS_END`, so never while the model writes. The first pieces even reach the device before the message `TTS_END` does.
- It asks the speech engine for 16 kHz, mono, 16 bits, for every answer of this device. The address that it still sends leads to the same reduced sound.
- It sends 384 ms ahead of the clock and calls the answer finished after the last piece. The satellite shows *idle* at least 407 ms too early ([measured](announcements.md#why-not-speaker)). The agent knows better, and it is the agent that keeps the microphone closed until the last sample.
- After a stop by the device it goes on sending until the next run begins or the answer is over. The agent has to throw that away.
- With `SPEAKER`, the announcements that still come as an address are MP3 until the first run after Home Assistant has set up the device, and 16 kHz WAV after it, because Home Assistant sets the wanted format only when a run begins. The agent plays only WAV, so it has to refuse the first kind.
- `SPEAKER` holds for the whole device. Taking answers this way and also starting early from the address is not possible with full quality.

The way itself is built as [`--answer-way connection`](announcements.md#answers-over-the-connection), and the device [chooses it by itself](announcements.md#which-way-an-answer-takes) when HTTPS does not work (simulated only).

### B. HTTPS as today

It exists and gives everything. Its price is outside OpenDot: a certificate for Home Assistant itself changes the address for every browser, phone and integration in the home, and it has to be renewed.

### C. HTTPS from a small proxy

A proxy beside Home Assistant offers the two paths of spoken sound (`/api/tts_proxy/` and `/api/esphome/ffmpeg_proxy/`) over HTTPS. Home Assistant keeps its plain address for everything else. The agent gets one new option: an address of Home Assistant that it knows is **replaced** by the approved HTTPS one before anything is fetched. The path and the token stay the same, and the certificate is checked in full, as in B.

- Nothing goes over the network in the clear. The part between the proxy and Home Assistant stays inside one machine if both run there; the instructions have to say so.
- The option names both addresses in full, so no other address is ever rewritten.
- Without the new option this works today only if Home Assistant's *internal URL* is changed to the proxy, which again affects everything else that uses it.

### D. A pinned certificate

Instead of a CA, name and time, the agent would compare the server's public key with one that was given to it. It is as safe as B while the key stays secret, and it does without the clock. But it does not answer the question: Home Assistant or a proxy still has to speak HTTPS. A new key needs a visit to the device. It is a simplification of B and C, not another way.

### E. Plain HTTP by explicit choice

An option such as `--announce-source http://192.0.2.10:8123/…` with a clear name and a warning. It is the least work and gives every feature, and it gives away both points above. The music player may already fetch from one plain address in the home ([media-player.md](media-player.md)), but music is neither private nor able to ask a question.

If it were ever built, then only with these limits: off by default, one address in the home network, a warning in the log at every start, and no follow-up after an answer that came this way.

## Recommendation

1. **Build A as a choice for homes without HTTPS.** It makes the Echo speak with no change in Home Assistant and weakens nothing. It stays off when an approved address is given, because B and C are better in every other row.
2. **Offer C as the recommended set-up**, with instructions for a proxy and the option that replaces the address. It is the only way that has the early start, the full sound and the announcements, and leaves the rest of the home alone.
3. Leave D until somebody has trouble with certificates or the clock.
4. **Do not build E.** Everything it gives comes from C as well.
5. Upstream, sending on the native API could begin at `tts_start_streaming`, at a rate that the device names. Then A would have no drawback for answers. Proposing it to Home Assistant needs Jakub.

## Decision

Jakub, 27 December 2026: answers have to work for everybody, with HTTPS and without it, and without setting up a certificate. The device uses a working HTTPS address, with the early start, and otherwise A. It chooses by itself and never falls back to plain HTTP. The early start may be missing in A for now. So A is no longer a choice that is off by default, as point 1 above says. E is not built.

Open: C as a recommended set-up, and the proposal to Home Assistant in point 5. The design and its state are in [ha-streaming.md](ha-streaming.md#stage-4).

## Announcements without HTTPS

A does not cover what Home Assistant starts by itself: `assist_satellite.announce`, `start_conversation` and `ask_question`, `tts.speak` and other media sent to the media player. A timer is not affected: its ring tone is stored on the device. Only a timer that *says* something, through an automation, is an announcement.

**Home Assistant 2026.12.2 alone cannot do it.** `_do_announce()` in `esphome/assist_satellite.py` sends message 119 with an address and the text, whatever the device advertises, and the media player command holds only an address. Sound on the connection exists only in a run of the voice pipeline. A device cannot start such a run with a text, only with microphone audio.

**An integration in Home Assistant can.** The connection is open and carries sound in both directions; only somebody has to put the sound on it.

| | F. Helper in the OpenDot integration | G. The integration opens its own HTTPS port | H. The Echo speaks the text itself | I. Change in Home Assistant |
|---|---|---|---|---|
| How | the device cannot use an address, so it asks on its connection; the helper reads the sound inside Home Assistant and sends it on the same connection | the integration makes its own certificate and tells the device its fingerprint on the connection | message 119 holds the text, a small speech engine on the device reads it | Home Assistant sends announcements as message 106 |
| Others can listen or change it | no | no | no | no |
| The user does | installs the OpenDot integration | the same, and opens a port if Home Assistant runs in a container without the host's network | nothing | nothing, after the release that has it |
| `assist_satellite.announce` in automations | stays as it is | stays as it is | stays as it is | stays as it is |
| `tts.speak`, media, the chime | yes | yes | **no**, there is no text | open |
| Voice | the user's | the user's | **another, simpler one**, and one for each language | the user's |
| Full quality and the early start, also for answers | yes | yes | no | depends on the change |
| Depends on | the connection object of the ESPHome integration, which is not a public interface | nothing internal | nothing | Home Assistant's maintainers |
| Work | medium: device and integration | larger: also certificates, renewal, a server and its limits | large, with licences and memory to check | small, but not ours to decide |

### F in detail

1. Message 119 or a media player command names an address that the device may not use. Instead of giving up, the device sends the event `esphome.opendot_sound` with the path. ESPHome devices may always send such events; the user does not have to allow it.
2. The helper accepts the event only from an OpenDot device, and only the two paths of spoken sound. Everything else is refused, so a device cannot use it to read other pages of Home Assistant.
3. It takes speech from Home Assistant's memory. Converted media it reads from Home Assistant's own address **inside the same machine**. It never fetches from another one.
4. It sends the sound at the pace of playback, a little ahead, as message 106. The device plays it and answers message 119 as always, so the action in Home Assistant waits for the real end.

Limits:

- Without the helper nothing changes. The device has to notice within about a second that nobody answers and say so.
- The path in the event holds a token. Home Assistant's recorder stores events, so the token lands in its database. It opens one sound and is dropped from memory after 5 minutes without use.
- The connection object can change with any release. A check against each new Home Assistant version has to be part of CI. The fallback is a second connection of the helper's own, with the key from the ESPHome entry; the agent already accepts one. Not tried.
- Sound for an announcement and sound for an answer use the same message, so the device has to know which one it asked for. With the helper present it would not advertise `SPEAKER` and would ask for answers the same way.
- HACS installs only one integration from this repository ([why](ha-integrations-quality.md#hacs)), so the helper belongs into the merged OpenDot integration, not into a third one.

### What was tried

Home Assistant 2026.12.2 in a container without a network, with a simulated device on the encrypted connection:

- For `assist_satellite.announce` it sent message 119 with a plain `http` address and the text, and no sound on the connection, although the device advertised `SPEAKER`.
- The address of that message ended in `.mp3`, as section A says for the time before the first run. Without `SPEAKER` it ended in `.wav`.
- With a trial helper (F) and without `SPEAKER`, a message arrived over the connection sample for sample, 48000 samples at 48 kHz, and the first sound 33 and 36 ms after the action was called (two runs). The action waited until the device reported the end.
- Home Assistant's own chime came first and then the message. `tts.speak` to the media player of the device arrived the same way.
- Neither the text nor the samples could be found in the traffic. The option that lets the device run actions was off all the time; the helper does not need it.
- Sound went out while it was still being made: with a source that needed 6 seconds for its pieces, the first sound left 0.03 s after the first piece (one run). This is what an early start of an answer needs, but no real answer was sent this way.
- The helper refused `/api/config`, the one other address that was tried. The finished helper needs a test with more of them, such as a path with `..`, an encoded path and an address of another machine.
- For the last two points the helper was called directly, not by the event of the device.

### Recommendation

**Build F**, after both parts of [stage 4](ha-streaming.md#stage-4). It closes the gap in every home that installs the OpenDot integration, with no certificate, port or setting. It also gives answers their early start and full quality without HTTPS, which A cannot. A stays for a home without the integration, and there announcements stay silent with a stated reason. G only if the connection object is taken away and the second connection fails as well. H is not worth its voice. I is worth proposing together with point 5 above; that needs Jakub.

**Until then** an announcement that cannot play for lack of HTTPS, because its address is plain HTTP or because the `https` address of Home Assistant does not work, is reported: the sensor [Announcement notice](announcements.md#an-announcement-without-a-working-https-address) in Home Assistant and the log say that it was not played and why.
