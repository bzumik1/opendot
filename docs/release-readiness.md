# Release evidence checklist

This page tracks the evidence behind the 21 open items of the [production checklist (#21)](https://github.com/bzumik1/opendot/issues/21) as of 21 December 2026. It does not declare readiness. **No supported installation exists** ([recovery limits](recovery-limits.md)), and no item below is complete.

## Reading this page

| Status | Meaning |
| --- | --- |
| Physical | Observed on an Echo. Most runs were on the former USB bench with a development bootloader. |
| Simulated | Run in QEMU, on synthetic NAND, in containers with Home Assistant Core or on a virtual sound device. No Echo is involved. |
| Offline | Host tests, models, builds and source reading. |
| Unverified | No evidence in this repository. |

- **Lab version labels are not releases.** Labels such as 1.0, 1.1 and 1.2 and the "Version 2 replay" in [ota-rounds.md](ota-rounds.md#inputs) name test fixtures and replays. Build numbers such as #14 and #20 in [recovery limits](recovery-limits.md#current-bench-access) name CI builds. No release exists, and the [FIT signatures page](fit-signatures.md#4-keys) records no release key.
- Simulated and offline results never count toward a hardware gate unless the item says so.
- The bench has had no USB since 19 December 2026 and has no recovery path ([current access](recovery-limits.md#current-bench-access)). The bench rehearsal and the power-cut campaign are on hold ([before any migration](recovery-limits.md#before-any-migration)). Items that need a restored recovery path say so.
- Some of these records, such as the comments on issue #1, are linked from other pages and are not repeated here.

## Open results that affect several items

- **ALSA suite, 4 of 10.** The 27-case agent suite passed four of ten runs on the shared diagnostic kernel. Six failed with `Xrun` (five times) or `Clock(StaleStatus)` (once). No cause is identified ([record](voice-input.md#repeated-runs-on-the-shared-diagnostic-kernel), [mixer note](player-loop.md#shared-diagnostic-kernel)). The runs were simulated. A single pass is not evidence of stability.
- **ALSA 28-case suite, separate from the 4 of 10.** The 27-case count stays historical. After the timed ring cases of `a3a1a2e` made it 28 cases, one run stopped at `ul9_timed_ring_failure` with `Xrun` after 21 passing cases. After the ring-setup delay was moved, a single 28-case run passed. A later change replaced that delay with a wait until 50 ms after the first open period and widened the restart-offset check to a union of reachable offsets. One full 28-case run of it passed in 152.2 s and the checker rejected all 17 altered reports. Three more runs of the same test agent passed in 155.4, 171.0 and 148.7 s with the same checker result. Only the `voice_input.rs`, `ring_interrupt.rs` and `ring_wake.rs` of that agent matched those of `01074f8`, and it is not a build of `ca32f9c` ([record](voice-input.md#optional-ul9-ring-worker)). An earlier candidate of that check had stopped once with `InputClosed` at the first start of the mute case and the cause was not measured. Separately, the fixed 50 ms pause of the timed Noise test was replaced by a wait until 50 ms after the capture end of period 31. On a fresh build of `ca32f9c` an added 35 ms delay before the fixed pause failed the single-case test with `Xrun`, the same delay before the wait passed it, and one full 28-case run of the wait passed in 175.5 s with all 17 altered reports rejected ([record](voice-input.md#timed-capture-over-noise)). Every condition of the three-arm comparison was one boot. None of these runs is added to the 4 of 10 and none shows stability or identifies a cause. One-case boots passed with the ring-setup delay in either place and one pass does not show that the `Xrun` or the `InputClosed` is cured. Simulated only.
- **ALSA 28-case suite, gate wait, separate from the counts above.** On 21 December 2026 a full 28-case boot of the changed `timed_gate` wait stopped at the 180 s timeout after 26 cases had closed and passed. The prediction of a complete pass was missed and the run gave no verdict. A separate boot of the same binary passed only the last two cases. `timed_gate` took 11.34 s with 513 warmup periods, against 2.58 s with 75 in a full run of another binary. Each figure is one boot and no cause or stability follows ([record](voice-input.md#raw-capture-timing-at-the-input-gate)). Simulated only. Item 14 stays open.
- **ALSA split runner, separate from the counts above.** `run.sh --split` boots cases 1 to 18, 19 to 21 and 22 to 28 in three sequential independent guests of 180 s each with no retries. The default run and the workflow stay a single 180 s boot. On 21 December 2026 one wrapper run passed all three boots in 168.4 s of wall time with Docker times of 51.1, 44.1 and 72.2 s. An earlier manual split with the same agent is a separate run. The final checker accepted both sets of logs on replay and rejected the incomplete 26-case log of the gate wait run. Simulated only, with one boot per group and no hardware or stability claim. The run 3 timeout stays a missed prediction and item 14 stays open ([record](voice-input.md#arm64-capture-in-ci)).
- **GATT result unresolved.** One of 42 enabled mock-readiness runs failed after `IMPROV-BTVIRT`, and its log is unavailable. One of three earlier prototype runs received `PROVISIONED` without `RESULT`. The cause of both remains open ([Improv BLE](improv-ble.md#linux-advertising)). The shipping image does not include the service, and the combined build has not booted on the bench.
- **Receiver diagnostic, separate from the counts above.** On 20 December 2026 a patched receiver in the two-controller probe ran a loop that stopped at its first miss. The first 11 trials received both final notifications. Trial 12 received `PROVISIONED` and then no `RESULT`: the receiver read `EAGAIN` 132 times up to about 300 ms and got no late data. The 12 trials ran on mixed source snapshots, and stopping at the first miss means no rate can be estimated. The cause is not determined ([details](improv-ble.md#linux-advertising)). Simulated only, and these trials are not added to the 1 of 42 or 1 of 3 counts. Thirty paired runs with and without an experimental 200 ms hold saw no miss in either arm and show no reduction in loss ([details](improv-ble.md#linux-advertising)).
- **Sender and receiver diagnostic, separate from the counts and diagnostics above.** On 20 December 2026 a counts-only trace of the sender and receiver passed 15 boots, then missed on boot 16. The sender attempted both final messages (`send` returned 4 and 6), but the receiver's drain saw only one 4-byte PDU. Stopping at the first miss gives no rate, the miss is not localized beyond local send acceptance and receiver observation, and the instrumentation has no baseline ([details](improv-ble.md#linux-advertising)). Simulated only, and no production fix.
- **Final-PDU path counters and close timing, separate from the counts and diagnostics above.** On 21 December 2026 an exact-handle counter series passed boots 1 to 7 and missed on boot 8. The sender's `send` returned 4 and 6, but the final result was not counted at the virtual controller's input and the peer drained only the state. That places the absence before the counter and gives no rate or cause. A separate series of 18 timing boots with and without 100 ms pauses delivered the exact pair every time and shows no change in loss ([details](improv-ble.md#linux-advertising)). Simulated only, no production fix and no physical claim.
- **No bench USB.** See above. [Audio Session A](audio.md#ram-only-checks-on-the-usb-bench-unit-no-pcm-no-nand-write) and the [peripheral measurements](peripherals.md#measurements-still-needed) assume a USB way back.

## Checklist

### 1. Remote trial confirmation, no loops on router loss

- **Evidence.** Physical, historical, from the [trial gate run](mainline-uboot.md#316-trial-reachability-gate-and-genuine-watchdog-fallback-2026-12-18-p) on the former USB bench. That run used the development bootloader and an older development build, the PR #22 kernel at `a9b18fe`. It did not use the latest signed images, and no signed U-Boot or FIT has run on an Echo ([FIT signatures](fit-signatures.md#6-verified-and-not)).
  - **R1, remotely reachable.** After `reboot try-a`, an SSH login from another machine created `/run/opendot/reachable`. The supervisor logged `confirmed at 26 s` and the unit stayed on slot A to 435 s of uptime. This shows that the unit was remotely reachable and the trial was confirmed for that boot. It is not persistent confirmation: the marker is in RAM, Linux cannot commit the slot record, and the next `reboot` booted slot B normally. The commit of slot A was written later by the USB flasher.
  - **R2 ×3, no confirmation.** After `reboot try-a` with no confirmation (in run 3 only a key the board rejects, refused 6 times), the supervisor logged `trial not confirmed by 300 s, not feeding` each time, and the unit fell back to slot B (`b trial-failed trial=0 fc=0 seq=4`). 3 of 3.
  - **Network loss.** A simulated outage (the network pointed at a missing SSID for 900 s) left Wi-Fi scanning without recovering. After 3600 s of loss the supervisor made one restart request, the kernel accepted it, and SSH worked on the next boot ([record](wifi-recovery.md#netlost-the-watchdogs-last-resort)). This is a single run and does not show that every outage ends in one restart. A real access-point outage was not tested, and the failure of Wi-Fi to return is unexplained.
  - Offline: [recovery supervisor tests](wifi-recovery.md#verification).
  - **Simulated at `f2e31cb`: health guest.** The ARM64 [health guest](bootctl.md#device-health-before-a-write) passed 32 cases: 12 trials (six per slot) and 5 manual recoveries. On both slots, a trial with no reach was refused a commit at the 300 s deadline, with zero writes to the synthetic NAND. A trial that did reach by pipe refused a stale proof, withheld the signature after a lost acknowledgement and confirmed on the retry, with no write before the commit.
  - **Simulated at `f2e31cb`: Home Assistant Core.** Two interrupted confirmation trials, one per slot, were seen from Core as `undecided` before `committed` ([Core observation](bootctl.md#observing-an-interrupted-arm64-commit-from-core)). The same Core run passed 80 checks: 13 fresh challenges gave 11 signed answers and two expected refusals.
  - **Simulated at `f2e31cb`: Dropbear in the observer image.** The packaged-server run took Dropbear and the observer from the observer-enabled image of that commit and used a newly built `dbclient` with the cached health guest and lab kernel. It passed 12 trials (six per slot) and 5 recoveries. On both slots the reach exchange over Dropbear refused a stale ID, withheld the signature after a lost acknowledgement, confirmed on the retry and refused a missing reach, with zero writes before the commit. It is separate from the health guest run above and is not added to it. Same scope: synthetic NAND and identities, loopback only, no FIT executed, no hardware. The physical items under Missing stay open.
  - **Offline at `f2e31cb`: [supervisor tests](../bootctl/tests/supervisor.rs).** A committed boot that never sees the network makes no outage restart request (simulated samples through 24 h). A restored network cancels the timer and the next loss starts a fresh hour. The request is made at the first check after 3600 s even when the keepalive of that check failed. A refused restart waits another hour from the return of the call while the watchdog keeps being fed. These use a simulated clock, and all 31 supervisor tests passed in the host baseline run.
  - **Scope of these runs.** They used synthetic NAND, placeholder boot identities (fixed test values for the slot, FIT hash and system hash) and a loopback-only guest, with a cached lab kernel and cached lab tooling. They do not show an OTA of a real image, and no hardware was involved. All six ignored health tests were exercised, but not as six independent passes: five run directly in the guest, and `writer::interrupted_writer` runs inside `interrupted_trial`, which kills it on purpose between the two record copies, so it has no pass line of its own.
- **Unresolved risk, restart loop through the fallback slot.** A host simulation at `e3e01d8` ([record](wifi-recovery.md#fallback-slot-restart-loop)) crashed the committed slot three times before the network, booted the other slot as a fallback and gave that boot one network sample followed by a loss. The supervisor's restart request ended the boot, the model treated it as a clean end that resets the fail count, and the committed slot was selected again. Each run was three cycles of four boots, which makes 12 boots with the fallback boot at 4, 8 and 12, and it ran in both slot directions. These boots are separate from the 36 boots of the [synthetic outage run](wifi-recovery.md#synthetic-outage-boots). That simulation is historical and private. Four ignored tests in `bootctl/tests/supervisor.rs` now reproduce the path and two controls in the repository, no CI requirement preserves them, and they are to be replaced by a regression test when the loop is fixed ([command](wifi-recovery.md#fallback-slot-restart-loop)). Nothing in the evidence above excludes this path on a unit, and no hardware, real U-Boot or recovery service took part. It stays open here and under [item 2](#2-real-watchdog-fallback). Simulated only.
- **Missing.** A hardware record of remote confirmation in the shipped image, and of repeated router loss without a restart loop. A persistent confirmation: the current supervisor also needs a commit acknowledgement by the 900-second boot deadline, and the commit transaction was tested only on synthetic NAND with simulated reset state, with no updater installed on the read-only image ([how a boot can fail](recovery-limits.md#how-a-boot-can-fail), points 4 and 5). The reviewed bench trial that [wifi-recovery.md](wifi-recovery.md#verification) describes has no recorded result. None of this ran on `echo1`.

### 2. Real watchdog fallback

- **Evidence.** Physical, historical, on the former USB bench with the development bootloader and the same older development build as item 1, not the latest signed images ([which system was tested](recovery-limits.md#which-system-was-tested)). Those slots had no TECHO5 fallback.
  - **R2 ×3, unconfirmed trial.** The unit reset at about 320 s of uptime with no `reboot` or `sysrq` line in the pstore console, then came back on slot B as `trial-failed`. 3 of 3.
  - **R3, supervisor stopped.** After a confirmed trial, `kill -STOP` of the supervisor ended in a reset about 30 s after its last watchdog feed (`NOWAYOUT`), and slot B came back as `trial-failed`.
  - **H1 ×3, hang before the kernel.** `reboot try-b` onto an image whose kernel spins at its first instruction ended by U-Boot's own 15 s watchdog. The unit reached the USB gadget 37 s after the command each time (reference 11–12 s) and slot A came back as `trial-failed`. 3 of 3. This shows only OpenDot U-Boot's watchdog, not anything that arms a watchdog under the stock loader.
  - **Bad hash.** A boot image with one flipped byte failed its hash and the other slot loaded ([3.13](mainline-uboot.md#313-phase-5a-design-a-rollback-and-fault-injection-matrix-2026-12-18-p)).
  - Simulated and separate from the physical runs above, the [watchdog state during restart](watchdog-restart.md) labs run in isolated guests and host simulations that are not Echo images. They cover restart-notifier patches that are not in the image, the unmodified daemon's decisions during a restart through init and a private experimental shutdown marker. None of them is a real shutdown. The daemon's own network-loss request is simulated separately in [synthetic outage boots](wifi-recovery.md#synthetic-outage-boots), with the restart modelled as accepted.
- **Missing.** The [remaining hardware gates](watchdog-restart.md#remaining-hardware-gates), including actual shutdown timing on the board. A fallback with the current image and signed slots. The trial gate run was never made on `echo1`. Whether the vendor loader returns to TECHO5 after a failed OpenDot trial is unproven, but that is a question for migration (item 20), not a requirement of this item.

### 3. Read-only inventory of echo1

- **Evidence.** Physical, read-only: an [inventory note](mic.md#what-is-known-and-how) records that echo1 has the same ADC, amplifier and LED SKU as the bench. Its detail lives in the issue #1 note, not in this repository.
- **Missing.** A complete, current inventory of each unit in scope ([before any migration](recovery-limits.md#before-any-migration)). Recovery limits records that the owner no longer has echo1, so this item cannot be satisfied as written without a decision on its scope.

### 4. Risk-reviewed no-USB rehearsal on the bench

- **Evidence.** None. The rehearsal is [on hold](recovery-limits.md#before-any-migration) while the bench lacks tested recovery.
- **Missing.** A recorded independent risk review, a tested way back that does not use USB (or a restored and tested USB path), and a full rehearsal record of migration and restoration.

### 5. Owner's written risk acceptance before backup, install or attended boot

- **Evidence.** None recorded. [Recovery limits](recovery-limits.md#before-any-migration) and the [rules for the Echos](../CLAUDE.md#the-echos) require explicit written acceptance of the risk of loss and approval for the specific operation.
- **Missing.** The owner's written risk acceptance for each target unit, linked here and dated before any backup, install or attended boot. Separately, the approvals the rules require for each actual operation: the owner's approval for that operation, the Echo lock, an independent review, and the risk review and explicit owner approval where the rules call for them.

### 6. FIT required `conf` and private key handling

- **Evidence.** Offline only: the build, signing tool and tests with throwaway keys ([verified, and not](fit-signatures.md#6-verified-and-not)). No Echo has run a signed U-Boot or FIT. The register lists no release key fingerprint ([keys](fit-signatures.md#4-keys)).
- **Missing.** A signed chain on hardware, including the case where neither slot verifies. A real release key with custody evidence. A reviewed design for loss, compromise and rotation ([deployment is out of scope](fit-signatures.md#5-deployment-is-out-of-scope)). The [proposed key lifecycle](fit-key-lifecycle.md) is a proposal only: it records no evidence and closes nothing here.

### 7. Home Assistant OTA: inactive-slot confirmation and rollback

- **Evidence.** Simulated: the controller [requires `--simulation`](ota-home-assistant.md) and cannot install on an Echo. Home Assistant Core drove synthetic NAND in QEMU ([ota-rounds.md](ota-rounds.md#home-assistant-controlling-the-ubi-guest)). At `f2e31cb`, Core also observed two interrupted confirmation trials with placeholder boot identities ([item 1](#1-remote-trial-confirmation-no-loops-on-router-loss)). That run observes a commit. It does not install or roll back a real image. In the [UL9 ring profile](ota-rounds.md#alternative-profile-with-the-ul9-ring) at `f2e31cb`, Core 2026.12.2 with only loopback was also linked to the ARM64 QEMU guest over its serial line and passed 843 checks, with 50 installs and 25 rollbacks ending at record sequence 177. It used synthetic NAND and temporary lab keys, executed no FIT and made no physical power cut.
- **Missing.** An update into the inactive slot of a real unit, confirmed and rolled back from Home Assistant. U-Boot's FIT hash property is merged but not deployed on any device, so no real trial can be confirmed ([limitations](ota-home-assistant.md#remaining-limitations)).

### 8. Safe U-Boot updates

- **Evidence.** Offline: an interruption model that finds counterexamples in both write orders, gated or not ([loader update interruptions](recovery-limits.md#loader-update-interruptions)). Physical, read-only: both loader volumes matched the earlier readback.
- **Missing.** Resolution of how BL2 chooses between the two loader copies (Q5 in [open questions](mainline-uboot.md#8-open-questions)), a reviewed update design and hardware evidence with recovery. No loader updater is installed, and nothing here authorizes a loader write.

### 9. MAX98396 volume

- **Evidence.** Physical, read-only: the bench reported revision 0x41. Offline and simulated: the [amplifier patch tests](amp-probe.md). Speaker playback is disabled, and the new patches have not run on the Echo ([audio](audio.md)).
- **Missing.** All [conditions for enabling playback](audio.md#conditions-for-enabling-speaker-playback), including cited speaker data, the measured supply, derived caps, silence on every stop path and independent silencing. Volume limits have no hardware evidence. Session A is "not cleared for hardware".

### 10. AK5704 and TLV320ADC5140

- **Evidence.** Physical: the TLV320ADC5140 probe on the bench. Offline: [capture analysis on synthetic data](mic.md#limits). Channel roles on mainline are assumptions carried over from TECHO5.
- **Missing.** Real captures checked on each board. No AK5704 unit has been seen ([limits](mic.md#limits)).

### 11. IS31FL3246 and LP5036

- **Evidence.** Physical, read-only: a passive listing on the bench shows the LP5036. Simulated and offline: observer and driver tests ([peripherals](peripherals.md)). The IS31FL3246 side comes from driver source only.
- **Missing.** [Measurements 1, 5 and 6](peripherals.md#measurements-still-needed): an inventory of each controller on real boards, a physical current ceiling and a tested ring writer. Neither controller has a verified ceiling.

### 12. Buttons, light sensor and thermal

- **Evidence.** Partial physical evidence consists of single Linux taps of Volume Up, Volume Down and Action ([sources](peripherals.md#sources)), [two Mute presses](peripherals.md#two-physical-mute-presses), one attended run in which the top Mute button light followed the raw switch while the cached ring values did not change ([comparison](peripherals.md#comparing-mute-with-the-led-ring)), and one temporary read of CPU temperature and both light channels ([bench readings](home-assistant.md#live-readings-on-the-former-usb-bench)).
- **Missing.** Deliberate holds of any button and repeats of the volume and Action keys, Volume Up detection and key selection during early boot, mute polarity and microphone cutoff proved by silent microphones, the hardware that drives the top Mute button light, light readings against a reference meter in several conditions, and thermal behaviour under load ([measurements still needed](peripherals.md#measurements-still-needed)).

### 13. ESPHome native API

- **Evidence.** Simulated and offline: containerized Core and QEMU runs ([verification](home-assistant.md#verification)). Physical, temporary: a RAM-run agent on the bench was accepted by an isolated Core ([readings](home-assistant.md#live-readings-on-the-former-usb-bench)).
- **Missing.** The installed service on a unit with a provisioned key, discovered in the owner's Home Assistant, and its reconnect after a restart and a network change ([checking against Home Assistant](home-assistant.md#checking-against-home-assistant), marked "not done yet").

### 14. On-device wake word, Assist, TTS and media

- **Evidence.** Simulated: generated frames, a software output and virtual loopback ([voice satellite](voice-satellite.md#limits), [voice input](voice-input.md), [player loop](player-loop.md), [announcements](announcements.md)). No test opens an Echo microphone or speaker. The ALSA 4 of 10 result and the separate 28-case results above apply. On stock Core 2026.12.2 a lost stop during mute let intent processing start on partial synthetic speech ([stock and patched Core runs](voice-satellite.md#mute-when-the-cancellation-cannot-reach-core)). That shows a risk with synthetic PCM and a fixed-sentence recognizer. In one later run with delayed synthetic recognition, a template lamp turned on after the lost stop on stock Core and stayed off with the disposable overlay ([third virtual lamp experiment](voice-satellite.md#mute-with-a-lost-stop-in-a-third-virtual-lamp-experiment)). The check script now repeats this lost-stop case in two modes, one that only records the stock outcome and one that requires cancellation with the overlay, each with one run on 21 December 2026 ([repeatable modes](voice-satellite.md#repeating-the-lost-stop-with-a-lamp-in-a-check)). Whether a real appliance would act or a real speech engine would behave this way is unproven.
- **Missing.** Live microphone, wake, Assist round trip, spoken answer and media on a device with acoustic evidence, and a cause or fix for the intermittent `Xrun`. The microphone input refuses startup pending mute evidence.

### 15. LEDs, mute, volume and reconnect

- **Evidence.** Simulated evidence is in [simulated peripherals and output](voice-peripherals.md). Physical evidence is only the button taps, Mute presses and attended Mute light check under [item 12](#12-buttons-light-sensor-and-thermal). None of them controlled a real LED or tested a reconnect.
- **Missing.** Everything in [what real wiring still needs](voice-peripherals.md#what-real-wiring-still-needs), and reconnect on the device.

### 16. 20 consecutive cold boots

- **Evidence.** Physical, historical: five cold power cycles in one development run ([3.13](mainline-uboot.md#313-phase-5a-design-a-rollback-and-fault-injection-matrix-2026-12-18-p)). The [phase gates](mainline-uboot.md#72-phase-gates) list 20 as open.
- **Missing.** A record of 20 consecutive cold boots.

### 17. 200 interrupted commits with no unbootable result

- **Evidence.** Physical: none. Simulated cuts [count toward none of the 200](bootctl.md#simulation-is-not-a-power-cut-test), including the [resets during signed commits](ota-rounds.md#resets-during-signed-commits) and the writer that the `f2e31cb` health guest kills between the two record copies. The [UL9 ring profile](ota-rounds.md#alternative-profile-with-the-ul9-ring) at `f2e31cb` added 12 guest resets during installs and 16 during commits. They are emulated, executed no FIT, and made no physical cut.
- **Missing.** 200 physical power cuts during commit with zero unbootable outcomes. On hold without recovery.

### 18. 50 alternating updates with Home Assistant rollback

- **Evidence.** Simulated: 50 installs and 25 rollbacks on each simulated path ([fifty uploads](ota-rounds.md#fifty-changing-uploads-from-home-assistant)). These [do not count toward the hardware tests](ota-home-assistant.md#results). The [UL9 ring profile](ota-rounds.md#alternative-profile-with-the-ul9-ring) repeated 50 installs and 25 rollbacks at `f2e31cb` on three separate paths: Core 2026.12.2 with a file-backed simulated device (177 checks), the ARM64 guest alone on synthetic NAND (record sequence 177), and Core linked to that guest over its serial line, also on synthetic NAND (843 checks, sequence 177). Only the linked path had Core drive the guest. All three use temporary lab keys, execute no FIT, and make no physical cut.
  - **Simulated, 21 December 2026.** One separate [guarded rollback run](ota-rounds.md#guarded-rollback-run-on-21-december-2026) linked Core 2026.12.2 to the ARM64 guest over its serial line on synthetic NAND. Its 25 rollbacks used the four-field request, and it passed 843 checks with 50 installs ending at record sequence 177. It predates `opendot-ota-journal 3`. The guest service wrote `opendot-ota-journal 2` even while jobs were open, and its job lines held version names alone. The service and the device stayed simulated inside the guest. No uploaded FIT was booted and no physical trial was made.
  - **Simulated, 21 December 2026, SSH lab.** The [ledger checks](ota-rounds.md#ledger-checks-on-21-december-2026) ran `--core` (64 checks) and `--core-rounds` (764 checks, 50 installs, 25 rollbacks, sequence 177) once each on `413d56d` with the ledger check. The controller on the host installed over SSH into a Dropbear receiver in the ARM64 QEMU guest on synthetic NAND. The trials, health and device were simulated and no FIT was booted. This run is separate from the 843-check serial run above.
  - **Simulated, 21 December 2026, ledger check with static binaries.** The [Core and serial runs](ota-rounds.md#ledger-checks-with-static-binaries-on-21-december-2026) passed 177 checks in `real-rounds` and, separately, 843 checks in a serial guest run. Both ran 50 installs and 25 rollbacks and their 75 steps are identical. They are separate from the 843-check and SSH runs above. No uploaded FIT was booted, no physical trial was made and there were no power cuts.
- **Missing.** 50 alternating updates with rollback from Home Assistant on hardware.

### 19. Weekly read-disturb scrub

- **Evidence.** Simulated: the [ARM64 lab](weekly-boot-reads.md) on synthetic NAND. The shipped read-only image cannot relocate weak blocks, and no service is enabled on an Echo. Physical, passive: [sysfs storage counters](recovery-limits.md#current-bench-access) only.
  - **Simulated at `f2e31cb`: UL9 ring profile.** The larger FITs moved 90 blocks per slot selection, 90 + 90 in the run. `check-weekly.sh --ul9-ring` accepted this saved serial log. The original checker, which expects 88 blocks, rejected it, so the option is required for these images. The separate write and reset runs ended after 24 and 4 guest resets ([checker usage](weekly-boot-reads.md)). `check-weekly-write.sh` and `check-weekly-reset.sh` each accepted its own log, and `check-weekly.sh` was not run on those two logs. The checkers validate saved logs and are not a CI pass. Synthetic NAND, no FIT executed, no physical cut.
- **Missing.** The service on a unit, a trustworthy time source across boots, and evidence that the scan relocates weak blocks on real NAND.

### 20. Migration of two TECHO5 units

- **Evidence.** None. The [stock-loader proposal](buildroot.md#proposed-stock-loader-trial-on-the-no-usb-unit) is unverified on a no-USB unit.
- **Missing.** Per-unit backups and inventory (item 3), a rehearsal (item 4), written acceptance (item 5), two migrations with a verified way back to TECHO5, and the hardware gates above.

### 21. Install guide, README and applicable upstream work

- **Evidence.** The [README](../README.md) states that no supported installation is available, and no install guide exists. [Upstream register](upstream.md): its "Sent upstream" column marks several entries as not sent and needing the owner.
- **Missing.** An install guide and README that match the evidence above, and the owner's decision on each applicable upstream change.
