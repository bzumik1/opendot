# Getting started

From an Echo Dot (5th generation) with service wires to a device in Home Assistant that updates itself over Wi-Fi.

> **Do not install OpenDot from this page yet. No supported installation exists.**
> This guide shows the planned way, so you can prepare, read along and test the parts that run on your computer. A mistake in the USB session can leave the Echo unusable for good. The current state is in [recovery limits](recovery-limits.md).
>
> **There is no path from Amazon's original software yet.** These steps assume a unit that already runs OpenDot's boot loader from its flash.

Each step has one of these labels:

| Label | Meaning |
|---|---|
| **Works today** | Runs on your computer. You can do it now without an Echo |
| **Lab only** | The code is here. It ran in simulators, QEMU or containers. It is not cleared for your Echo |

## The way in one picture

```mermaid
flowchart TD
  A["Step 1: prepare the computer"] --> B["Step 2: check the package"]
  B --> P["Prepare keys, records and the controller"]
  P --> C["Step 3: one USB session"]
  C --> D["Step 4: Wi-Fi"]
  D --> E["Step 5: Home Assistant"]
  E --> F["Step 6: quiet speaker test"]
  F --> G["Step 7: updates over Wi-Fi"]
  C -.->|"a check fails"| R["Go back over USB"]
  G -.->|"a trial fails"| S["Echo returns to the old slot by itself"]
```

USB is needed **once**. It writes OpenDot into both slots and replaces the boot loader with the new one. After that, updates use Wi-Fi.

| Step | Label |
|---|---|
| [1. Prepare the computer](#1-prepare-the-computer) | Works today |
| [2. Check the package](#2-check-the-package) | Works today |
| [3. The USB session](#3-the-usb-session) | Lab only, never run on an Echo |
| [4. Wi-Fi](#4-wi-fi) | Wi-Fi from a file: ran on a development unit. Improv: lab only |
| [5. Home Assistant](#5-home-assistant) | Lab only, plus one manual check with a real Echo |
| [6. First quiet speaker test](#6-first-quiet-speaker-test) | Lab only, never run on an Echo |
| [7. Updates over Wi-Fi](#7-updates-over-wi-fi) | Lab only, never run on an Echo |

## What you need

- **The right Echo.** Echo Dot, 5th generation. Its board name must be `cannoli`; fastboot and `opendot-ctl status` show it. Units with this name still differ inside, so compare [hardware variants](hardware-variants.md). A closed Echo with Amazon's software does not show which chips it has, so do not buy or open one for this.
- **OpenDot's boot loader already on it**, with a working system in slot A that has your Wi-Fi settings and your SSH key. Nothing here gets you from Amazon's software to that point.
- **A way into the Echo over USB that you have tested on this unit.** The case has to be opened and wires connected to test pads. The unit must also be able to start OpenDot's U-Boot from RAM. **OpenDot contains no unlock method and does not explain one.**
- **The Echo's own power supply.** The USB cable does not power it.
- **A USB data cable.** Many charging cables have no data wires.
- **A computer with Linux or macOS** that stays awake and is connected to power for the whole session. Windows can run `opendot-ctl`, except for its serial connection.
- **A Wi-Fi network with a WPA2 password** of 8 to 63 characters. Open networks are not supported.
- **Home Assistant** in the same network.
- **Time.** The USB session has 18 steps with several restarts. Do not start it in the evening.

If one of these is missing, stop here. Everything up to step 2 is still safe to do.

## 1. Prepare the computer

**Works today.** You need Git and [Rust](https://rustup.rs) 1.90 or newer.

```sh
git clone https://github.com/bzumik1/opendot.git
cd opendot/tools/opendot-ctl
cargo build --release --locked
cd ../..
tools/opendot-ctl/target/release/opendot-ctl doctor
```

You are now in the main folder of the repository. All later commands start there. The examples write only `opendot-ctl`. Use the full path, or copy the program to a folder in your `PATH`.

`doctor` looks for `fastboot`, SSH, a browser with WebUSB, serial ports and USB rules. It opens no device. Each problem comes with the command that fixes it:

```text
[problem] fastboot is missing; the one USB session needs it
    Debian and Ubuntu: sudo apt install fastboot
```

**Linux only:** without a USB rule only root can open the Echo. This installs the rule:

```sh
opendot-ctl doctor --udev-rules | sudo tee /etc/udev/rules.d/70-opendot.rules
sudo udevadm control --reload
```

The rule applies when a device is connected, so unplug the USB cable and plug it in again.

One number in this rule, `1209:0002` for the installer system, is a [number for private tests](buildroot.md#the-kernel-of-the-installer-system). `doctor` names it too when the installed rule does not have it. It will change before the first release, so install the rule again with the `opendot-ctl` of that release.

**You are done when** `doctor` shows no line with `[problem]`, and on Linux no `[warning]` about the USB rule.

## 2. Check the package

**Works today.** An OpenDot package holds a kernel, a root file system and their checksums for both slots. Check it before it gets near an Echo:

```sh
opendot-ctl verify-package ./package
```

| Package | What the check tells you |
|---|---|
| Release package | All files are complete and unchanged since they were built |
| Approved package, with `--approver-key-file approver.pub` | Also: the owner of this key approved exactly these builds |
| Your own build, for example `out/build/images` | The files match the checksums of the build. Nobody has approved it, and it is not ready to install |

The command does not check the RSA signature inside the FIT. `tools/approve-package.sh` does that during approval ([FIT signatures](fit-signatures.md)). Get the approver key from a trusted source, never from the same download as the package.

**You are done when** the command ends with exit code 0. On any problem, download or build the package again. Never use a package that fails.

There is no public download. You can [build an image yourself](buildroot.md).

### Prepare before the USB session

The session only writes files that are ready. Have all of these first:

- [ ] **The API key** of this Echo ([how to create it](#create-the-key)).
- [ ] **The signed and approved builds**: four good ones and one that fails on purpose.
- [ ] **The slot records**, made in advance with `tools/usb-flasher/make_record.py` from the flasher kit.
- [ ] **The update keys** and the update service next to Home Assistant, tried in the lab.
- [ ] **A tested way to move large files** over the serial console: [`transfer.py check`](usb-flasher-kit.md#transfer) has passed on the computer of the session, or you use the web flasher.

`opendot-ctl recovery-guide --section before` prints the complete list.

### Check the SSH host key

The session uses SSH, and it must not change the host key of the Echo. You can already reach slot A over SSH, so your computer knows this key. Show it and write the fingerprint down:

```sh
ssh-keygen -F ADDRESS -l
```

Replace `ADDRESS` with the name or address that you use for the Echo. If the command prints nothing, connect once with `ssh root@ADDRESS` in your own network and check again. Later a different key means a different device, or somebody in between.

## 3. The USB session

**Lab only. Nobody has run this session on an Echo.** The [plan](non-usb-update-plan.md) is called "Option B": it replaces the boot loader and both slots in one supervised session, so that later updates need no wires.

Print the full checklist and keep it next to you:

```sh
opendot-ctl recovery-guide
```

### The three rules that matter most

1. **Test the way back first.** If the flasher does not start reliably from RAM today, do not write anything.
2. **Keep one good slot at all times.** Slot B first, then slot A, the boot loader last.
3. **Never cut the power while the flasher writes anything.** The only planned cut during a write is the one in step 16. If something fails, leave the Echo in the flasher with the power on.

And while the service wires are connected, **press no button on the Echo.**

### What happens

```mermaid
flowchart TD
  T["Test the recovery path"] -->|"works"| B["Save the whole flash to the computer"]
  T -->|"does not work"| X["Stop, nothing was written"]
  B --> K["Store the API key and the update keys"]
  K --> SB["Write slot B, read it back, start it once"]
  SB --> SA["Write slot A, read it back, start it once"]
  SA --> DRY["Start the new U-Boot from RAM as a dry run"]
  DRY -->|"passed"| UA["Write U-Boot to uboot_a, cold start"]
  DRY -->|"a check fails"| R
  UA --> UB["Write U-Boot to uboot_b, cold start"]
  UB --> W["Test two updates and both fallbacks over Wi-Fi"]
  W -->|"all passed"| C["Remove the wires, close the case"]
  SB -->|"a check fails"| R["Go back with the saved data"]
  SA -->|"a check fails"| R
  UA -->|"a check fails"| R
  UB -->|"a check fails"| R
  W -->|"a check fails"| K2["Keep the wires, find the cause first"]
```

**Wi-Fi and SSH settings must already be on the Echo.** The session does not store them. It only checks that they stay unchanged.

### Way 1: the web flasher

The web flasher guides you through the session in eight stages: Check hardware and safety, Connect, Backup, Release, Keys, Install, Go back, Wi-Fi and Home Assistant.

- It needs **Chrome, Chromium or Edge on a computer**. Firefox and Safari have no WebUSB. Phones and tablets do not work.
- It refuses to continue if the Echo is not a `cannoli` board, or if the loader or flasher is not the expected one.
- It continues only after a complete backup. Keep this backup private: it holds your Wi-Fi password and keys.
- For other browsers there is a local helper: `tools/opendot-flasher/install.sh` builds it and shows the same page at `http://127.0.0.1`.

The eight stages above are what the page calls expert mode, which you open at the top of the page. Both ran only against a simulated Echo, but both can write to a real one. [Web flasher and local companion](web-flasher.md) explains how to start them.

### Way 2: the command line

**Not for a beginner yet:** you type every step yourself. [`tools/usb-flasher/transfer.py`](usb-flasher-kit.md#transfer) moves the files to the Echo and the backup back to the computer. It ran only against a simulated Echo and in QEMU.

Here you start the flasher in RAM and work in its serial console. It has one tool, `opendot-flash`:

| Command | Purpose |
|---|---|
| `opendot-flash attach UNIT_SHA256` | Open the flash, only if it is the unit with this fingerprint |
| `opendot-flash status` | Show what is on it |
| `opendot-flash write VOLUME FILE SHA256` | Write one volume and read it back |
| `opendot-flash verify VOLUME BYTES SHA256` | Read and compare again |
| `opendot-flash provision STAGE_DIR NEW_BACKUP_TAR` | Save, then add the settings of this Echo |
| `opendot-flash rollback …` | Go back to the saved data |
| `opendot-flash detach` | Close the flash before a restart |

Read its answer literally:

- `VERIFIED`: the volume was written and read back in full. Only this word means success.
- `REFUSED`: nothing was written. Fix the cause and repeat.
- `FAILED`: **stay in the flasher, keep the power on**, and repeat the write or go back.

The kit is described in [USB flasher kit](usb-flasher-kit.md). It ran only in QEMU. Send scripts as files: its console cuts long pasted lines.

**You are done when** steps 1 to 17 of the checklist have passed, including two updates over Wi-Fi. With the block writer, step 16 runs without the power cut. Step 18 then removes the wires. If one of the steps 11 to 17 fails, do not remove the wires and do not close the case.

## 4. Wi-Fi

### First time: from a file

The Wi-Fi settings are in a file on the Echo, and they have to be there before the USB session. An Echo without Wi-Fi settings or without an SSH key restarts on purpose, because nobody could ever reach it. Both slots use the same settings, so updates keep them.

### Later: Improv over Bluetooth

**Lab only. The default image does not contain it.** It is built with `OPENDOT_IMPROV=1` and has two open blockers: the settings volume is read-only, and an Echo without any Wi-Fi settings does not start far enough. Read [Improv via BLE](improv-ble.md) for the state.

This is how it will work when you change your router:

1. **Hold the Action button for 5 to 15 seconds, then release it.** The setup window opens for at most 5 minutes. It never opens by itself.
2. In Home Assistant, open **Settings → Devices & services**. The Echo appears as an **Improv via BLE** device. Select it.
3. Type the network name and the password, then send the form. The form, the press of Action and the whole attempt have to fit into the 5 minutes of the window; nothing extends them. Leave about 2 minutes for the press and the attempt.
4. Home Assistant asks for the press only after the form. Then **press Action briefly.** This allows one attempt within 60 seconds. The attempt takes up to 45 seconds.
5. If it fails, the Echo goes back to the old network. Nothing is lost. The setup window closes when the connection ends, so the next step depends on the app:
   - **Home Assistant in a browser** hangs up after a failed attempt. Hold Action again for 5 to 15 seconds, send the form again and press Action briefly when asked. If the form is gone, choose **Add integration → Improv via BLE** after the new hold. Home Assistant may not show the Echo by itself a second time.
   - **The Home Assistant app on Android** stays connected, even after you close the setup, and a second try shows the old error again. So close the setup, leave Action alone for 5 minutes and start again as described below.
   - **The Home Assistant app on the iPhone** stays connected until you close the setup. Close it first, with the X. Then hold Action again for 5 to 15 seconds and start the setup again.

**If you are not sure whether the window is open, or an app does not move on for a minute,** close the setup and leave Action alone for 5 minutes. After that the window is closed for certain. Then reload **Settings → Devices & services** and start again at step 1. If a browser does not show the Echo then, choose **Add integration → Improv via BLE**.

Another long press closes the window early.

> **Improv sends the Wi-Fi password without encryption.** Anyone with a Bluetooth receiver nearby can read it during the window. Keep the window short.

To look at the packets yourself, use `opendot-ctl improv info`.

## 5. Home Assistant

**Lab only**, with one exception: on 21 December 2026 a real Echo was connected by hand to a real Home Assistant and showed its uptime ([record](home-assistant.md#manual-address-in-the-owners-home-assistant)).

The Echo behaves like an ESPHome device. You need its **encryption key**, which is not the Wi-Fi password.

### Create the key

Do this before the USB session. Use the MAC address of the Echo's Wi-Fi, for example from your router:

```sh
mkdir -p ~/.local/share/opendot/keys
chmod 700 ~/.local/share/opendot/keys
tools/opendot-api-key.sh new AA:BB:CC:DD:EE:FF ~/.local/share/opendot/keys/kitchen.key
```

The USB session installs it on the Echo.

### Add the Echo

1. In Home Assistant open **Settings → Devices & services**. The Echo appears under **Discovered** as an ESPHome device. Select **Add**.
2. Show the key and paste it when Home Assistant asks for the encryption key:

   ```sh
   tools/opendot-api-key.sh show ~/.local/share/opendot/keys/kitchen.key
   ```

3. Choose an area. You should see the entity **Uptime**.

**Nothing discovered?** Choose **Add integration → ESPHome**, then enter the address of the Echo and port `6053`. If that fails too, see [troubleshooting](troubleshooting.md#home-assistant-does-not-find-the-echo).

An Echo without a key announces nothing and accepts no connection from the network. That is on purpose.

**What you get:** the default image shows only Uptime. More entities, and which image has them, are in the [entity map](architecture.md#entity-map). Voice needs a [satellite build](satellite.md), and its microphone stays closed for now ([mute](#the-mute-switch)).

## 6. First quiet speaker test

**Lab only. The speaker has never played a sound with OpenDot.** The installed device tree allows playback, but the agent does not use the speaker unless it is told to. The test still waits for a [decision of the owner](audio.md#decision-for-jakub).

A wrong amplifier setting can destroy the speaker or make it dangerously loud. So the first sound is a test of its own, not a song. The full procedure is the [first speaker test](speaker-first-test.md). In short:

**Before you start**

- The owner of the project has approved the test, and the image contains the change that allows playback.
- One person sits next to the Echo with a hand at the **power plug** the whole time. Unplugging is the emergency stop.
- The room is quiet. Keep your ear at least 30 cm away from the speaker.
- Stop the agent on the Echo, so that nothing else uses the speaker.

**The order**

| Step | What plays | Continue only if |
|---|---|---|
| 1 | Nothing. The script checks the amplifier | The check passes |
| 2 | Nothing. The silence switch is tested | The next check refuses, as it should. Then restart |
| 3 | A silent file | You hear nothing, the supply voltages are steady, and the amplifier supply (PVDD) is near 12 V or 15 V |
| 4 | Two quiet tones at the lowest volume | You hear nothing, or a clean faint tone |
| 5 | The same tones at the highest volume the driver allows | Every tone is clean |
| 6 | Left and right on their own | What you hear is clean. Write down which side you heard; one silent side is a valid result |
| 7 | A tone that you stop in the middle | It stops at once. Then restart |

**Pull the plug at once** for any of these:

- the script prints `UNPLUG THE ECHO NOW`,
- a loud click or bang, a buzz, a constant tone or distortion,
- any sound during silence other than a faint hiss,
- a sound that goes on after the script has ended,
- a smell or warmth.

**If you hear nothing at all in step 5, 6 or 7, stop.** That is a result too. Write it down. Do not raise the level.

If the script reports a speaker fault, the amplifier stays off until the next restart. Do not repeat the test. Save a report with `opendot-ctl diagnostics` first. [Audio and speaker safety](architecture.md#audio-and-speaker-safety) explains the limits.

## 7. Updates over Wi-Fi

**Lab only. It ran only in QEMU.** After the USB session an update takes no wires:

1. Home Assistant shows an **Update** entity when an approved build is available.
2. Select **Install**. The Echo keeps working while the other slot is written.
3. The Echo restarts into the new system **on trial**. Home Assistant checks it from outside.
4. If everything is healthy, the new system stays. If not, the Echo restarts into the old one by itself.

**Leave the Echo plugged in, and wait 20 minutes before you worry.** A failed trial needs up to 15 minutes to end.

Good to know:

- In the lab, every tested power cut during an update left the old system startable. This was not tested on an Echo, so do not cut the power on purpose.
- A build that failed its trial is blocked. After you know why, allow it again with the action `opendot_ota.allow_retry`.
- The first update needs preparation in the USB session: a signed and approved package, a slot record and the update keys. It also needs a small update service next to Home Assistant. [Updates from Home Assistant](ota-home-assistant.md) describes the design.
- **Wi-Fi updates never change** the boot loader, Wi-Fi settings, SSH keys or the API key.

## The LED ring

**The default image keeps the ring dark.** Only a [satellite build](satellite.md#ring) uses it, and only with the LP5036 controller. Its brightness is limited to 26 of 255. That limit was calculated, not measured, and OpenDot has not lit a ring on an Echo yet. A dark ring is no sign of a fault.

These are the colours:

| Ring | Meaning | What to do |
|---|---|---|
| Dark | Ready and waiting, **or** muted, **or** the mute state is unknown | Nothing |
| Blue | Listening | Speak |
| Cyan | Thinking | Wait |
| Dim cyan, steady | Speaking | Listen, or press Action to stop |
| Amber for about 2 seconds | The request failed | Try again. If it repeats, see [troubleshooting](troubleshooting.md#voice-does-not-work) |
| White | Volume changed | Nothing |
| Violet | A local timer runs out or rings. Only with [timers](timers-alarms.md) switched on | Press Action to stop the sound |

If two states apply, the first one in this order wins: muted, error, listening, thinking, speaking, ready. A red ring is not used, so it cannot be confused with the red light of the Mute button.

## The Mute switch

Press the Mute button to mute, press it again to unmute.

| You see | What two separate checks on one development unit showed |
|---|---|
| Light in the Mute button on | The microphone delivered only zeros |
| Light in the Mute button off | The microphone delivered sound |
| LED ring | Dark in both cases |

An earlier check on the same kind of unit saw no light in the button at all, and the reason is not known ([record](peripherals.md#comparing-mute-with-the-led-ring)). So do not rely on the light alone.

**One observation is not a proof.** OpenDot has to know for certain which position is "muted" before it opens a microphone. The evidence is not accepted yet, so:

- OpenDot reports the mute state as **unknown**,
- the microphone stays closed in **both** positions,
- there is no wake word on any image.

This is the safe side, not a defect. [Mute evidence](mute-evidence.md) lists what is missing.

### The other buttons

This ran only in simulation:

| Button | Action |
|---|---|
| Volume Up, Volume Down | Volume |
| Action, short | Start or stop the voice assistant, or allow an open Improv setup |
| Action, 5 to 15 s | Open or close the Improv window, only in images with Improv |
| Volume Up **while the Echo starts**, short | Start the other slot once, usually for about 5 minutes, never tested on a real Echo. See below |

## If something goes wrong

Look up the symptom in [troubleshooting](troubleshooting.md). For a lost Echo, start with patience:

1. **Leave the power on and wait 20 minutes.** A trial ends by itself and returns to the old slot. Only a kernel that hangs after the watchdog was stopped needs a power cut.
2. **Pull the plug for 10 seconds, then wait 5 minutes.** A cold start always uses the committed slot.
3. **If the Echo restarts by itself again and again, let it.** After three failed starts the boot loader tries the other slot. Pulling the plug sets this count back to zero.
4. **Last resort, never tested on a real Echo: Volume Up.** Press it alone while the Echo starts and release it after one or two seconds. The other slot then runs, and it can never become permanent. Unless contact from outside is confirmed, the Echo restarts after about 5 minutes, so save a report at once. Do this only with the case closed and no wires connected.
5. **Still nothing?** It needs USB. Wrong Wi-Fi settings, lost keys or a broken boot loader cannot be repaired over Wi-Fi.

Steps 3 and 4 work only if the other slot is marked as bootable. During an update it is not, and after a failed update it stays that way until the next good one.

If you can still reach the Echo, save its state **before** you change anything:

```sh
opendot-ctl diagnostics --ssh root@ECHO --json > report.json
```

To go back while the wires are still connected, follow this list. The order matters:

```sh
opendot-ctl recovery-guide --section way-back
```

## Where to go next

- [Troubleshooting](troubleshooting.md)
- [opendot-ctl reference](opendot-ctl.md)
- [Architecture](architecture.md)
- [Hardware variants](hardware-variants.md)
