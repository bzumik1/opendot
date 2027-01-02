# Troubleshooting

Start with the symptom. Each section has the quick checks first and the repair last. The words slot, trial and record are explained in [Architecture](architecture.md#choosing-a-slot).

**Three rules before you try anything:**

1. **Do not write to the Echo to "see if it helps".** Look first, and save a report.
2. **Do not restart it again and again.** Three failed starts change the slot.
3. **Press no button while service wires are connected.**

No supported installation exists ([recovery limits](recovery-limits.md)). Parts marked **Lab only** have never run on an Echo.

## Find your problem

| Symptom | Section |
|---|---|
| A command of `opendot-ctl` fails, or the computer does not see the Echo | [The computer does not see the Echo](#the-computer-does-not-see-the-echo) |
| The Echo is not in the network after a restart or an update | [The Echo is gone](#the-echo-is-gone) |
| The Echo answers, but Home Assistant does not show it or asks for a key | [Home Assistant does not find the Echo](#home-assistant-does-not-find-the-echo) |
| Setup over Bluetooth fails | [Improv does not work](#improv-does-not-work) |
| The LED ring is dark | [The ring stays dark](#the-ring-stays-dark) |
| No wake word, no answer | [Voice does not work](#voice-does-not-work) |
| No sound, or a strange sound | [The speaker](#the-speaker) |
| An update does not install or does not stay | [An update fails](#an-update-fails) |
| An error in the USB session | [The USB session](#the-usb-session) |

## First: save a report

If the Echo answers over SSH, this is always the first step. The command only reads.

```sh
opendot-ctl status --ssh root@ECHO
opendot-ctl diagnostics --ssh root@ECHO --json > report.json
```

Replace `ECHO` with the name or address of your Echo. `status` ends with lines like these. Lines with `[warning]` or `[problem]` contain the next step:

```text
[ok] nothing to report
```

The report contains no password, key or MAC address. It does contain version numbers and checksums, so read it before you publish it.

## The computer does not see the Echo

```mermaid
flowchart TD
  A["Run: opendot-ctl doctor"] --> B{"Any line with [problem]?"}
  B -->|"yes"| C["Do what the line says, run doctor again"]
  B -->|"no"| D{"Does doctor list the Echo in a service mode?"}
  D -->|"yes"| E["The connection works"]
  D -->|"no"| F{"Is the Echo on its own power supply?"}
  F -->|"no"| G["Connect it, the USB cable gives no power"]
  F -->|"yes"| H{"Does another USB cable help?"}
  H -->|"yes"| E
  H -->|"no"| I["Check the wires on the test pads with the power off"]
```

| Message or symptom | Cause | Fix |
|---|---|---|
| `Permission denied` for a USB or serial device on Linux | No USB rule | `opendot-ctl doctor --udev-rules`, see [Getting started](getting-started.md#1-prepare-the-computer) |
| The serial port exists for less than a second | Normal. The Echo shows its first loader only briefly after power-on | Start the waiting program first, then connect the power |
| The browser shows no device | Firefox, Safari, or a phone | Use Chrome, Chromium or Edge on a computer |
| `Host key verification failed` with `--ssh` | The computer does not know this Echo yet, or it is a different one | Compare the key with the one you [noted before the USB session](getting-started.md#check-the-ssh-host-key). If it is missing in `known_hosts`, run `ssh root@ADDRESS` once and answer yes only if it shows the fingerprint you noted. Never delete the old entry just to make the message disappear |

**An Echo with a closed case and no wires never appears on USB.** Use `--ssh`.

## The Echo is gone

It does not answer to SSH and is unavailable in Home Assistant.

```mermaid
flowchart TD
  A["Leave the power on, wait 20 minutes"] --> B{"Back?"}
  B -->|"yes"| R["Save a report before you do anything else"]
  B -->|"no"| C{"Are other Wi-Fi devices online?"}
  C -->|"no"| D["Repair the router first, the Echo reconnects by itself"]
  C -->|"yes"| E{"Did you change the Wi-Fi name or password?"}
  E -->|"yes"| F["Set the old name and password on the router again"]
  E -->|"no"| G["Unplug for 10 s, plug in, wait 5 minutes"]
  G --> H{"Back?"}
  H -->|"yes"| R
  H -->|"no"| I["Last resort, case closed and no wires: Volume Up during the start"]
  I --> J{"Back?"}
  J -->|"yes"| K["The other slot runs, usually for about 5 minutes. Save a report at once"]
  J -->|"no"| L["USB is needed. Stop here and change nothing"]
```

Why these steps:

- **20 minutes:** a trial that nobody reaches ends after about 5 minutes, and one that is not committed after about 15. Then the old slot starts.
- **Unplug:** a cold start always uses the committed slot, never a trial. It also sets the count of failed starts back to zero, so if the Echo restarts by itself, first let it try three times.
- **Volume Up, never tested on a real Echo:** press it alone during the start and release it after one or two seconds. It starts the other slot **once**, and only if that slot is marked bootable. Unless contact from outside is confirmed, this start ends after about 5 minutes. It can never become permanent. Holding the button for 5 seconds selects the committed slot instead. The first development boot loader may also take a read error or a second button as a release.
- **Same Wi-Fi in both slots:** both read the same settings. If the settings are wrong, changing the slot does not help.

The address may also have changed. Look it up in the router by the name of the Echo.

After it is back, `opendot-ctl status` tells you why it started this slot:

| Boot reason | Meaning | Next step |
|---|---|---|
| `normal` | All is well | None |
| `trial` | The other slot runs once | Leave the power on. Without a commit the Echo returns to the committed slot |
| `key` | Volume Up started the other slot | Save a report at once. Unless contact is confirmed, the Echo restarts after about 5 minutes. This start can never be committed |
| `trial-failed`, `trial-load-failed` | The new system did not pass | Keep the old one. Find the cause before you try the same build again |
| `fallback` | The committed slot failed three times | Save a report. Updates are refused until the running slot is adopted, and Home Assistant has no action for that |
| `fallback-load-failed`, `both-failing` | Neither slot is reliable | Do not restart. Save a report and prepare USB |
| `manual` | Volume Up was held too long | Restart without pressing a button |
| `no-record` | The record of the slots cannot be read | Updates are refused. Save a report and prepare USB |

An Echo that restarts again and again has one of three causes: no Wi-Fi settings or SSH key on it, a system that does not start, or the known [fallback loop](wifi-recovery.md#fallback-slot-restart-loop). It also restarts once if Wi-Fi was there and then stays away for a full hour.

## Home Assistant does not find the Echo

```mermaid
flowchart TD
  A["Run: opendot-ctl status --ssh root@ECHO"] --> B{"What does it say about the service?"}
  B -->|"loopback only"| C["No API key on the Echo. Install one"]
  B -->|"down"| D["Read the log: grep opendot-agent /var/log/messages"]
  B -->|"no complaint"| E{"Same network as Home Assistant?"}
  E -->|"no, guest or IoT network"| F["Allow port 6053, or use the same network"]
  E -->|"yes"| G["Add ESPHome by hand: address and port 6053"]
  G --> H{"What happens?"}
  H -->|"asks for the key again"| I["Wrong key, show the key of this Echo"]
  H -->|"cannot connect"| J["Close other clients, then try again"]
  H -->|"works"| K["Only discovery failed, mDNS is blocked"]
```

| Symptom | Cause | Fix |
|---|---|---|
| Not under Discovered | No key on the Echo, or the router blocks mDNS | Install a key, or add the address by hand |
| Asks for the key again and again | The key belongs to another Echo. Each has its own | `tools/opendot-api-key.sh show FILE` |
| Asks for the key after a new installation | The Echo got a new key | Enter the new key |
| Connects only sometimes | More than 4 connections at the same time | Close other API clients |
| Only Uptime is there | Normal for the default image | [Entity map](architecture.md#entity-map) |
| The service is `down`, the log says `the key belongs to a different device` | The key file holds the MAC address of another Echo | Create a key with the right MAC address |

Installing a key changes the Echo. Read [Provisioning the key](home-assistant.md#provisioning-the-key) first.

## Improv does not work

**The default image has no Improv.** If you did not build with `OPENDOT_IMPROV=1`, stop here. It ran only in the lab ([state](improv-ble.md#what-is-missing)).

| Symptom | Cause | Fix |
|---|---|---|
| Home Assistant shows no Improv device | The window is closed. It never opens by itself | Hold Action for 5 to 15 s, then **release** it |
| Still no device after you left a setup unfinished | The old connection can keep the old window open for the rest of the 5 minutes. Until then the Echo does not offer itself, and a long press only closes the old window | Leave Action alone for 5 minutes. Then start again at step 1 of [the setup](getting-started.md#later-improv-over-bluetooth). If a browser does not show the Echo then, choose **Add integration → Improv via BLE** |
| Still no device | No Bluetooth receiver near the Echo | Move closer, or use a Bluetooth proxy |
| It waits for authorization | Action was not pressed, or too long | Press Action for less than one second |
| Authorization is lost | It is valid for 60 s | Press again while the window is open |
| "Unable to connect" | Wrong password or wrong network | The old network stays active. What to do next depends on the app: see [step 5](getting-started.md#later-improv-over-bluetooth) |
| The password is refused at once | Shorter than 8 or longer than 63 characters, or an open network | Use a WPA2 password |
| `cannot_connect` in Home Assistant although the Echo is online | The answer was lost after saving | Nothing. Continue with [Home Assistant](getting-started.md#5-home-assistant) |
| Wi-Fi works, but Home Assistant asks for a key | Normal. Wi-Fi and the encryption key are two separate steps | Enter the key |

To understand a single packet:

```sh
opendot-ctl improv parse error 03
```

## The ring stays dark

```mermaid
flowchart TD
  A["The ring is dark"] --> B{"Does the image have the satellite ring?"}
  B -->|"no, true for every image today"| C["Normal. Nothing is logged about it"]
  B -->|"yes, a later image"| D{"Is the light in the Mute button on?"}
  D -->|"yes"| E["Normal. A muted Echo shows nothing"]
  D -->|"no"| F["Save a report"]
```

The entity **Ring problem** exists only with simulated peripherals, so do not look for it on an Echo.

A ring that is lit without a reason is more interesting than a dark one: save a report with `opendot-ctl diagnostics`.

## Voice does not work

**No image opens the microphone today**, whatever the position of the Mute switch ([why](getting-started.md#the-mute-switch)). So "no reaction to the wake word" is the expected behaviour.

`opendot-ctl status` shows the last line of the microphone:

| Log line | Meaning | Fix |
|---|---|---|
| No line | The default image has no voice | [Satellite build](satellite.md) |
| `microphone: refused, …; trying again` | The input could not be opened, or the mute state is unknown | **Expected today** |
| `microphone: muted` | The switch says muted | Press Mute |
| `microphone: closed after a suspected cut; …` | The sound stopped although the switch said unmuted | Mute, then unmute |
| `microphone: open` | It listens | If there is no answer, check the Assist pipeline in Home Assistant |
| `wake word: off, …` | The wake word model did not load | The Action button still works |

## The speaker

**No sound is normal.** The agent does not use the speaker unless it is told to, and nobody has heard it with OpenDot yet.

If the speaker is switched on (**Lab only**):

| Symptom | Do this |
|---|---|
| Loud click, buzz, constant tone, distortion, sound that does not end, smell or warmth | **Pull the plug.** Do not switch it on again. Write down what you did last |
| Sound stops and does not come back | The protection has switched the amplifier off. It stays off until a restart. Save a report **before** you restart |
| It stops again after the restart | Do not repeat it. Report it |
| Very quiet | On purpose. The first images are limited to a few milliwatts |

Never raise a limit to "fix" the volume. They are explained in [Audio and speaker safety](architecture.md#audio-and-speaker-safety).

## An update fails

**Lab only.** In nearly every case the old system keeps running and nothing is lost.

```mermaid
flowchart TD
  A["The update failed"] --> B{"Does the Echo answer?"}
  B -->|"no"| C["Wait 20 minutes, then see: The Echo is gone"]
  B -->|"yes"| D["Read last_error of the Update entity"]
  D --> E{"Which kind?"}
  E -->|"device_refused, build_not_available"| F["Nothing was started. Fix the package or its approval"]
  E -->|"transfer_unknown, device_silent"| G["The connection broke. Start the update again"]
  E -->|"trial_failed"| H["The new system was not healthy. The build is blocked"]
  E -->|"device_not_committed"| J["Wait for a trial to end. After fallback, save a report"]
  H --> I["Find the cause, then opendot_ota.allow_retry"]
```

| `last_error` | Meaning | Fix |
|---|---|---|
| `busy` | Another update is open | Wait for it |
| `device_refused:…` | The Echo refused the build. The word after the colon is its reason | Check the package: `opendot-ctl verify-package DIR` |
| `device_refused:approval-…` | The approval list is not valid for this Echo, or older than the last one | Approve the package again with a higher sequence. The Echo forgets the highest number at a restart, so an old list can be accepted again after one |
| `device_not_committed` | The Echo runs its fallback or another start that is not committed | After a trial, wait until it ends. After `fallback`, save a report: Home Assistant has no action to adopt the running slot |
| `build_not_available`, `approval_not_available` | Files on the update service are missing or changed | Copy the approved package again |
| `device_silent` | The Echo did not answer | Check Wi-Fi, then try again |
| `transfer_unknown` | The transfer broke | Try again |
| `trial_failed` | The new system started but was not healthy or not reachable | Look for the cause before `opendot_ota.allow_retry` |
| `device_undecided` | The two copies of the slot record differ | Save a report. Do not restart. Read [the update design](ota-home-assistant.md) |

A job that stays open because the Echo never came back can be closed with `opendot_ota.abandon`. This counts as a failure and blocks the build.

`opendot-ctl verify-package` answers most questions about a package on your computer:

| Message | Meaning |
|---|---|
| A digest differs | The file changed or the download is incomplete. Get it again |
| A file is missing or unexpected | The folder is not exactly one package |
| The approval signature is invalid | Wrong approver key, or someone changed the list. Do not use the package |
| The approval was not checked | You gave no key. Add `--approver-key-file` |

## The USB session

**Lab only.** Keep the power on, and read the last word of `opendot-flash`. **Never cut the power while it writes.**

| Answer | Meaning | Do this |
|---|---|---|
| `VERIFIED` | Written and read back | Continue |
| `REFUSED` | Nothing was written | Fix the cause, repeat |
| `FAILED` | The volume may be incomplete | Stay in the flasher. Repeat the write, or go back |
| No answer, cable came off | Unknown | Connect again, run `opendot-flash status`, then `verify` for the last volume |

**Never restart after `FAILED` on `uboot_a` or `uboot_b`.** Repair the volume first.

The order of the way back:

```sh
opendot-ctl recovery-guide --section way-back
```

## Ask for help

Open an issue and add:

1. what you did, what you expected, and what happened,
2. the output of `opendot-ctl diagnostics --ssh root@ECHO --json`,
3. the output of `opendot-ctl doctor --json` if USB is involved,
4. the light of the Mute button and the ring.

**Never post** the API key, Wi-Fi settings, the flash backup, a MAC address or a serial number.
