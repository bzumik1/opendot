# Echo Dot Max (`macaroon`): hardware bring-up notes

Research on running Linux on the Amazon Echo Dot Max (1st Gen, 2025). Nothing here boots yet: no console output has been captured, no USB device has appeared, and we know of no public unlock or root for this device. OpenDot itself supports only [`cannoli`](../../hardware.md).

Status on 2026-12-28: the nine bottom test pads are measured, three USB tests found no device, and UART has not been tried. The unit runs its factory Vega OS and is kept offline.

> **Warning:** pad `4` carries the full **+18 V** of the power adapter. Insulate it before probing or soldering anything near it. A short to a neighbouring pad can destroy the SoC and a connected computer.

## Provenance

| Status | Meaning |
|---|---|
| **Measured** | Read with an ANENG Q1 multimeter on our retail unit, 2026-12-28 |
| **Seen on our unit** | Visible on the PCB of our retail unit |
| **FCC photo** | Visible in the public FCC exhibits, which show an earlier board revision |
| **DTS** | Read from Amazon's GPL kernel source. It says what the software expects, not what was seen on the board |
| **Hypothesis** | An inference, not confirmed |

## 1. Identification

| Item | Value |
|---|---|
| Product | Amazon Echo Dot Max (1st Gen, 2025) |
| Codename | `macaroon` |
| Model | `MA49CA` |
| FCC ID | `2A4DH-4935`, exhibits at [fccid.io](https://fccid.io/2A4DH-4935) |
| Main board | `SS6380A_MB_V3` (FCC photo) |
| I/O board | `SS6380A_IOB V4` (seen on our unit); `SS6380A_IOB V3` (FCC photo) |
| Factory system | Vega OS on Linux 6.1 |

## 2. Hardware from the kernel source

The source is Amazon's public package `Echo_Dot_Max_source_release_1571.tar.gz`, Linux 6.1. `macaroon-mp.dts` includes `macaroon-dvt-pvt.dts`, which includes `macaroon.dtsi`. Every row is DTS unless it says otherwise.

| Part | Value |
|---|---|
| SoC | Amazon AZ3 (`azma11`), ARM64 |
| RAM | About 1 GiB; usable range `0x3e000000` bytes from `0x2000000` |
| Storage | Raw NAND with MTD (`/dev/mtd0`, `/dev/mtd1`) and UBI volumes |
| Speaker amplifiers | TI `TAS5805M` and `TAS5815M` |
| Microphone ADC | TI `TLV320ADC5140` |
| Wi-Fi and Bluetooth | MediaTek `MT7902` over SDIO |
| Zigbee and Thread | `mediatek,ZBcontrol` on SPI3 |
| LED ring | ISSI `IS31FL3246`, 12 RGB LEDs, on the AON IPC I2C bus |
| Serial console | `uart_dw0` (`ttyS0`), `921600 8N1`, `earlycon=uart8250,mmio32,0xb2010000` |
| USB | `usb0`, `dr_mode = "peripheral"`, high-speed, UTMI PHY |

Updates are `.swu` files for `swupdate-2022.12`. The root filesystem is `squashfs-zstd`. [firebreak](https://github.com/Gamer92000/firebreak/blob/67508dc67772cb85a365153347021cdaad804814/docs/devices.md#macaroon) lists the images in each update.

## 3. I/O board revisions

The I/O board holds the DC jack and the test pads. In the photos below, everything outside the board is masked out.

| | `SS6380A_IOB V3` | `SS6380A_IOB V4` |
|---|---|---|
| Source | FCC photo (EVT) | Seen on our unit (retail production) |
| 4-pin power header on the back | Fitted | Not populated (DNP), only its pads remain |
| Link to `SS6380A_MB_V3` | 20-pin FFC `SS6380A_IOB_MLB_LINK_FPC_V3` and the 4-pin header | 20-pin FFC only, for power and all signals |

`SS6380A_IOB V4`, front, with the 20-pin FFC connector at the left. The wires and the residue around the pads are from the USB tests:

![Front of the SS6380A_IOB V4 board](images/iob-v4-front.jpg)

`SS6380A_IOB V4`, back, with the row of four empty header pads left of the notch. The board's 2D code is blacked out:

![Back of the SS6380A_IOB V4 board](images/iob-v4-back.jpg)

## 4. Bottom test pads

Nine gold pads sit next to the DC jack. They are reachable under the rubber foot without opening the enclosure. The numbers are ours, seen from below with the DC jack at the top:

```text
                             +-------------------+
                             |      DC jack      |
                             +-------------------+
Inner row (left to right):        [1]  [2]  [3]
Outer arc (left to right):   [4]  [5]  [6]  [7]  [8]  [9]
```

![Numbered test pads 1 to 9](images/pads-numbered.png)

### 4.1 Observed PCB and electrical facts

All values are measured against pad `3` (`GND`).

- **DC voltage:** device powered, black probe on `3`, red probe on the pad.
- **Diode test:** power cable unplugged, red probe on `3`, black probe on the pad. "Reversed" means black on `3`, red on the pad.

| Pad | DC voltage | Diode test | Diode test, reversed |
|---|---|---|---|
| `1` | +1.8 V | 0.78 V | Not measured |
| `2` | +0.4 mV (about 0 V) | 0.90 V | Not measured |
| `3` | 0 V (reference) | Reference | Reference |
| `4` | **+18 V** | Not measured | Not measured |
| `5` | +180 mV | `0L` (open) | Not measured |
| `6` | +1.8 V | 0.78 V | Not measured |
| `7` | +1.8 V | 0.78 V | Not measured |
| `8` | +160 mV, during boot and idle | 0.78 V | 2.1 V |
| `9` | +170 mV, during boot and idle | 0.78 V | 2.1 to 2.2 V |

Resistance with the power cable unplugged:

| Pair | Result |
|---|---|
| `6` ↔ `7` | 1.3 MΩ |
| `8` ↔ `9` | 1.3 MΩ |
| `2` ↔ `3` | 3.2 MΩ |
| `5` ↔ every other pad | `0L` (open) |
| `4` ↔ `7` | Rises slowly, consistent with a capacitor charging |
| Metal bezel of the DC jack ↔ every pad | No connection, so the bezel is not usable as `GND` |

Traces visible in the FCC photos of the **V3** board, not traced on our V4 board:

| Pads | Trace |
|---|---|
| `1`, `5`, `6`, `7` | Narrow signal traces |
| `2` | Wider than the signal traces |
| `3` | Joins the ground plane |
| `4` | Wide copper from the centre pin of the DC jack |
| `8`, `9` | Closely routed pair flanked by ground vias |

**Superseded first round:** the first voltages were taken against pad `5`, wrongly assumed to be `GND`. Pad `5` floats, so those values are invalid and cannot be converted; for example, pad `4` read +11.8 V and pads `2` and `3` read negative. Do not use pad `5` as a reference. Check a reference with the power off before measuring against it.

### 4.2 Hypotheses

| Pad | Likely function | Confidence | Basis |
|---|---|---|---|
| `3` | `GND` | Confirmed | Joins the ground plane; readings against it are consistent |
| `4` | `V_IN`, +18 V | Confirmed | Measured; copper from the DC jack |
| `8`, `9` | USB `D+` and `D−`, polarity unknown | Likely | Routed as a differential pair between ground vias; matching readings |
| `2` | USB `VBUS` input | Possible, unverified | Wide trace; about 0 V with no USB connected |
| `6`, `7` | 1.8 V UART `TX`/`RX`, or I2C | Possible | Both at 1.8 V with matching readings |
| `1` | 1.8 V rail or a strap | Unknown | At 1.8 V, narrow trace |
| `5` | Open or not populated (DNP) | Possible | `0L` to every other pad |

- Do not apply a hard +5 V to pad `2` without first verifying its function and limiting the current.
- The diode test does not separate USB from UART: `1`, `6`, `7`, `8` and `9` all read 0.78 V.
- The voltage on `8` and `9` does not prove USB either: the open pad `5` reads nearly the same.

## 5. USB tests, 2026-12-28

A Mac polled `ioreg -p IOUSB` during each start. "Vol+", "Vol−" and "Mute" mean the button was held while power was connected.

| Test | `GND` | `D+` (green) | `D−` (white) | `+5 V` | Starts tried | Polling | Result |
|---|---|---|---|---|---|---|---|
| 1 | `3` | `9` | `8` | Disconnected | Normal, Vol+, Vol−, Mute | 10 Hz | No USB enumeration |
| 2 | `3` | `8` | `9` | Disconnected | Normal, Vol+, Vol−, Mute | 20 Hz | No USB enumeration |
| 3 | `3` | `8` | `9` | `2` | Normal | 20 Hz | No USB enumeration |

- **Test 2** swapped the data wires. The multimeter showed no shorts beforehand. The cable's USB-A plug went through a USB-C adapter.
- **Test 3** was started by the owner and is not recommended without current limiting. The device booted normally and showed no damage.

These results do not rule out USB on `8` and `9`. The data lines may be interrupted on the production board, USB may be disabled in the production firmware, the boot ROM may need another trigger, or a solder joint may be bad. The button starts were not repeated with `+5 V` connected.

## 6. Next steps

1. With the `SS6380A_IOB V4` board detached, check continuity from pads `8`, `9` and `2` to the pins of the 20-pin FFC connector. This shows whether unpopulated (DNP) series resistors interrupt the lines.
2. Capture the `ttyS0` boot log with a true **1.8 V** USB-UART adapter, not a 3.3 V one. Insulate pad `4`, connect adapter `GND` to `3` and adapter `RX` to `6`, then try `7`. Use `921600 8N1` and leave the adapter's `TX` and `VCC` disconnected.
