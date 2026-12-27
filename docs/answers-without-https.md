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

- It starts sending at `TTS_END`, so never while the model writes.
- It asks the speech engine for 16 kHz, mono, 16 bits, for every answer of this device. The address that it still sends leads to the same reduced sound.
- It sends 384 ms ahead of the clock and calls the answer finished after the last piece. The satellite shows *idle* at least 407 ms too early ([measured](announcements.md#why-not-speaker)). The agent knows better, and it is the agent that keeps the microphone closed until the last sample.
- After a stop by the device it goes on sending until the next run begins or the answer is over. The agent has to throw that away.
- `SPEAKER` holds for the whole device. Taking answers this way and also starting early from the address is not possible with full quality.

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
