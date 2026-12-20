# Amplifier initialization

OpenDot carries [Linux patch 0006](../buildroot/patches/linux/0006-asoc-max98396-propagate-initialization-errors.patch) against the shared MAX98396 and MAX98397 driver. The bench board reported MAX98396 revision 0x41. The patch does not change the mixer routes, set volume limits or enable playback.

A failed software reset write now stops initialization even if the device could still answer a revision read. A successful write permits up to three revision reads. A response establishes communication only. It cannot prove the hardware actually reset. A part that rejects the reset transaction will fail to initialize.

After reset the component probe drops cached register values before configuring the chip. Regmap can cache a write before the bus reports an error. On a later bind, a masked update could otherwise skip the failed transfer. Discarding the cache can add physical reads. Resume keeps its saved configuration and runs cache synchronization only after reset succeeds. OpenDot currently builds without system suspend.

A failed configuration operation stops the component probe. In Linux 6.12.120 the error propagates through `soc_probe_component` and `snd_soc_bind_card` before `snd_card_register`. An ordinary I/O error can leave the entire sound card unavailable, including the microphones, until another bind or a reboot. There is no automatic bind retry in this change. A successful probe does not establish that the amplifier is silent. Runtime format changes, stream start and stop, and the independent hardware cutoff still need separate verification.

## Offline check

Run `tools/amp-probe/run.sh /path/to/linux-6.12.120.tar.xz` with GNU tar, xz, patch and a host C compiler. The script checks the archive against the Buildroot hash, extracts the driver and header, applies 0006 with zero fuzz and compiles the original and modified functions against simulated regmap and regulator operations.

The test compares the requested register operations for both chip types, all 16 voltage and current slot indices and both interleave settings. It fails each write or masked update in turn, checks the error and the absence of later operations, then repeats probe with a simulated stale cache. It also checks failed cache invalidation, delayed and missing revision responses and resume cleanup. On the HP host both the native and QEMU ARM64 runs passed 32 profiles, 720 failed operations, 720 subsequent binds and six resume cases.

The test counts calls, not physical I²C transfers. The mock does not implement the kernel register cache, power sequencing or actual silicon. A separate local ARM64 build compiled the codec and the MT8519 machine driver together with the playback limits from PR #26 at `9090a9f`. That patch is separate. Neither the combined kernel nor the new codec driver has run on an Echo.
