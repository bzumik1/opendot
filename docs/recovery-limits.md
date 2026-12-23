# Project status and recovery limits

**There is no supported installation for an Echo.** This guide describes the evidence available on 21 December 2026. A successful build, a signed test image or a passing simulator run does not qualify a device for migration. The [production checklist](https://github.com/bzumik1/opendot/issues/21) remains open.

## Current bench access

On 19 December 2026 the owner disconnected the USB wiring. The [subsequent read-only check](https://github.com/bzumik1/opendot/issues/1#issuecomment-7874071366) authenticated the bench over Wi-Fi using its previously pinned SSH host key. It reported kernel `6.12.120-echo64` and slot A. That observation does not establish a working slot B, a persistent SSH key across future boots, a working rollback or a repair path. The bench still has no USB recovery path. The owner no longer has `echo1`. Its historical results do not provide a fallback for the bench.

On 20 December the [read-only preflight](https://github.com/bzumik1/opendot/issues/1#issuecomment-7886225560) found the bench through the local resolver after the saved DHCP address became stale. The pinned host reported Linux `6.12.120-echo64`, normal slot A, trial 0, failures 0 and handoff sequence 7. Both boot FITs matched the archived image. UBI reported read-only mode. The running kernel reported MAX98396 revision 0x41 and TLV320ADC5140. The I²C device list also showed LP5036. All 12 PCM substreams were closed. The check did not run the new amplifier patches on hardware.

A [passive storage check](https://github.com/bzumik1/opendot/issues/1#issuecomment-7888849449) on the same day found both boot and both system volumes with `corrupted=0` and `upd_marker=0`. MTD 7 reported two corrected bits, zero ECC failures and zero bad blocks. UBI reported zero bad physical eraseblocks, 40 reserved for bad blocks and a maximum erase counter of four. These are sysfs observations. They neither verify the contents of the volumes nor read the bootable flags in the A/B records.

For an approved read-only check, use a single address from a trusted DHCP record or the literal hostname `opendot` in place of `$BENCH_IPV4` below. The helper resolves that one name to a single distinct RFC 1918 IPv4 address. It passes the numeric result to SSH with the same mandatory host pin. Multiple distinct answers, resolution failure and public addresses stop the name lookup before SSH. All modes use the existing per-unit files kept outside the repository.

```sh
python3 -I -B tools/bench-status.py "$BENCH_IPV4" "$BENCH_KNOWN_HOSTS" "$BENCH_IDENTITY"
```

The pin file must contain one entry of the form `opendot-bench ssh-ed25519 PUBLIC_KEY`. The client uses the supplied identity file without an agent, ignores SSH configuration and other host databases, and never saves a new host key. A timeout or mismatch is a reason to stop and check the address and provisioning records independently. Never replace the pin with an unverified key from the network. The check reads kernel release, uptime and the boot handoff. The sequence and failure count describe the handoff, which can differ from the current record. No reachability marker is set. The command does not acquire a lock, confirm a trial, or authorize a write.

On a normal boot, inspect the committed slot and the bootable flags in a separate read-only session.

```sh
python3 -I -B tools/bench-status.py --records "$BENCH_IPV4" "$BENCH_KNOWN_HOSTS" "$BENCH_IDENTITY"
```

This checks UBI on MTD 7, either read-only or, on a system with the [write guard](buildroot.md#writes-to-nand), writable with a guard text that leaves out the running slot, and the name, type, geometry and update and corruption flags of `cache` before and after the reads. The remote command requests only the first 64 bytes of LEB 0 and LEB 1 at offsets 0 and 258048. It requires identical records, a valid CRC and header, known flags, a bootable active slot and a failure threshold in the range 1 to 7. The slot and sequence must agree with the normal boot handoff. A split pair or a change since boot stops the check without trying to choose a winner. No raw record is printed. The flags describe boot policy and do not establish that either system image will load.

On 20 December 2026 the [bench record check](https://github.com/bzumik1/opendot/issues/1#issuecomment-7888974989) found two matching records at sequence 7. Both slots were marked bootable, with A committed, automatic fallback enabled and `max_fail=3`. The current boot handoff agreed. No trial or restart was requested.

On 20 December 2026 a [read-only system image comparison](https://github.com/bzumik1/opendot/issues/1#issuecomment-7890356966) matched both installed SquashFS images to the archived CI builds below. The running kernel reported `6.12.120-echo64`, normal slot A, trial 0, failures 0 and sequence 7. Both archives matched the SHA-256 digests published by GitHub Actions. Each extracted image matched its own SHA256SUMS entry.

| Slot | Build | Actions artifact | SHA-256 of the first 6,512,640 bytes |
|---|---|---|---|
| A | #14, `1d9ab18` | `17233477141` | `f6374f5967cae6e84b1009fcdd00231a603bd91a9f85dc4f08e3c6ad0c0b6a3d` |
| B | #20, `92667e0` | `17266511983` | `a1982ab67e4f6015ad0e6727aeb0ca2f57986ac323fa991f84df153f27ddcffa` |

```sh
python3 -I -B tools/bench-status.py --systems "$BENCH_IPV4" "$BENCH_KNOWN_HOSTS" "$BENCH_IDENTITY"
```

Use this only for the recorded bench layout. It reads each image once and hashes it on the device. Before and after reading, the shell requires the same UBI state as `--records`, zero ECC failures, and two dynamic volumes with the expected names, device nodes, geometry and clear update and corruption flags. The client requires the recorded boot handoff and exactly two matching digests in slot order within 120 seconds. No system files are copied over SSH. This checks the image bytes reported by the running kernel, excluding volume padding. It cannot prove a successful start, network access on B, release signature enforcement or automatic fallback. Avoid repeated checks on NAND.

The [bootloader check on 20 December](https://github.com/bzumik1/opendot/issues/1#issuecomment-7890418916) matched both complete U-Boot volumes to the [18 December readback](https://github.com/bzumik1/opendot/issues/1#issuecomment-7848125051). Each volume contains 1,032,192 bytes including padding, with SHA-256 `0386851fb455cfcaedf6e580db93981c9fe095ceb0c0fd818071e7fb5e675cd9`. This is the development U-Boot v2026.10 recorded in [the boot log](mainline-uboot.md). It does not establish that BL2 will select the backup loader, that production keys are enforced, or that updating either loader is safe.

```sh
python3 -I -B tools/bench-status.py --bootloaders "$BENCH_IPV4" "$BENCH_KNOWN_HOSTS" "$BENCH_IDENTITY"
```

The two loader digests are intentionally identical. To distinguish the copies, both image checks now compare the device number in each volume's sysfs entry and the character device listing against the UBI major and expected minor before and after the reads. The first loader preflight stopped before reading images because the installed BusyBox lacked `stat`. The successful check used `busybox ls -ln`. It read only volumes 0 and 1, each four logical eraseblocks. The earlier system comparison preceded this device-number check. Neither command changes the slot record, requests a restart or repairs a volume.

For the [Session A](audio.md#preconditions-for-session-a) preflight only, use the same pinned bench connection with the following option.

```sh
python3 -I -B tools/bench-status.py --audio-preflight "$BENCH_IPV4" "$BENCH_KNOWN_HOSTS" "$BENCH_IDENTITY"
```

This checks the expected kernel and boot handoff and reads 5,697,536 bytes each from `ubi0_7` and `ubi0_8` in one SSH session with a 120-second deadline. Before and after the reads it requires read-only UBI on MTD 7, names `boot_a` and `boot_b`, and clear corruption and update flags. The client checks each FIT's magic, declared size and SHA-256 against the archived PR #22 image (`0279cfc3b1eeff623a1448629381beaddf92ee042163285d3184cc3ec9799e0f`). It prints `boot_a=match boot_b=match` only if both match and SSH exits successfully. Stop on any failure.

The check trusts the running Linux system. It excludes volume padding, the two distinct system images and the live boot records. A match cannot establish successful boot, rollback or USB recovery.

A failure before Wi-Fi, a broken SSH key or two unusable slots can leave the unit unreachable. Do not rely on the historical flasher procedure, USB console or UART. Do not change boot metadata, loaders, untrialled images, Wi-Fi or SSH settings on the strength of the old bench results. A procedure that depends on USB requires renewed and tested physical recovery or a separately reviewed way back without USB.

### Optional recovery baseline

Reserve the bench externally before running this check. The command takes no lock.

```sh
python3 -I -B tools/bench-status.py --recovery-baseline "$BENCH_IPV4" "$BENCH_KNOWN_HOSTS" "$BENCH_IDENTITY"
```

The only success output is `recovery_baseline=pass`. One pinned SSH session checks kernel `6.12.120-echo64`, uptime strictly above 600 seconds and a normal slot A handoff at sequence 7 with zero trial and failure counts. It requires the same boot ID at both ends. Before and after inspecting the kernel log it checks read-only UBI on MTD 7, zero ECC failures and all 17 [recorded volume names](mainline-uboot.md) at their expected indices with clear update and corruption flags.

The device must find exactly one timestamped stage1 copy message for the Dropbear Ed25519 host key in the retained log, as emitted by `d89e3c4`. Missing, malformed or conflicting evidence means stop. The log and boot ID stay on the device. This mode reads no UBI volume contents, keys, credentials or user files on the device, opens no audio or button devices and makes no changes.

The message records a past copy. It cannot prove key continuity or predict recovery. This check never reboots the device or starts recovery. Any future reboot or recovery attempt requires separate owner consent and an external bench reservation. After boot, verify SSH with the existing pin and stop on a mismatch.

On 21 December 2026 the [single pinned check](https://github.com/bzumik1/opendot/issues/1#issuecomment-7918872858) passed on the running bench. The kernel reported normal A at sequence 7, no trial or failures, read-only UBI with all 17 volumes passing the flag checks and zero reported ECC failures. The retained stage1 copy message matched. No reboot took place. Repeat the check under a new reservation and permission if a later rehearsal needs a current baseline.

### After the write guard

Every check above was written for, and ran on, a system that kept the whole NAND read-only. On a system built with the kernel's [write guard](buildroot.md#writes-to-nand) `ro_mode` is 0. There `--records`, `--systems` and `--bootloaders` also accept a writable UBI, when `/sys/class/ubi/opendot_guard` reads `cache` or `cache` with both volumes of the slot that is not running. This has run only against test files. `--audio-preflight` and `--recovery-baseline` describe one recorded read-only installation and still refuse. The [Cannoli observer](bootctl.md#optional-read-only-cannoli-observer) refuses as well, because it accepts only a read-only MTD 7. On an updatable system the signed statements of the [control service](ota-device.md) replace it.

The guard also changes what a fault can do:

- User space can change only the contents of the two records in `cache` and, after a committed boot, of the inactive slot. The running slot, both U-Boot copies, the secure-world volumes, `misc`, `userdata` and the raw partitions stay out of reach of a wrong command. An image built with [`OPENDOT_WRITABLE_DATA=1`](writable-userdata.md) is the exception: after a committed boot, programs can change files in `userdata`, which TECHO5 and Fire OS need too, and root can erase the unmounted volume so that UBIFS formats it again ([a volume that does not mount](writable-userdata.md#a-volume-that-does-not-mount)). The volume itself still cannot be truncated or removed.
- An interrupted update leaves the inactive slot unusable and the running slot as it was. If the running slot then fails too, there is nothing to fall back to, and the unit has no USB recovery.
- The kernel now erases and programs flash by itself (wear levelling, moving weak blocks, old erase work after a power cut). It may move blocks of the running slot and of `userdata`, but not those of `uboot_*`, `tee*`, `scp_*`, `mcupm_*`, `idme_nand`, `persist`, `misc` and the volume table. A read-only system could not lose data that way. The QEMU tests cover cuts at a few of these points on a synthetic NAND, not the real chip.
- When both copies in `cache` are lost, U-Boot starts slot A with the reason `no-record`. The guard then allows `cache`, so `bootctl` can write a new record, but not the other slot. Only a start without a valid `opendot,slot` leaves the guard at `none`, and stage 1 does not attach a writable NAND then.
- `cache` cannot be truncated or erased from Linux. A `cache` left by another system, or one with an update marker, has to be cleared by the flasher with `ubiupdatevol -t /dev/ubi0_11` before the first start of the installed system. If that truncation is interrupted, its update marker stays and the installed system can neither read nor repair `cache`. The first installation is therefore complete only when the flasher has read 0 from `/sys/class/ubi/ubi0_11/upd_marker` and `corrupted` afterwards, before USB is removed.
- An installed system has not yet attached the real NAND read-write. The [checks for that](buildroot.md#writes-to-nand) need a unit with working USB recovery, which no unit has at present. Until they and [H1 to H8](uboot-wifi-ota.md) have passed there, no slot is written on a unit without USB (panel decision H4b, [safety audit](ota-safety-audit.md)). An approval of a single step does not replace these checks.
- A guarded kernel no longer rewrites the volume table at run time: it refuses the volume update, so an update has to write the slot volumes with atomic eraseblock changes, and only the repair at attach writes the table ([the decision](ota-preseal-fixes.md#the-layout-volume-guard)). An installer that still uses the volume update fails with `EPERM` on such a kernel before anything is written. Writing files in `userdata` never rewrites the volume table ([proof](writable-userdata.md#does-writing-userdata-touch-the-volume-table)).
- With `CONFIG_MTD_UBI_OPENDOT_GUARD_UBOOT`, which is off, the guard also allows three exact changes of `misc`, writes to the U-Boot copy that is not running, and one erase of `reserve_0` to `reserve_2`. [Updating U-Boot over Wi-Fi](uboot-wifi-ota.md#limits) lists what can then still go wrong.
- A RAM boot uses `mt8519-amazon-cannoli-ram.dtb`, which keeps every partition read-only.

## What a RAM rehearsal could establish

This is a plan for the former USB bench only. The owner confirmed that service USB can be restored later. There is no permission to connect it, interrupt service, boot an image or write flash. The [December 18 bench run](mainline-uboot.md) used different wiring from the current setup.

On 21 December 2026 an offline check matched both archived file sizes to the Phase 3 record and calculated these SHA-256 digests.

| Archived file | Bytes | SHA-256 |
|---|---:|---|
| `uboot-phase3-bl2.img` | 430080 | `d7f2b838ec78fe690968e32e217264e8d6e495c139868fe6846062684b7f5000` |
| `cannoli-612-ramtest.itb` | 5691116 | `ca4d87bc99f6a3f1c974bc939450639984e9b0c7f40356c8cdac6b8f25e8dddc` |

The default FIT configuration selects three payloads. Each matched its embedded SHA-256. These checks identify the archive and do not authenticate a release. The DTB marks all eight NAND partitions read-only. The loader [disables PSCI and OP-TEE](../bootloader/u-boot/src/arch/arm/mach-mediatek/mt8519/el3-dt.c) during handoff. Their status in the archived DTB alone cannot verify the running tree.

The embedded kernel configuration forces a command line with `rdinit=/init`, no `ubi.mtd` and **`panic=5`**. The overlay has no scheduled reset. It logs to the kernel and conditionally writes a marker to pmsg backed by reserved RAM. It does not request UBI attachment. A panic can trigger a reboot after five seconds. The watchdog can also reset the board. Loss of the serial session leaves the boot state unknown.

Before any future rehearsal, obtain separate approval and independent review. Confirm the unit, accepted outage and loss of the temporary Home Assistant connection, power isolation and absence of USB backfeed. Reserve the bench externally for the entire outage. Check the existing SSH pin and baseline, rule out other maintenance and acquire the device lock before disruption. Power loss can remove the lock. Keep the reservation until normal access and ownership are confirmed again. Never override another holder.

Limit the proposed observation to the RAM marker, expected serial interface, one online CPU, disabled PSCI and OP-TEE, and the eight expected MTD partitions with flags exactly `0x0` and no UBI attachment. Exclude the historical volume reads, UBI attachment and reset experiments. Stop on any mismatch, timeout, reset, electrical uncertainty or loss of the interface. Do not retry or assume RAM Linux is still running.

A return plan must cover complete power removal, owner removal of service wiring while unpowered, and one ordinary cold start. Never press a button with service wiring connected. Require the original pinned SSH identity, normal A handoff at sequence 7 with no trial or failures, and a fresh ownership check. Stop if authenticated service does not return within the agreed window. Restoring the temporary Home Assistant connection needs separate approval.

A successful round trip would show that this bench can reach the diagnostic environment and return to the existing system. It cannot prove flash repair, zero persistent changes by every boot component, rollback, protection against interrupted writes, microphone safety or recovery of another unit.

## Can Volume Up recover the other system?

When OpenDot U-Boot is running, a short press of Volume Up alone requests a one-shot trial of the slot opposite the committed slot, provided the target is marked bootable. If A is committed this tries B. If B is committed it tries A. The key must be detected during the bootloader's sampling window and released before its five-second hold timer expires. The timer starts after three positive samples, not at power-on. A long press selects manual mode with a 30-second delay and the committed slot selected. Neither press switches between `uboot_a` and `uboot_b`.

The installed development loader predates a correction to key sampling. After three positive samples its reader could treat an I²C error or a second volume button as a release and request the other system. The updated source requires a successful sample with both volume buttons released before the deadline. An ambiguous sample makes no key request. Ordinary trial and fallback policy still applies. A release first observed at the deadline is too late for a short press. A positive sample at that point selects the long press.

The [host test](../bootloader/u-boot/tests/test_opendot_key.c) runs the board reader with a simulated CPLD and clock and passes its result to the C selector with A and B committed in turn. Its build extracts the reader (`od_volume_keys`, `od_read_key` and `OD_LONG_PRESS_MS`) from `cannoli.c` and the `OD_CPLD_` definitions from `cannoli.h` into an include file and links it with `opendot_ab.c`. It covers the three initial samples and all 50 subsequent polls with a 100 ms simulated period, including I/O errors, timeouts, simultaneous buttons and release. It also checks that a missing key request preserves an ordinary pending trial and that a short press cannot select an unbootable slot. These tests do not establish the real bus latency or electrical button state.

On 21 December 2026 the four host C tests (`test_opendot_ab`, `test_opendot_diag`, `test_opendot_fit` and `test_opendot_key`) were built and run from an archive of commit `3c24c99`, using only the host-test section of [`tools/build-bootloader.sh`](../tools/build-bootloader.sh). All four passed with no failures, reporting 1,822,718,730, 215, 320 and 321 checks. Nothing was fetched and no U-Boot build or device was involved.

The [selection test](../bootctl/tests/sim.rs) compares the C boot selector and the Rust model for both orientations. Its C side is `opendot_ab.c`, built by the [oracle helper](../bootctl/tests/common/oracle.rs) with its own driver. It does not load `cannoli.c`, so the board reader is covered only by the separate host test above. A reset during a key trial with the button released returned to the committed slot and left both records unchanged. The test supplies the key classification directly. Physical detection of the held button is still open ([Q10](mainline-uboot.md)). Both systems import the same Wi-Fi and SSH settings. A shared configuration failure or a failure before U-Boot runs can leave both inaccessible.

A further simulated case (commit `2ee4761`) repeats the short override for both slots. With A and then B active, it requires a first short press after a power cut and then two more, each repeated after a crash of the previous key trial, to select the other slot every time as a key trial with the failure count at 0. A boot without a press must return to the active slot as `trial-failed`. One more short press must select the other slot again and, after another crash, a long press must select manual mode on the active slot, with the records unchanged. The [bound tests](../bootctl/tests/bound.rs) add that a key trial that misses the 300 s reachability deadline, including one whose reachability is first seen at the 300 s check, has its last watchdog feed at 295 s on the 5 s schedule and is first unfed at 300 s. A key trial confirmed at 299.99 s is fed with no commit deadline. A separate earlier Rust run on commit `1a278a8`, with the test files exactly as in `2ee4761`, passed 16 tests in `sim.rs` and 14 in `bound.rs`. The 21 December check above ran only the C host tests, not these Rust tests. They model simulated state and say nothing about a device.

## Which system was tested?

| Environment | Evidence | What remains unknown |
| --- | --- | --- |
| Former USB bench, development bootloader | On 18 December, both OpenDot OS slots reached userspace. Both bootloader slots held OpenDot. The bench showed fallback after a bad hash, an unconfirmed trial and real watchdog expiry. See [boot records](mainline-uboot.md), sections 3.12–3.16, including the kernel at `a9b18fe` in 3.16. | There was no TECHO5 fallback in those slots. These runs did not exercise release signatures or Linux committing the slot record on NAND. |
| Historical no-USB unit (`echo1`), vendor loader | TECHO5 in B was the intended default. The [stock-loader proposal](buildroot.md) depends on a one-time A boot. | No OpenDot boot or return to TECHO5 after a failed OpenDot trial has been demonstrated here. A reset proves nothing about which slot the vendor loader will select. |
| Integrated Buildroot image | The [integration record](cannoli-integration-20261219.md) covers an offline build of `04a71a7`. The [signing tests](fit-signatures.md) use temporary keys. | No production key or signed boot chain has been demonstrated on an Echo. |
| Home Assistant Core and ARM64 QEMU | The [update trials](ota-rounds.md) at `bee1e71` exercised 50 installs and 25 rollbacks on each of two paths. Core controlled a file-backed simulator. A separate guest used [Linux UBI on synthetic NAND](ubi-current-results.md). | The [linked series](ota-rounds.md#home-assistant-controlling-the-ubi-guest) adds control from Core over a lab serial socket. No series boots the delivered kernel on hardware. [Weekly reads](weekly-boot-reads.md) also remain a lab feature. |
| Home Assistant Core with SSH and ARM64 QEMU | The [SSH recovery test](ota-rounds.md#home-assistant-recovery-over-ssh-in-the-lab) used separate control and upload keys, OpenSSH, Dropbear and Linux UBI on synthetic NAND. Core completed an update and rollback despite a lost receipt, an interrupted upload and three controller crashes. | The guest simulates the running identity, trial boots and confirmation. Neither the installer nor this control endpoint ships on the Echo. This run does not count towards physical power cuts or the 50 hardware updates. |

## How a boot can fail

1. **Loader and policy.** The default `uboot` image expects the slot information supplied by OpenDot U-Boot. Under the vendor loader the missing information causes a stage 1 reset. The `stock-loader` development image has the same filenames. Check the [embedded policy and system binding](buildroot.md#system-binding). Never sign a stock-loader build for production.
2. **FIT selection.** With the proposed signed loader, an invalid FIT can fall back in the same boot only if the record is valid and another bootable slot passes verification. Otherwise the loader stops. The [deployment analysis](fit-signatures.md#5-deployment-is-out-of-scope) relies on USB RAM recovery in that case. No equivalent rescue has been shown without USB. Do not rely on a UART console.
3. **Root filesystem.** U-Boot checks the FIT. Linux stage 1 checks the paired SquashFS against the manifest inside the kernel. A mismatched pair resets even if the FIT is valid. Recovery then depends on the boot record and later boot decisions.
4. **Reachability and commit.** In the current supervisor, every trial needs remote confirmation before 300 seconds of uptime. That includes a Vol+ key trial, which has no commit deadline because it can never be committed. A normal update trial also needs a commit acknowledgement by the 900-second boot deadline. The second clock starts at boot too. A successful SSH connection alone cannot make a slot permanent. The [record protocol](bootctl.md#device-health-before-a-write) requires both copies to be read back before notifying the supervisor. Its last check before the first copy is changed refuses to proceed at more than 840 seconds of uptime, which leaves 60 seconds before the 900-second deadline. That check bounds neither when the first change starts after it nor when either write ends. The supervisor applies the 900-second deadline at the first check that finds it reached, after that check has processed its messages. A reset after just one complete new copy can already select the new slot. Watchdog expiry alone therefore does not prove rollback. This interruption was tested on synthetic NAND with simulated reset state. The current image has no installed updater to perform this transaction.
5. **Network loss.** Committed boots feed on local liveness. One check that finds the local network flag true arms a restart rule for that boot. The flag sends no packet, so it is not proof of connectivity. If later checks then find it false for 3600 s in a row and the feed policy is true in the last one, the watchdog syncs and requests a restart. A boot that never saw the flag true makes no request. A refused request waits another 3600 s from the return of the call before it asks again. A completed restart starts a boot with no earlier flag, so a continuing outage cannot repeat it until the flag has been true again, and one restart per outage is not guaranteed. In the host model of the U-Boot selection code a completed restart is a clean end that resets the fail count to 0, including a count of 2. See [Wi-Fi recovery](wifi-recovery.md) for the observed failure and recovery attempts.

## Loader update interruptions

[`test_loader_update.py`](../bootloader/u-boot/tests/test_loader_update.py) is an offline Python model for the loader-update part of the [production checklist](https://github.com/bzumik1/opendot/issues/21) and [Q5](mainline-uboot.md). It touches no device, firmware, image, network or updater, and runs in the Bootloader workflow. **No physical trial has been run, and nothing here recommends or authorises a write to `uboot_a` or `uboot_b`.** Such a write remains a very risky step.

The model was written before BL2's own record in `misc` was understood. An analysis of the known BL2 build now says that BL2 has a trial with a fallback: a loader that is not marked successful gets a limited number of tries, and the watchdog ends a hang. [Updating U-Boot over Wi-Fi](uboot-wifi-ota.md) builds on that and never replaces a proven loader by an untested one. It is off by default and has not run on hardware, so the paragraphs below still describe what is established for the units as they are.

**What it enumerates.** Each loader volume has four LEBs. The model replaces the two copies one after the other, in both orders (A then B, B then A), and cuts power at every step: before the first write, after each LEB and after each readback. A completed ungated run has 11 such points per order. The gate adds a point, the reset after the first copy, and an early stop shortens the run. A copy holding a mix of old and new LEBs, or a corrupted LEB, is assumed unreadable to BL2. That assumption has not been observed. Because BL2's choice is unknown (Q5), every state is evaluated under four BL2 models: A or B preferred, each with or without a fallback to the other copy when the preferred one is unreadable. A readable loader that hangs is a separate case: BL2 hands over control and no fallback applies. A readback mismatch stops the update before the next copy. A gated variant also requires a boot that runs the new loader before the second copy is written.

**What it finds.**

- **One intact copy does not ensure a boot.** With A preferred and no fallback, a cut during the write of A (A torn, B old) does not boot. The mirror holds for B. Either order is exposed, because the preferred copy has to be replaced at some point. For an ungated, fault-free write of a loader that boots, only the preferred copy's window is exposed. A cut during the write of the other copy still boots.
- **A fallback can select the other readable copy when the preferred one is unreadable, but it cannot rescue a hang.** A preferred copy that is readable but hangs never hands over to the intact other copy. With a fallback, every counterexample in the model is a hang.
- **Readback success is not a confirmed boot.** A hanging loader reads back byte for byte. With a hanging loader and both copies verified, every BL2 model hangs.
- **A readback mismatch limits the damage to one copy, not the outcome.** The second copy stays old only when the first copy mismatches. With the corrupted copy preferred and no fallback, the stopped state does not boot. A mismatch on the second copy stops with the first copy new and the second corrupt, which does not boot either when the corrupted copy is preferred without a fallback.
- **A boot after the first copy confirms the new loader only if BL2 selected it.** If BL2 selected the old copy, the boot proves nothing about the new one. If it selected a hanging new copy, the unit hangs.

**Positive controls.** The model reports safety where its assumptions are restricted: atomic single-LEB copies with a loader that boots and no silent corruption are safe under all four BL2 models, and a known fallback with a loader that boots is safe with four LEBs. Stopping on a mismatch matters when the fault persists. These are conditional results. Neither assumption is established, and a hanging loader defeats both.

**Conclusion.** Universal safety is rejected: under current evidence both orders, gated or not, have counterexamples.

**Boundaries.** The four BL2 models are a case split, not a finding about which one applies. Other selection rules, such as the slot priority in `misc` or the LEB-3 switch, are not enumerated, so the set is not a proof of completeness. The model does not cover the eFuse policy. The `anti-rollback-version` of the BL2 FIT must stay 2, because a higher value burns an eFuse irreversibly and needs the owner's explicit approval. It also does not cover which seal or signature BL2 checks (Q2b), release-signature enforcement ([FIT signatures](fit-signatures.md#5-deployment-is-out-of-scope)), NAND faults, or the boot records. No updater for the loader is installed; the one described in [uboot-wifi-ota.md](uboot-wifi-ota.md) stays off until its hardware checks pass.

## Before any migration

- Preserve the original per-unit backups and a working return path. Establish board, storage, firmware and loader compatibility separately for each unit. Bench logs are historical observations, never a sequence to replay on a different unit.
- Rehearse the entire no-USB migration and restoration on a bench with tested recovery under independent risk review. This rehearsal and the power-cut campaign are on hold while that recovery path is unavailable. Any future target needs its own inventory, explicit written acceptance of the risk of loss and approval for the specific operation.
- Prove both signed slots and recovery on hardware, including the case where neither slot verifies. Retest USB recovery after the bootloader change. Resolve bootloader updates, release-key custody and rotation, rollback protection and trust below U-Boot.
- Record 20 consecutive cold boots, 200 physical power cuts during commit with zero unbootable outcomes, and 50 alternating updates with rollback from Home Assistant on hardware. Section 7.2 of the boot record documents five consecutive cold boots in one development run. The [simulated cuts](bootctl.md#simulation-is-not-a-power-cut-test) count toward none of the 200.
- Verify microphones, amplifier routing and safe levels, mute, buttons, both ring variants, sensors, wake word, Assist and network recovery on the target hardware. The [virtual player](player-loop.md) tests audio samples on a loopback cable. The installed service has no live voice session.

Keep the development USB console physically protected. It grants root access without a password. Writable unsigned `userdata` can change SSH authorization. Keep backups, logs, signing material and local configuration private. Do not distribute images built with personal settings. See [upstream sources and changes](upstream.md).
