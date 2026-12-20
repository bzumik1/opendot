# Amplifier initialization

OpenDot carries [Linux patch 0006](../buildroot/patches/linux/0006-asoc-max98396-propagate-initialization-errors.patch) against the shared MAX98396 and MAX98397 driver. The bench board reported MAX98396 revision 0x41. The patch does not change the mixer routes, set volume limits or enable playback.

A failed software reset write now stops initialization even if the device could still answer a revision read. A successful write permits up to three revision reads. A response establishes communication only. It cannot prove the hardware actually reset. A part that rejects the reset transaction will fail to initialize.

After reset the component probe drops cached register values before configuring the chip. Regmap can cache a write before the bus reports an error. On a later bind, a masked update could otherwise skip the failed transfer. Discarding the cache can add physical reads. Resume keeps its saved configuration and runs cache synchronization only after reset succeeds. OpenDot currently builds without system suspend.

A failed configuration operation stops the component probe. In Linux 6.12.120 the error propagates through `soc_probe_component` and `snd_soc_bind_card` before `snd_card_register`. An ordinary I/O error can leave the entire sound card unavailable, including the microphones, until another bind or a reboot. There is no automatic bind retry in this change. A successful probe does not establish that the amplifier is silent. The runtime checks below still need physical verification.

## Offline check

Run `tools/amp-probe/run.sh /path/to/linux-6.12.120.tar.xz` with GNU tar, xz, patch and a host C compiler. The script checks the archive against the Buildroot hash, extracts the driver and header, applies 0006, 0007, 0009 and 0010 with zero fuzz and compiles the original and modified functions against simulated regmap and regulator operations.

The test compares the requested register operations for both chip types, all 16 voltage and current slot indices and both interleave settings. It fails each write or masked update in turn, checks the error and the absence of later operations, then repeats probe with a simulated stale cache. It also checks failed cache invalidation, delayed and missing revision responses and resume cleanup. On the HP host both the native and QEMU ARM64 runs passed 32 profiles, 720 failed operations, 720 subsequent binds and six resume cases.

The test counts calls, not physical I²C transfers. The mock does not implement the kernel register cache, power sequencing or actual silicon. A separate local ARM64 build compiled the codec and the MT8519 machine driver together with the playback limits from PR #26 at `9090a9f`. The [combined offline build](audio.md#combined-image) now includes the limits. Neither the combined kernel nor the new codec driver has run on an Echo.

## Playback transitions

[Linux patch 0007](../buildroot/patches/linux/0007-asoc-max98396-guard-playback-transitions.patch) checks the global enable bit when switching the amplifier on or off. Before enabling it, the driver reads the amplifier enable bit directly from the chip. After each global enable write it waits the existing 11–12 ms and reads the requested bit back, bypassing the register cache. It also checks regmap errors during audio format, sample rate, slot and input selection changes.

Linux 6.12.120 logs a failed DAPM widget event and can continue the power sequence. The driver therefore records the fault on the I²C device and requests reset on its own. The Cannoli MAX98396 device tree declares an active-low reset on GPIO 46. The driver requests logical 1, leaves reset asserted and switches ordinary regmap accesses to cache-only mode with the cache marked dirty. If there is no reset GPIO it makes a best-effort write of zero to global enable and retries the write on subsequent power-down events. Further DAC events, DAI configuration and input selection operations on that instance return an error. Reopening the PCM does not clear the fault.

A per-device mutex covers the DAC event and the DAI operations. The input selector releases it before asking DAPM to update power because DAPM may call the DAC event while holding its own lock. The latch lasts for the lifetime of the I²C driver instance. Reprobing that device creates a fresh instance. After a fault the system sleep callbacks leave the hardware and supply counts alone. Both driver objects also compiled in an isolated ARM64 build with system sleep enabled.

The same offline script builds [the playback harness](../tools/amp-probe/playback.c) from the patched functions. Native and emulated ARM64 runs covered both codec IDs, 130 injected operation errors, six mismatched hardware reads and four failures without a reset GPIO. Some simulated regmap reads may be cache hits on the board. The harness checks that simulated GPIO assertion occurs before return and that all seven entry points refuse further requests. It also exercises matching and changing formats while enabled, two sleep cycles after each fault, and a failed fallback write followed by a later stop request.

The mock checks lock ownership in a single thread. It cannot verify concurrent kernel scheduling, actual reset polarity, analog output, or silence during power transitions. GPIO assertion has no success result in this kernel. The power sequence can still report success to userspace. This change does not monitor a running stream, verify every mixer operation, or guarantee that a failed bus write without a working reset path silences the speaker. Do not treat these tests as authorization to enable playback on hardware.

## I²C shutdown and removal

[Linux patch 0009](../buildroot/patches/linux/0009-asoc-max98396-stop-on-shutdown-and-remove.patch) adds callbacks for orderly system shutdown and I²C driver removal. Both run under the playback mutex while the driver still owns the GPIO and supplies. They request global disable, wait for the existing settling interval after a successful write and verify the bit directly. Success and failure both block further enables and request hardware reset where available. A prior fault with reset asserted skips bus traffic. Without a reset line, a failed stop triggers a best-effort disable and a later stop retries it. The shutdown callback preserves the I²C core's default handling of a positive client IRQ.

The native and QEMU ARM64 harnesses each passed 120 cases across both codec IDs, initially enabled and disabled states, with and without reset, removal and shutdown with or without an IRQ. Each combination covers success, a failed write, a failed read, a mismatched read and persistent bus failure. A repeated stop checks behavior after the bus recovers. With persistent failure and no reset line the simulated enable bit can stay set.

These callbacks cannot report failure to the caller. The test ends before the kernel releases the GPIO. It establishes neither the pin level after release nor electrical silence. Card-only unbind, failed I²C probe, sudden power loss and emergency restart can bypass these callbacks. Playback remains disabled.

## Card removal

Linux 6.12.120 can unbind the sound card while the I²C driver stays bound. In `soc_cleanup_card_resources` the kernel disconnects the card, runs DAPM shutdown and flushes delayed work before removing the components. [Linux patch 0010](../buildroot/patches/linux/0010-asoc-max98396-verify-card-removal.patch) adds a final global disable and direct readback for both codec types at component removal, even when DAPM skipped the DAC event. A successful stop leaves a healthy codec available for the next bind.

On a failed stop, the existing fault path requests reset where available. A new component bind on the same I²C instance then fails with `-EIO` before software reset or configuration. This can leave the entire sound card unavailable, including its microphones. The latch survives card rebind and is lost when the I²C instance is destroyed. An ordinary initialization error without a playback fault still permits a fresh probe. A component that never finished probing can skip the removal callback.

Native and emulated ARM64 tests covered 40 card removals across both IDs, both initial enable states and both reset configurations. Eight clean stops permitted a new probe. The other 32 rejected it without bus traffic after a failed write, failed read, mismatched read or persistent bus failure. The playback harness substitutes a counted probe for the underlying initialization. The initialization harness separately runs the actual patched probe through the same wrapper. The codec and machine driver objects compiled for ARM64 with system sleep enabled and disabled. This does not exercise a live card disconnect or an actual speaker.
