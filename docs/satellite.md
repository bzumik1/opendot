# Permanent Home Assistant satellite service

`OPENDOT_SATELLITE=1` builds an image whose agent service is a permanent Home Assistant voice satellite. The default image and the other profiles are unchanged.

**The microphone stays closed until the mute evidence is supplied.** The satellite agent refuses to open capture while the physical mute state is unproven, as the [dedicated UL9 agent](voice-input.md#dedicated-ul9-agent) does. Until that evidence exists ([what is missing and who decides](mute-evidence.md), [mute diagnostics](mic.md), [mute trace](ul9-mute-trace.md)), the service runs and talks to Home Assistant, but it listens to nothing and no wake word can start a run.

## Build

```
OPENDOT_SATELLITE=1 tools/build-image.sh
```

- Only `0` and `1` are accepted. The default is `0`.
- It needs OpenDot U-Boot. It is refused with `STOCK_LOADER` and with `OPENDOT_UL9_RING=1` or `OPENDOT_UL9_BUTTON=1`.
- It implies `OPENDOT_MUTE_DIAG=1` (the kernel diagnostic, see [mic.md](mic.md)). Use a separate `OPENDOT_OUT`, or run `tools/build-image.sh linux-dirclean`, when switching.
- `post-build.sh` refuses to continue if the mute diagnostics fragment is not in the Buildroot configuration.
- The Image workflow has the matching input `satellite`.
- `OPENDOT_WAKE_WORD` chooses the model: `stock` (the default) or `local`, a model from [wake-word-training.md](wake-word-training.md#putting-the-model-into-an-image) in `local/wake-word-local`. `local` needs `OPENDOT_SATELLITE=1`. The shipped recipe does not give an installable model yet.

## What the image contains

| Path | Content |
| --- | --- |
| `/usr/bin/opendot-agent` | the default static agent, as in every image |
| `/usr/bin/opendot-agent-satellite` | the agent built with the cargo features `satellite`, `announce-https` and `speaker-output`, dynamically linked with libasound |
| `/usr/share/opendot/wake-word/okay_nabu.tflite` | the wake word model (0644) |
| `/usr/share/licenses/opendot-agent/okay_nabu-LICENSE`, `okay_nabu-NOTICE` | the publisher's Apache-2.0 text and `NOTICE`, unmodified |
| `/usr/share/licenses/opendot-agent/okay_nabu-PROVENANCE.json` | source and commit, SHA-256, licence, and the training data the publisher documents, WHAM! (CC BY-NC 4.0) among it |
| `/usr/share/licenses/opendot-agent/satellite-crates.txt` | [agent notices](agent-notices.md) for the satellite profile |

The model is never committed. The build fetches it with `tools/wake-word-models.sh --okay-nabu DIR`, which checks the SHA-256 of the model, the licence and the notice, and caches them in the build directory. A hash mismatch or a missing file stops the build. See [wake-word.md](wake-word.md) for the model, its licence and the training data.

With `OPENDOT_WAKE_WORD=local` the four files are called `local.tflite`, `local-LICENSE`, `local-NOTICE` and `local-PROVENANCE.json`, and the stock ones are absent. The build runs `tools/wake-word-models.sh --local`, which refuses a bundle with a source that is not on the allow-list, and compiles the SHA-256, name, phrase and cutoff of that model into the satellite agent, with the lower cutoff for [a checked word](wake-word-ha-nextgen.md#a-lower-cutoff-while-the-word-is-checked) if the bundle has one. The agent loads no other file under that path. `tools/check-wake-word-image.sh ROOT stock|local|none` checks the files of an unpacked image; `tools/check-observer-image.sh` runs it on the SquashFS.

An image without the option contains none of these files; the build removes stale ones.

## What the service does

`S60opendot-agent` starts `opendot-agent-supervise`. It uses `/usr/bin/opendot-agent-satellite` when that file is executable (`OPENDOT_AGENT` still overrides). It always passes `--name-file /etc/opendot/name`. With an API key it runs

```
opendot-agent serve --interface wlan0 --listen 0.0.0.0:6053 --encryption-key-file KEY --mdns wlan0 --name-file /etc/opendot/name --voice ul9 --wake-word /usr/share/opendot/wake-word/okay_nabu.tflite
```

If the image has `local.tflite`, that path takes its place.

Without a key the agent runs plaintext on loopback with no voice. Without a readable model, `--wake-word` is left out. A model that is readable but does not load does not stop the service: it logs `wake word: off, …; only the button starts Assist`. A missing or invalid name file falls back to the default name. `opendot-agent check` reads the same name file.

## Ring

The feature `satellite-ring` (it implies `satellite` and the ring writer, not `ul9-improv`) lets the service show its state on the LED ring of the LP5036 controller.

| State | Scene |
| --- | --- |
| Listening | Ready, blue |
| Thinking | Waiting, cyan |
| Speaking | steady dim cyan, distinct from Waiting |
| Error | amber (255, 96, 0) for about 2 seconds, never solid red |
| A finished timer rings | violet, breathing ([timers-alarms.md](timers-alarms.md#ring)) |
| The last 15 minutes of a timer | violet countdown |

The priority is muted, listening, thinking, error, speaking, ringing timer, countdown, idle. The two timer scenes need `--timers`, which the service does not pass yet. A new run replaces the error scene. Every scene is dark unless the mute switch is off, and a Mute press releases the ring at once. Only a failed run is an error. A Mute press, a stop or an announcement is not. `opendot-peripherals simulate --voice` accepts `speaking` and `error` as well.

Nothing waits for the ring: audio and the mute path never depend on a transfer.

**The satellite image builds this feature.** With `OPENDOT_SATELLITE=1`, `post-build.sh` builds `satellite-ring`, and the satellite profile in `tools/agent-notices.py` expects the same features.

**One approved ceiling.** Jakub approved a ceiling of 26 of 255 for the LP5036 on 22 December 2026, on the calculation in [peripherals.md](peripherals.md#measurements-still-needed). No current was measured on a board, and OpenDot has not lit a ring on an Echo yet. The IS31FL3246 has no approved ceiling: there the service logs `ring: off, unverified LED current limit` once and runs without a ring, no sysfs attribute is opened for writing, and Assist works from the button and the wake word as before. There is no command-line or environment override.

**On the LP5036** the ring gates listening like the [panel ring monitor](peripherals.md): the microphone opens only while the ring is verified. A ring fault, meaning a transfer error or a transfer over 500 ms, does not end the service. It suspends Assist, is logged once, and the ring is reopened with a backoff of 1 second doubling to 60 seconds. Until then the service keeps its handle and sends the release again, after 100 ms and then at growing gaps of up to 1 second, until the ring has confirmed it is dark, because a lit ring cannot be reopened. Assist resumes after the ring has been verified again. A stop that could not confirm the ring dark is not a clean stop. A failure to discover the chip counts as a fault, not as "no ring". If a later attempt finds the chip and its ceiling is not approved, the service logs `ring: off, unverified LED current limit`, stops trying and Assist works without a ring. If the ring worker is lost for any reason, the voice cannot listen.

A clean stop releases the ring (dark) before the process ends, within the stop deadline. It tries again for up to 400 ms if the transfer fails. The fatal exit path (a lost microphone thread) also asks the ring worker to go dark for up to 600 ms, because a ring left lit blocks the next open.

**A crash.** The release profile has `panic = "abort"`, so a panic anywhere in the agent, the ring worker included, ends the whole process. The `catch_unwind` calls around the ring worker act only in builds that unwind, such as the tests. A panic, `SIGKILL` or the kernel's out-of-memory killer can therefore leave the ring lit with nobody to release it. `opendot-agent-supervise` covers this: before every start, after every exit and when it stops, it writes zero brightness and zero colour to each LED of the `lp50xx` driver that is not dark. It skips an LED that has a trigger or whose files another process holds locked. If a write fails three times, it logs `the LED ring did not confirm that it is dark` and starts the agent anyway. The agent then finds the ring lit, counts that as a ring fault and does not listen.

## Key and name

The API key is provisioned as for every image ([home-assistant.md](home-assistant.md)). The name is a separate file, `userdata/opendot/name`, which stage1 copies to `/etc/opendot/name`. The name has 1 to 31 characters: lowercase letters, digits and hyphens, not starting or ending with a hyphen.

```
tools/opendot-device-name.sh check NAME
tools/opendot-device-name.sh install NAME root@ECHO [DATA_DIR]
tools/opendot-device-name.sh install-ram NAME root@ECHO
```

`install` writes the userdata file (directory 0700, file 0600) and stays for the next boots. It needs a `/data` that can be written: TECHO5, or an image with [writable userdata](writable-userdata.md). On a default image of the bench unit only `install-ram` works ([writing userdata](ota-keys.md#writing-userdata)). `install-ram` writes `/etc/opendot/name` in the running system, restarts the service and reports `NOT ACTIVATED` when that fails. Both change an Echo, so they run under the Echo lock.

## Speaker

The satellite binary contains [the speaker output](announcements.md#the-speaker-output) and HTTPS sources, because a Home Assistant on another machine is reached only over HTTPS. **Nothing plays by default:**

- The service passes no `--output`, so the agent offers no media player and opens no playback device. Without extra arguments it behaves like a build with `satellite` alone.
- On a system started from RAM the device tree has no `opendot,playback-enabled`, so the kernel refuses speaker PCM. The device tree of the installed system has the property. [Whether an image with it may go to an Echo](audio.md#decision-for-jakub) is Jakub's decision.

After that decision the speaker is turned on for each device with [extra arguments](#extra-arguments), one per line:

```
--output
speaker
```

Nothing else is needed: the agent [picks how the answers come](announcements.md#which-way-an-answer-takes), over HTTPS where Home Assistant names an address with a public certificate and otherwise over the encrypted connection. To name Home Assistant's address instead, or to trust a private authority:

```
--announce-source
https://HOST[:PORT]/api/esphome/ffmpeg_proxy/
--announce-source
https://HOST[:PORT]/api/tts_proxy/
--announce-ca
/etc/opendot/ha-ca.pem
```

The volume of the speaker is 0 after every start of the agent until Home Assistant sets it, and without a [speaker profile](rust-speaker-dsp.md#profile-format) the ceiling stays at −31 dBFS.

With these arguments on an image that does not allow playback, or while the amplifier reports a fault, `serve` exits and names the reason. The supervisor drops the arguments after three such starts and the satellite runs without spoken answers. The dedicated button-only mode of `serve-ul9`, which the installed service does not use, refuses all speaker options before it opens a device. The installed `serve` accepts them with and without a wake word, so only the empty default of `satellite.args` and the device tree keep it silent.

## Extra arguments

Stage 1 copies `userdata/opendot/satellite.args` to `/etc/opendot/satellite.args` (0600). It must be a plain file of at most 4 KiB that group and others cannot write, in a directory they cannot write. The file holds extra arguments, for example for the speaker. One argument per line; no shell evaluation. The supervisor ignores the file when it is a symlink, is writable by group or others, or is over 4 KiB. When the agent fails three times in a row within 5 seconds each, the supervisor drops the extra arguments and starts the plain command. They stay dropped until the supervisor restarts (`S60opendot-agent restart` or a reboot), also after the file was corrected. Any fast failure counts, for example an unusable key, not only one the arguments caused. An argument that lets the agent run for 5 seconds or longer before it fails is never dropped. The image build removes any `satellite.args` from the target.

## Logs

The service output goes through `logger -t opendot-agent` to `/var/log/messages`. `S60opendot-agent status` and `opendot-agent check` report the state.

The microphone reports each change once, and an unchanged failure again only after an hour:

| Line | Meaning |
| --- | --- |
| `microphone: open` | capture runs |
| `microphone: muted` | the switch reads muted, capture is stopped |
| `microphone: closed after a suspected cut; mute and unmute to open it again` | the samples stopped as if muted while the switch read unmuted; the session stays closed until a mute and an unmute. If the session ends for another reason, a new one starts and has to detect the cut again |
| `microphone: refused, …; trying again` | the input could not be opened, failed, or the mute state stayed unknown for 2 seconds; the next attempt follows after 1 to 60 seconds |
| `microphone: …; the service exits` | a worker or the input did not close cleanly; the supervisor starts the service again |
