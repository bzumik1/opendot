# Hardware variants

Two Echo Dots of the 5th generation can look the same and have different chips inside. This page shows which chips exist, how to find out what you have, and what OpenDot has tested on each.

**Short answer:** only the combination **TLV320ADC5140 + LP5036** has been seen on a real unit. For every other combination the drivers are there, but nobody has run them on hardware.

## What the words mean

| Word | Meaning |
|---|---|
| **Verified** | Seen on a real Echo, with a record in this repository. It covers only what the row says |
| **Simulated** | Runs against a software model or in QEMU |
| **Source only** | Known from TECHO5, echo64 or the driver source. No unit was seen |
| **Gated** | Switched off on purpose until a measurement or a decision exists |

## The two chips that differ

| | Microphone converter | LED ring controller |
|---|---|---|
| Variant seen on hardware | Texas Instruments **TLV320ADC5140** | Texas Instruments **LP5036** |
| Other variant | AKM **AK5704** | Lumissil **IS31FL3246** |

Whether the other two chips always come as a pair is not known. OpenDot detects each one on its own.

```mermaid
flowchart TD
  A["Which chips does the unit have?"] --> B{"TLV320ADC5140 and LP5036?"}
  B -->|"yes"| C["Best known unit. Voice and ring are still gated"]
  B -->|"no"| D{"AK5704 or IS31FL3246?"}
  D -->|"yes"| E["Never tried on hardware. Please report it, do not install"]
  D -->|"no"| F["Unknown board. Do not install"]
```

## What works on which chip

| | TLV320ADC5140 | AK5704 |
|---|---|---|
| Driver in the kernel | Yes | Yes |
| Driver starts on a real unit | **Verified** | Source only |
| Order of the channels | Ascending, taken from TECHO5 | Reversed, taken from TECHO5 |
| Offline analysis with `micprobe` | Simulated | Simulated |
| Capture for voice | **Gated** by the mute evidence | **Gated** by the mute evidence |
| Voice with the Action button only (`--button-only`) | Simulated | **Refused** by the agent before it opens the microphone |

| | LP5036 | IS31FL3246 |
|---|---|---|
| Driver in the kernel | Yes | Yes |
| Detected on a real unit, state read | **Verified** | Source only |
| Order of the colours in the driver | green, red, blue | red, green, blue |
| State when idle | Brightness 0 | Brightness 255 with all colours at 0. This is dark, not a fault |
| Showing states on the ring | Simulated | Simulated |
| Real light | **Gated**: no LED current is approved | **Gated**: no LED current is approved |
| Proposed limit | 26 of 255, waiting for the owner | None |

The details are in [mic.md](mic.md) and [peripherals.md](peripherals.md).

## The same on all units, as far as we know

| Part | Chip | State |
|---|---|---|
| Processor | MediaTek MT8519 | **Verified** |
| Speaker amplifier | MAX98396 | Chip answered: **verified**. Sound: **gated**, never played |
| Wi-Fi and Bluetooth | MT7663 | Wi-Fi: **verified**. Improv over Bluetooth: simulated |
| Light sensor | TSL2540 | Raw counts: **verified** once. Lux: not available, needs a calibration |
| Buttons and mute switch | Amazon CPLD | Single presses: **verified**. Which position is muted: **gated**, not proven |
| Accelerometer | ST LIS2DH12, according to one published probe | Source only. Its [kernel patch](accelerometer.md) is not in the image until a bench check |

## Why some parts are gated

| Gate | Why | What opens it |
|---|---|---|
| Microphone | A mistake would record while you believe it is muted | One continuous measurement and a decision by the owner ([mute evidence](mute-evidence.md)) |
| LED ring | Too much current can damage the LEDs or the board | A measured limit for each controller ([measurements](peripherals.md#measurements-still-needed)) |
| Speaker | A wrong setting can destroy the speaker | A supervised first test ([getting started](getting-started.md#6-first-quiet-speaker-test)) |

None of these gates has an option to skip it.

## Find out what you have

On an Echo that runs OpenDot:

```sh
opendot-ctl diagnostics --ssh root@ECHO
```

The lines **Converter** and **Ring** name the chips. If nobody has tested the combination, you also see a warning.

Without OpenDot you cannot tell from the outside, and neither the colour nor the date on the box is known to help.

**You have an AK5704 or an IS31FL3246?** This is useful. Open an issue with the output of the command above and remove nothing but private data. Do not try voice or the ring: the known measurements do not apply to your unit. Open points are tracked as items 10 and 11 in [release readiness](release-readiness.md#10-ak5704-and-tlv320adc5140).
