# Permanent Home Assistant satellite service

`OPENDOT_SATELLITE=1` builds an image whose agent service is a permanent Home Assistant voice satellite. The default image and the other profiles are unchanged.

**The microphone stays closed until the mute evidence is supplied.** The satellite agent refuses to open capture while the physical mute state is unproven, as the [dedicated UL9 agent](voice-input.md#dedicated-ul9-agent) does. Until that evidence exists ([mute diagnostics](mic.md), [mute trace](ul9-mute-trace.md)), the service runs and talks to Home Assistant, but it listens to nothing and no wake word can start a run.

## Build

```
OPENDOT_SATELLITE=1 tools/build-image.sh
```

- Only `0` and `1` are accepted. The default is `0`.
- It needs OpenDot U-Boot. It is refused with `STOCK_LOADER` and with `OPENDOT_UL9_RING=1` or `OPENDOT_UL9_BUTTON=1`.
- It implies `OPENDOT_MUTE_DIAG=1` (the kernel diagnostic, see [mic.md](mic.md)). Use a separate `OPENDOT_OUT`, or run `tools/build-image.sh linux-dirclean`, when switching.
- `post-build.sh` refuses to continue if the mute diagnostics fragment is not in the Buildroot configuration.
- The Image workflow has the matching input `satellite`.

## What the image contains

| Path | Content |
| --- | --- |
| `/usr/bin/opendot-agent` | the default static agent, as in every image |
| `/usr/bin/opendot-agent-satellite` | the agent built with cargo feature `satellite`, dynamically linked with libasound |
| `/usr/share/opendot/wake-word/okay_nabu.tflite` | the wake word model (0644) |
| `/usr/share/licenses/opendot-agent/okay_nabu-LICENSE`, `okay_nabu-NOTICE` | Apache-2.0 text and the notice: © 2024-2026 Open Home Foundation, source and commit, SHA-256, unmodified |
| `/usr/share/licenses/opendot-agent/satellite-crates.txt` | [agent notices](agent-notices.md) for the satellite profile |

The model is never committed. The build fetches it with `tools/wake-word-models.sh --okay-nabu DIR`, which checks the SHA-256 of the model and of the licence, and caches it in the build directory. A hash mismatch or a missing file stops the build. See [wake-word.md](wake-word.md) for the model, its licence and the training data.

An image without the option contains none of these files; the build removes stale ones.

## What the service does

`S60opendot-agent` starts `opendot-agent-supervise`. It uses `/usr/bin/opendot-agent-satellite` when that file is executable (`OPENDOT_AGENT` still overrides). It always passes `--name-file /etc/opendot/name`. With an API key it runs

```
opendot-agent serve --interface wlan0 --listen 0.0.0.0:6053 --encryption-key-file KEY --mdns wlan0 --name-file /etc/opendot/name --voice ul9 --wake-word /usr/share/opendot/wake-word/okay_nabu.tflite
```

Without a key the agent runs plaintext on loopback with no voice. Without a readable model, `--wake-word` is left out. A missing or invalid name file falls back to the default name. `opendot-agent check` reads the same name file.

## Key and name

The API key is provisioned as for every image ([home-assistant.md](home-assistant.md)). The name is a separate file, `userdata/opendot/name`, which stage1 copies to `/etc/opendot/name`. The name has 1 to 31 characters: lowercase letters, digits and hyphens, not starting or ending with a hyphen.

```
tools/opendot-device-name.sh check NAME
tools/opendot-device-name.sh install NAME root@ECHO [DATA_DIR]
tools/opendot-device-name.sh install-ram NAME root@ECHO
```

`install` writes the userdata file (directory 0700, file 0600) and stays for the next boots. `install-ram` writes `/etc/opendot/name` in the running system, restarts the service and reports `NOT ACTIVATED` when that fails. Both change an Echo, so they run under the Echo lock.

## Extra arguments

`/etc/opendot/satellite.args` holds extra arguments, for example for the speaker. One argument per line; no shell evaluation. The supervisor ignores the file when it is a symlink, is writable by group or others, or is over 4 KiB. When the agent fails three times within 5 seconds each, the supervisor drops the extra arguments and starts the plain command. The image build removes any `satellite.args` from the target.

## Logs

The service output goes through `logger -t opendot-agent` to `/var/log/messages`. `S60opendot-agent status` and `opendot-agent check` report the state.
