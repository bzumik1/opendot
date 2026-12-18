# Audio output

Speaker playback and volume on `cannoli` with the MAX98396 amplifier (`echo1` and the USB bench unit), offline work for #21 "Audio out". Nothing here has played a sound on any Echo yet; the bench procedure at the end is the next step and runs only after its own review.

## What was already there

Everything below comes unchanged from echo64 (`buildroot/board/cannoli/echo64/`, `docs/upstream.md`):

| Part | Where | State |
|---|---|---|
| MT8519 AFE (memory interfaces, ETDM, interconnect) | `sound/soc/mediatek/mt8519/mt8519-afe-pcm.c` | built in (`SND_SOC_MT8519`) |
| `mendocino` machine driver, card `mt-snd-card` | `sound/soc/mediatek/mt8519/mendocino.c` | built in (`SND_SOC_MT8519_MENDOCINO`), selects `SND_SOC_MAX98396` |
| MAX98396 codec driver | mainline `sound/soc/codecs/max98396.c` of 6.12.120 | built in |
| Amplifier node `max98396@38` on `i2c3`, reset GPIO 46, supplies from `mt6395_vio18` | `mt8519-amazon-cannoli.dts` | `disabled`, enabled by `cannoli-board-probe` when the chip answers |
| `/sound`: `etdm2-out` → `max98396-aif1`, fixed I2S 96 kHz, 32 bit, 2 channels (`etdm2-out-force-on`) | `mt8519-amazon-cannoli.dts` | enabled by `cannoli-board-probe` |
| `alsa-utils`: `amixer`, `aplay`, `arecord`, `alsactl` | `opendot_cannoli_defconfig` | no ALSA init script, `/var/lib/alsa` empty |

The bench unit's Phase 5b boot log (`full-os-dmesg.log`, 2026-12-18) shows the probe working on this board: `detected speaker amp: Maxim MAX98396`, `max98396 2-0038: max98396 revision ID: 0x41`, `Reset completed`, `ALSA device list: #0: mt-snd-card`. `echo1` has the same SKU (MAX98396 at `3-0038` under Fire OS, `research/echo1-inventory.md` on the Mac). No PCM was ever opened.

Playback goes `hw:0,1` (front end `DL2`) → AFE inputs `I40`/`I41` → outputs `O04`/`O05` → `ETDM2_OUT` → MAX98396. The MAX98396's output stage is the DAPM widget `Amp Enable` on the `HiFi Playback` stream: it is powered only while a PCM plays through it.

## What was missing

1. **Safe levels.** `max98396_probe()` resets the chip, and the reset values are the loudest digital setting: `Digital Volume` (R2090) `0x00` is 0 dB, and `Speaker Volume` (R2091) `0x0B` is +15 dB of the +4 to +21 dB analog path. Nothing lowered them, and nothing capped them, so the first `aplay` would have played at 0 dB digital, +15 dB analog.
2. **The playback route.** The AFE switches `O04 I40 Switch` and `O05 I41 Switch` (`AFE_CONN4_1` bit 8, `AFE_CONN5_1` bit 9) are 0 after the driver loads, so `DL2` has no path to `ETDM2_OUT`. echo64 sets AFE switches from its own daemons (`mic/echo_mic_hw.c` sets `O30 I40`/`O31 I41` for its echo reference); OpenDot ships none of them (decision of 2026-12-18 on #1: bare image, no `echod`, no echo64 `dsp/` or `mic/`).

## What this change adds

### Kernel: limits from the device tree (`0002`)

`buildroot/patches/linux/0002-asoc-mt8519-mendocino-opendot-control-limits.patch` gives the `mendocino` card a `late_probe`. ASoC calls it after every component has probed (so the codec's controls exist) and before `snd_card_register()`, so no ALSA client can open the card before it has run. For each entry of three parallel properties on `/sound` it:
1. looks the control up by name (`snd_soc_card_get_kcontrol()`);
2. sets `platform_max` with `snd_soc_limit_volume()`, which also clips the current value;
3. writes the initial value and reads it back, after checking that the control is an integer or boolean control whose range now reads `0..max`.

Any failure (a missing or malformed property list, a control that is not there, a value that does not read back) fails `late_probe`, so the card is not registered at all: no playback rather than playback without limits. Without the properties, the driver behaves as echo64's.

`buildroot/board/cannoli/mt8519-amazon-cannoli-ro.dts`:

| Control | Register | ALSA range | Chip after reset | Initial | Cap |
|---|---|---|---|---|---|
| `Digital Volume` | R2090, inverted | 0..127, dB = −63.5 + 0.5 × value | 127 (0 dB) | 0 (−63.5 dB; the TLV marks it as mute) | 67 (−30.0 dB) |
| `Speaker Volume` | R2091 | 0..17, dB = +4 + value | 11 (+15 dB) | 0 (+4 dB) | 1 (+5 dB) |
| `Safe Mode Switch` | R2092 bit 5 | 0..1 | 1 | 1 | none |
| `Ramp Up Switch` | R2092 bit 3 | 0..1 | 0 | 1 | none |
| `Ramp Down Switch` | R2092 bit 4 | 0..1 | 0 | 1 | none |

- With a cap, `amixer` sees the range `0..cap`; a write above it fails with `EINVAL` (`snd_soc_put_volsw()`), so `amixer sset 'Digital Volume' 100%` means −30 dB. The cap holds until the next boot, also against `alsactl restore`.
- `snd_soc_limit_volume()` refuses a cap of 0, so `Speaker Volume` cannot be pinned to its lowest step; one step (+1 dB) above it is the tightest cap the API allows.
- The caps are a ceiling for the first bench run, not a calibration: they are not derived from the speaker, the supply or any Amazon data. They change only with the bench results below and another review.
- They bind ALSA clients only. Root can still reach the chip through `/dev/i2c-*` (`I2C_CHARDEV=y`) or debugfs; nothing in the image does.
- `post-image.sh` fails the build if the DTB's `/sound` lacks these three properties with exactly these values.

### Rootfs: `S45audio`

`buildroot/board/cannoli/rootfs-overlay/etc/init.d/S45audio` turns on `O04 I40 Switch` and `O05 I41 Switch` once at boot and logs the routes and both volumes to the kernel log (`audio: routes on/on, Digital Volume 0, Speaker Volume 0`). Without the card it logs that and does nothing. It opens no PCM and writes no volume, so the amplifier stays powered down.

### Not added on purpose

- No playback at boot: no audio daemon, no sound files, no `alsactl` state, no startup chime.
- No DSP, equaliser, limiter or speaker model. Amazon's speaker tuning is proprietary and stays out; echo64's `dsp/cannoli_dsp` (driver EQ, multiband limiter, "thermal caps") is outside the bare image, and its parameters would need their own provenance review.
- No sample-rate conversion: the back end is fixed at 96 kHz, 32 bit, stereo; clients use that format on `hw:0,1`, or `plughw:0,1` to convert in `alsa-lib`.

## Using it

```sh
amixer -c 0 cget name='Digital Volume'
amixer -c 0 cset name='Digital Volume' 40
amixer -c 0 sset 'Digital Volume' 50%
amixer -c 0 cset name='Digital Volume' 0
aplay -D hw:0,1 -f S32_LE -r 96000 -c 2 file.wav
```

## Not documented

What this work could not establish from the repository, upstream, TECHO5, WallView or the bench logs; none of it is guessed in the code:

1. **The speaker**: impedance, rated and peak power, excursion limit, resonance. Without them the caps cannot be turned into a safe power.
2. **The amplifier's PVDD** on `cannoli`: the DT names only `mt6395_vio18` for `avdd`/`dvdd`/`dvddio`. The output voltage at a given setting is unknown.
3. **Whether R2090 `0x7F` is silence** or only −63.5 dB; the driver's TLV calls it mute.
4. **What `Safe Mode` does** on the MAX98396; the driver only names the bit.
5. **The chip's thermal settings**: they stay at reset (warning 1 and 2 at 120 °C, shutdown at 150 °C, foldback on); whether they suit this board and enclosure is unknown, and no driver path reports a thermal event (no IRQ line in the DT).
6. **Speaker protection**: the MAX98396 measures voltage and current (`VI Sense`), but nothing in Linux uses it; the only protection is the cap.
7. **Channels**: whether `cannoli` has one speaker and which ETDM channel reaches it (`DAI Sel Mux`, and the probe's `PCM_RX_SRC1`/`SRC2` writes).
8. **The AFE switches before Linux**: whether the vendor loader or mainline U-Boot leaves `O04`/`O05` set; `S45audio` sets them either way.
9. **Pops** when `Amp Enable` powers up and down with the ramps on.
10. **Other SKU**: on a TAS2764 board the control names differ, so `late_probe` fails and the card (playback and microphones) does not register until that SKU gets its own limits.
11. **`ADC TEMP`**: whether the MAX98396's temperature readback gives a meaningful value outside playback.

## Bench procedure (USB bench unit only)

Not on `echo1`, and not before an independent `reviewer` pass on this procedure and Jakub's go in the executing thread, as for PR #20. It installs into the inactive slot and runs as a trial that is never committed, so every reset ends back on slot a.

**Lock and coordination.** `Start` on #1 with the way back below. Flasher sessions have no network; every SSH step runs under `tools/echo-lock.sh root@BENCH acquire "<agent> · audio bench"` and ends with `release`.

**Inputs.**
- The `opendot-cannoli` CI artifact of this PR: `cannoli-612-Image`, `mt8519-amazon-cannoli-ro.dtb`, `system-cannoli-base.sqfs`, checked against `SHA256SUMS`.
- A `boot_b` FIT packed from that `Image` and DTB as `cannoli-612-phase5b-boot.itb` was (`docs/mainline-uboot.md`, Phase 5b: `kernel-1`, `fdt-1`, no ramdisk overlay).
- Test signals made on the Mac, no recorded audio: `python3 -I -c 'import math,struct,wave
for name,amp in (("silence",0.0),("tone",0.1)):
    w=wave.open(f"/tmp/{name}.wav","wb"); w.setnchannels(2); w.setsampwidth(4); w.setframerate(96000)
    w.writeframes(b"".join(struct.pack("<ii",*(2*[int(amp*2147483647*math.sin(2*math.pi*1000*n/96000))])) for n in range(2*96000))); w.close()'` gives 2 s of silence and 2 s of a 1 kHz sine at −20 dBFS, 96 kHz, 32 bit, stereo. A 60 s tone for step 6 is the same with `range(60*96000)`.
- A person next to the unit for every step that opens a PCM, the smart plug within reach, and a contact or IR thermometer for the case above the speaker.

**Stop rules, at every step.** Stop, end the PCM (`Ctrl-C`, then `amixer -c 0 cset name='Digital Volume' 0`) and go to step 8 on any of: a `max98396`, `mendocino`, `mt8519-afe-pcm` or `audio:` error in `dmesg`; a new `max98396 ... Reset` line; a buzz, rattle, crackle or distortion; a case temperature rise above 10 °C over the step 2 baseline; any thermal zone rising more than 10 °C over its baseline; the person asking to stop.

1. **Install.** A RAM flasher session (section 3.12 of `docs/mainline-uboot.md`) writes `boot_b` and `system_b` and verifies both by SHA-256 read-back; nothing else is written. Cold boot (slot a, the current image), then `reboot try-b`.
2. **Silent checks** (no PCM). `/chosen/opendot,slot` is `b`, trial. `dmesg | grep -E 'mendocino|max98396|board-probe|audio:'` shows the amp detected, five `mt8519-mendocino` lines (`Digital Volume: 0, limit 67`, `Speaker Volume: 0, limit 1`, `Safe Mode Switch: 1, limit 1`, `Ramp Up Switch: 1, limit 1`, `Ramp Down Switch: 1, limit 1`) and `audio: routes on/on, Digital Volume 0, Speaker Volume 0`. `amixer -c 0 cget` shows `max=67` / `values=0` for `Digital Volume`, `max=1` / `values=0` for `Speaker Volume`, and `on` for the three switches. Record `cat /sys/class/thermal/thermal_zone*/temp`, `amixer -c 0 cget name='ADC TEMP'` and the case temperature as the baseline.
3. **Caps hold.** `amixer -c 0 cset name='Digital Volume' 68` and `cset name='Speaker Volume' 2` both fail; the values read back unchanged.
4. **Silence.** `Digital Volume` 0: `aplay -D hw:0,1 -f S32_LE -r 96000 -c 2 /tmp/silence.wav`, then `/tmp/tone.wav`. Note any pop at start and end; the tone at 0 should be inaudible or nearly so (item 3 above).
5. **Steps.** With `/tmp/tone.wav` each time: `Digital Volume` 20 (−53.5 dB), 40 (−43.5 dB), 55 (−36 dB), 67 (−30 dB), `Speaker Volume` 0. Record for each what is heard, any `dmesg` line and the case temperature. Then once `Speaker Volume` 1 at `Digital Volume` 40, and back to 0.
6. **Thermal at the cap.** `Digital Volume` 67, `Speaker Volume` 0: the 60 s tone once, with thermal zones and `ADC TEMP` read every 10 s from a second SSH session and the case temperature at the end. Then 5 minutes of rest and one more reading.
7. **Mute and power-down.** During a 60 s tone, `amixer -c 0 cset name='Digital Volume' 0`: the tone must stop (ramp) within a second; then end `aplay` and check that `/sys/kernel/debug/asoc/mt-snd-card/*/dapm/Amp Enable` (if present) reads `Off`.
8. **Way back.** `reboot -f` (or a power cut): the trial was never committed, so the unit boots slot a with the previous image; check `/chosen/opendot,slot` is `a`. `boot_b`/`system_b` keep the test image until the next install; to restore them, a flasher session writes the previous images (PR #20's `system-cannoli-base.sqfs` `a1982ab6…` and `cannoli-612-phase5b-boot.itb` `9e02a5d6…`). Release the lock, `Done` on #1 with the readings.

**Results go to the PR**: every reading of steps 2–7, what was heard at each step, and which of the "Not documented" items they answer. Raising a cap, or using `echo1`, is a new change with its own review.
