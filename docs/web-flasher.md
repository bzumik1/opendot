# Web flasher and local companion

A guided host side for the USB installation of OpenDot on an Echo Dot 5th generation (`cannoli`). It drives `opendot-flash`, the tool that runs in the RAM flasher on the Echo, and adds what that tool leaves to the operator: the file transfer, the backup, the order of the session and the proof between the steps.

**Status: nothing here has run on a physical Echo.** Only a separate test page has [greeted one](#allow-the-echo-in-chrome-on-a-mac-in-advance). All results come from a simulator that runs the device script and either a stand-in or the real `opendot-flash.sh` under BusyBox. A session on a unit writes `uboot_a` and `uboot_b`, so it needs the `risk-reviewer` pass and Jakub's written approval that `CLAUDE.md` asks for.

There are two ways to use it, with one page and one plan:

| | Program | Who talks to the Echo |
|---|---|---|
| Direct mode | `web-flasher/`, a static page | Chrome or Edge, through WebUSB, Web Serial and Web Bluetooth |
| Companion | `tools/opendot-flasher/`, one Rust program | the program; any browser shows the same page from `http://127.0.0.1` |

## Two ways through the installation

| | Simple installation | Expert mode |
|---|---|---|
| For | an Echo Dot 5th generation with its original software, new or used | the bench, updates of an Echo that already runs OpenDot |
| Person does | four steps and no files, in the browser one backup file; unplug and plug in four times, in the browser [more often](#the-first-step-in-the-browser) | every single step, chooses every file |
| Language | Czech and English | English |
| Where | companion; the version [in the browser](#the-simple-installation-in-the-browser) is unfinished | companion and direct mode |
| State | `simple.json` in the session folder, in the browser the private storage of the page | `session.json` in the session folder |

The program opens in the simple installation. "Expert mode" in the header leads to the other one, as long as the simple installation has written nothing. In the browser this covers only the open page: after it is loaded again, the page knows about an earlier write only when the person presses Continue. Outside the demo, a dialog says first that this mode can write to a real Echo. Each of the two refuses a session folder of the other.

**The simple installation is switched off for real Echos.** It installs only a release that is signed by a key in `releaseKeys` of `web-flasher/shared/plan.json`, and that list is empty. The page then says that there is no official release yet, and no action touches USB, serial or the network. [What must be shown first](#before-a-release-key-is-added) comes before any key. The [demo](#demo) shows the whole way.

**This switches off only the four steps.** Expert mode, in the companion and in direct mode, `--cli` and `rollback` do not use `releaseKeys`. They can write to a real Echo that is prepared for them ([what they need](#before-you-start)).

Expert mode opens without the dialog when

- the program is already in expert mode: a page opened through a new link shows it at once, also in another browser,
- the folder of `--session` holds a `session.json` and no `simple.json`,
- the command names `--copy-to`, `--keys` or a file or folder of the release, unless the folder of `--session` holds a `simple.json`,
- the command has no `--session`, an expert session has begun in the default folder `opendot-flasher/session` and the simple installation has written nothing in `opendot-flasher/simple`, both under `$XDG_DATA_HOME`, or `~/.local/share` when that is not set,
- the page is loaded again in a tab where expert mode was opened without the program and not left, as long as the browser still remembers that choice.

## Before you start

You need all of this. The tool cannot do any of it for you.

- An Echo Dot 5th generation, opened, with its service USB pads wired to a USB data cable. This is a one-time hardware job. Without the soldered cable, for example over Wi-Fi or from Fire OS alone, the tool cannot help.
- A computer on mains power, and about 4 GB of free space; better also a second disk for a copy of the backup.

Expert mode also needs:

- A unit on which the OpenDot U-Boot already runs from RAM. It must show up as fastboot `18d1:4ee0` ([mainline U-Boot](mainline-uboot.md)).
- A working OpenDot baseline in slot A with SSH, and OpenDot U-Boot in both copies. A unit with stock software gets "not supported" and no write.
- The flasher image of the USB flasher kit, the U-Boot file or the stamped pair of U-Boot files, a release folder with `SHA256SUMS`, and the signed list `approved`.

### What it uses to reach the Echo

The program contains no BootROM exploit, no secure boot bypass, no vendor download agent and no SLA code, and it does not point to any. It uses three interfaces:

- the USB window that the BL2 of the factory opens for a moment at power-on (`0e8d:2000`), to load our own U-Boot into the memory of the Echo ([the loader](#the-bl2-usb-loader)),
- fastboot of that U-Boot (`18d1:4ee0`),
- the serial console of our own flasher: `0525:a4a7`, or `1209:0002` when it is the installer system with USB numbers of its own. The second pair is a [test number](buildroot.md#the-kernel-of-the-installer-system) and will change before a release. The companion finds both pairs, the direct mode only the first.

The simple installation in the browser expects two programs of our own in place of the last two, a loader in the memory of the Echo (`1209:0001`) and an installer system (`1209:0002`). This repository has parts of both, but [neither program is finished](#the-simple-installation-in-the-browser).

What is shown and what is not, in the terms of [mainline U-Boot](mainline-uboot.md):

| | |
|---|---|
| Shown on a bench unit | The BL2 of the factory ran our U-Boot, over USB and from the NAND. |
| Read in the files | The stock `uboot_a` FIT has no `/signature` node. |
| Untested on hardware | Everything in this directory: the Rust loader, the simple installation, the single session, the U-Boot files that CI packs, and a fresh factory Echo. |

## Quick start

### Try it first, without an Echo

```sh
tools/opendot-flasher/install.sh --demo
```

This opens the whole installer with a simulated Echo ([Demo](#demo)). It uses no USB, serial port or Bluetooth. `--lang cs` or `--lang en` sets the language; without it the page follows the browser, and the header has a switch.

### Companion (recommended, every browser)

```sh
tools/opendot-flasher/install.sh
```

The script builds the page and the program from this checkout with your own `cargo` and `npm`, starts the program and opens the page. The build downloads the libraries and build tools that `Cargo.lock` and `package-lock.json` name, with their checksums, but runs no install script of an npm package. When the sources have changed, the next start builds again; `--rebuild` does it at once. The script never uses `sudo`. It needs Rust and Node.js; on macOS also the command line tools of Xcode (`xcode-select --install`), and no driver. On Linux, `install.sh --udev` prints the udev rule that lets your account use the Echo, and the commands to install it.

The program opens the page in the default browser and prints its link. `--no-open` only prints the link. Keep the terminal window open; Ctrl-C there ends the program. If the program is at work, the first Ctrl-C ends it when that action is done, and a second one ends it at once; a write that runs on the Echo then goes on there by itself.

For a real installation prefer the companion over the direct mode: it goes on when the tab sleeps or closes, it writes files with `fsync`, and it needs nothing from the browser.

### Direct mode (a page in the browser)

Expert mode needs Chrome or Edge. It can write to a real Echo, also while `releaseKeys` is empty. The [simple installation](#the-simple-installation-in-the-browser) is being moved here and is not finished.

```sh
cd web-flasher
npm ci
npm run build
```

Serve `web-flasher/dist/hosted` from `localhost` or over HTTPS and open it. A hosted copy needs an origin of its own: any other page on the same origin could reach the granted USB and serial devices.

### The simple installation in the browser

The page goes through the whole installation over Web Serial: first contact, two readings, one backup file that the person saves and shows again, both system copies, the loaders and the report of the installed system. Without an official release, which is the case today, it says so and touches no device.

What it has not got yet:

- **The programs on the side of the Echo.** The page sends a loader into the memory of the Echo and talks to it and to an installer system. This repository has the [protocol part of the loader](web-loader-protocol.md) and the [kernel of the installer system](buildroot.md#the-kernel-of-the-installer-system), but no build makes either program from them yet. The tests use stand-ins. With what this repository builds, the page cannot finish an installation on a real Echo.
- **Going on after an interruption.** A lost cable, a closed tab or a missed start after the first one ends the installation. Nothing more is sent to the Echo. The last screen says whether the page had reached the part that writes. It counts from the note that the page stores just before the first command that writes, so after a stop at that moment it says that it does not know how much is written. If it had not reached that part, the person can start from the beginning, with a new backup. If it had, this version leads nowhere: the person keeps the cables and the backup file as they are. The note of a written OpenDot is made before its first start. A page that is opened again can therefore only say that OpenDot was written, not whether it runs.
- **The way back.** The page cannot write the backup back to the Echo yet, and it says so before the first write. Every page compares the text in `INFO.txt` of the backup exactly. A page with the way back has to accept the present text too, or it refuses the files that were saved until then.
- **A second Echo in the same browser.** The page keeps one note of an installation that wrote to an Echo, also after it was finished. With that note it starts no other installation in the same browser profile.
- **Unseen start.** A start of the original software that nobody saw stays unnoticed. The companion watches USB for such a start, the page does not. In Chrome it is an ordinary thing: while the browser's list of devices is open, the page has no time limit and does not see that the short window passed and the original software started. When the person then plugs the Echo in again and picks it, the page goes on. Before the first write it still compares the seven saved volumes, but not the other parts of the flash. If such a start changed one of the other parts, the way back may not fit any more, or the Echo may refuse it.
- **Old kit image.** The flasher image in `flasherFits` does not know `opendot-flash access check`, see "Known gaps" below. The page stops before it writes, but only after the whole backup.
- **Second write.** If only the small script around a write dies, the Echo accepts a second write while the first one goes on, see "Known gaps" below.
- **Commands on the Echo.** Some commands of the page never ran in the real installer system, see "Known gaps" below.
- **OpenDot without a trace.** An Echo that was partly overwritten by an earlier installation, but keeps no record and no files of it, is not noticed, see "Known gaps" below.
- **Late port.** After a start the page looks 5 seconds for the port of the loader, 15 for the installer system and 30 for OpenDot. Then it asks for a permission, for 10 minutes at most, in the last check for 25, and says that it does not see the Echo. It does not notice that an allowed port appeared after all. After the system was written, such a stop leaves the Echo half installed.
- **Report of another Echo.** In the last step the page judges the report before it compares the network address in it. The report of another Echo with OpenDot can then look like a damaged installation, and the page gives the wrong advice.
- **One damaged report.** The page does not ask again when a report arrives damaged. It stops, although the installation may be fine.
- **Stalled download.** The download of a release has no time limit.
- **Two Echos on one computer.** If the browser knows two connected devices with the same USB number, the page takes one of them and does not stop. The comparison with the backup stops it before it writes to another Echo.
- **Test numbers for USB.** `1209:0001` and `1209:0002` are numbers for tests. A unit test and the [build of the page](#before-a-release-key-is-added) refuse them together with a release key.
- **Setting in advance.** The [file for Chrome](#allow-the-echo-in-chrome-on-a-mac-in-advance) allows only the first port of the Echo. The loader and the installer system need entries of their own, with their final numbers.
- **Tests with the real programs.** The page was not yet tried together with the real code of the loader, nor while the real installer system writes.

The order differs from the companion, because the settings of the new system are part of the one backup file: the page asks for the Wi-Fi first, then reads the Echo twice and saves the file. Choosing the saved file is the last consent; when it matches, the installation begins.

It has run only against a simulated Echo, never with a real one. [These conditions](#before-the-page-gets-a-public-address) come before a public address.

### The first step in the browser

The page sends the first program to the Echo over Web Serial. This step changes nothing in the flash.

BL2 shows its port (`0e8d:2000`) only for a moment after power-on, 0.57 to 0.80 s in our measurements, and a browser may use only a port that the person has allowed.

| | Chrome, Edge (main way) | Firefox 151 or newer |
|---|---|---|
| The person | reads what to do with the mouse, opens the browser's window, plugs in, keeps clicking where the line will appear, moves the mouse a little while doing so, and presses Enter when the line is there | plugs in when the page says NOW and allows it without hurry; one more power cycle follows |
| Window closed too early, first start | Enter opens it again, no new power cycle | – |
| Too late, first start | nothing is sent until the person asks for the next try; after three misses the page also names Firefox, with the reason | the person asks for the next try |
| Next power cycles | no click if the Echo reports a USB serial number that stays the same, or on Windows as long as the device instance stays the same; otherwise the same again | no click while the page stays open and the port keeps its name |

**Only the first start can be repeated.** From the end of the backup on, a start that the page did not see could have changed the Echo. So every later start has one try: a closed window, a late click or an Echo that does not appear ends the installation, and the page says so before the person plugs in.

The number of power cycles is four when the browser may use the port of the Echo again without asking, five when it asks at each start, and one more for every miss at the first start. If OpenDot does not report after its first start, the page asks for one more. After the installation the browser may also ask for the running OpenDot more than once.

If the page waits for a known Echo twice in vain, it forgets the permission and asks again.

Safari and phones cannot do it, and the page says what to open instead. The one Echo that was measured reports no USB serial number, so Chrome on a Mac is expected to ask again at every start; [a setting made in advance](#allow-the-echo-in-chrome-on-a-mac-in-advance) avoids that. This page itself was tried with software Echos only. The tests use a mock. A real Chromium and a real Firefox under Linux sent this first program to a USB device made in software; that is a trial of this one step in the browser, not of a whole installation. Windows is not tried. On a Mac, one person needed five tries to allow the Echo by hand in a test page.

### Allow the Echo in Chrome on a Mac in advance

**Status: measured with a test page on one Echo. The page of this repository does not offer the file yet.** An unsigned file is meant only for testers who know what it is, and the way by hand stays next to it. For everybody else it has to be signed first.

Chrome has a setting that lets one web address use one kind of USB serial device without a question: [`SerialAllowUsbDevicesForUrls`](https://chromeenterprise.google/policies/serial-allow-usb-devices-for-urls/). Companies set it for their computers. On a Mac a person can set it for themselves with a small configuration profile, a file that ends in `.mobileconfig`. The page may then open the port of the Echo as soon as it appears. Nobody has to click within a second, and it does not matter that the Echo has no USB serial number.

#### What is in the file

| Part | Value | Meaning |
|---|---|---|
| `PayloadType` of the inner part | `com.google.Chrome` | only Chrome reads it |
| `SerialAllowUsbDevicesForUrls` → `urls` | the exact address of the page | no other page gets anything. Scheme, host and port must match |
| `SerialAllowUsbDevicesForUrls` → `devices` | vendor 3725, product 8192, which is `0e8d:2000` | the port that BL2 shows at power-on. This is MediaTek's general number for its loader, and phones use it too. The file does not name one Echo |
| `PayloadScope` | `User` | only the person who installs it, not the whole Mac |
| `PayloadRemovalDisallowed` | `false` | the person can delete it at any time |
| [`DurationUntilRemoval`](https://developer.apple.com/documentation/devicemanagement/toplevel) | a number of seconds; 3 days are planned | asks macOS to delete the file after this time. Seen working [once, with 2 hours](#what-was-measured), so still delete it yourself when you are done |

The file holds this one setting and no program. The core of it:

```xml
<key>SerialAllowUsbDevicesForUrls</key>
<array>
  <dict>
    <key>devices</key>
    <array>
      <dict>
        <key>vendor_id</key><integer>3725</integer>
        <key>product_id</key><integer>8192</integer>
      </dict>
    </array>
    <key>urls</key>
    <array><string>https://installer.example</string></array>
  </dict>
</array>
```

Never use `SerialAllowAllPortsForUrls` here, and never a whole vendor: both would allow far more than the Echo.

#### What it costs

- macOS warns that the file is not signed. It is not signed yet. Read the address in it before you go on.
- The setting goes before your own choices for serial ports in Chrome, as long as it is there.
- The page may also reach another device with the same number, for example some phones while they start. Disconnect them from the computer first.
- While the setting is there, Chrome says "Managed by your organization". No organization manages the computer, Chrome shows this for every such setting.
- Whoever controls the address in the file can talk to these devices while the setting is there. Chrome compares only scheme, host and port, not the path. So the installer needs a host that serves nothing else and loads no scripts of others; a `github.io` host shared with other projects is not enough.
- On a computer of a company or a school, do not install it. It can clash with their settings.

#### How to delete it

Open **System Settings**, **General**, **Device Management**, choose the profile and click the minus sign ([Apple's guide](https://support.apple.com/guide/mac-help/mh35474/mac)). This is the path of current macOS versions; older ones keep the page elsewhere. The sentence about the organization should then disappear from Chrome, at the latest after a restart of Chrome.

#### What was measured

29 and 30 December 2026: one stock Echo Dot 5, one Apple Silicon Mac with macOS 27.0.1 and without device management, Chrome 159 with a new profile, the page on `localhost`. All times count from the moment when the Mac first listed the Echo, which is known to a few hundredths of a second.

| | Start 1 | Start 2 | Start 3 |
|---|---|---|---|
| **First run, port not opened:** Echo visible for | 0.80 s | 0.79 s | 0.79 s |
| the page knew about it after | 0.29 s | 0.24 s | 0.26 s |
| **Second run, with the greeting:** the page knew about it after | 0.30 s | 0.34 s | 0.40 s |
| port open | 0.32 s | 0.35 s | 0.44 s |
| first answer of the Echo | 0.36 s | 0.39 s | 0.48 s |
| greeting complete | 0.51 s | 0.54 s | 0.63 s |
| Echo then stayed on USB for | 98.8 s in all | 152.2 s in all | 362.6 s in all |

- All six starts were caught without a click in Chrome, after 0.24 to 0.40 s.
- The test file had a limit of 2 hours. macOS deleted it by itself: it disappeared from the list of profiles and from the Chrome policies on that Mac. This was one file on one Mac.
- The smallest margin was 0.14 s: a greeting complete after 0.63 s, against the 0.76 s for which the port stayed at least when nothing answered it.
- The greeting is four bytes and carries no image. What BL2 does afterwards is described in [mainline U-Boot](mainline-uboot.md#37-phase-1-usb-build-as-implemented).
- The page must call `navigator.serial.getPorts()` once before it asks for the plug. Chrome reports a new port only to a page that has done so; an earlier test page without that call missed a start. The page of this repository makes the call as soon as it shows the first step.
- As soon as a page has sent the first byte, it must not say that nothing happened or that the original system starts again. The person has to unplug the power, wait 10 seconds and plug it in again.

#### What was not verified

- Sending an image from a browser to a real Echo and starting it.
- How a page can tell the Echo from another device with the same number before it sends an image. The greeting is the same for all of them.
- The contact after a restart that the page starts itself. All starts here were cold ones.
- Whether every Echo starts normally after an interrupted greeting and a power cut. The one used here did, according to its owner; the start was not measured.
- Another Echo, another Mac, another version of macOS or Chrome, a busy computer. Three starts say nothing about the slowest case.
- That macOS also deletes the file after 3 days, or when the Mac sleeps or is off at that moment. When a running Chrome stops using the setting, and what happens to an open connection then.
- Whether people without technical knowledge manage the steps.
- Microsoft Edge, which has the same setting but reads it from its own place (`com.microsoft.Edge`), and Chrome on Linux, where the setting is a file that needs the administrator.


### Terminal only

This is the expert mode in the terminal. It can write to a real Echo, also while `releaseKeys` is empty.

```sh
tools/opendot-flasher/install.sh --cli --session DIR --copy-to OTHER_DISK_DIR \
  --flasher FILE --package DIR --approved FILE --uboot FILE --keys DIR
```

A release with a stamped pair takes `--uboot-a FILE --uboot-b FILE` in place of `--uboot FILE`. Without any of them the program asks which of the two the release has.

`status --session DIR` shows where a session stands, `verify-backup --session DIR` hashes the backup again, and `record` writes a slot record file. `--help` lists every option.

Some answers have to be typed in full, so that Enter alone never does something you did not mean:

| Word | When it is asked | What it does |
|---|---|---|
| `RUNNING` | before the RAM start | the flasher already runs; connect to it and do not start it again |
| `RESTARTED` | after a lost cable | only if the Echo has lost its power or has restarted |
| `OFF` | a running write lost its connection | only if the Echo is switched off |
| `ONE COPY` | copy of the backup | go on without a second copy |
| `NO CONTROLLER` | keys | make every key here |
| `GO BACK` | way back | bring the old software back |

While `serve` runs, Enter in its terminal shows a new link with a fresh code, for example for another browser. The same is needed after the page was loaded again: the code works once, so the page then has no connection and says how to get the new link; the app opens a new page when its icon is started again. It never falls back to the direct mode.

### The simple installation

| Step | The person | The program |
|---|---|---|
| 1. Check | ticks six points | downloads the release and checks its signature, sizes and SHA-256 |
| 2. Connect | unplugs and plugs in (1) | sends our U-Boot through the BL2 window, starts the flasher from RAM, checks the watchdog, the flash layout and the cable |
| 3. Back up | one click; second copy or a separate "continue with one copy" | reads the whole NAND twice, checks that this Echo is a [known one](#which-echo-is-accepted) and saves seven volumes; the UBI of the Echo is not attached yet |
| 4. Install | Wi-Fi, one confirmation; unplugs and plugs in (2), (3) and (4) | compares the volumes with the Echo and has it accept the way back, all before the first write; settings, slot B, slot A, proof of every volume, dry run of the new start, both U-Boot copies, proof; then the first start from the flash and its check |

Leave the USB cable connected all the time. While something is written the page says "Do not disconnect anything". Each unplugging is asked for by the page, with a countdown of 10 seconds. The countdown runs only while the program sees no flasher and no fastboot of OpenDot on USB; if one shows up too early, the page asks to unplug the Echo again. The original software itself is not recognised on USB in that time, but the window of BL2 before it is (see "A missed start before the first write"). An unplugging after an error comes on top of the four.

**Wi-Fi is needed.** OpenDot 1.0 does not start without a Wi-Fi profile, so the page asks for it before it writes. The program derives the key of the network from the password on the computer. Only that key goes to the Echo and into the session folder; it still opens this Wi-Fi, so the folder is a secret. A second copy of the backup receives the same Wi-Fi profile and the access keys of the Echo before the installation writes, because without them it could not bring the original software back after the first disk failed. Protect both copies and give them to nobody; the page says so before it copies.

**Proof of the start.** The program makes the login key and the host key of the Echo in advance. After the fourth plugging in it asks the Echo over the home network and compares slot, start reason, record, system, U-Boot and network address with the release. Then it starts slot A once for a trial and sees slot B come back. This takes up to about half an hour, and the key for Home Assistant can be used meanwhile: it is shown when you ask for it. The results are kept apart: "OpenDot is running", "installed, the reserve copy was not checked", "could not verify that OpenDot started", "running, but Home Assistant may not find it" and "could not confirm the return to the normal system". A missing answer never counts as a successful start. While the check of the reserve still runs, the page says so and asks to leave both cables connected; "OpenDot is running" without a remark comes only after it. Until then the page shows the key, but neither the steps for Home Assistant nor the way back.

**Way back.** Once writing has begun, "Return the original software" is offered whenever the program can stop safely, so not while it works. It writes the seven saved volumes and removes the settings of OpenDot. If the program noticed that the Echo has started from its flash since the backup, the whole NAND is first read again into a folder of its own and checked. If it could not watch the unplugging that follows after the volumes were written back, it compares the seven volumes again and repeats the way back only if one of them differs. The program shows that the bytes are back; it does not see Fire OS start.

**The way back can be refused.** If that reading shows another BL2, `tee*`, `scp_*` or `mcupm_*`, or a `misc` that does not clearly start copy A, the program stops with `E_DEVICE` before it writes anything back. The backup cannot undo such a change, because no tool here writes these parts. This can also happen after everything was written ([known gaps](#before-a-release-key-is-added)). The program then offers no other way on: leave both cables connected and keep the backup and the session folder.

If the computer or its disk failed, the second copy can do the same from another computer, with the same exception. Copy its folder to a private place on that computer first, then start `opendot-flasher serve --session FOLDER` with the copied folder. Such a session can only bring the original software back; it never installs.

**After a stop.** The page says in one sentence what happened and offers one next step; the code of the error is under "Details". After an interrupted write it offers "Try again" first and asks not to unplug an Echo that still has power; "The Echo already lost power" asks a second time. A page that lost its link frees the browser for a new link, and a page that another tab replaced says where to go on.

**A missed start before the first write.** If the Echo has accepted the way back and then may have started its original software, the program reads the whole flash once more into a folder of its own and compares it with the backup. The program counts a start as possible when the flasher does not start in time, or when the program was closed or lost the Echo in between. It also watches USB at every planned unplugging, from before the power is cut until the flasher answers, and counts how often the window of BL2 (`0e8d:2000`) appears. One window is the start that the program used. A start also counts as possible when

- another window appeared: the power came back during the countdown, or an attempt failed while the program waited and a later one succeeded,
- the program could not look for more than 0.3 seconds, for example because the computer slept, was too busy or did not list its devices; a window that nobody answered was visible for about 0.6 seconds on a bench unit,
- neither the flasher nor the fastboot of OpenDot was on USB when the unplugging began, so the program did not see when the power was cut.

The restart before the dry run is watched in the same way. One start stays unseen, because USB then shows nothing that differs from an Echo without power: the Echo got power and lost it again while the computer had no USB connection to it. Then nothing is compared here. The seven saved volumes are still compared with the Echo before the first write, the identity is checked when UBI is attached and `userdata` by `access check`, but a change of BL2, `tee*`, `scp_*`, `mcupm_*`, `reserve_*`, `persist` or `misc` stays unseen. Some of these changes make the program refuse the way back later, see "Way back".

What the comparison finds decides. If more than one row fits, the program stops when one of them says so, and otherwise takes the new backup:

| Difference | What the program does |
|---|---|
| not certain in the new reading which copy of a block of the volume table, the identity, the firmware of the chip, `misc`, a saved volume or `persist` is valid, or a used block of another volume, `userdata` too, could not be read without errors, or a block without a valid volume header has such errors (`unread-block`) | stops with `E_BACKUP` (an unreadable block of the identity, `misc`, a loader or the firmware of the chip ends in `E_DEVICE` instead); let the Echo start normally once, then "Try again" reads the flash again. Without a new start of the flasher it judges the same reading again |
| a block holds data that no volume header names, and the data was read without errors (`unnamed-data`) | stops with `E_BACKUP` and offers no "Try again"; a normal start will probably not solve this, see [which Echo is accepted](#which-echo-is-accepted) |
| `misc` does not clearly say that copy A starts first, or holds a command, even if the backup already held the same | stops with `E_DEVICE` |
| a volume or partition outside the next row, such as `reserve_*`, BL2, the identity or the firmware of the chip, or another image sequence number of the whole UBI | stops with `E_DEVICE`; the first backup stays as it was. If only some blocks have another number, the reading is not certain and the stop is `E_BACKUP`, as in the first row |
| a saved volume, `persist` or `misc`, or a `persist` that was not certain in the first backup | the new reading becomes the backup: a new second copy, the way back is accepted again, and one more unplugging is needed |
| none of these | goes on with the backup and the way back that the Echo accepted |

The comparison leaves out the content of `userdata`, bad blocks and the places of the blocks. The original software may change `persist` at every start; this has not been measured. Each missed start can therefore mean a new backup, a new second copy and a new acceptance, not only one more reading.

The comparison counts only for the start at which it was made. If the Echo loses its power before the next step is saved, it is read and compared again. The program compares with the dump of the first backup, not with the files taken out of it. If one of those files is damaged, the program takes it out of the dump again. If the dump itself is damaged, the program stops with `E_BACKUP` and keeps the session as it is: put the damaged file back from the second copy, or start with a new session folder.

Before the Echo has accepted the way back, a missed start that the program noticed leads to a new backup without a comparison. The same happens to a session of an older version whose accepted backup is not certain by today's check: the program stops with `E_BACKUP`, keeps the old dump on disk, and the next try makes a new backup that has to be accepted again. `unnamed-data` is the exception: there is no next try. After the first write a start that the program noticed makes it read and check the whole flash again, as described under "Way back"; after one that it did not notice only the seven saved volumes are compared.

**What does not work after it.** No voice control and no sound yet ([status](../README.md#status)). The simple installation makes no update keys, so later updates need the USB cable.

#### Which Echo is accepted

The simple installer checks the backup against the software tested with OpenDot. It checks the partition table, matching BL2 copies and their version, `tee`, `scp`, `mcupm`, the U-Boot kind, anti-rollback version 2 in both copies, `misc`, both volume tables and a complete identity volume with a network address.

An Echo with an OpenDot slot record in `cache` is refused too, because its backup would not hold the original software. The page does this before it offers the backup file, the companion before the second copy. An installation that stopped before the first slot record has no such record, but it can already have overwritten `system_b` and `boot_b`.

- If the writing of a volume was cut, the check of the volume tables refuses the Echo, also before the file is offered.
- Otherwise the page and the companion find the files of the installation in `userdata`. They look for them with `access check`, the page after the backup file was saved, the companion after the second copy and one more unplugging. They then say that the original software may not be complete any more.
- If neither a slot record nor these files are left, neither of them notices the installation, because they do not compare `boot_*` and `system_*` with known original content. It is not verified whether a factory reset of the original software removes the files.

UBI can keep two copies of one logical block. A damaged erase header can hide the newer copy from one of the two scans. The installer checks that the scans agree on the volume table, the seven volumes saved for recovery and the volumes used to identify the Echo. Within that set, two copies of the same block with the same sequence number are ambiguous in either order. The simple installer checks for ambiguity before it saves the Echo's identity.

A block can also hold data that no volume header names. Such a block can be the missing or the newer part of a saved volume, and nothing shows to which volume it belongs, so the whole backup counts as uncertain. Whether a normal start can help depends on what Linux does with the block, so the details and the error text use two names:

- **`unnamed-data`.** The erase header is valid and the data was read without errors. Linux keeps such a block, and OpenDot cannot be installed on this Echo with this tool.
- **`unread-block`.** The data, or the first page together with the erase header, could not be read. A power cut can leave a block like this when it interrupts the erasing, and the first planned unplugging cuts the power of a running system. Linux erases such a block at the next start, so the advice is the same as for every other uncertain backup.

The rule follows `scan_peb` and `check_corruption` in `drivers/mtd/ubi/attach.c`, which are the same in Linux v4.14 and v6.12, and is stricter where a page could not be read:

| Erase header | Volume header | Data area | What Linux does | The backup |
|---|---|---|---|---|
| valid | damaged | not empty | keeps the block as corrupted and does not use it; if the data has read errors or corrected bit errors, it erases the block | uncertain: `unnamed-data`, with read errors `unread-block` |
| valid | damaged | empty | erases it, the power failed while the header was written | goes on |
| valid | empty | any | counts it as free | goes on |
| damaged | damaged or empty | any | erases it | goes on |
| damaged | valid | any | uses it | uncertain if the two scans disagree, as above |
| first page with errors that could not be corrected | not valid | not empty | keeps or erases it, as above | uncertain: `unnamed-data` if the erase header is valid and the data has no read errors, otherwise `unread-block` |

"Empty" means only `0xFF` and no page with errors that could not be corrected. A volume header whose checksum is right is used also from a page with such errors, as Linux does; the backup then stops later if that block is the one in use.

- **Data without a volume header (`unnamed-data`).** "Try again", a new session folder or a normal start will probably not solve this, so the companion offers only the help, and expert mode says the same. Nothing was written in this session. If an earlier installation or an earlier way back did not finish on this Echo, and the Echo has not started normally since then, leave both cables connected and ask for help, because it may not start without the computer. Otherwise disconnect the power and the USB cable, connect the power again and use the Echo as before. Keep the backup.
- **Simple installation.** If the choice is uncertain for another reason, let the Echo start normally once, then choose "Try again". The same exception holds: after an installation or a way back that did not finish, leave both cables connected. This makes a new backup. Earlier dumps stay on disk, so allow space for each retry. An unreadable block in a volume used for identification or two different volume tables can instead give "The software of this Echo is not the one OpenDot was tested with, or a part of it could not be read" (`E_DEVICE`).
- **Simple installation in the browser.** A block with either name ends the installation before the page offers the backup file: with `E_BACKUP`, or with `E_DEVICE` if another check of the software fails too. For `unread-block` the page asks to let the Echo start and to begin from the beginning; for `unnamed-data` it offers no other try.
- **Expert mode.** If the scans disagree or a block has data without a volume header, the installer stops before attaching UBI with `E_UNCERTAIN`. Unless the text names `unnamed-data`, let the Echo start normally once and begin again in a new session folder. If both erase headers are valid and the sequence numbers match, the initial scan stops earlier with `E_BASELINE`.

The two-scan comparison excludes `userdata`, and it covers `persist` only after a missed start. After attaching UBI, expert mode compares all volumes with the backup before the first installation write. The simple installer compares the seven recovery volumes and checks `userdata` for existing software with `access check`, which only reads. An unfinished `techo5-linux.new` directory stops it and stays where it is.

**Resuming a simple installation.** The installer checks the backup before making the second copy and when you submit the installation form. This includes a session an older version saved after copying the backup to another disk. If the backup is uncertain, the installer stops before saving the form's access keys or creating a recovery record on that disk. It leaves the existing files in place.

If a backup confirmed the Echo's identity and a file later fails verification, choose "Try again" with the same Echo. After the Echo has accepted the way back this does not help any more, see "A missed start before the first write". The installer records the fingerprint as soon as it confirms the identity. It keeps that fingerprint across restarts even if a whole backup folder disappears. Keep the whole session folder together. If you restore it from another disk, use the backup and session record from the same copy. A replacement backup whose manifest differs from the recorded hash cannot change which Echo the session accepts. Use the same or a newer installer to resume. Older versions cannot open a session containing this safeguard.

An older installer may have saved a fingerprint from an ambiguous identity block. To discard it, the installer needs a record of which backup was rejected and must verify that the identity was ambiguous in every relevant backup. An error naming another volume alone is insufficient. A missing folder can mean that the next backup never started or that a completed backup was lost. When the installer cannot tell, it keeps the fingerprint and refuses a different one (`E_DEVICE`). This can also stop the original Echo if the older installer saved the wrong fingerprint.

**Only if you are sure no write to the Echo has started**, you can leave the old session intact and start a separate installation with `opendot-flasher serve --session NEW_FOLDER`. Choose a new, empty private folder outside the old one. If a write may have started, keep using the original session for recovery.

The identity scan compares the volume table and `idme_nand` independently of the recovery volumes. For example, two copies of a `boot_a` block with equal sequence numbers still stop the backup, but they cannot hide a newer identity block with a damaged erase header. If the identity is clear, the next attempt must match it.

After writing has begun, a fresh dump with an ambiguous volume table still has to match the saved identity if the identity block is clear. If the identity block itself is ambiguous, the flasher checks the saved identity when attaching UBI so an interrupted recovery can continue.

**Resuming an older expert session.** At the first attach, the installer checks the backup again before continuing or starting "GO BACK". If the flasher restarted and UBI is closed, continuing can first return `E_AGAIN` and repeat the backup in the same folder. If the backup is uncertain and UBI is already open, the installer tries to close it only after confirming the Echo's identity. Until it can confirm that UBI is closed, the page may still offer "GO BACK", but the installer refuses to start it. Closing UBI cannot undo any blocks UBI moved or erased when it opened.

This check no longer applies after the first attach step or once a rollback is recorded as started. An interrupted rollback can then resume. An older session can carry that mark even if power failed just before the first rollback write.

A normal start may help because Linux can queue the older copy for erasure and move a block with a damaged erase header. It also erases a block in which both headers are damaged. This follows from `drivers/mtd/ubi/attach.c` in Linux v4.14 and v6.12. The behavior of the Fire OS kernel has not been verified.

**A normal start will probably not help** if the erase header is valid, the volume header is damaged and the data is not empty and has no read errors. Linux keeps such a block as it is at every start, unless it had to correct bit errors in the data. The installer then refuses this Echo each time, also when the block is an old leftover or a part of `userdata` and the Echo itself is fine, because nothing in the block proves that. There is no way around it in this tool. Linux does erase such a block when its data has read errors, or when the erase header is damaged too. The installer then asks for a normal start and a new backup, and it accepts only a backup in which the block is gone. It says that this may help, because it does not know how the kernel of the Echo reads the block.

A normal start also does not help with blocks of two UBI images or with an unknown internal volume that must not be ignored; Linux itself refuses to attach those. They are rare and keep the general advice: if the same message comes again after a normal start, leave the original software on the Echo. Nothing was written, and the backup stays on the disk.

If the backup differs, the page offers a report for the issues of this project. It names the release, the kind of computer and browser, and which checks differ, all from fixed lists (`web-flasher/src/core/compat.ts`); anything else becomes `other`. It holds no hash, address, serial number, path or text from the Echo. The page shows the whole text first and opens GitHub only after a click; the demo only shows it.

#### The BL2 USB loader

`src/core/bl2usb.rs` speaks the plain download protocol of the window at `0e8d:2000`: handshake, address, length, data, checksum, jump. It sends only one image, the `ram-uboot` of the signed release, only to the fixed address `0x200000`, and only after its SHA-256, its FIT header and `anti-rollback-version` 2 were checked. The window is open for 0.57 to 0.80 s after it appears, so the program waits for the port before the power is connected. Only the first greeting is searched for in what the port sends; every later answer must be exact, and any other byte stops the transfer. If it misses the window, the Echo starts from its flash as usual and the page asks to try again. If the Echo answered the greeting and the transfer then stopped, the one Echo that was measured [waited and did not start by itself](mainline-uboot.md#37-phase-1-usb-build-as-implemented); it needs a power cut.

#### The signed release

`release.json` names every file with role, size and SHA-256, a serial number, the approver key of the package and what the signer checked; `release.sig` is its Ed25519 signature. The program

- takes only HTTPS from the releases of this repository, with the system `curl`,
- accepts only keys of `releaseKeys`, and no serial lower than `releaseSerial` or the highest one seen on this computer,
- compares every file again at the moment it is used,
- keeps the release in the session folder, so that the way back needs no network.

The demo has a key of its own, which the real program does not know.

#### Before a release key is added

These conditions are for the four steps. An empty list does not stop expert mode, `--cli` or `rollback`.

An independent review of the hardware risk, with these results from a bench unit:

1. The RAM image, the USB loader and the anti-rollback behaviour, reviewed and shown on a locked factory unit.
2. Repeated reliable starts through the window, the identity of the flasher, the watchdog, detached UBI, transfer checks and recovery after a missed window.
3. Two equal full reads, the identification, the comparison of the seven volumes, a checked independent backup and the accepted way back.
4. The complete way back with exactly the released flasher and tools, including `userdata`, removal of the access and a working start of the original software.
5. Every signed FIT configuration verified against the packed pair and system, acceptance by the loader, the dry run and the read-back.
6. Interrupted writes, restart of the program, loss of cable and power, stale sessions and a wrong unit.
7. Three cold starts of slot B, the trial of slot A, the return to B by itself and a later cold start of B; kernel, guard, network address, SSH identity, encrypted API, microphones and speaker limits.
8. The whole installation with its four plug cycles again, with the program as it is distributed.

**Everything that leaves the bench is built with `OPENDOT_RELEASE=1`**, the image and the page:

```sh
OPENDOT_RELEASE=1 tools/build-image.sh
(cd web-flasher && OPENDOT_RELEASE=1 npm run build)
```

No script and no workflow sets the variable, so it is a step of the person who makes the release. Both builds then stop while `plan.json` holds [numbers for private tests](buildroot.md#the-kernel-of-the-installer-system). Unset means `0`; every value but `0` and `1` is refused, so a typing error cannot pass as a release. The build of the page also stops at these numbers without the variable as soon as `releaseKeys` has a key.

**The programs and the udev rule files have a check of their own.** `opendot-flasher`, `opendot-ctl` and both `70-opendot*.rules` files carry the same numbers, and `opendot-ctl doctor --udev-rules` prints them. `cargo build --release` does not look at `OPENDOT_RELEASE` and does not stop. So before any of these files is given out, this must end with exit code 0, in the same checkout:

```sh
python3 -IB tools/usb-ids.py release
```

It reads only `plan.json`. `tools/test-usb-ids.py` and the unit tests of `opendot-ctl` compare the rule files and `doctor` with it, so they must pass in that checkout too.

Known gaps. While one of them is listed here, a unit test refuses any key in `releaseKeys`; the change that closes a gap also removes its line. The test reads the [gaps of the installation in the browser](#the-simple-installation-in-the-browser) in the same way. An empty list does not mean that the eight results above are there.

- **Start without USB.** If the Echo gets power and loses it again while its USB cable is not connected, the program cannot tell this from an Echo that was off, and does not read the whole flash again (see "A missed start before the first write"). This can happen at every planned unplugging, also after the first write. So a start of the original software before the first write can stay unnoticed. If BL2, `tee*`, `scp_*` or `mcupm_*` changed in such a start, or `misc` does not clearly start copy A any more, the program still writes everything, and refuses the way back with `E_DEVICE` afterwards. It has no other way on for this Echo.
- **Refused way back after the third unplugging.** At the third planned unplugging, after the dry run, both slots already hold OpenDot and only U-Boot is still the original one. If a start that nobody saw changes `misc` there, so that it does not clearly start copy A any more, the program does not notice it, writes both U-Boot copies and stops only at the first report. It then refuses the way back with `E_DEVICE` and has no other way on for this Echo.
- **Old kit image.** The flasher image in `flasherFits` does not know `opendot-flash access check`. The installation stops before it writes, but only after the whole backup and with a text about a failed write. The old image hash and the old script hash in `flashTools` go away together with the new image.
- **Second write.** The helper on the Echo (`od1.sh`) recognises a running write only by the small script around `opendot-flash`. If that script alone dies, the write goes on, but the helper calls the command lost. Once the program has taken the log, the Echo accepts another write at the same time.
- **Commands on the Echo.** A test compares the commands that the page and the companion use on the Echo with a list taken from the installer system, and the simulated Echo offers only what is on that list. But `access check`, `access FOLDER`, `access undo`, every form of `rollback` and a successful `baseline` never ran in the real installer system, and neither did a watchdog that fails to open or stops being fed.
- **Older backup.** The way back in expert mode, in the browser and in the companion, and also `--cli` and `rollback`, check that it is the same Echo, but not whether newer software is on it by then. The older backup would overwrite it, and nothing says so before the confirmation.
- **Newer original software.** If the original software started after the first write and updated itself, the companion stops because a volume holds something else. It then offers the way back, which would overwrite the newer software, and does not say so. A volume that was just being written when the installation was cut off is not even compared: the installation writes over it.
- **Way back without an end.** At the end of the way back the companion removes its access and compares the seven volumes with the backup after that. If it could not watch the unplugging, it compares them before the removal too. If a volume differs after the removal, "Try again" repeats only this last step and stops at the same place each time. If the power is cut there and the Echo starts, or if the program is closed and opened again, the companion may write everything again, also over newer software.
- **OpenDot without a trace.** The page and the companion refuse an Echo with an OpenDot slot record in `cache` before they offer a file or a second copy. Without such a record they find an earlier installation only by its files in `userdata`, with `access check`, and that comes later: the page has offered the file by then, and the companion has already called the backup the original software. An Echo whose `system_b` and `boot_b` were overwritten, but that has neither a record nor such files, is not noticed at all: nothing compares these volumes with a known original, and the backup would not hold the whole original software. The simple installation writes the files before it writes `system_b`, so this needs an Echo that lost them afterwards. It is not verified whether a factory reset of the original software removes them.

#### Before the page gets a public address

These conditions come on top of the ones for a release key:

1. A decision whether the hosted page offers expert mode at all. In direct mode it can write to a prepared real Echo, and an empty `releaseKeys` does not stop it.
2. The page notices a start of the original software that could have changed the Echo, or it refuses to go on.
3. Going on after an interruption and the way back work in the page, also from the saved backup file alone in an empty browser.
4. The whole installation and the whole way back with a real Echo in Chrome and in Firefox.

### The app for macOS

```sh
tools/opendot-flasher/install.sh --app
```

makes `OpenDot.app` in `~/Applications` from this checkout. A double-click starts the program without a terminal and opens the page; a second one opens the page again. The program ends after 30 minutes without a page, never while it works or a write is open. The app is not signed by a registered developer and is meant for the computer that built it.

### The expert session

1. **Hardware and safety.** Checklist, a check of this computer and browser, and a first report from the running Echo.
2. **Connect.** Read-only fastboot checks, then the flasher image starts from RAM.
3. **Backup.** The whole NAND with OOB. It cannot be skipped.
4. **Release.** Drop one folder; every file is checked against `SHA256SUMS` and the signed list ([The release folder](#the-release-folder)).
5. **Keys.** Keys for this Echo are made on your computer.
6. **Install.** Slot B, proof, slot A, proof, then U-Boot: the first copy, proof, the second copy; or both copies of a stamped pair, then the proof. Directly before the first step that can write, the page shows once more what it is about to use and where the backup is, and asks for three confirmations.
7. **Go back.** One button starts it, at any time after the flash was first opened. Before that nothing was written, so there is nothing to bring back.
8. **Wi-Fi and Home Assistant.**

You can stop at any point where no write runs. The state is in the session folder; open the same folder to go on.

### Help and recovery

This part is about the expert mode; the simple installation has a short help of its own, which opens beside the step. The button at the top of every page opens a page that says what has been written so far, what to do for each thing you may see (the tool stopped, the Echo lost its power, it does not start, copy B started, the page was closed, the Echo is not found), and what this tool cannot repair. As soon as a way back exists, it leads there with one more click.

The companion looks every 1.5 seconds which of the two devices is on USB, U-Boot (`18d1:4ee0`) or the flasher (`0525:a4a7`, or `1209:0002` with the serial text of the installer system; the second pair is a [test number](buildroot.md#the-kernel-of-the-installer-system)). It only reads the list of the system and opens nothing. The page shows the result next to the connect button. It is a hint and no proof: a device in U-Boot can be another one. If a write was interrupted, the page therefore always offers the connection to the running flasher first, also when it sees U-Boot. A new start of the flasher is one level deeper and needs your confirmation that this Echo was without power or was restarted by you. The help page advises to cut the power only when no write can be running and nothing half written is known.

"Log and session report" at the bottom shows the messages of the session and saves them as a text file, with the place in the plan, the checks passed and the last error. Keys and passwords never reach the log; the page also removes the Wi-Fi address, the nonce and folder names from the file. It is made on your computer and sent nowhere.

### The release folder

Drop the folder on the page or choose it. These files get their place by name; everything else in the folder is only counted:

| File | Used as |
|---|---|
| `SHA256SUMS` with one folder per build | the release |
| `approved` | the signed list of approved builds |
| `uboot_a.fit` and `uboot_b.fit` | a stamped pair |
| `uboot.fit` or `uboot` | one U-Boot file for both copies |
| `opendot-usb-flasher.itb` | the flasher image |
| `SET.sha256` | the list of this whole folder ([below](#a-list-of-the-release-folder)) |

The page does not guess: a file that is there twice, half a pair, a release with a missing file or two releases in one folder are named, and that part is not taken. A folder with more than 5000 files and folders is not read. The files can also be chosen one by one.

An image that is not in `flasherFits` of `plan.json` is refused when it is chosen, and a session that already has its flasher keeps it when a folder is dropped; "Choose another flasher image" replaces it. A new folder or file clears the U-Boot values and your confirmation of their source as soon as it is dropped or chosen, also when it then cannot be read.

The U-Boot values must come from another place than the folder. There are two ways: copy the SHA-256 values from the page of the release, or, for a folder with `SET.sha256`, type the one value from paper. The page then checks `SET.sha256` against it and every file of that list against the folder, and only then fills in the U-Boot values. A set with a file missing, changed, or not clear gives no values. In both cases you confirm where the value came from, and the engine compares it again with the bytes it is about to write. This loader only fills in the form; each check of the engine stays as it is.

#### A list of the release folder

The [signing ceremony](signing-ceremony.md) also has a `SET.sha256`, but that one lists its input and is made before `approved` and the U-Boot files exist, so it does not fit here. For the installer, put the release, `approved`, the U-Boot files and `opendot-usb-flasher.itb` into one folder on the computer that made or checked them, and make a new list there:

```sh
(cd RELEASE_FOLDER && find . -type f ! -name SET.sha256 | LC_ALL=C sort | xargs sha256sum >SET.sha256 && sha256sum SET.sha256)
```

The last line prints the one value to write on paper. Without `SET.sha256` the U-Boot values are typed in one by one.

If the flasher already runs, for example after a pulled cable or a lost tab, choose "Connect to the running flasher" in step 2. Fastboot is not needed then.

### Sessions in the downloads folder

A browser without folder access can only offer downloads, and it does not tell the page whether a file reached the disk. The tool therefore asks for every file again, hashes it and counts it only then. Files are offered at most four per second, because Chrome silently drops a faster burst; "Download these files again" repeats the ones that are missing. To open such a session again after the flash was opened, choose all its files together: the session file, the whole backup, the old volumes, the records, the saved settings and the new U-Boot files. The keys are among the downloads as plain files; move them to a private place and keep them out of a folder that is copied to a cloud service.

The journal is kept in the storage of this browser (IndexedDB) after every change. It holds hashes and the position in the plan, no keys. It is also a file: before the first command that can write to the Echo, and again before `provision`, the current `opendot--session-NNNN.json` must be on the disk and chosen again. To go on later, choose all `opendot--…` files under "Files of an earlier session". The highest number wins, and a newer journal in the browser wins over an older file. If the browser has lost its data, the file alone leads back to the way back.

## Demo

`opendot-flasher --demo` runs the real program, page, server and engine with an Echo that exists only in memory. It makes its own backup, release and keys in a new folder under the temporary directory and removes that folder at the end. The program cannot open a USB device, a serial port or Bluetooth in this mode, and `--demo` refuses every option that names a file or a session. The page always says that the Echo is simulated, and the session report of the expert mode says so too.

The demo starts with the simple installation, in Czech with `--lang cs`. The box "Demo" under the card starts it again with a fault and at another speed:

| Fault | What the page must do |
|---|---|
| The Echo is plugged in too late | say that it did not start from the computer, and try again |
| The USB cable comes loose | stop during the backup and during a write, and go on after each |
| The power fails | ask twice whether the power is off, then finish the interrupted write |
| The Echo has other software | stop before the first write and say that nothing was changed |
| OpenDot does not start | not call it a success, and offer the original software |

At speed 1 the whole way takes about three minutes; 10 and 60 are for tests. "Return the original software" works in the demo too.

In expert mode a button gives the sample wherever a real session needs your files or an answer from the Echo. "Try another situation" chooses what goes wrong next: the power fails in the middle of a write, a write reads back wrong, or the Echo starts copy B of U-Boot. It also starts the demo again with an Echo that this tool refuses: one with the stamped U-Boot, or one that begins with copy B.

The demo shows the steps and the texts. It proves nothing about a real Echo, and its speed says nothing about a real installation.

## What works where

| | Chrome, Edge (computer) | Safari, Firefox | Companion on Linux | Companion on macOS (Apple silicon) | Companion on Windows |
|---|---|---|---|---|---|
| Fastboot over USB | yes; Windows needs the WinUSB driver, Linux the udev rule | no | yes, with the udev rule | yes, not run with a device | not supported |
| First step of the simple installation | yes | Firefox 151 or newer: yes. Safari: no | not needed | not needed | – |
| Serial console | yes | no | yes | yes, tested with a pseudo terminal only | not supported |
| Backup to a folder | yes | no | yes, with `fsync` | yes | not supported |
| Backup by downloads | yes, each file must be chosen again and is hashed | no | not needed | not needed | not supported |
| Wi-Fi over Bluetooth | yes; on Linux it depends on the Chrome build | no | yes, tested with a simulated radio only | built for it, not run | not supported |
| Goes on when the tab closes | the write on the Echo does, the session waits | – | yes | yes | – |

Phones are not supported in either mode. On macOS all suites below have run, with the simulator in place of the Echo; the USB, serial and Bluetooth parts have not met a device there. The first use of Bluetooth makes macOS ask for a permission for the terminal program that started the companion.

The simple installation puts the Wi-Fi profile into the settings of the Echo over USB and does not use Bluetooth; the companion refuses Bluetooth while the simple page is shown. The released image does not start the [Improv service](improv-ble.md) yet, so the Wi-Fi step of the expert mode is optional and says so. The check of the start uses the system `ssh` over the home network and has not met an Echo.

## The plan

[`web-flasher/shared/plan.json`](../web-flasher/shared/plan.json) is the only place that holds the order of the expert mode; the simple installation has an engine of its own in `src/core/simple` of the companion, with the same gates and its own journal. The TypeScript engine (direct mode) and the Rust engine (companion) both read it. A session is one position in that list; only the step at that position can run, and neither engine has a way to skip one. Every request names the position it was made for, so a late click or a second tab cannot run the next step.

`usb` in the same file holds the USB numbers and the serial number text of the RAM loader and the installer system. They are [numbers for private tests](buildroot.md#the-kernel-of-the-installer-system), so a [release build](#before-a-release-key-is-added) of the page stops until they are replaced.

| Steps | What happens | What must hold to go on |
|---|---|---|
| `preflight`, `baseline` | Checklist; report of the running Echo | Slot A, no trial, a known record sequence *N* |
| `backup`, `extract`, `copy` | Backup, files for the way back, second copy | All parts hashed; every file that a rollback needs exists |
| `package`, `keys` | Release and keys | Signed list, hashes, anti-rollback version 2 |
| `attach-1`, `presave`, `provision` | First command that can write; settings saved; keys written | All 17 volumes equal to the backup |
| `system-b`, `boot-b`, `record-first` | Slot B; record *N*+1: A active, B allowed | `VERIFIED` for each |
| `cold-a`, `trial-b`, `back-a` | Cold start in A, trial of B, automatic return | Three reports |
| `record-b-only`, `cold-b` | Record *N*+2: only B | Report from B |
| `system-a`, `boot-a`, `record-both` | Slot A; record *N*+3: B active, both allowed | `VERIFIED` for each |
| `cold-both`, `trial-a`, `back-b`, `dryrun` | Both slots start; the new U-Boot decides right from RAM | Reports and `opendot-ab` |
| `uboot-a` | First U-Boot copy, alone | Both slots verified again just before; `VERIFIED` |
| `fit-1` … `fit-3` | Three cold starts and one trial of A | `/chosen/opendot,fit-sha256` equal to the FIT that was written |
| `uboot-b`, `final` | Second U-Boot copy; last cold start | `VERIFIED`; report |

With a stamped pair two of these steps do something else, at the same positions ([below](#one-u-boot-file-or-a-stamped-pair)):

| Step | With a pair | What must hold to go on |
|---|---|---|
| `uboot-a` | Both copies, with `write-pair` | Both slots verified again just before; `VERIFIED` for each copy and for the pair |
| `fit-1` | Cold start | As above, and the U-Boot that started is copy A of this pair |
| `uboot-b` | Both copies compared once more, with `verify-pair`; nothing is written | `VERIFIED PAIR` |

The shorter order "slot B, cold start, slot A, cold start, `uboot_a`, `fit-sha256`, `uboot_b`" is kept for a single U-Boot file. The extra records, trials and cold starts are those of [the update plan](non-usb-update-plan.md) and stand inside the checkpoints.

Steps that need nothing from you follow each other after one click. They always stop before a step that writes or compares `uboot_*`.

### Reports

A checkpoint is passed with evidence, not with a click. The page shows one read-only command for the SSH session of the running Echo. It prints one line `OPENDOT-REPORT 1 …` with the slot, trial, record sequence, boot reason, FIT hash, build of U-Boot, boot id, uptime and a hash of the MAC address with a nonce of the session, plus a check sum. The engine compares every field with what the plan expects. A boot id counts only once, so an old report cannot pass a new checkpoint. The MAC address itself is not in the line, but treat the report as private anyway.

A trial start is asked for its report within four minutes. Nothing confirms the trial on the Echo, so its supervisor stops feeding the watchdog at 300 s of uptime and the Echo returns to the other slot at about 320 s ([section 3.16](mainline-uboot.md#316-trial-reachability-gate-and-genuine-watchdog-fallback-2026-12-18-p)). With a confirmation in `/run/opendot/reachable` it would run to 900 s and end in the same state: `trial-failed`, with the start record and the failure count unchanged. A missed report therefore costs only a repeat of that trial. The 900 s limit is not tested by an installation.

What a report cannot prove:

- **That the power was off.** It proves a new boot of the expected slot, not that you pulled the plug instead of restarting. The page asks for ten seconds without power, and that part is your word.
- **That the new U-Boot build starts from NAND.** The `dryrun` step starts a U-Boot from RAM and reads its slot decision. It shows that the decision is right for the present record; it does not show that the RAM copy is the same build as the container that is written next. The proof for the written copy is `fit-1` to `fit-3`. With a single file `uboot_b` keeps the old build until they pass. With a pair both copies are new by then.
- **That copy B of a pair starts.** The stamp in the report names the copy that started. The plan expects copy A, and copy B is only read back.
- **Why copy B of a pair started.** BL2 chooses the copy from its own record in `misc`. The tool reads that record from the backup ([below](#echos-that-the-tool-refuses)), but it knows its meaning only from reading BL2, not from a test. If copy B starts all the same, copy A may be broken, or the record means something else. How BL2 chooses is still open (question Q5 in [mainline-uboot.md](mainline-uboot.md#8-open-questions)). The checkpoint stops with `E_COPY_B` in both cases, and only the way back leads on. The session keeps this: no later report, not even one that names copy A, opens the installation again. A report that names copy B counts so even when something else in it is wrong too, such as the slot. If the session folder cannot be written at that moment, the running program keeps the refusal, says so, and tries to save it again at every action; do not close the program before it is saved. The terminal goes on straight to the way back. In the RAM flasher `opendot-flash block status UNIT_SHA256`, after `detach` and with the SHA-256 of `idme_nand` that also `attach` takes, prints which copy BL2 looks at first; look there before you write U-Boot again.

### Echos that the tool refuses

Two states are found in the backup, after it is complete and before anything is written. In both, the backup stays, and the Echo runs as before after a normal start.

- **`E_BL2`: BL2 is set to begin with copy B.** The order of the steps relies on copy A being tried first. The record is 8 bytes at `0x360` of `misc`: `00 41 42 42`, a version, one byte for copy A, one for copy B. The low four bits are the priority, and the higher one goes first; if they are equal, copy A. If copy B is first and valid, the tool stops. If the record is missing or its first copy is not marked as good, the page and the log say that it is not certain, and `fit-1` is the proof, as for every Echo. Directly before every write of a U-Boot copy, also when a write that was cut off is repeated, the tool compares `misc` on the Echo with the backup and stops if it has changed. A session of an earlier version did not keep the choice; the tool then reads it from the backup of that session before the flash is opened. If copy B is first and the flash was already opened, that session stops with `E_COPY_B`, and only the way back is left.
- **`E_STAMPED`: both copies already hold a stamped OpenDot pair.** A way back needs the U-Boot in `knownUboot` of `plan.json`, and the kit cannot promise to write a stamped pair back. Nothing about the anti-rollback version, the hashes or the signatures is relaxed for such an Echo. The page shows the build and its sequence and the three ways on: an update over Wi-Fi with the controller, the way back of the session that wrote the pair, or nothing at all. The first report already hints at it, and the backup can still be made.

### What can never be written

The engines can write `uboot_a`, `uboot_b`, `boot_a`, `boot_b`, `system_a`, `system_b` and `cache`, each only at its step. `userdata` changes only through `opendot-flash provision` and `rollback userdata`. No command names `tee*`, `idme_nand`, `persist`, `misc`, `mcupm_*`, `scp_*` or `brhgptlk_*`, and `opendot-flash` refuses them too.

### U-Boot files and the anti-rollback version

A U-Boot container is accepted only if its FIT carries `anti-rollback-version` and every such property is exactly 2. Missing, lower, higher or of the wrong length: refused. A higher number would burn an eFuse, which has no way back. Every configuration of the FIT must declare it, `conf-1` must exist, and after the FIT the container holds only zeros. The rules are those of `check_uboot.py` of the kit, and the texts of both engines name the same reasons. The check runs when the release is chosen and once more directly before each write of a U-Boot copy, on the same bytes that are sent. The two old U-Boots of the backup must pass it too before anything is written, because the flasher would refuse to bring back one that does not.

### One U-Boot file or a stamped pair

A release has one of the two, never both:

| | One file | A stamped pair |
|---|---|---|
| Files | one container without a stamp | `uboot_a.fit` and `uboot_b.fit` from one run of [`make-uboot-pair.sh`](../tools/make-uboot-pair.sh) |
| What you enter | one SHA-256 | one SHA-256 for each copy |
| Writing | `uboot_a`, three cold starts, then `uboot_b` with the same file | both in one step with `write-pair` |
| Updates of U-Boot over Wi-Fi | not possible without a later step over USB | what the stamp is made for |

**With a pair the Echo does not start between the two copies.** The kit has no command that writes one half alone, because two halves of different builds would leave a unit without U-Boot updates. When the Echo first starts with the new U-Boot, both copies are therefore new, and only the service USB connection can repair one that does not start. The plan of the kit asks for a fresh start of the RAM flasher from power off directly before `write-pair`, as a proof that this connection works. The steps `dryrun` and `attach-4` are that start: they stand directly before the write, after the Echo has run from its own flash. The page says all this at the choice of the files and again at the step, and the terminal asks for `yes`.

What both engines refuse before the first write, and again on the bytes that are sent:

- one half of a pair as the single file, and an unstamped file as a half;
- only one of the two files, or a single file together with a pair;
- exchanged halves, two files with the same stamp, halves of two builds, or halves that differ in anything but the slot, the id and the hashes that follow from them;
- a container whose hashes, load address, size or number of parts `opendot-uboot` would not accept.

A pair whose `os` is not `linux` is refused as well, but only when a release is chosen. A pair that was accepted before this rule is still written to the end, in the simple mode only once writing has begun, and the stamped U-Boots of a backup are recognised whatever they name.

Two limits remain. As in the kit, `write-pair` does not look at the public keys that the loader carries; `opendot-uboot describe` does that on the workstation, before the SHA-256 values are published. And a new session starts only from the U-Boot in `knownUboot` of `plan.json`, the same file in both copies: an Echo that already holds a stamped pair is refused as a baseline, and U-Boot updates over Wi-Fi are its way on.

After the cold start the report must name the id of copy A, which the U-Boot leaves in `/chosen/opendot,uboot-build`. Three answers stop the session there, each with its own text: copy B started instead of copy A; another U-Boot started; or, after a single file, a stamped one.

## Backup and way back

The flasher reads `mtd0` to `mtd7` with `nanddump --bb=padbad --oob` in pieces of 4 MiB, about 565 MB in total. The Echo hashes each piece in its RAM, the computer hashes what it received and what it wrote, and only then the piece is deleted on the Echo. A piece with a wrong hash is read again. When the flasher was restarted, or another Echo was connected, the Echo hashes every piece once more, and only the pieces that differ are transferred. The manifest lists every piece with size and SHA-256, and the offsets that `nanddump` could not correct. In the UBI partition such an erase block is not used for the way back. In the boot partitions `mtd0` to `mtd6` it is only recorded, because no step writes there.

One session belongs to one unit. A backup that is started again with another Echo in the same session is refused before the earlier files are replaced.

The gate is not a flag. Before the first device command that can write, and at every new start of the program, the whole backup is hashed again. A changed or missing byte locks every write.

Next, the tool takes the UBI volumes out of the raw dump on the computer and builds all files of a rollback: both U-Boots, both boot images, both systems, the saved `cache` and two records. If `opendot-flash rollback` would refuse one of them, nothing is ever written. After the first attach, all 17 volumes on the Echo must equal those files, before anything is mounted. This also proves that the backup belongs to this unit. After every new connection the identity volume is read again before the first command that writes, also in a rollback, so a swapped cable cannot send files to another Echo. The same hash goes to `opendot-flash attach`, which refuses every write until it has found that identity itself. This fingerprint names one unit, so the page, the log and the error texts never show it; it is only in the session folder.

The expert mode asks you for a second copy on another disk; the simple installation has its own step for it and a confirmation without typing. To go on without one, type `ONE COPY`. The second folder also receives the session file, the new U-Boot and the saved settings as they come, so that it can be opened as a session of its own and go back if the first disk fails. A browser forgets the second folder when the page is reloaded, and the companion knows only the folder given with `--copy-to`. Until the keys are written the installation therefore stops with `E_COPY` when the second folder is missing or cannot be written: choose it again, or type `ONE COPY`. In the page this only gives up the second copy; the confirmations before the first write are still asked. The tool first checks that the folder belongs to this session and holds the same backup, and writes nothing into any other folder. Then it looks for every file of the backup and of the way back in that folder and compares the size. A file that is missing or cut off, also the list `SHA256SUMS`, is copied again from the first folder, but only if the first one still has its right hash, and the new copy is hashed. A file of the right size is not hashed again here, because that would read 565 MB at every choice; the copy step and opening the folder as a session of its own do hash everything. Later steps and the way back go on without it.

### Your settings

The directory `opendot/` is saved from a read-only mount before `provision`, once per session. That first copy never changes. If the Echo already takes updates over Wi-Fi, its keys would be lost with an installation without update keys: the tool then stops here, and only the way back and a new session with update keys lead on.

The flasher keeps a first backup of its own on the Echo, `userdata/opendot.before.tar`, readable by root only. `provision` makes it before it changes anything, and a repeated `provision` leaves it alone. If an earlier session has already left one, this session takes it over with `opendot-flash baseline` instead of saving the keys of that earlier session as "your settings". If this session never began to write keys, a rollback leaves `userdata` alone, also a first backup of an earlier session. Otherwise it brings back the copy that the Echo holds and then deletes it. If that copy differs from the one saved in the session, it is first saved there too, as `presave/first.tar`, so that a power cut right after the deletion does not lose it. In a browser that only downloads files, the tool stops there until that file and the newest session file were chosen again and so checked on the disk. If the Echo holds no copy, there are two cases. When `provision` did not finish, it has changed nothing, and the settings stay as they are. When it had finished, the settings must already equal the saved ones. If they differ, the flasher refuses to overwrite them; the tool then leaves them, says so in the list of the way back and on its last page, and closes the flash as usual. The saved settings stay in the session folder, in `presave/first.tar` or, if there is no such file, in `presave/opendot.tar`.

After a successful installation this file stays on the Echo. It holds the old API key and, if there was one, the old update seed, so treat the old key as still being on the unit.

`techo5-linux/` is hashed before and after by `opendot-flash provision` and must not change.

`satellite.args` may not set an output: a line that starts with `--output`, or the word `speaker` anywhere, in small or capital letters, is refused, because `opendot-flash` refuses it as long as playback is on hold.

### Going back

The order is that of `opendot-flash rollback`: `rollback begin`, both U-Boots (`uboot_a` first as a rule, see below), then the spare slot, its record, the other slot, the saved `cache` and at last `userdata`. Each step is read back. The Echo itself says which step is next and the page follows; after a restart the sequence begins again from the first step. To start it, type `GO BACK`. After the last step the page asks for a report of the old software. If the Echo does not start, type `GO BACK` again there: the whole sequence is written once more.

It works from every state that an installation can leave: the old copies, one new copy, a whole pair, and a pair that a power cut stopped between the copies or inside one. `rollback begin` reads both copies and begins with the one that does not start. If only `uboot_a` is whole, that is `uboot_b`; in every other case it is `uboot_a`.

If a U-Boot copy is torn, the page says **keep the power on**. Do not restart the Echo before both copies are written again. If both are torn, cutting the power can leave the Echo without a U-Boot that starts. During the installation there are two ways on: run the step again, or go back.

## Keys

| Way | What is made here | Updates over Wi-Fi |
|---|---|---|
| Import (recommended) | `api.key`, `ota/device.seed`; the four public files come from the `enrol` command of the Home Assistant controller | yes |
| Without updates | `api.key` only | no; a later change needs USB again |
| Make every key | all pairs; type `NO CONTROLLER` | not with today's controller, which always makes its own keys |

Random bytes come from `crypto.getRandomValues` or from the operating system. In the companion, key files have mode `0600` in directories of mode `0700`. No key is in a log, an error text, the journal or a report, and no key leaves your computer except to the Echo over USB and to the folder of a second copy. The simple installation also saves the Wi-Fi profile and the access keys on the disk of the second backup, if you choose one. Keep both backups private. The session folder must not be inside a git work tree.

The Noise key for Home Assistant is shown once you ask for it on the last page, with a copy button. In every mode the release needs a signed list `approved` that names exactly the bytes to be written.

## Serial protocol `od1`

The flasher offers a root shell on `/dev/ttyGS0` (`0525:a4a7`). A line longer than 1024 characters is cut there, a pulled cable sends a hang-up to the foreground job, and no file transfer exists. `od1` solves these three things with a small script for the BusyBox shell, [`od1.sh`](../web-flasher/shared/od1.sh), which the host puts into the RAM of the flasher at each connection.

### Framing

Every host line has at most **512 bytes** including the line feed. Both engines check this before a byte is sent and refuse a longer line.

```
host    od1 NONCE SUM COMMAND ARGUMENTS
device  OD1 NONCE TYPE FIELDS
```

`NONCE` is new for each request, so an answer to an older request is ignored. `SUM` is the first 8 hex digits of the SHA-256 of the command with its arguments; a damaged line is refused with `E_LINE` and changes nothing. The last answer line is `OK …` or `ERR CODE …`. Everything else on the line, such as kernel messages, is ignored. The wait for a line with the answer also ends with `E_TIMEOUT` when 65536 other lines pass, or when more than 1 MiB arrives without an end of line, so that noise without a pause cannot hold the host.

Start: the host sends Ctrl-C and resets the terminal, writes the script in short `printf` lines, compares its SHA-256 and only then uses it.

| Command | Answer | Purpose |
|---|---|---|
| `hello` | `OK boot= mem= flash= attached= rolling= job=` | Boot id, free memory, hash of `opendot-flash`, state |
| `mtd` | `MTD …` lines, `OK` | Partition table from sysfs |
| `nand MTD OFFSET LENGTH` | `ECC OFFSET` lines, `OK SIZE SHA256` | Read one piece into RAM |
| `get FILE OFFSET LENGTH` | `DATA SIZE SHA256`, base64 lines, `OK` | Device to host, up to 1 MiB |
| `put FILE OFFSET LENGTH SHA256` | `READY`, then `OK SIZE` | Host to device, 256 KiB |
| `stat FILE [LENGTH]` | `OK SIZE SHA256` | Size, and hash of the first bytes |
| `rm FILE` | `OK` | Delete a RAM file |
| `flash ARGUMENTS` | `OK` | Start `opendot-flash` as a job |
| `poll` | `LOG LINE`, `OK STATE EXIT SIZE` | State of the job |
| `log`, `reap` | `OK …` | Full log as a file; clear the job |
| `presave`, `helper` | `OK SIZE SHA256 …` | Save `opendot/`; copy `reboot_arg` |
| `reboot` | `OK` | Restart, only when detached |

### Upload

After `READY` the terminal does not echo. The host sends base64 lines that start with `:` and ends with a line `.`. The Echo decodes into a part file, checks length and SHA-256, and only then appends it. `OFFSET` must equal the present size of the file, so nothing can be written twice or left out. After the last piece the whole file is hashed on the Echo and compared.

If the host sends nothing for about 25 seconds in the middle of a piece, the Echo gives up and reports a wrong size. The terminal itself measures this time (`stty min 0 time 255`), because the BusyBox of the flasher has no `timeout` command. An earlier `od1.sh` used `timeout`, so on the real flasher every upload would have failed. The simulator had hidden this; it now refuses `timeout` too.

A wrong hash or a silent line repeats the piece, up to 5 times. After a lost cable the host connects again, asks `stat` for the size and the hash of what is there, and goes on behind it if the hash fits; otherwise it starts the file again. Files are deleted on the Echo when their step ends.

### Jobs

`opendot-flash` runs in its own session through `setsid`, with a log and an exit code in files. A lost cable or a closed tab does not stop a write that has begun. After reconnecting, the host finds the job, waits for its end and judges the result. Only one job can exist. A write counts only with exit code 0 **and** the line `VERIFIED VOLUME BYTES bytes SHA256, upd_marker 0, corrupted 0` with exactly the expected values. `write-pair` must print that line for each copy and then `VERIFIED PAIR uboot_a SHA256 uboot_b SHA256, one build for both slots`; `verify-pair` prints only the last one.

A job has no known length, so neither host sets an end to it. An Echo that answers `running` for ever is polled for ever. The page shows the action as still running, with a bar without a value. Its label is the command, or the last line of the job's log once there is one. For a job that writes, and for a job found after a reconnect that has a log line, it also warns not to disconnect or cut the power. Every other action is refused, and the page has no cancel. Only the user ends the wait: close the tab in the direct mode, or press Ctrl-C twice at the companion. Neither stops a job on the Echo, and the next connection waits for it again. A job state other than `none`, `running`, `done` or `lost` is a damaged answer and is asked again.

After a power cut the flasher is gone. The host first checks which content the volume of the present step has, and repeats the write if it is not the new one.

### Codes

| From | Codes |
|---|---|
| Transfer and device | `E_LINE` damaged line, `E_ARGS`, `E_OFFSET` wrong position, `E_SIZE`, `E_HASH`, `E_SPACE` not enough RAM, `E_NOFILE`, `E_READ`, `E_TOOL` tool missing, `E_BUSY`, `E_NOJOB`, `E_TIMEOUT`, `E_LINK` link lost, `E_SHELL` no shell |
| Session | `E_STATE` not this step, `E_AGAIN` try the step again, `E_CONFIRM` confirmation missing, `E_SESSION`, `E_FILE`, `E_DISK`, `E_COPY` the second folder is missing or not of this session |
| Safety gates | `E_BACKUP`, `E_BASELINE` this unit cannot be rolled back, `E_UNCERTAIN` not certain which copy of a flash block is valid, or to which volume its data belongs, `E_PACKAGE`, `E_KEYS`, `E_REPORT`, `E_DEVICE` another unit or content, `E_DRYRUN`, `E_FLASHSTATE`, `E_STAMPED`, `E_BL2`, `E_COPY_B` ([refused](#echos-that-the-tool-refuses)) |
| Flashing | `E_FLASH` `opendot-flash` failed, `E_POWER` |
| Other links | `E_USB`, `E_SERIAL`, `E_FASTBOOT`, `E_WIFI`, `E_COMPANION`, `E_CODE` |

## Fastboot

Before `fastboot boot` the tool reads `product`, `opendot-build`, `opendot-el` and `max-download-size` and stops unless they are those of our U-Boot on `cannoli`. The flasher image is started only if its SHA-256 is in `plan.json`; there is no override. The tool sends no `flash`, `erase` or `oem` command, with one exception: `oem board:ab-dryrun`, which only computes the slot decision and prints it.

## Security of the companion

- **Address.** It listens on `127.0.0.1` only, on a free port or the one given with `--port`. There is no option for another address.
- **Token.** The page opens with a code of 256 random bits in the URL fragment, which browsers do not send. The page removes it from the address bar and exchanges it once, within 60 seconds, for a session token of 256 bits that stays in the memory of the page. A used or wrong code locks the exchange until you press Enter in the terminal for a new one. The code reaches the browser through `open.html`, a file with mode `0600` in a directory with mode `0700`, not through a command line that other users could read. The file is deleted after 60 seconds, or earlier when the companion ends.
- **Where the token goes.** In the `Authorization` header or in the first WebSocket message, compared in constant time. A request with a query string is refused. There are no cookies, and the token is never logged.
- **DNS rebinding.** Every request, also for static files, must carry exactly `Host: 127.0.0.1:PORT`.
- **Other web sites.** `Origin` must be exactly the own address when it is present, and it must be present on every `POST` and WebSocket. A foreign `Sec-Fetch-Site` is refused, except for opening the page itself, which the launcher does from a local file. No CORS header is ever sent.
- **Page.** `Content-Security-Policy` with `default-src 'self'` and `connect-src 'self' ws://127.0.0.1:PORT`, no frames, no inline code, trusted types; `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, `X-Frame-Options: DENY`, `Cross-Origin-Opener-Policy` and `Cross-Origin-Resource-Policy: same-origin`, `Cache-Control: no-store`.
- **One page at a time.** A second tab of the same browser is refused by a lock of the browser and says that the installation is open elsewhere. A page that authenticates in another way, for example in another browser with a fresh link, takes over; the first one says so. Every page gets an identifier of its own, and an upload must name the page that holds the session. An upload that still runs when another page takes over, or when its page goes away, is broken off and leaves nothing behind. The new page gets its first picture of the session only after that.

- **Closing the program.** The app takes a request to quit from the page that holds the session only, and refuses it while an action runs or waits.
- **Keys of the simple installation.** The login key, the host key and the key for Home Assistant are made on the computer and kept in the session folder with mode `0600`. The folder of a second copy receives them too. The program accepts only the host key that it made itself, and `ssh` reads no settings of yours.

A program that runs as you on the same computer is outside of this protection: it could use the USB device without us.

**No telemetry.** Neither mode sends anything about you or the Echo. The companion downloads the signed release from the releases of this repository; the page of the companion never connects to the internet. The build fails if the page contains an external address, and a hosted build may load only the files of its own release, from beside the page (`connect-src 'self'`). The session folder holds secrets and an image of your Echo: do not share it.

The simple installation does not use Bluetooth. In expert mode the Wi-Fi name and password go over the air in plain form, as the Improv standard defines it. The Echo accepts them only while its setup window is open and after a press on its action button. Both modes offer only a device whose Bluetooth name starts with `OpenDot`. Chrome asks you to choose it. The companion looks at all devices again twice a second for up to 60 seconds, because a name often arrives later than the service, shows the name it connected to and stops if it finds two. A name proves nothing about a device, so do this step at home, near the Echo.

## Tests

```sh
cd web-flasher
npm ci
npx tsc --noEmit
node scripts/check-config.mjs
npx vitest run --project unit
npx vitest run --project device
npx playwright test
npm run build

cd ../tools/opendot-flasher
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked

cargo build --locked --bins --example simulated_echo
cd ../../web-flasher
npx playwright install chromium firefox webkit
npx playwright test -c playwright.companion.config.ts companion.ts
npx playwright test -c playwright.companion.config.ts --workers=3 demo.ts
npx playwright test -c playwright.companion.config.ts --workers=3 guided.ts
```

The page must be built before the program, because the program carries it. The last three commands drive the companion's own page in three browsers. `guided.ts` clicks through the simple installation of `--demo` in both languages: the whole way with the way back, and each fault of the table above. With `OPENDOT_SHOTS_DIR` it leaves pictures of the screens it meets there, and `shots.spec.ts` of the main suite leaves one of every screen. `demo.ts` clicks through the program itself with `--demo`: the whole installation, the help page, a power cut in the U-Boot pair, copy B, the refused Echos, a dropped folder that cannot be read, a forced end and a page that is loaded again; `OPENDOT_FLASHER` names another build of it. In Chromium it also leaves pictures of every state, light, dark and 360 pixels wide, in the folder `OPENDOT_SHOTS`. The example `simulated_echo` is the real server and engine with the simulator in place of the USB devices; `OPENDOT_SIMULATED_ECHO` names another build of it. WebKit reports a blocked inline style for every `<select>` a page creates under `style-src 'self'`, also for a bare one. The element looks the same with and without the policy, so the policy stays strict. In WebKit the test accepts exactly this report, and one console message for each. Playwright 1.64 also sometimes never returns from choosing a folder in WebKit (16 of 2000 calls on a bare page), although the page already has the files. There the test stops waiting for that call after 10 s, and the page must still say that the files were read.

In CI, [web-flasher.yml](../.github/workflows/web-flasher.yml) runs the tests of the page, the Rust test files and the browser test files of the companion in parallel parts. [`companion-parts.json`](../web-flasher/companion-parts.json) is the only list of the parts; the jobs, `playwright.companion.config.ts` and the check read it. A new test file must join one part there. `python3 -IB web-flasher/scripts/check-parts.py` compares the list with the Rust test targets of `cargo metadata`, with every script in `e2e/` and with the Vitest projects. The `.spec.ts` files in `e2e/` belong under `page`, where each part also names the browsers it installs; the other scripts belong under `browser`, `by_hand` or `helpers`. Every file with Vitest tests must be a `.test.ts` in the folder of a project that is listed under `vitest`. `node scripts/check-config.mjs` loads the configuration of Vitest and of Playwright outside both of them. It fails when the projects differ from the list, when a project or Playwright does not take its whole folder, and at every option it does not know. The check fails when a file is not listed or listed more than once, when a listed file does not exist and when a part is empty. A file without tests goes under `helpers` and may load only named things other than `test` from Playwright. The files under `by_hand` do not run in CI; each needs a reason, and the check prints them. The unit tests, the documentation tests and the examples of the companion need no entry, because `companion-lint` runs or builds them all.

Both engines must understand the same session folder. The first command leaves one that the TypeScript engine made, the others open it with the Rust engine, once with a single U-Boot file and once with a pair:

```sh
cd web-flasher
OPENDOT_EXPORT=DIR npx vitest run --project device test/device/install.test.ts test/device/pair.test.ts
cd ../tools/opendot-flasher
OPENDOT_TS_SESSION=DIR/session OPENDOT_TS_PLAN=DIR/plan.json cargo test --locked --test core_interop -- --ignored
OPENDOT_TS_SESSION=DIR/pair/session OPENDOT_TS_PLAN=DIR/pair/plan.json cargo test --locked --test core_interop -- --ignored
```

`testkit/device.py` simulates the Echo: NAND with a real UBI layout, the serial line, reports of a start, and faults such as flipped bits, a lost link and a power cut in the middle of a write. It runs the real `od1.sh` with BusyBox. Input for the shell waits until its prompt has appeared: BusyBox ash prints its banner first, and a Ctrl-C between the two ends it. The simulator reports a shell that ends as a lost link, while the flasher on the Echo starts a new one on the same USB connection. `OPENDOT_BUSYBOX` names the binary, and on Linux `unshare -rm` must work for the browser tests. macOS has no BusyBox: there `od1.sh` runs with `/bin/sh` and the tools of the system, and the few that differ get a stand-in, so a run on Linux stays the reference. Its shell runs there without job control (`+m`), because `dash` on macOS now and then drops a command under load with "Cannot set tty process group". The test of a large backup measures the peak memory of the process on Linux; elsewhere it counts the allocations and allows more time. In place of `unshare`, the test build of the page there names a folder of the simulator as the root of the Echo. If Firefox ends with "Could not find profile folder" on macOS, set `CFFIXED_USER_HOME` to an empty folder that holds `Library/Application Support`. Run only one of the simulator suites at a time in one checkout. The page tests use the ports 4173 and 4174; `OPENDOT_TEST_PORT` names another first port.

`shared/echo-commands.json` lists what a shell on the installer system can start: the names in its `PATH` and the applets of its BusyBox, read from a built image on 1 January 2027. The simulator offers nothing else, so a client that types a command the real system does not have fails in the suites. `check_fit.py` looks for every name of the list in a finished image. The list holds names only: options and the behaviour of a command have to be tried in the real system.

`testkit/usb-echo.ts` joins these parts to one simulated Echo on USB, with a memory that lasts over starts. After `plug()` it shows the window of BL2, then our RAM loader, then the installer system; without an answer in the window it starts from the flash, as the original system without any USB device or as the installed OpenDot with its console. `unplug()` cuts the power in any stage, `seen()` lists what happened. `testkit/bus-serial.ts` puts a Web Serial as Chrome has it in front of it, in Node or, through `plugged(page)` in `e2e/usb.ts`, in a real page. `testRelease()` in `testkit/usb-release.ts` gives the signed release and the plan that fit this Echo; the page tests find a page built with them at `/echo/index.html`, with the files of the release beside it in `release/`.

`python3 testkit/device.py fixtures DIR` writes the U-Boot files that both suites judge: good ones, true and false pairs, and one file for each reason to refuse. With the kit's directory as a second argument it adds the fixtures of the kit itself, so that both engines are held to the same files as `check_uboot.py`.

With `OPENDOT_KIT_DIR` set to the directory `tools/usb-flasher` of the flasher kit, the same suites use its real `opendot-flash.sh` and compare the slot records with `make_record.py`. Without it those comparisons are skipped, and golden bytes from `bootctl/src/record.rs` are used alone.

## Tie to the flasher kit

`plan.json` pins SHA-256 values of the kit: `flasherFits`, `flashTools` and `rebootTools`. The FIT and the second value of `flashTools` belong to the kit of `88c24c19`, built with the kernel of `6d320f7` as [usb-flasher-kit.md](usb-flasher-kit.md) describes. The first value of `flashTools` is the script of this tree with `access check`; no FIT here holds it yet. With the older script the simple installation stops before its first write, so a release needs a new kit build, and then the older values go. A unit test fails if `opendot-flash.sh` changes without its new value here; the value of the FIT needs a kit build. A new kit build needs its new values there, in one commit with a run of all suites with `OPENDOT_KIT_DIR`; until then the tool refuses the new flasher.

This is what the tool uses of that kit beyond plain writes and reads:

| Command | How it is used |
|---|---|
| `attach UNIT_SHA256` | with the hash of `idme_nand` from the backup of this session, at every new connection; without a match nothing can be written |
| `access check` | in the simple installation, before the first write |
| `baseline FILE` | before the settings are saved, and before the last step of a rollback |
| `provision STAGE BACKUP_TAR` | its line about the first backup is compared with the session |
| `write-pair`, `verify-pair` | for a release with a stamped pair, always with both files and both hashes; a repeated `write-pair` skips a copy that already holds its file |
| `rollback begin` | its answer says which U-Boot copy comes first |
| `rollback userdata FILE SHA256` | with the first backup that the Echo holds |

The commands `block` and `bench` of the kit are for the checks at the bench before U-Boot updates over Wi-Fi are switched on. They write raw blocks, also of `misc`, or break a copy on purpose. This tool does not offer them and never sends them.
