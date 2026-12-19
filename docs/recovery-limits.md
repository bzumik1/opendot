# Project status and recovery limits

**There is no supported installation for an Echo.** This guide describes the evidence available on 19 December 2026. A successful build, a signed test image or a passing simulator run does not qualify a device for migration. The [production checklist](https://github.com/bzumik1/opendot/issues/21) remains open.

## Which system was tested?

| Environment | Evidence | What remains unknown |
| --- | --- | --- |
| USB test unit, development bootloader | On 18 December, both OpenDot OS slots reached userspace. Both bootloader slots held OpenDot. The bench showed fallback after a bad hash, an unconfirmed trial and real watchdog expiry. See [boot records](mainline-uboot.md), sections 3.12–3.16, including the kernel at `a9b18fe` in 3.16. | There was no TECHO5 fallback in those slots. These runs did not exercise release signatures or Linux committing the slot record on NAND. |
| No-USB unit (`echo1`), vendor loader | TECHO5 in B is the intended default and must remain usable. The [stock-loader proposal](buildroot.md) depends on a one-time A boot. | No OpenDot boot or return to TECHO5 after a failed OpenDot trial has been demonstrated here. A reset proves nothing about which slot the vendor loader will select. |
| Integrated Buildroot image | The [integration record](cannoli-integration-20261219.md) covers an offline build of `04a71a7`. The [signing tests](fit-signatures.md) use temporary keys. | No production key or signed boot chain has been demonstrated on an Echo. |
| Home Assistant Core and ARM64 QEMU | The [update trials](ota-rounds.md) at `bee1e71` exercised 50 installs and 25 rollbacks on each of two paths. Core controlled a file-backed simulator. A separate guest used [Linux UBI on synthetic NAND](ubi-current-results.md). | Core did not control the NAND guest. Neither path booted the delivered kernel on hardware. [Weekly reads](weekly-boot-reads.md) also remain a lab feature. |

## How a boot can fail

1. **Loader and policy.** The default `uboot` image expects the slot information supplied by OpenDot U-Boot. Under the vendor loader the missing information causes a stage 1 reset. The `stock-loader` development image has the same filenames. Check the [embedded policy and system binding](buildroot.md#system-binding). Never sign a stock-loader build for production.
2. **FIT selection.** With the proposed signed loader, an invalid FIT can fall back in the same boot only if the record is valid and another bootable slot passes verification. Otherwise the loader stops. The [deployment analysis](fit-signatures.md#5-deployment-is-out-of-scope) relies on USB RAM recovery in that case. No equivalent rescue has been shown without USB. Do not rely on a UART console.
3. **Root filesystem.** U-Boot checks the FIT. Linux stage 1 checks the paired SquashFS against the manifest inside the kernel. A mismatched pair resets even if the FIT is valid. Recovery then depends on the boot record and later boot decisions.
4. **Reachability and commit.** In the current supervisor, a trial needs remote confirmation before 300 seconds of uptime. A normal update trial also needs a commit acknowledgement by the 900-second boot deadline. The second clock starts at boot too. A successful SSH connection alone cannot make a slot permanent. The [record protocol](bootctl.md#device-health-before-a-write) requires both copies to be read back before notifying the supervisor. A reset after just one complete new copy can already select the new slot. Watchdog expiry alone therefore does not prove rollback. This interruption was tested on synthetic NAND with simulated reset state. The current read-only image has no installed updater to perform this transaction.
5. **Network loss.** Committed boots use local liveness. After connectivity has existed in that boot, an uninterrupted hour of network loss can trigger one orderly restart. A continuing outage alone cannot repeat it until connectivity has returned. See [Wi-Fi recovery](wifi-recovery.md) for the observed failure and recovery attempts.

## Before any migration

- Preserve the original per-unit backups and a working return path. Establish board, storage, firmware and loader compatibility separately for each unit. Bench logs are historical observations, never a sequence to replay on a different unit.
- Rehearse the entire no-USB migration and restoration on the USB bench under independent risk review. The no-USB unit needs a separate inventory, explicit written acceptance of the risk of loss and approval for the specific operation. Neither is implied by this guide.
- Prove both signed slots and recovery on hardware, including the case where neither slot verifies. Retest USB recovery after the bootloader change. Resolve bootloader updates, release-key custody and rotation, rollback protection and trust below U-Boot.
- Record 20 consecutive cold boots, 200 physical power cuts during commit with zero unbootable outcomes, and 50 alternating updates with rollback from Home Assistant on hardware. Section 7.2 of the boot record documents five consecutive cold boots in one development run. The [simulated cuts](bootctl.md#simulation-is-not-a-power-cut-test) count toward none of the 200.
- Verify microphones, amplifier routing and safe levels, mute, buttons, both ring variants, sensors, wake word, Assist and network recovery on the target hardware. The [virtual player](player-loop.md) tests audio samples on a loopback cable. The installed service has no live voice session.

Keep the development USB console physically protected. It grants root access without a password. Writable unsigned `userdata` can change SSH authorization. Keep backups, logs, signing material and local configuration private. Do not distribute images built with personal settings. See [upstream sources and changes](upstream.md).
