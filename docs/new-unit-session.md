# The USB session on a new unit

The [plan](non-usb-update-plan.md#36-option-b-one-usb-session) and the [session procedures](usb-session-procedures.md) were written for the former bench unit, which already ran OpenDot. This page replaces the parts that do not fit an Echo that comes from the factory and has never been opened. Everything it does not name stays as in those two pages. The one-page order for the day is [first-flash.md](first-flash.md).

**Status:** the commands ran on synthetic NAND in QEMU, never on an Echo. Nobody has looked at a new unit with these tools. This page is not an approval.

**Not covered here:** where the missing RAM U-Boot image comes from ([state](usb-session-procedures.md#the-ram-u-boot-image-is-missing)), and any way into the factory system. The image is lost and has no backup, so **the documented USB path cannot start today**. Every step below starts from a RAM flasher that already runs.

## What is different

| The old plan has | A new unit | So |
|---|---|---|
| a fingerprint read over SSH before soldering | no SSH, no earlier value | only one Echo is on the bench. The fingerprint comes from its own dump, and `attach` is pinned to it from then on |
| known hashes of loaders, slots and the number of bad blocks | another firmware version is possible | [`identify`](#1-identify-the-unit) compares what must be the same with the unit that OpenDot was tested on. Any difference is a stop |
| `userdata/techo5-linux` with Wi-Fi, login and host key | does not exist | made on the computer with `make_access.py`, written with `opendot-flash access` |
| slot A with a working OpenDot while B is tried | the factory system in both slots, behind a loader that does not know OpenDot's records | both slots and the loaders are written before the first start. **Until both slots have started, USB is the only way back** |
| the trial of B with a return after 900 s | needs the OpenDot loader | the first start is a normal start of B. The trial comes after it, with slot A |
| records with sequence 8, 9, 10 and 1000 | `cache` has no OpenDot record | sequence 1 and 2, both only with v1.0 |
| `rollback begin`, which reads a record | no record | `opendot-flash rollback factory` with the saved volumes of this unit |
| `bench save` for the loaders | not used here | `transfer.py save` saves the loaders too. A unit whose BL2 record is not marked successful, for which `bench save` refuses, already stops at `identify` |

## Before the unit is opened

- **Do not set it up.** No Wi-Fi, no Alexa app, no account. A unit that has been online may have updated itself, and a newer firmware can carry a higher `anti-rollback-version`, which no loader of OpenDot has. A unit that has never been online also has no credentials in its dump.
- **A start of the factory system changes the NAND.** It may format `userdata`, write `misc` or mark a slot. Before the dump that is harmless as long as `identify` passes afterwards, but the dump counts only while no such start has come after it. If the Echo starts from its NAND after the dump, also through a missed window of BL2, the rule for an [unplanned start](#an-unplanned-start-from-the-nand) applies.
- **Approval.** The session removes Fire OS from both slots of a unit that has no other system. `CLAUDE.md` asks for Jakub's approval of exactly this, for this unit, in the thread that runs the session.

## Files made in advance

On the computer of the session, outside every repository, besides the files of the [signing ceremony](signing-ceremony.md#8-what-leaves-the-signing-computer) and the flasher kit:

```sh
umask 077
S=~/opendot-session
mkdir -p "$S"
ssh-keygen -t ed25519 -f "$S/login"
python3 tools/usb-flasher/make_access.py "$S/login.pub" "$S/unit"
```

`make_access.py` asks for the name and the password of the Wi-Fi network. It writes `unit/access/` for the Echo and the public host key `unit/host.pub`. The network must offer WPA2 on 2.4 or 5 GHz. The password itself is not stored, only the key derived from it, which opens the same network. On macOS set `OPENSSL` to an OpenSSL 3, because the one of the system may not know Ed25519.

Then enrol the unit as in [OTA keys](ota-keys.md#first-enrolment), with `unit/host.pub` as `HOSTKEY_FILE`. The pin for SSH comes from the same file, never from the network:

```sh
printf 'opendot-new %s\n' "$(cat "$S/unit/host.pub")" > "$S/known_hosts"
```

The records, from the SquashFS of the approved package:

```sh
R=tools/usb-flasher/make_record.py
SYSTEM=approved-1/builds/1.0/system-cannoli-base.sqfs
python3 $R --seq 1 --active b --system-b $SYSTEM "$S/b-only"
python3 $R --seq 2 --active b --system-a $SYSTEM --system-b $SYSTEM "$S/both"
```

**Both slots get the same build.** The approval list refuses two versions with the same FIT, and one entry covers both slots. Which slot runs is in `/chosen/opendot,slot`. The later builds C, D and F of the [plan](non-usb-update-plan.md#session-checklist) are needed only for the update tests before sealing.

## 1. Identify the unit

After [step 1](usb-session-procedures.md#step-1-start-the-ram-flasher), two starts from cold, take the raw dump in the second start, before UBI is attached. Then, on the computer:

```sh
python3 $T dump "$S/dump"
python3 $C identify "$S/dump"
python3 $C fingerprint "$S/dump"
```

`identify` reads only the files. It must end with `PASS: 0 failures`. It checks:

| Check | Reason for the stop |
|---|---|
| eight partitions with the known names and sizes | the kernel of the flasher and of the release has this layout built in |
| four equal copies of BL2, of the known build | everything known about BL2 comes from that build: the format of the loader, the record in `misc`, which copy it starts |
| a volume table with the 17 known volumes, two equal copies, no `upd_marker` | the tools write by these names and sizes |
| `tee1` = `tee2`, `scp_a` = `scp_b`, `mcupm_a` = `mcupm_b`, of the known versions | OpenDot never ran on others, and no tool can write them |
| `anti-rollback-version` is 2, and nothing else, in both `uboot_*` and both `tee*` | with a higher one BL2 may refuse OpenDot's loader, which has 2. With a lower one the start of OpenDot's loader may burn the eFuse up to 2, a one-way step that needs its own approval |
| `misc` has a record, and the loader that BL2 starts first is marked successful | only then does BL2 leave its counters alone. Otherwise every start uses up one of a few tries and is noted in `reserve_*`. OpenDot v1.0 never marks a loader, so even a good unit could run out of tries, and the way back does not restore `reserve_*` |

**A failure is a stop, not a warning.** The tools have written nothing, but if the loader is not marked successful, each start from the NAND so far may have used a try and written `reserve_*`. So do not connect the power again until this is decided. Close the unit or leave it as it is, keep the dump, and take the output to Jakub and the risk review. An unknown version is not known to be bad, but it is not tested either.

The line `misc: BL2 starts loader a` or `b` names the first loader. Note it: step 5 depends on it. `uboot_a` is the usual one. **With `b` stop as well** and take it to Jakub and the risk review: no unit has been seen that starts from `uboot_b`.

Note the fingerprint. It identifies the unit: never commit or post it.

The second reading of gate A4: `dump` reads every partition twice and compares. In addition the volumes of the next step are compared with the dump.

### An unplanned start from the NAND

Any start of the unit from its NAND that no step here asks for counts: a missed window of BL2, a power cut with the loader not armed, a cable that was moved. The factory system or its loader may then have changed `misc`, `userdata`, `cache` or a slot. If the mark that `identify` checked is gone, BL2 uses up tries and writes `reserve_*`, which no tool of the session restores.

**Before the first dump** nothing is lost: make the dump and go on with step 1. **After it**, until the first start of step 6 and also during the way back:

1. Stop, and remove the power.
2. Start the flasher and take a raw dump into a new folder **before** `attach`.
3. Run `identify` on it. The line `misc:` must name the same first loader as before, marked successful. Allowed are only these failures, and only if a write was interrupted:
   - `volume table:` with `upd_marker 1` for the volume that was being written, or for `boot_a` or `boot_b` if the system of the same slot was being written, because that command empties the FIT first. Nothing else in that line;
   - for `uboot_a` or `uboot_b`, if that was the volume, its own line `anti-rollback-version not readable`.
4. **Anything else is a stop:** another failure, another first loader, `REFUSED`, no `misc:` line, or a dump that is not stable. Write nothing more, leave the power off, and take the output to Jakub and the risk review, also when the unit is half written. After a real power cut an unstable dump or `cannot be read soundly` may be only the page that was being written; the saved files and the way back are not lost by this stop.
5. Then go on, depending on how far the session was. `/run` is empty after a start of the flasher, so send the files again first.

| Where the session was | How it goes on |
|---|---|
| nothing written yet | from step 1 with the new dump, and with new saved volumes |
| `access` or `provision` had begun | keep the first dump and the first saved volumes, which are the way back. Give both commands again from the first: they check what is there and write what is missing. If `access` refuses the folder it finds, stop: `access undo` refuses it too |
| practice of step 4 | the same, then step 4 again from its beginning |
| step 5 | the same, then `opendot-flash status` and `opendot-flash verify` for every system and FIT that was already written. The record must be the last one that was written. If one differs, go the way back. **Exception:** if `write cache` was the interrupted command, `no valid record` is expected, because the command empties `cache` first: repeat it. If `status` already shows the new record in both copies, that write is complete: go on with the next command. If all agree, repeat **the command that was interrupted** and go on from there. Do not begin step 5 again: once the first record is written, the tool refuses to write slot B |
| way back | `attach` and `rollback factory` again, as after any power cut |

After the first start of step 6 the unit runs OpenDot, and its starts are no longer unplanned in this sense. Before a way back from there make the dump before `attach` and run `identify` all the same: if its `misc:` line does not name the first loader as marked successful, stop as in point 4.

## 2. Save the volumes

```sh
opendot-flash attach UNIT_SHA256
opendot-flash status
```

Required: `ro_mode 0`, `upd_marker 0 corrupted 0` for all 17 volumes, and `cache:` with `no valid record`. Note the number of bad blocks. A record there means that this is not a new unit: stop.

```sh
python3 $T save "$S/volumes"
python3 $C volumes "$S/dump" "$S/volumes"
(cd "$S/dump" && sha256sum -c SHA256SUMS)
(cd "$S/volumes" && sha256sum -c SHA256SUMS)
```

All seven volumes must be `SAME`: `boot_*`, `system_*`, `uboot_*` and `cache`. Copy the whole folder to an encrypted second disk and check it there. **Go on only when both copies have been checked: these files are the only way back to the factory system.**

Then let the tool check that it would accept them, before anything is written. Send `SHA256SUMS`, `uboot_a.bin` and `uboot_b.bin` of the save into one folder with `transfer.py put`:

```sh
opendot-flash rollback factory /run/kit/back/SHA256SUMS SUMS_SHA256
```

It must print `factory rollback order`. It has then checked the unit and both factory loaders, and has written nothing to the NAND. **`REFUSED` is a stop:** without this command there is no way back. Afterwards leave the flasher and start it again from power off, which ends the rollback, and attach once more. Do not let the unit start from its NAND in between.

## 3. Files of the unit

Send the two folders with `transfer.py put`, then on the Echo:

```sh
opendot-flash access /run/kit/access
opendot-flash provision /run/kit/stage /run/backup.tar
```

- `access` writes `userdata/techo5-linux/`. Stage 1 of OpenDot needs a Wi-Fi profile and a login key there, otherwise it does not start the system. The command refuses if the folder already exists with other contents.
- **`userdata` cannot be mounted:** stop. A unit that has never started may not have formatted it, and the flasher never does that. Options for Jakub: a single start of the factory system without any setup and without a network, and then a new dump from the beginning; or a reviewed change of the tool.
- `provision` works [as in the plan](non-usb-update-plan.md#session-checklist). The first backup is empty, because there was no `opendot/`. Fetch it and note its SHA-256 all the same.
- `satellite.args` names no speaker.

## 4. Practise the way back

Gate B2, while the factory loader and slot A are untouched. **Do not leave the practice half done:** after an interruption finish the restore of `system_b` and `boot_b` before anything else, also before a break. Only the rule for an [unplanned start](#an-unplanned-start-from-the-nand) comes first.

1. Write `system_b` and `boot_b` of v1.0 as in the next step.
2. `opendot-flash rollback factory /run/kit/back/SHA256SUMS SUMS_SHA256`, then its first two steps, `system_b` and `boot_b`, with the saved files. Both must print `writing` and `VERIFIED` with the full size of the volume.
3. Leave the flasher, remove the power for 10 s and start the flasher again. This ends the rollback that has begun.

The old plan starts the unit after this. **Here it is not started:** that start would run the factory system, change the NAND and show only that slot A, which was not touched, still works. What is shown is that the saved files can be written and read back.

## 5. Write both slots and the loaders

All in **one start of the flasher**, in this order. The names in capitals are the SHA-256 values from the approved package, from `make_record.py` and from the packed pair.

```sh
opendot-flash attach UNIT_SHA256
opendot-flash write system_b /run/kit/system.sqfs SYSTEM_SHA256
opendot-flash write boot_b /run/kit/fit.itb FIT_SHA256
opendot-flash write cache /run/kit/b-only B_ONLY_SHA256
opendot-flash write system_a /run/kit/system.sqfs SYSTEM_SHA256
opendot-flash write boot_a /run/kit/fit.itb FIT_SHA256
opendot-flash write cache /run/kit/both BOTH_SHA256
```

Then read both slots back once more with `opendot-flash verify`, and look at both copies of the record with `opendot-flash status`: sequence 2, active b, both bootable.

**The dry run.** Leave the flasher and start the RAM build of the loader as in step 8 of the plan. `oem board:ab-dryrun` must give slot B and `fit=ok`. **Anything else is a stop: do not write the loaders.** The factory loaders are still in place, so go the [way back](#way-back-to-the-factory-state). The RAM build carries no key, so this checks the hashes and not the signature. The signature was checked [before the session](signing-ceremony.md#7-build-and-pack-the-loader), against the loader that is written next: without that result do not go on. Start the flasher once more from power off. This also proves the USB path again directly before the loaders are written.

```sh
opendot-flash attach UNIT_SHA256
opendot-flash write-pair /run/kit/uboot_a.fit UBOOT_A_SHA256 /run/kit/uboot_b.fit UBOOT_B_SHA256
```

### What a power cut does here

| Cut while writing | The unit after a start from NAND | What to do |
|---|---|---|
| slot B, or the first record | the factory loader starts what its own record in `misc` names. That can be the damaged slot | start the flasher and repeat the command |
| slot A, or the second record | the factory loader meets OpenDot slots. Not tested, assume that it does not start | the same |
| `uboot_a` | assume that nothing starts. By the static analysis BL2 starts `uboot_a`, which is marked successful, again and again and does not fall back to `uboot_b` ([what BL2 does](uboot-wifi-ota.md#what-bl2-does)). Not shown on hardware | the same, `write-pair` begins again |
| `uboot_b` | `uboot_a` is complete, OpenDot may start | the same, before anything else |

In all four cases the flasher over USB is the repair. That is why the session must not begin with a USB path that works only sometimes. After a cut do not let the unit start from its NAND to see what happens: arm the loader for BL2 first. If it has started all the same, the rule for an [unplanned start](#an-unplanned-start-from-the-nand) applies.

## 6. The first starts

1. Leave the flasher, remove the power for 10 s, start cold with no loader armed. The unit must start slot B, reason `normal`, not a trial. This is also the first start on hardware of a loader that checks signatures. **Slot A or another reason is a stop:** the records were not read as written. Start the flasher, take a dump before `attach`, check its [`misc:` line](#an-unplanned-start-from-the-nand), and go the way back or ask Jakub.
2. Log in with the pin made in advance:

   ```sh
   ssh -i "$S/login" -o UserKnownHostsFile="$S/known_hosts" -o HostKeyAlias=opendot-new -o StrictHostKeyChecking=yes root@ECHO
   ```

   Another host key means another device: stop.
3. Check slot, sequence 2, kernel, build id, the `opendot,fit-sha256` of the FIT, the guard text, Wi-Fi, API, microphones, and that nothing opened the speaker.
4. If the unit cannot be reached within 10 minutes: remove the power for 10 s and start cold once more. No third start: one possible reason is that BL2 refuses the new loaders ([the largest open risk](first-flash.md#the-largest-open-risk)), and more starts repair nothing. If the second start fails too, start the flasher, take a dump **before** `attach`, check its [`misc:` line](#an-unplanned-start-from-the-nand), and go the [way back](#way-back-to-the-factory-state). Do not try other containers in this session.
5. Two more cold starts of slot B.
6. `/usr/sbin/opendot-ota-restart try-a`. Make the same checks in slot A, let the trial end, and see that the unit comes back in slot B. A cold start after it must give slot B too. **If the trial does not start slot A, or the unit does not come back in slot B, stop.** The unit then has one working slot, not two: it still has no way back but USB. Keep the logs, do not repeat the trial, and take it to Jakub and the risk review.

Only when all of this has passed have both slots started, and the unit has its first fallback without USB. **Keep USB connected.** [Checks 0 to 7](usb-session-procedures.md#checks-0-to-6), the updates over Wi-Fi and gates C to E come after that and decide about sealing.

For the comparisons of raw dumps in those checks use the names in this session: the backup is `$S/dump`, and the option `--flashed uboot_a,uboot_b,table` stands for the writes of step 5.

## Way back to the factory state

It is made to work from any point of the session, as long as the RAM flasher starts. **It has been shown only on the synthetic NAND of the [lab](usb-flasher-kit.md#the-dry-run)**, with power cuts in `system_a`, `uboot_b`, `uboot_a` and `access undo`, but not in `cache` or `userdata`. On a real Echo only the restores of the stock `boot_a`, `boot_b` and `cache` have been done ([Drill B and T10](mainline-uboot.md)), by hand and not with this command; no Echo has got back `uboot_*`, `system_*` or a whole factory state.

```sh
opendot-flash attach UNIT_SHA256
opendot-flash rollback factory /run/kit/back/SHA256SUMS SUMS_SHA256
```

`uboot_a.bin` and `uboot_b.bin` must lie beside the list. Then the command names each volume and its order: `system_b`, `boot_b`, `system_a`, `boot_a`, `cache`, `uboot_b`, `uboot_a`, `userdata`. If only `uboot_b` holds a sound loader, `uboot_a` comes before it: follow the order that the command prints. The loaders come last: until then OpenDot's loader is the one that BL2 finds. Send each saved file and give `opendot-flash rollback NAME FILE SHA256`. After a power cut begin again with the first line.

**Before the first `provision`** there is no backup of `userdata/opendot`, so the rollback cannot do its last step, `userdata`, and `access undo` is refused while a rollback is in progress. When `uboot_*` are done, leave the flasher, start it again from power off, `attach`, and go on with `access undo`. If the first `provision` was interrupted while it made its backup, `access undo` refuses. Then give `provision` once more, fetch its backup, and begin the way back again with `userdata` as its last step.

After `userdata`:

```sh
opendot-flash access undo /run/kit/access
```

Then all seven volumes are as saved, `opendot/` and `techo5-linux/` are gone, and a cold start should give the factory system; no Echo has shown this yet. **This returns the contents, not each block of the NAND**: places, erase counters and the volume table differ from the dump. `tee*`, `scp_*`, `mcupm_*`, `idme_nand`, `persist`, `misc` and BL2 are never written by the tools of this session, so they need no way back, and there is no tool for them. For `misc` and `reserve_*` this holds only because `identify` has found the first loader marked successful: BL2 then does not count its starts.
