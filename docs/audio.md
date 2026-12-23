# Audio output

This covers speaker output on the Cannoli bench unit with the MAX98396 amplifier for #21. Speaker playback needs the device tree property `opendot,playback-enabled`. **Without it every speaker PCM is refused.** The device tree of the installed system has it, and the one for systems started from RAM does not. It comes from one separate commit, which stays in only if Jakub accepts the [decision](#decision-for-jakub); reverting it turns playback off again. Nothing in this document has been played on an Echo under OpenDot.

Where to look:
- what is known, with its source: [Evidence](#evidence);
- the eight conditions and their state: [Conditions](#conditions-for-enabling-speaker-playback);
- limits for the first test and what Jakub is asked to accept: [Levels](#levels-for-the-first-quiet-test) and [Decision](#decision-for-jakub);
- the test itself: [first quiet playback test](speaker-first-test.md);
- the agent's side: [the speaker output](announcements.md#the-speaker-output).

## What was already there

The table lists the starting configuration before the OpenDot patches. The vendored echo64 sources remain unchanged.

| Part | Where | State |
|---|---|---|
| MT8519 AFE (memory interfaces, ETDM, interconnect) | `sound/soc/mediatek/mt8519/mt8519-afe-pcm.c` | built in (`SND_SOC_MT8519`) |
| `mendocino` machine driver, card `mt-snd-card` | `sound/soc/mediatek/mt8519/mendocino.c` | built in (`SND_SOC_MT8519_MENDOCINO`), selects `SND_SOC_MAX98396` |
| MAX98396 codec driver | mainline `sound/soc/codecs/max98396.c` of 6.12.120 | built in, `REGCACHE_RBTREE` |
| Amplifier node `amplifier@38` on `i2c3`, reset GPIO 46, supplies from `mt6395_vio18` | `mt8519-amazon-cannoli.dts` | `disabled`, enabled by `cannoli-board-probe` when the chip answers |
| `/sound`: `etdm2-out` → `max98396-aif1`, fixed I2S 96 kHz, 32 bit, 2 channels (`etdm2-out-force-on`) | `mt8519-amazon-cannoli.dts` | enabled by `cannoli-board-probe` |
| `alsa-utils`: `amixer`, `aplay`, `arecord`, `alsactl` | `opendot_cannoli_defconfig` | no ALSA init script, `/var/lib/alsa` empty |

The bench unit's Phase 5b boot log (`full-os-dmesg.log`, 2026-12-18) shows the probe on this board: `detected speaker amp: Maxim MAX98396`, `max98396 2-0038: max98396 revision ID: 0x41`, `Reset completed`, `ALSA device list: #0: mt-snd-card`. The [20 December preflight](recovery-limits.md#current-bench-access) confirmed the same chip and revision over pinned SSH. All 12 PCM substreams were closed during the check. The historical inventory of `echo1` recorded the same part under Fire OS without a revision. That unit is no longer available.

Playback would go `hw:0,1` (front end `DL2`) → AFE inputs `I40`/`I41` → outputs `O04`/`O05` → back end `ETDM2_OUT` → MAX98396. The output stage is the DAPM widget `Amp Enable` (`AMP_EN`, R20AF bit 0) on the codec's `HiFi Playback` stream; its `POST_PMU` event sets `GLOBAL_EN` (R210F bit 0) and its `PRE_PMD` event clears it. ASoC powers it only after the back end's `prepare` has succeeded (`__soc_pcm_prepare()`: link `prepare` before `snd_soc_dapm_stream_event()`).

## What was missing

1. **Safe levels.** `max98396_probe()` resets the chip, and the reset values are the loudest digital setting: `Digital Volume` (R2090) `0x00` is 0 dB, and `Speaker Volume` (R2091) `0x0B` is +15 dB of the +4 to +21 dB analog path. Nothing lowered or capped them.
2. **A check of the chip itself.** The codec's registers sit behind a regmap cache, so `amixer` and every ASoC read show what the kernel last wrote, not what the chip holds. A chip that reset itself (brown-out, a reset pulse) would be at 0 dB while ALSA still shows the safe values.
3. **The playback route.** The AFE switches `O04 I40 Switch` and `O05 I41 Switch` (`AFE_CONN4_1` bit 8, `AFE_CONN5_1` bit 9) are 0 after the driver loads. echo64 sets AFE switches from its own daemons (`mic/echo_mic_hw.c`); OpenDot ships none of them (decision of 2026-12-18 on #1: bare image).

## What this change adds

### Kernel patches `0002` and `0008`

`buildroot/patches/linux/0002-asoc-mt8519-mendocino-opendot-control-limits.patch` adds to echo64's `mendocino.c`:

**`late_probe`**, which ASoC runs after every component has probed and before `snd_card_register()`, so before any ALSA client can open the card. Any failure below fails it, and the card is not registered at all (no playback and no capture, rather than an amplifier without limits):
1. Patch `0008` clears playback permission on entry and requires the five control names in order, their exact initial values and limits, and all nine register check words from the profile below. A playback property carrying data is invalid.
2. Before any mixer write, the driver checks all five ALSA control definitions against the MAX98396 register fields on one component. It reads the chip directly to verify revision 0x41 and both enable bits clear.
3. Per control: `snd_soc_limit_volume()` sets the cap and clips; the control must then report the range `0..cap`; the initial value is written (an I2C error is returned as the error); a write of `cap + 1` through the same `put` an ALSA write takes must be refused with `EINVAL`; the value must read back as the initial one.
4. Every control is then read **from the chip** with `regmap_read_bypassed()` (under the regmap lock, cache untouched) and must equal both the cached value and its initial value.
5. Each `opendot,amp-registers` triplet (register, mask, value) is read from the chip the same way and must match. The DTS asks for the revision R21FF `0x41` (the bench unit's), `AMP_EN` 0 and `GLOBAL_EN` 0.
6. [Patch 0011](../buildroot/patches/linux/0011-asoc-mt8519-lock-speaker-switches.patch) requires each control to have a single active element with read and write access before setup. After the checks above, it clears ALSA write access for Safe Mode, Ramp Up and Ramp Down before card registration. Even a write of the existing value returns `EPERM`. Both volume controls retain their caps and write access. Internal kernel callbacks and direct chip access can still change the registers.
7. `opendot,playback-enabled` is read. One line reports the result: `OpenDot limits verified on 2-0038, speaker playback enabled`, or `disabled` without the property.

**Back end `ETDM2_OUT`** (`startup` and `prepare`, every front end that can reach the speaker goes through it):
- without `opendot,playback-enabled`, both return `EPERM`: no PCM reaches the amplifier, and `Amp Enable` is never powered;
- with it, `prepare` reads every limited control from the chip again and refuses with `EIO` on a read error, on a chip value that differs from the cache, on a value above its cap, or if Safe Mode or either ramp is off, before DAPM can power the output stage.

What this does not cover:
- the full comparison with the register cache runs at boot and at each `prepare`. A volume change within the caps can pass the periodic check even if the cached value differs.
- [Patches 0006 and 0007](amp-probe.md) check initialization, configuration and global enable errors, and [patch 0009](amp-probe.md#i²c-shutdown-and-removal) requests reset on orderly shutdown and I²C removal. [Patch 0010](amp-probe.md#card-removal) checks global disable when the sound card alone is removed. The electrical cutoff and actual silence remain unverified.
- [Patches 0020 to 0022](amp-probe.md#speaker-faults-and-manual-silence) add the fault and silence files, switch the amplifier off when its stream closes and enable the amplifier's own data monitor.
- [Patch 0012](amp-probe.md#periodic-monitoring) checks both enable bits, the gain limits and the three fixed switches during playback. Its 100 ms delay is provisional. No bench measurement bounds detection latency or proves that reset prevents damage.
- root can still reach the chip outside ALSA through `/dev/i2c-*` (`I2C_CHARDEV=y`) or debugfs; nothing in the image does.

### Device tree

`buildroot/board/cannoli/mt8519-amazon-cannoli-ro.dts`, `/sound`:

| Control | Register | ALSA range | Chip after reset | Initial | Cap |
|---|---|---|---|---|---|
| `Digital Volume` | R2090, inverted | 0..127, dB = −63.5 + 0.5 × value | 127 (0 dB) | 0 (register `0x7F`: mute, [evidence](#evidence)) | 67 (−30.0 dB) |
| `Speaker Volume` | R2091 | 0..17, dB = +4 + value | 11 (+15 dB) | 0 (+4 dB) | 1 (+5 dB) |
| `Safe Mode Switch` | R2092 bit 5 | 0..1 | 1 | 1 | none |
| `Ramp Up Switch` | R2092 bit 3 | 0..1 | 0 | 1 | none |
| `Ramp Down Switch` | R2092 bit 4 | 0..1 | 0 | 1 | none |

`opendot,amp-registers = <0x21ff 0xff 0x41 0x20af 0x01 0x00 0x210f 0x01 0x00>`, and an empty `opendot,playback-enabled`.
- `snd_soc_limit_volume()` refuses a cap of 0, so `Speaker Volume` cannot be pinned to its lowest step; one step above it is the tightest cap the API allows.
- The caps are a ceiling, not a calibration. With Safe Mode on, the datasheet says the amplifier ignores the volume control, so these two caps cannot be counted on as the limit ([Levels](#levels-for-the-first-quiet-test)).
- `amixer cset` clamps a value above the range to the maximum before it writes, so `amixer` cannot show that a cap refuses a value; `tools/od-alsactl` writes through the raw ALSA ioctl without clamping.

`buildroot/board/cannoli/check-sound-dtb.sh` checks the four properties with exactly these values and one empty `opendot,playback-enabled` in `/sound` and nowhere else (for both `dtc` 1.7 and 1.8 output); `post-image.sh` runs it on the built DTB and fails the build otherwise. With `--playback-disabled` as the third argument it requires that the property is absent; `post-image.sh` checks the RAM DTB that way. The checker of the [read-only session](#ram-only-checks-on-the-bench-unit-no-pcm-no-nand-write) uses it that way, so that session still refuses a DTB that allows playback.

### Root filesystem

This build omits the proposed `S45audio` startup script. No startup script should turn on the speaker routes during the read-only bench checks. The kernel still initializes the amplifier during probe.

### `tools/od-alsactl.c`

The general static helper for later mixer tests, where neither `libasound` nor `amixer` exists: `od-alsactl list`, `get NAME` (prints `min`, `max`, `values`), `put NAME VALUE` (one `SNDRV_CTL_IOCTL_ELEM_WRITE`, no clamping; prints `accepted` or `rejected … <errno>`). It never opens a PCM. `OD_ALSA_CTL` changes the device (default `/dev/snd/controlC0`).

The Session A build uses `-DOD_READ_ONLY`. Its only command is `get NAME` for the five limited controls and the two DL2 routes. It opens only `/dev/snd/controlC0` with `O_RDONLY`. It omits the write and list operations and ignores environment overrides. Before reading a value, the helper requires a readable, active control with one value and the expected range. Both volumes must be integers, including Speaker Volume with a cap of 1. The five switches must be booleans. Linux 6.12.120 `snd_soc_info_volsw` preserves the integer type for names ending in ` Volume`.

### Tests

`tools/test-audio.sh` (Linux, needs `dtc`, `fdtget`, `fdtput` and a C compiler with the kernel headers; `OPENDOT_OUT` moves its output, `out/audio-test/` by default):
- DTB cases through `check-sound-dtb.sh`: the current DTS passes, and with `--playback-disabled` it passes only without the property; `opendot,playback-enabled` missing, with a value, in another node, in a child node of `/sound` or in two nodes, no `/sound` limits, `Digital Volume` cap 68, initial 1, no `opendot,amp-registers` and revision `0x40` all fail;
- absence of `S45audio` and shell syntax of `check-sound-dtb.sh`;
- `od-alsactl` builds static with `-Wall -Wextra -Werror`, and its usage, number parsing, missing device, non-ALSA device and over-long name paths exit as expected. Its behaviour against a real card is only checked on the bench.

Run `tools/amp-probe/run.sh /path/to/linux-6.12.120.tar.xz` to test the patched machine driver with Linux volume operations and simulated hardware. Native and emulated ARM64 runs passed 100 refusal cases, including incorrect profiles, failed chip reads and mixer errors. The test runs Linux 6.12.120 `snd_ctl_elem_write` with simulated control lookup and locking and optional input validation disabled. It checks 12 refused switch writes across both playback settings, both volume maxima and above-limit refusals. It calls the internal mixer callback separately to verify that `prepare` still detects a disabled switch. Playback permission is simulated in memory only. These tests cannot measure speaker output.

## Combined image

The offline HP build at `13150e2` used a freshly unpacked Linux 6.12.120 tree and a cached Buildroot toolchain. It applied patches 0001 through 0007, including the machine driver limits from PR #26 and both MAX98396 patches. No local provisioning files were supplied. A repeat build with the extra post-image checks produced byte-identical outputs.

| Output | SHA-256 |
|---|---|
| Kernel | `5cdbb3839cabf10c09e2981657bc4d8ac1689a080743258ab16b5aa7266a2835` |
| Read-only DTB | `11389e9f9f9ebd496c572e90aa8c67f860d453bd2d2d0c36ffe555bceb9a83c0` |
| SquashFS | `1f97b0ce0192214f563c24e3fbf76b649d016c94d5c8eb9728c9f9f8217770b9` |
| System manifest | `d578f71cf214dad0db46b66e025612580b22a5860296d9b1340db3f34ac67dcd` |

A fresh kernel build with patch 0008 produced SHA-256 `16d5b52b0f338c669e2d3a2d687ffae6b1a584cea946c3e790cd5115364b9c60`. The other three hashes stayed unchanged. All 51 chosen-node checks and 22 audio checks passed.

The current post-image check also requires the component probe and removal symbols, I²C stop and shutdown symbols, the playback monitor symbol and the read-only switch message. The check was exercised locally with the compiled ARM64 objects and their symbol listings. It rejected each of four missing symbols and a removed message. The historical build above predates these checks.

The kernel and DTB total 11,341,557 bytes before packaging. That build checked the machine and codec configuration, five symbols in System.map and the amplifier verification message in the kernel. These checks detect stale builds but cannot establish runtime behavior. The DTB check also matches the board and sound node references to the amplifier and checks both descriptions of GPIO 46. The codec uses active-low reset and the board probe drives the raw level. Seven changed copies with incorrect routing or reset properties were refused. The post-image checks separately refused an old kernel, an old build tree and a leftover `S45audio`. The SquashFS listing contained no such script.

### Combined build through patch 0016

An offline build of the sources at `ebe8f4a` with the [build input checks](buildroot.md) used the cached toolchain and no local provisioning. A second build after removing both the Linux and stage 1 build directories reproduced all four hashes. A changed patch 0016 under the same name stopped the build. Restoring it reproduced the same files. The check on the embedded watchdog rejected the earlier kernel containing a supervisor that followed symbolic links for the reachability marker.

| Output | SHA-256 |
|---|---|
| Kernel | `c7f52bfdecaf39e7feb89141ba8b668a34c6dc6cf2a9f6c2916c55da345a8a33` |
| Read-only DTB | `11389e9f9f9ebd496c572e90aa8c67f860d453bd2d2d0c36ffe555bceb9a83c0` |
| SquashFS | `ec844938ca825da2163826fcd99e58216560b6b9167845bc45038f801733f17d` |
| System manifest | `79305ec59656984c899d30b03491e87be90c7f8c06aa58184178bd5d8a5db796` |

All 50 chosen-node checks, 37 audio checks and 24 system binding checks passed. Packaging with the pinned template from `b5a6c70` and a temporary RSA-4096 key produced an 11,361,646-byte FIT with 15 signed configurations. Changing one byte of the SquashFS at offset 4096 prevented signing. This was an offline test. The image was never booted on the bench and speaker playback remains disabled.

## Evidence

Each line is marked **cited** (a public source says it), **calculated** (from cited values) or **estimated** (an assumption is needed). "DS" is the MAX98396 datasheet 19-101016 Rev 1, 4/21, 172 pages, read from the [archived Maxim copy](https://web.archive.org/web/20220317223147id_/https://datasheets.maximintegrated.com/en/ds/MAX98396.pdf) (SHA-256 `fd7721269d730732f6ded6f10f43a911bdbd5d0871ab17541cc95b346b8d96fa`). It is not in the repository.

### Amplifier

- **Cited, DS p. 10–11.** PVDD: absolute maximum 22 V, operating 3.0–20 V. VBAT: absolute maximum 6 V, operating 3.0–5.5 V.
- **Cited, DS p. 15.** The minimum load is 3.2 Ω. The product page gives 20 W into 8 Ω at 19 V, so the amplifier can deliver far more than a small driver takes ([Analog Devices](https://www.analog.com/en/products/max98396.html)).
- **Cited, DS p. 54.** Output (dBV) = input (dBFS) + 3.68 + `SPK_GAIN_MAX` (dB). `SPK_GAIN_MAX` is `Speaker Volume` (R2091): 4 to 21 dB, 15 dB after reset.
- **Cited, DS p. 53 and the table of R2092.** Safe Mode attenuates the input by 18 dB and is on after reset "to protect any speaker connected to the device on power-up". While it is on, the settings of the digital volume are **ignored**. The two places disagree on the second ignored setting: p. 53 names the digital gain `SPK_GAIN`, the register table names `SPK_GAIN_MAX`. Which analog gain applies in Safe Mode is therefore open.
- **Cited, measured by TECHO5** on an Echo Show 5 with the same amplifier: clearing Safe Mode raised a 0.3 full-scale tone at the microphone from −47 to −15 dBFS, so Safe Mode took 32 dB away there (`echod/internal/hardware/speaker/paths_cronos.go`, [HuskerMinion/techo5](https://github.com/HuskerMinion/techo5) at `fe93be7`, MIT). **Our reading:** 18 dB of attenuation plus a fall of the analog gain from about 15 dB to its lowest value, 4 dB, gives 29 dB and fits best. The other gains would give 18 dB or less.
- **Cited, DS, table of R2090.** `0x7F` is digital mute. If Safe Mode ignores the volume, it ignores this mute as well.
- **Cited, DS p. 13.** Turn-off takes at most 100 µs without the volume ramp and at most 6 ms with it. Turn-on with the ramp takes at most 6 ms.
- **Cited, DS p. 39.** RESET low is the hardware shutdown: lowest power, no I²C, registers back to their reset values.
- **Cited, DS p. 76–77.** The clock monitor puts the amplifier into software shutdown when BCLK or LRCLK stops or is wrong. It is on in the driver, without automatic restart. On this board the clocks [run all the time](amp-probe.md#order-at-the-end-of-a-stream), so it catches broken clocks and not the end of a stream.
- **Cited, DS p. 75–76 and 117–118.** The data monitor does the same when the input stays at one value, or above a magnitude, for a set time. Patch 0022 and the DTS enable it: a value stuck above −54.2 dBFS, or a magnitude above −30.1 dBFS, for 256 ms.
- **Our reading, not cited.** The magnitude must stay above the threshold in every sample for 256 ms, which music and speech do not do because they cross zero. The text and figure 29 do not say so outright. If the chip follows the envelope instead, a steady sound above −30.1 dBFS switches the amplifier off and latches the fault until a reboot. That is safe but unwanted. The test tones and the agent's default ceiling therefore stay below the threshold. A trip shows as bit 0 of R2002 or R2007 in the kernel log.
- **Cited, DS p. 71, 78 and 118–119.** Overcurrent protection, thermal warning, foldback and shutdown, and a speaker power monitor are on after reset. They protect the amplifier and catch gross faults. They are not set for this driver.

### Supply

- **Cited, conflicting.** Amazon's compliance page for model C2N6L4 gives the adapter as [12.0 V DC, 1.25 A, 15 W](https://digprjsurvey.amazon.com/csad/help/node/TR7RlV0WehGNoLYxKM). TECHO5's `docs/hardware-cannoli.md` (commit `4d0e580`, MIT) says 15 V.
- **Not known.** What reaches PVDD and VBAT on the board. The amplifier can measure both itself. Patch 0020 makes the values readable while it is on, to one ADC step of 76 mV and 38 mV.

### Speaker

- **Cited.** One 1.73-inch driver; mains power 1.3 W idle, 2.4 W at medium and 3.9 W at maximum volume with music under Fire OS ([teardown by Brian Dorey, 28 November 2022](https://briandorey.com/post/echo-dot-5th-gen-smart-speaker-teardown)).
- **Estimated.** Fire OS therefore adds about 2.6 W at the mains at full volume. After losses the driver gets some part of that.
- **Cited: how loud this speaker is normally driven.** TECHO5's code for the Echo Dot 5 clears Safe Mode, leaves the digital volume at 0 dB and sets the analog gain to +14 dB, which it names as Fire OS's normal playback path. It allows up to +20 dB, "as far as anyone has listened" (`paths_cannoli.go`, same commit).
- **Calculated.** At +14 dB full scale is 17.68 dBV, 7.7 V RMS. This is what a working product asks of the same speaker and amplifier. It is not a rating: Fire OS and TECHO5 put an equaliser and limiters in front, which OpenDot does not have, so a loud low tone from OpenDot is not covered by it.
- **Not known.** No public source gives the impedance, the rated or peak power, the excursion limit or the resonance. echo64's `dsp/` (commit `f42fe4e`, GPL-2.0) and TECHO5 do not state them either.

### What other projects do

- **Cited.** echo64's `dsp/alsa/cannoli.conf` and TECHO5's `docs/hardware-cannoli.md` both play on card 0 device 1 (`DL2 Playback`), S16 stereo at 96 kHz. OpenDot uses the same device and format.
- echo64's `dsp/cannoli_dsp.c` contains an equaliser described as a fit with a stated error, limiters and thermal limits. **Our reading** is that it was fitted to Amazon's tuning, so nothing of it is used: no curve, no filter, no limit. No code was taken from either project for the speaker.

## Levels for the first quiet test

Three limits apply in series:

| Limit | Value | Enforced by | Counted on? |
|---|---|---|---|
| Digital ceiling | samples at most −31 dBFS (agent), −36 dBFS (test files) | agent, last step before ALSA; the test script plays only files with a known hash | yes, for what the agent and the test files play |
| Safe Mode | −18 dB | amplifier; locked for ALSA, checked at every start and every 100 ms | yes |
| `Digital Volume` ≤ 67, `Speaker Volume` ≤ 1 | −30 dB, +5 dB | machine driver, checked the same way | **no**, Safe Mode may ignore them |

**Calculated** from the formula above for a 1 kHz sine, with Safe Mode on, `Digital Volume` ignored, and the worst load the amplifier allows (3.2 Ω, resistive):

| Analog gain in Safe Mode | At −30 dBFS, 1 dB above the ceiling | At full scale, 0 dBFS |
|---|---|---|
| 4 dB (as programmed) | 9.6 mV, 0.03 mW | 0.30 V, 29 mW |
| 15 dB (reset value) | 34 mV, 0.4 mW | 1.08 V, 0.37 W |
| 21 dB (highest the chip has) | 68 mV, **1.5 mW** | 2.16 V, 1.5 W |

Voltages are RMS. A square wave or a constant value of the same peak doubles the power, so nothing at the ceiling exceeds **2.9 mW**. The test tones are 6 dB lower: at most 34 mV and 0.4 mW.

- **Margin (calculated).** Full scale in normal use is 7.7 V on this speaker. The ceiling is at most 68 mV: **41 dB less in the worst case**, 58 dB less with the likely gain of 4 dB. This margin replaces the missing driver data for the first test.
- **Cross-check (estimated).** 2.9 mW is about 900 times less than the 2.6 W Fire OS adds at the mains at full volume.
- **Loudness (estimated).** With a sensitivity of 85 dB at 2.83 V and 1 m, a typical value and not one of this driver, the ceiling gives 36 dB at 1 m with the likely gain, and 53 dB at most. The test tones are 6 dB below that. Expect a whisper close to the Echo and nothing across a room. If the amplifier does apply `Digital Volume` in Safe Mode, the output is 30 dB lower and inaudible.
- **The agent's ceiling is adjustable** from −60 to −12 dBFS (`--speaker-ceiling-dbfs`), above −31 dBFS only with a valid [speaker profile](rust-speaker-dsp.md#profile-format). At −12 dBFS the worst case is 92 mW for a sine and 184 mW for a square wave. Raise it only after the first test has shown the real gain. Above −31 dBFS the data monitor could trip, see [Amplifier](#amplifier): repeat the test with louder tones first, and raise the threshold in the DTS if it does.
- **Residual risk.** A root process that opens `hw:0,1` itself bypasses the agent's ceiling. Safe Mode then leaves the right column of the table, at most 1.5 W for a sine and 2.9 W for a square wave into 3.2 Ω. That is still 11 dB below full scale in normal use, but without the limiters that protect the driver from loud bass there.

## Open items

| Item | State |
|---|---|
| Speaker impedance, power, excursion, resonance | unknown, no public source |
| PVDD and VBAT on the board | readable in the first test |
| Analog gain in Safe Mode, and whether `Digital Volume` acts | decided by the first test |
| Which ETDM channel reaches the driver | the test files `left-36.wav` and `right-36.wav` show it |
| AFE switches before Linux | open. Without the property no speaker PCM can start whatever they hold. The agent and the test set both themselves |
| Clicks at start and stop | the ramps are on; to be heard in the first test |
| Power transitions | order set by patches 0007 and 0021, limits from DS p. 13; not observed |
| Thermal limits | the chip keeps its reset values: warnings at 120 °C, shutdown at 150 °C. No interrupt line is in the DT |
| Other revisions | only `0x41` is accepted. Another one leaves the board without a sound card |
| TAS2764 variant | its control names differ, so the card does not register |

## Conditions for enabling speaker playback

`opendot,playback-enabled` stays in `/sound` (and `check-sound-dtb.sh` requires it) only when all of these are documented, reviewed and accepted by Jakub. **They are not accepted yet.** The commit that adds the property is prepared for the decision below and must not be flashed without it.

| # | Condition | State on 21 December 2026 |
|---|---|---|
| 1 | **The speaker's data** from a source that can be cited: a datasheet, a marking on the part or a measurement on the unit | **Not met.** No public source. Proposed: accept the [calculated bound](#levels-for-the-first-quiet-test) instead, for the first test |
| 2 | **The supply**, measured on the unit | **Needs the unit.** Offline part done: patch 0020 reads PVDD and VBAT through the amplifier. First step of the test, with digital silence |
| 3 | **Caps derived from 1 and 2** with their margin written down | **Partly met.** Calculated for the worst load and the highest gain instead of from 1, and compared with the level of normal use. The result does not depend on PVDD, because the gain sets the level and not the supply |
| 4 | **Documented transitions**: order of `AMP_EN`, `GLOBAL_EN`, ramps and the ETDM clock at start and stop, observed at the lowest level | **Needs the unit.** Order fixed in the code: the clocks run from boot, `GLOBAL_EN` goes on after the checks and off when the stream closes ([patch 0021](amp-probe.md#order-at-the-end-of-a-stream)) |
| 5 | **Safe shutdown**: every stop and every error path leaves `GLOBAL_EN` 0 or the amplifier in reset | **Met offline**, by simulation: patches 0007, 0009, 0010, 0012, 0020 and 0021, and the agent closes the device after every stream |
| 6 | **An independent way to silence the amplifier** that does not depend on ALSA or user space, documented and tested | **Offline part done.** [`speaker_silence`](amp-probe.md#speaker-faults-and-manual-silence) needs no ALSA. It pulls the reset line and also clears `GLOBAL_EN` over I²C, so one of the two is enough, but a process must write the file. The kernel monitor acts without user space, on faults only: a player that hangs leaves the amplifier on until its process ends. The plug is the last resort. The effect of the reset line needs the unit; the [test](speaker-first-test.md#steps) checks it before the first sound |
| 7 | **Speaker protection**, or a written decision on why the caps suffice | **Decision proposed** [below](#decision-for-jakub). There is no thermal or excursion model and no limiter |
| 8 | **Monitoring during a stream** | **Met offline.** The kernel checks the registers every 100 ms, the chip checks clocks and data, and the agent reads the fault file while it plays |

**After a kernel panic** the amplifier is not switched off at once. DMA can repeat the last buffer, 80 ms with the agent, until `panic=5` resets the board after 5 s. The clocks run on, so the clock monitor does not end it; the data monitor would only stop a stuck or very loud signal. The level stays under the limits above. A handler that touched the GPIO during a panic was left out on purpose, because it could take a lock and prevent the reset. After the reset the amplifier driver holds the chip in reset before it configures it.

Amazon's speaker tuning stays out in every case, and so does all of echo64's `dsp/`: its volume table matches the one attributed to Amazon and its safety limits fail open ([reasons](audio-dsp-aec.md#speaker-dsp-excluded)).

## Decision for Jakub

**Question: may the image include the commit that enables playback, for the [first quiet test](speaker-first-test.md) and for answers at the −31 dBFS ceiling?**

**A yes applies to more than one test.** There is one installed device tree, so every image and update package built with the commit allows playback, on every unit that gets it. Only systems started from RAM stay silent. Nothing in the image enforces that the quiet test comes before the first answer; only the procedure does. The kernel limits hold in both cases, and the agent plays nothing unless it is started with `--output speaker`.

Saying yes accepts these points:
1. **The driver's data stay unknown** (conditions 1 and 7). The evidence instead is a calculation: at most 2.9 mW at the ceiling, in the worst case the amplifier allows. It holds as long as sound comes only from the agent or the test files.
2. **Supply, transitions and the reset line are first checked on the unit** (conditions 2, 4 and 6). The reset line is tried with the amplifier off. That it also ends a sounding tone is tried only in the last audible step. The first stream is digital silence and stops itself on a fault or a supply outside the limits.
3. **A root process can still play louder** than the ceiling: up to 1.5 W for a sine and 2.9 W for a square wave into 3.2 Ω in the worst case. A search of the board files and the agent found no other program that opens the speaker PCM.
4. **Answers will be very quiet**, a whisper next to the Echo. `--speaker-ceiling-dbfs -12` adds 18 dB, but only with a valid [speaker profile](rust-speaker-dsp.md#profile-format); without one the ceiling stays at −31 dBFS. With the gain that fits the evidence best, even full scale in Safe Mode is only about as loud as speech (66 dB at 1 m, estimated). Normal loudness therefore needs a second decision after the test: Safe Mode off with new caps, a limiter against loud bass, and a new review.

Saying no costs only the sound: revert the commit `Allow speaker playback`. The image then refuses speaker PCM, and an agent started with `--output speaker` does not start its speaker.

### How the commit is built into this tree

The commit is `653141b` "Allow speaker playback" from `t3-hp/speaker-output`. The integrated tree contains it with one addition for its second device tree:

- **The installed device tree** (`mt8519-amazon-cannoli-ro.dts`) has the property, and `post-image.sh` stops the build when it is missing or in a second place.
- **The RAM device tree** (`mt8519-amazon-cannoli-ram.dts`) includes the installed one and deletes the property again with `/delete-property/`. `post-image.sh` checks it with `--playback-disabled`, so a system started from RAM refuses every speaker PCM. The comparison of the two device trees takes exactly that one line out of the installed side, so any other difference still stops the build.
- **The agent needs no change.** The installed satellite has the speaker output and stays silent without `--output speaker`. No file of the image sets that option: `/etc/opendot/satellite.args` is not in the image, and `post-build.sh` deletes a left-over one. With this device tree that one option, stored in `userdata` as `opendot/satellite.args`, starts playback at the −31 dBFS ceiling. Look at that file on a unit before it gets an image with the commit.
- Having the commit in the tree is not the yes above. An image with it goes to an Echo only after Jakub has answered the question.

## RAM-only checks on the bench unit (no PCM, no NAND write)

**Not cleared for hardware.** These are proposed checks only. The previous RAM test image did not establish NAND write protection before shell access, watchdog handoff or silence during power transitions. A new review of the exact RAM image is still required.

Session A needs a DTB without `opendot,playback-enabled`. That is `mt8519-amazon-cannoli-ram.dtb`, which the Image workflow uses too. The checker refuses the installed DTB, which has the property, and the init refuses to start its protocol on it.

Session A uses a separate [PID 1](../tools/ram-audio-init.sh). It exposes no shell, accepts one report request and one read request and has no deadline override. The kernel still initializes the chip and programs the mixer during probe. Only the diagnostic helper is read-only. There is no PCM open. Session B requires a separate image and review before any operator mixer writes. Both sessions require Jakub's go and an independent review of the exact artifacts. These sessions need restored and tested USB recovery on the bench unit.

The watchdog feeder must open the character device and successfully write before the protocol starts. PID 1 checks that the feeder is alive before each mixer read. After receiving `READ` and again after the mixer checks, it removes the last write marker and waits up to seven one-second intervals for the feeder to publish it again after a successful write. A stalled feeder with an old marker cannot pass. The separate 900 s timer stops feeding and requests a reset. An early mount or watchdog discovery failure prevents the 900 s timer from starting. The board may then reset earlier on an inherited watchdog or stay powered. Successful writes and a live process cannot establish timer expiry on the board. The NAND gate requires exactly eight MTD flag files, the expected partition names in order, every flag equal to `0x0`, the expected offset of `ubi0` on mtd7 and no attached ubi0. It also checks the disabled playback property is absent, the card is listed and the kernel reported successful verification. These conditions are checked before offering reads, after the operator request and after the last read.

At each of those three checks PID 1 compares the live sound node with the expected big-endian cells. It requires all 20 bytes of `opendot,control-max` (67, 1, 1, 1, 1) and all 36 bytes of `opendot,amp-registers` (address, mask and expected value for each of the three registers). The initial report prints the same byte dumps that passed comparison. Missing data, changed values and extra bytes cause refusal. These are configuration checks. Only the kernel probe reads the amplifier registers.

`sh tools/test-watchdog-handover.sh audio` extracts the init from a generated overlay using a stand-in for mkimage. It builds the helper with the native compiler on ARM64 and `aarch64-linux-gnu-gcc` elsewhere. Set `AUDIO_CC` to select another ARM64 compiler. It runs in bubblewrap with fake mounts, simulated control reads, shortened timers and pipes in place of serial I/O. It exercises NAND, watchdog, card, command framing and mixer failures. The diagnostic requires the read-only switch message followed by the disabled playback message, each exactly once. It checks the pair in the initial log, immediately before reading the mixer and again in the final log. Other unrelated lines can occur between them. A probe retry or a truncated log can cause a refusal.

### Local kernel and diagnostic build

The local Buildroot run used the sources at `5e7ed7a`, a fresh Linux build directory and cached tools and packages. It applied patches 0009 through 0011 and compiled the agent. The Image and DTB together use 11,341,557 bytes before packaging. A repeat build reproduced all four checksums. The system binding checker accepted both the current and previous kernel with their respective SquashFS files and rejected both swapped pairs. These are local results with no device provisioning.

| Input or output | SHA-256 |
| --- | --- |
| Image | `e6c0cf43b2a33289c5e8a22ed6d909cafa1c7031ca9fedbd3bcad7525530f608` |
| DTB | `11389e9f9f9ebd496c572e90aa8c67f860d453bd2d2d0c36ffe555bceb9a83c0` |
| SquashFS | `5e7bf7ef00b3bc52242cf95065fe596001371190a310e1fe67be32cdf934d580` |
| System manifest | `01e6d1a05794b6fc8035a3f19723ff8b0f0e8799c3b40e76c28fadc111ec0b91` |
| Read-only helper | `c53adb85fbd3b8c512fe508809f8707dc407fea6e713a53b261a8b6f4a425997` |
| Diagnostic init | `6f6a97929d93a4028f9763ae7b6110d768fd89aef23c79bb8ffbb1d10acc1d44` |
| RAM FIT | `10b5188abae734d0e5682048375f0a5f8d2db4327827bfe2b4ec74c1cd8363ff` |

The RAM FIT in this table used the diagnostic init from that build. Repeat packaging produced identical bytes. Both the builder and the independent checker refused the earlier 0008 kernel. The local FIT is unsigned and has no hardware clearance.

A subsequent local kernel build including patch 0012 produced Image SHA-256 `330f97592527ca82d49d180c63cb7d869d48ba73dbc2eebf91495f6858533753`. The DTB, SquashFS and manifest retained the hashes above. With the same helper and init, the RAM FIT hash became `be134ce8747a3eef2f702bd088462cec25fa7b8c93a1da4e36219127c001f4dc`. The updated post-image check rejected the previous kernel built through patch 0011 because it lacked the monitor symbol. Repeating the 0012 build and RAM packaging reproduced the hashes. The diagnostic keeps playback off, so it cannot exercise the monitor.

Rebuilding stage 1 with the [stricter reachability marker check](bootctl.md) changed the Image hash to `f0e645fdfdbf69b6b2b8edfe7c7bb70459a7dc9a3bfcb2b8c8cb2c60766e9427` and the unsigned RAM FIT hash to `58152bdf18c2a3bfd26b914c135649434c558dda841e116f24827187c2a44ae5`. The two FIT packages matched byte for byte and passed offline verification. The RAM diagnostic replaces the normal init and does not start the stage 1 watchdog.

The live property checks were packaged with the kernel and DTB from the [combined build through patch 0016](#combined-build-through-patch-0016). Repeat packaging produced identical bytes. The local unsigned artifacts had these SHA-256 values.

| Artifact | SHA-256 |
| --- | --- |
| Read-only helper | `c2be57c63cb6b02bc7b742083ff751b202c3ff4dd71ae45d4d65936aff0bf66e` |
| Diagnostic init | `269d10c2391d93505b98c083a89a1240d5682f470eeff86b468cf56cb03f1aa0` |
| RAM FIT | `5284c5f62280afd23b7a4a57c9126b99956a5294532e95126577a3b74006ad9e` |

### Offline verification of the Session A FIT

Run the [checker](../tools/check-ram-audio-fit.py) from a trusted checkout of the reviewed commit on Linux. Use Python 3.11 or newer, libzstd, GNU readelf, dtc and fdtget with raw output support. Supply the original reviewed files separately from the FIT. Check their origins and hashes against the manifest first.

```sh
python3 -IB tools/check-ram-audio-fit.py audio-ram.itb cannoli-612-Image mt8519-amazon-cannoli-ram.dtb od-alsactl-ro
```

For audio diagnostic builds, the builder looks for both driver messages in the Image before packaging. The checker independently requires both message formats with their newline and terminating NUL. These checks detect stale inputs. They cannot establish that the driver ran or that the switches remained locked.

The checker verifies the single boot configuration, component hashes, addresses, compression and the uncompressed kernel. It compares the DTB byte for byte, checks the sound limits and requires eight read-only partitions in order and both boot-state writers disabled in the DTB. It compares the entire decompressed overlay with a newc archive constructed from the reviewed init and helper, including paths, modes, ownership and trailer. It checks the static ARM64 helper and the stage-1 file layout. Save the five printed SHA-256 values with the manifest. The FIT is unsigned. Matching inputs cannot establish their provenance or prove electrical safety.

The Image workflow runs `sh tools/test-ram-audio-board.sh IMAGE DTB HELPER` against the Buildroot outputs. It rebuilds the FIT with each deliberately altered DTB and supplies the same altered file for comparison. The checker must reject a writable UBI partition, a slot supplied through the source DTB, a disabled watchdog, either enabled boot-state writer, enabled playback, a digital volume limit of 68 or a zero mask for register `0x20af` even when all image hashes match.

Run `python3 -IB tools/test-ram-audio-fit.py IMAGE DTB HELPER` to repeat the Image workflow’s payload checks. It compares two builds, verifies a separately assembled archive and rejects changes to the init, helper, metadata, configuration, load address and hashes. The tests rebuild the FIT after changing the archive or removing either driver message from the kernel so that its hashes still match. Each modified kernel also serves as the comparison input. Additional cases cover a second archive, a second gzip member and a truncated gzip trailer.

On 21 December 2026, the payload and board-DTB checks were repeated offline from `f2e31cb` against two frozen baseline snapshots, `default` and `observer`, which share one DTB and differ in the kernel Image. After the helper build, both snapshots ran the board test and the FIT payload test using the read-only helper. Both baselines were accepted. In each, all 8 altered DTBs were refused and all 22 FIT checks passed with no failures, and the snapshot inputs were unchanged afterwards. This simulated regression covers the unsigned RAM FITs only and is separate from the signed OTA FITs. It is not a boot or hardware clearance.

To use these exact inputs in the virtual mixer test, add `--mixer-dir NEW_DIRECTORY`. The checker writes the verified init, helper, BusyBox and musl loader to a new directory alongside the two binary sound properties read from the verified DTB. The mixer test copies those properties into the virtual board. Older export directories without the properties must be regenerated. Set both `MIXER_STAGE1` and `MIXER_OVERLAY` to that directory. The offline check looks for applet names and links. The guest test exercises the actual BusyBox commands on the simulated board.

### ARM64 mixer and serial test

Run `sh tools/player-loop/ci/mixer.sh` after the `aloop` job's sysroot and kernel steps in `.github/workflows/voice-input.yml`, with the same `ALOOP_IMAGE`. The host needs a static AArch64 C toolchain, by default `aarch64-linux-gnu-gcc`. Set both `MIXER_STAGE1` and `MIXER_OVERLAY` to the new checker export directory to run the packaged BusyBox, init and helper instead of the CI builds.

The [guest](../tools/player-loop/ci/mixer-init) boots Linux with snd-aloop and no network. A [fixture](../tools/player-loop/ci/mixer.c) adds ALSA user controls on the virtual card. It starts the unmodified diagnostic init as a child in a separate root, sends `REPORT` and `READ` through a pseudoterminal and checks the answers. ALSA handles the control lookup and read ioctls. The fixture supplies the mount results, board files, both kernel verification messages and a dummy watchdog. Only the fixture sets up and removes controls.

Both the CI configuration and the extracted FIT above passed all eleven scenarios locally. Two valid route combinations returned seven values. A raised digital cap, a boolean speaker volume, Safe Mode off, an inactive ramp, a stereo ramp and a missing route each stopped the session. Changing the device tree volume limit between the prompt and the read request resulted in refusal with zero mixer readings. Clearing the register mask after the first reading resulted in refusal after all seven readings. The last case injects a synthetic MAX98396 `-EREMOTEIO` message into the guest kernel log after the first value arrives. All seven values remain correct, but the diagnostic must return the new message in the final log and refuse the session. The fixture subscribed to ALSA control changes and received no events during the sessions. It read back the initial values after each scenario and found every PCM substream closed at the end. The test does not boot the Cannoli kernel, exercise the USB gadget driver or measure the amplifier.

### Offline replay with the Mute diagnostic kernel

On 21 December 2026 the Session A tools from `5d24592` packaged the kernel from the offline build with `OPENDOT_MUTE_DIAG=1` and `OPENDOT_UL9_BUTTON=1`. The external RAM overlay supplies the diagnostic init and static read-only helper. This FIT does not include the system SquashFS or run the Action agent. The helper used Buildroot AArch64 GCC 14.3.0 with `-static -O2 -Wall -Wextra -Werror -DOD_READ_ONLY`. U-Boot mkimage 2026.10 produced a 5,753,424-byte unsigned RAM FIT.

| Input or output | SHA-256 |
| --- | --- |
| Image | `3e85f8c240b619da1ec04c25d811d25865c84a67cb0720ba7ca3761d27c6117c` |
| DTB | `11389e9f9f9ebd496c572e90aa8c67f860d453bd2d2d0c36ffe555bceb9a83c0` |
| Helper | `c2be57c63cb6b02bc7b742083ff751b202c3ff4dd71ae45d4d65936aff0bf66e` |
| Overlay init | `269d10c2391d93505b98c083a89a1240d5682f470eeff86b468cf56cb03f1aa0` |
| RAM FIT | `6ca2d7118660c5e607786f701c34ca2bb3bcae5cfa28b3518b3302c22420f47d` |

The board check accepted the original and rejected all eight altered DTBs. All 22 payload checks passed. The separate mixer guest used its own virtual kernel with the BusyBox, musl loader, init, helper and sound properties extracted by the checker from this FIT. All 11 scenarios passed, with two accepted route sets and nine refusals. The fixture found no control changes and all PCM substreams ended closed. This exercise cannot establish physical Mute timing, speaker safety or recovery. It did not boot the Cannoli kernel.

### Why RAM

A RAM session starts the new kernel and DTB without touching `boot_*`, `system_*`, `cache` or `uboot_*`. Shown on this unit: Phase 3 Bench Run 1 (`docs/mainline-uboot.md` section 3.9: four RAM U-Boot loads and four `fastboot boot` Linux boots, no NAND write, ended by a power cut at the plug) and the Phase 4b pre-write verification (section 3.11: a RAM Linux with tools added by `--extra-bin`); the later flasher sessions (Phase 5b, PR #20, PR #22) used the same RAM U-Boot path. Not shown: what a warm reset out of the RAM Linux (the deadman's sysrq `b`) does to Design A's next decision. Each session therefore ends with a power cut at the plug before the deadman can fire; the deadman is only the last resort.

### Preconditions for Session A

Any precondition not met means no session.
1. **Artifacts with origin and SHA-256**, listed in a manifest kept outside the repository with the session's notes:
   - `cannoli-612-Image` and `mt8519-amazon-cannoli-ram.dtb` from a clean local build of the reviewed commit (commit in the manifest; CI uploads no binaries), checked against the `SHA256SUMS` of that build; `check-sound-dtb.sh dtc DTB --playback-disabled` passes on the DTB;
   - `od-alsactl-ro` built by `tools/test-audio.sh` from the same commit on arm64 Linux (static; compiler and its version in the manifest);
   - `audio-ram.itb` from `tools/make-ram-linux-fit.sh --image cannoli-612-Image --dtb mt8519-amazon-cannoli-ram.dtb --out audio-ram.itb --audio-read-only od-alsactl-ro` (`mkimage` and `dtc` versions in the manifest); two runs give the same SHA-256;
   - the RAM U-Boot the later bench sessions used: the BL2 download image `uboot-phase4b-ram-bl2.img` (`c7cf1a31305a6662a1c30c1c752e01e78ec150366d96b2ca7baef6a2ccaf832a`) of `u-boot-phase3-ram-linux.bin` `1703c46201365eae4e7abd45632fca7ec458efd85be5e56ea865448f7b2c2a21` (PR #17), loaded by the Phase 1 USB loader as in those sessions.
   - Check both full hashes even if the filename matches. Several archived builds use the same binary name. The Phase 4b download image is 434,176 bytes and contains the exact 430,096-byte binary once at byte offset 204.
2. **Exact contents.** Run the [offline verification](#offline-verification-of-the-session-a-fit). Extract the ramdisk and compare `init` and `usr/sbin/od-alsactl-ro` byte for byte with the reviewed inputs. Check the ELF architecture and static linkage. The builder checks the ARM64 header, static linkage and identifying strings to catch accidental substitution of the writable helper. This cannot authenticate an executable. Check the built-in stage-1 BusyBox supports `dd`, `od -An -v -tx1`, `tr`, `dmesg` and the applets called by the init. Verify that only the reviewed helper and init are in the overlay apart from directories.
3. **The unit's state.** Before the cold start, run the [read-only audio preflight](recovery-limits.md#current-bench-access) against the NAND-booted bench. Require kernel `6.12.120-echo64`, normal slot `a`, handoff sequence 7, no trial, zero failures and `boot_a=match boot_b=match`. These are the handoff and two PR #22 FITs from [the watchdog bench run](mainline-uboot.md#316-trial-reachability-gate-and-genuine-watchdog-fallback-2026-12-18-p). Any difference or missing evidence stops the session.
4. **A person at the plug** for the whole session, with the smart plug or the plug itself in hand, and a clock: the session must end with the power cut no later than 10 minutes after `fastboot boot` (the deadman fires at 15).
5. In the RAM U-Boot only `getvar` and `fastboot boot audio-ram.itb`: no `ab-dryrun`, `nand-probe`, `ubi-attach`, `nonrst-set`, `ab-chosen` or any other command that touches the NAND or `NONRST_REG2`.

### Session A: cold silent start, reads only

The unit starts from a cold power-on (at least 10 s without power) into the USB loader. Use a serial terminal with the Mac port in raw mode, local echo disabled and LF line endings. A second newline from CRLF can cause refusal. Avoid echoing the log back to the device. Send each request once. Do not queue requests. On any unexpected result, stop and cut the power.
1. **Whole log first.** Send `REPORT` followed by LF and save the entire response on the Mac. Require the final line `RAM audio awaiting READ`. It must contain no line with `error`, `fail`, `timeout`, `nack` or `-EIO`/`-ETIMEDOUT`/`-ENXIO`/`-EREMOTEIO` from `i2c`, `mt65xx`, `max98396`, `mt8519-mendocino`, `mt8519-afe` or `cannoli-board-probe`, and no `Reset failed`. Any I2C error in the log: **stop**.
2. **Pair.** `cat /proc/version` equals the `Linux version` line of the manifest's `Image`. `busybox od -An -tx1` of `/proc/device-tree/sound/opendot,control-max` and `…/opendot,amp-registers` matches the DTS; `/proc/device-tree/sound/opendot,playback-enabled` does not exist.
3. **Amplifier.** The saved log shows `detected speaker amp: Maxim MAX98396`, `max98396 2-0038: max98396 revision ID: 0x41`, `Reset completed`, the five lines `Digital Volume: 0, limit 67`, `Speaker Volume: 0, limit 1`, `Safe Mode Switch: 1, limit 1`, `Ramp Up Switch: 1, limit 1`, `Ramp Down Switch: 1, limit 1`, the three lines `amplifier register 0x21ff: 0x41`, `0x20af: …` (bit 0 clear), `0x210f: 0x0`, and `OpenDot limits verified on 2-0038, speaker playback disabled`. `cat /proc/asound/cards` lists `mt-snd-card`.
4. **Reads.** Only after 1–3 pass, send `READ` followed by LF. Require all five controls (`Digital Volume min=0 max=67 values=0`, `Speaker Volume min=0 max=1 values=0`, `values=1` for the three switches) and both route readings for `O04 I40 Switch` and `O05 I41 Switch`. Record both values. Require `RAM audio final log`, a second full log meeting steps 1 and 3, then `RAM audio complete`. Save both logs even on refusal. The init also takes a fresh snapshot immediately before the reads. The automated error filter covers the patterns from step 1 and cannot replace reviewing the logs. A refusal, lost connection or missing line ends the session.
5. **End.** Power cut at the plug, at least 10 s without power, then power on **without the USB loader running**, so the unit starts from NAND. The `/chosen` line must again read slot `a`, seq 7, no trial, fail count 0, and SSH must answer with the bench host key. Anything else stops further work and goes to Jakub.

For kernels with patches 0010 and 0011, also require `OpenDot Safe Mode and ramp switches are read-only` before the limits message. Older session reports cannot verify the new access policy. The read-only helper checks values and readability only.

### Session B: writes to the mixer (later)

Only after Session A passed, its results are on the PR, and a new `reviewer` pass and go. The Session A image cannot run this procedure. A separate plan must cover the writable helper, the same safety checks and the same end as Session A.
1. Session A's steps 1–4 again.
2. `od-alsactl put 'Digital Volume' 68`, then `od-alsactl put 'Speaker Volume' 2`: each must print `rejected … Invalid argument` and exit 1. **If either is accepted, cut the power at once**: no further command, no corrective write. Then `get` both: `values=0`.
3. `od-alsactl put 'O04 I40 Switch' 1` and `put 'O05 I41 Switch' 1`, then `get` both: `values=1`. No PCM is opened, so `Amp Enable` stays off.
4. End as in Session A, step 5.

**Results** go to the PR: the saved log, every `od-alsactl` output, the `/chosen` lines before and after, and the manifest.

Any NAND install of this image (for example into slot `b`) is a separate procedure. It needs its own exact restore from verified backups, invariant W1 of `docs/mainline-uboot.md` (the record says `active = a` with `b` not `BOOTABLE`, written and read back before the first write to `boot_b` or `system_b`) and its own `risk-reviewer` pass. BusyBox `reboot` cannot pass `try-b`; Design A trials used a small static helper (section 3.13).
