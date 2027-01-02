# Architecture

How OpenDot starts, updates itself, protects the speaker and talks to Home Assistant. The page is for people who want to understand or change OpenDot. To set one up, read [Getting started](getting-started.md).

**This is the design, not a list of proven features.** No supported installation exists ([recovery limits](recovery-limits.md)). Each section says what ran on a real Echo and what ran only in a lab.

| Section | Question it answers |
|---|---|
| [The parts](#the-parts) | What runs where? |
| [Boot chain](#boot-chain) | What checks what, from power-on to the agent? |
| [Choosing a slot](#choosing-a-slot) | How does the Echo get back to a good system? |
| [Updates over Wi-Fi](#updates-over-wi-fi) | How is a new system written without risking the old one? |
| [Audio and speaker safety](#audio-and-speaker-safety) | What keeps the speaker quiet and safe? |
| [Microphones and mute](#microphones-and-mute) | Who can hear what, and when? |
| [Home Assistant](#home-assistant) | Which connection and which entities? |

## The parts

```mermaid
flowchart TD
  subgraph PC["Your computer"]
    CTL["opendot-ctl: checks and guides"]
    WEB["Web flasher in the browser"]
  end
  subgraph HA["Home Assistant"]
    ESPH["ESPHome integration"]
    OTA["OpenDot update integration"]
    CON["opendot-ota-controller"]
  end
  subgraph DOT["Echo Dot 5"]
    AGENT["opendot-agent"]
    CTRL["Update receiver over SSH"]
    WD["opendot-watchdogd"]
    IMP["Improv service, optional"]
  end
  WEB -->|"USB, once"| DOT
  CTL -->|"SSH or serial, reads only"| DOT
  ESPH <-->|"Port 6053, Noise encryption"| AGENT
  OTA --> CON
  CON -->|"SSH with two single-purpose keys"| CTRL
  ESPH -.->|"Bluetooth, Wi-Fi setup"| IMP
```

- **`opendot-agent`** is one Rust program. It is the ESPHome device that Home Assistant sees.
- **`opendot-watchdogd`** feeds the hardware watchdog only while the system is healthy. If it stops, the Echo restarts.
- **The updater never runs inside the agent.** It has its own keys and its own process.
- **`opendot-ctl`** only reads ([reference](opendot-ctl.md)).

## Boot chain

Every stage starts only the next one. Green parts are built by OpenDot, grey ones by Amazon. OpenDot never writes BL2.

```mermaid
flowchart TD
  ROM["Boot ROM and BL2, made by Amazon"]
  UA["U-Boot in uboot_a"]
  UB["U-Boot in uboot_b"]
  REC[("Slot record: two copies in volume cache")]
  FA["FIT in boot_a: kernel, device tree, stage 1"]
  FB["FIT in boot_b: kernel, device tree, stage 1"]
  S1["Stage 1: checks SquashFS size and SHA-256"]
  SYS["Root file system: system_a or system_b, read-only"]
  LINUX["Linux with watchdog, Wi-Fi, SSH and agent"]
  GUARD["UBI write guard in the kernel"]
  RESET["Reset, the failure is counted"]

  ROM -->|"choice not documented"| UA
  ROM -->|"choice not documented"| UB
  REC -->|"read only"| UA
  REC -->|"read only"| UB
  UA --> FA
  UA --> FB
  UB --> FA
  UB --> FB
  FA --> S1
  FB --> S1
  S1 -->|"digest matches the manifest"| SYS
  S1 -->|"digest differs"| RESET
  SYS --> LINUX
  LINUX --- GUARD

  classDef own fill:#d9f2e3,stroke:#1b7f4b,color:#10301f
  classDef foreign fill:#eeeeee,stroke:#666666,color:#222222
  classDef stop fill:#fbe3d6,stroke:#b3541e,color:#3d1c08
  class UA,UB,REC,FA,FB,S1,SYS,LINUX,GUARD own
  class ROM foreign
  class RESET stop
```

| Stage | Checks | Result of a failure |
|---|---|---|
| BL2 | Amazon's own checks | Unknown. Which U-Boot copy it picks, and whether it tries the other one, is an open question ([mainline-uboot.md](mainline-uboot.md)) |
| U-Boot | Slot record, then the hashes of the FIT. An enforcing build also checks an RSA-4096 signature ([fit-signatures.md](fit-signatures.md)) | It tries the other slot |
| Stage 1 | The SquashFS against the manifest inside the FIT. This binds kernel and root file system together | Reset. After three failed starts U-Boot uses the other slot |
| Linux | The write guard decides which volumes can be written | The write is refused |

Stage 1 also copies the settings of this one Echo (Wi-Fi, SSH keys, API key) from the volume `userdata`. It mounts that volume read-only. Without a Wi-Fi configuration or an SSH key it resets on purpose, because such a system could never be reached.

### The write guard

| Started as | Linux may write | Linux may never write |
|---|---|---|
| Committed slot A | `cache`, `boot_b`, `system_b` | `boot_a`, `system_a`, `uboot_*`, `userdata`, all other volumes |
| Committed slot B | `cache`, `boot_a`, `system_a` | `boot_b`, `system_b`, `uboot_*`, `userdata`, all other volumes |
| Trial | `cache` | Everything else |

Raw flash access is refused as well. So an update cannot damage the running system, but it also cannot replace U-Boot or change the Wi-Fi settings. Both need USB.

**State.** Both slots, the record, the fallback and stage 1 ran on a development unit with an older build. The write guard, signed FITs in U-Boot and the property `opendot,fit-sha256` have run only in QEMU and U-Boot's sandbox. The write guard is in every kernel. The updater is in an image only with `OPENDOT_OTA=1`; without it nothing in the image writes a slot.

## Choosing a slot

The **slot record** says which slot is committed and which slots can be started. U-Boot only reads it. A small counter in the watchdog's registers survives a reset and tells U-Boot how the last start ended.

```mermaid
stateDiagram-v2
  state "Committed slot runs" as Good
  state "Trial of the other slot, not reached yet" as Trial
  state "Trial reached from outside" as Reached
  state "Other slot runs as fallback" as Fallback
  state "Both slots fail, U-Boot alternates" as Both

  [*] --> Good : normal start
  Good --> Trial : one-time trial requested
  Trial --> Reached : contact within 300 s
  Trial --> Good : no contact, watchdog reset
  Reached --> Good : not committed by 900 s, reset
  Reached --> Good : committed, the slots swap roles
  Good --> Fallback : three failed starts
  Fallback --> Good : next clean restart
  Fallback --> Both : the other slot fails too
```

The important property: **a trial needs no action to end.** If nobody confirms it, the hardware watchdog restarts the Echo and the old slot starts. Nothing has to be undone, because the record still names the old slot. Only a kernel that hangs after the watchdog was stopped needs a power cut.

U-Boot tells Linux why it chose a slot. `opendot-ctl status` shows this reason in words.

| Reason | Meaning | Updates allowed |
|---|---|---|
| `normal` | Committed slot | Yes |
| `trial` | One-time trial, asked by software | No, the trial has to end first |
| `key` | One-time trial, asked with Volume Up. It can never be committed | No, the trial has to end first |
| `trial-failed`, `trial-load-failed` | The trial ended without a commit | Yes, but not the failed build. If U-Boot could read no valid record at this start, only after a restart |
| `fallback` | The committed slot failed too often | No, refused with `device_not_committed` until the running slot is adopted. Home Assistant has no action for that |
| `fallback-load-failed`, `both-failing`, `manual` | Something needs a person | No |
| `no-record` | No valid record. U-Boot started slot A | No |

The fallback and Volume Up start the other slot only if the record marks it bootable. An update takes this mark away before it writes and gives it back at the end. The count of failed starts is lost when the power is cut.

**State.** Trials, the 300 s limit and the fallback ran on a development unit. The commit from Linux ran only on synthetic flash. A [restart loop through the fallback slot](wifi-recovery.md#fallback-slot-restart-loop) is a known open problem, found in simulation.

## Updates over Wi-Fi

All of this section needs an image with `OPENDOT_OTA=1`. It ran in QEMU with synthetic flash, never on an Echo.

```mermaid
sequenceDiagram
  actor You
  participant HA as Home Assistant
  participant C as opendot-ota-controller
  participant E as Echo, active slot B
  participant U as U-Boot
  participant T as Echo, trial of slot A

  You->>HA: Press "Install"
  HA->>C: Install the approved build
  C->>E: Signed list of approved builds
  E->>E: Check signature, sequence and running system
  C->>E: Send system and FIT over SSH
  E->>E: Write slot A, read it back, compare SHA-256
  C->>E: Start a one-time trial
  E->>U: Restart with "try-a"
  U->>T: Start slot A once
  C->>T: Contact from outside, before 300 s
  T-->>C: Health report, signed by the Echo
  C->>T: Commit, before 900 s
  T->>T: Write both copies of the slot record
  C-->>HA: Installed version
  Note over U,T: No contact or no commit means a watchdog reset into slot B
```

### Writing a slot without touching the volume table

UBI, the flash layer, keeps a **volume table**. The usual command for a volume update changes this table. A power cut at a bad moment then puts the whole flash at risk, including the good slot. The block writer therefore writes single erase blocks with `UBI_IOCEBER` and `UBI_IOCEBCH` and never changes the table.

It is the only writer in an image: the build stops if the installer uses another one, and the write guard in the kernel refuses the usual volume update. Details are in [Writing a slot without the volume table](ota-ebch-hardening.md).

```mermaid
stateDiagram-v2
  state "Check package, health and free slot" as Check
  state "Mark the inactive slot not bootable" as Mark
  state "Empty boot_X, block 0 first, then system_X" as Erase
  state "Write system_X with UBI_IOCEBCH" as System
  state "Compare SHA-256, then write the last block" as Last
  state "Write boot_X, block 0 last" as Boot
  state "Read both volumes back" as Verify
  state "Mark the slot bootable" as Ready
  state "Old slot stays committed" as Safe

  [*] --> Check
  Check --> Mark : accepted
  Check --> Safe : refused, nothing written
  Mark --> Erase
  Erase --> System
  System --> Last
  Last --> Boot
  Boot --> Verify
  Verify --> Ready : both match
  Verify --> Safe : any difference
  Mark --> Safe : power cut
  Erase --> Safe : power cut
  System --> Safe : power cut
  Last --> Safe : power cut
  Boot --> Safe : power cut
  Ready --> [*]
```

The order is there so that a cut never touches the old slot. The new slot is not bootable until both volumes were read back. The FIT gets its first block last, so half a FIT is never mistaken for a whole one.

**In the lab, every tested cut left the old slot startable. This was not tested on an Echo.** A cut can still leave a half-written block, and nobody knows how Amazon's BL2 reacts to one.

This writer never sets the UBI update marker (`upd_marker`). The kernel therefore does not refuse a half-written volume; only the slot record and the checksums do. It also means that the power cut in step 16 of the [USB session](getting-started.md#3-the-usb-session) is left out with this writer until another safe signal is defined.

| | Usual volume update (`UBI_IOCVOLUP`) | Block writer (`UBI_IOCEBCH`) |
|---|---|---|
| Volume table changes per installation | 6 | **0** |
| Lab result | Baseline for the comparison | 55 complete installations and 44 power cuts, 0 table writes |

A build that failed its trial is **blocked** until you allow it again in Home Assistant with the action `opendot_ota.allow_retry`.

**Not covered by Wi-Fi updates:** U-Boot, the FIT signing key, Wi-Fi settings, SSH keys and the API key.

## Audio and speaker safety

The speaker of the Echo can be damaged by a wrong amplifier setting. So several limits stand in a row. They are not all independent: in Safe Mode the amplifier may ignore both volume controls, and then the digital ceiling and Safe Mode carry the load.

```mermaid
flowchart TD
  SRC["Answer or announcement from Home Assistant"]
  LIM["Agent: last step limits to -31 dBFS"]
  ALSA["ALSA playback"]
  DRV["Kernel driver of the MAX98396"]
  SAFE["Amplifier: Safe Mode, -18 dB"]
  CAP["Volume caps in the driver"]
  AMP["MAX98396 amplifier"]
  SPK(["Speaker"])
  MON["Data monitor and check every 100 ms"]
  OFF["Amplifier off until the next restart"]

  SRC --> LIM --> ALSA --> DRV --> CAP --> SAFE --> AMP --> SPK
  DRV --- MON
  MON -->|"wrong register or level too high"| OFF
  OFF -.-> AMP

  classDef limit fill:#d9f2e3,stroke:#1b7f4b,color:#10301f
  classDef stop fill:#fbe3d6,stroke:#b3541e,color:#3d1c08
  class LIM,CAP,SAFE,MON limit
  class OFF stop
```

| Limit | Where | Value |
|---|---|---|
| Digital ceiling | Agent, last step before ALSA | -31 dBFS by default. An option can raise it, up to -12 dBFS |
| Volume caps | Driver | Digital -30 dB, amplifier +5 dB. Safe Mode may ignore both |
| Safe Mode | Amplifier chip | -18 dB |
| Data monitor | Driver and chip | Trips when every sample stays above -30.1 dBFS for 256 ms. This is our reading of the datasheet. A short peak or normal music does not trip it |
| Register check | Driver, at start, before playback and every 100 ms | Any difference turns the amplifier off until a restart |

The calculated worst case is about 3 mW at the speaker with the default ceiling, and 184 mW with the highest one. That switching off really cuts the output has not been checked on hardware.

**State.** The installed device tree allows playback ([audio.md](audio.md)), but the agent plays into a software sink unless it is told to use the speaker. **It has never made a sound on an Echo.** The first test is a supervised procedure of its own ([Getting started](getting-started.md#6-first-quiet-speaker-test)).

## Microphones and mute

```mermaid
flowchart TD
  MIC["Three microphone channels"] --> ADC["Converter TLV320ADC5140"]
  ADC --> KERN["ALSA capture, six channels"]
  REF["Copy of the speaker signal, two channels"] --> KERN
  SW["Mute switch"] --> GATE{"Mute evidence proven and unmuted?"}
  GATE -->|"no, today always"| CLOSED["Microphone stays closed"]
  GATE -->|"yes"| AGENT["opendot-agent opens the capture"]
  KERN --> AGENT
  subgraph PROC["Separate process, own user, no privileges"]
    MICD["echo-micd: echo cancelling and beamforming, GPL-2.0-only"]
  end
  AGENT -->|"AUDIO_PCM, REF_PCM, MUTE_RESET, PING"| MICD
  MICD -->|"clean audio, silence or bypass, PONG"| AGENT
  AGENT --> WAKE["Wake word on the Echo"]
  WAKE -->|"only after the wake word or a button press"| HAV["Voice assistant in Home Assistant"]
```

- **The mute switch decides first.** While its meaning is not proven, the agent treats the state as unknown and keeps the microphone closed ([mute evidence](mute-evidence.md)). So voice does not work on any image today, and that is intended.
- **`echo-micd` is a separate program** behind a Unix socket. This keeps its GPL code out of the agent, and a crash in the signal processing cannot take the agent down. The frames have a 24-byte header with the magic `ODMI`. If an answer takes longer than 15 ms, the agent goes on without it and starts a new process.
- **A mute press resets it.** `MUTE_RESET` clears the audio history, so nothing from before the press can come out later.

**State.** Both parts ran with simulated audio only. `echo-micd` is left out of images by default.

## Home Assistant

The Echo speaks the same protocol as an ESPHome device, so Home Assistant needs no extra integration for it.

```mermaid
sequenceDiagram
  participant E as Echo, opendot-agent
  participant N as Home network
  participant HA as Home Assistant

  E->>E: Read the API key of this device
  alt Key is present
    E->>N: Announce "_esphomelib._tcp" by mDNS
    N-->>HA: New device discovered
    HA->>E: Connect to port 6053
    HA->>E: Noise handshake with the key you typed
    E-->>HA: Device info and list of entities
    HA->>E: Subscribe to states
    loop While connected
      E-->>HA: New states
      HA->>E: Ping
      E-->>HA: Pong
    end
  else No key
    E->>E: Listen on loopback only, announce nothing
  end
```

Without a key the Echo is invisible on purpose: it never speaks plaintext on your network. Details are in [home-assistant.md](home-assistant.md).

### Entity map

```mermaid
flowchart LR
  subgraph NOW["Agent, core"]
    UP["Uptime"]
    CPU["CPU temperature"]
    L0["Light channel 0 raw"]
    L1["Light channel 1 raw"]
    SAT["Assist satellite"]
    RP["Ring problem"]
    VC["Voice control and Voice notice"]
  end
  subgraph NEXT["Agent and integration, optional"]
    RT["Room temperature"]
    MV["Movement and Tap"]
    MP["Media player"]
    TM["Local timers and their dismiss button"]
    UPD["Update"]
  end
  AG["opendot-agent"]
  OTA["OpenDot update integration"]
  AG --> UP
  AG --> CPU
  AG --> L0
  AG --> L1
  AG --> SAT
  AG --> RP
  AG --> VC
  AG --> RT
  AG --> MV
  AG --> MP
  AG --> TM
  OTA --> UPD
```

| Entity | Kind | In the default image | Note |
|---|---|---|---|
| Uptime | sensor | **Yes** | The only one an image shows without extra options |
| CPU temperature | sensor | No, needs `--sensors` | Temperature of the chip, not of the room |
| Light channel 0 raw, Light channel 1 raw | sensor | No, needs `--sensors` | Raw counts, not lux |
| Assist satellite | assist_satellite | No, needs a satellite build ([satellite.md](satellite.md)) | The microphone stays closed until the mute evidence is accepted |
| Ring problem | binary_sensor | No, simulated peripherals only | |
| Voice control, Voice notice | text sensor | No, simulated peripherals only | Shows, for example, `muted` or `mute_unknown` |
| Room temperature, Movement, Tap and their diagnostics | sensor, binary_sensor, event | No, needs `--sensors` and kernel patches that are not in the image | Room temperature needs a calibration of each unit |
| Media player | media_player | No, needs a satellite build or the feature `announce` | Uses the limited speaker output above |
| Local timers | none, part of Assist | No, needs `--timers` | Keep running without Home Assistant |
| Dismiss ringing timers and alarms | button | No, needs `--timers` | Silences the timers that ring ([timers-alarms.md](timers-alarms.md#dismissal)) |
| Update | update | No, needs `OPENDOT_OTA=1` and the update service | From the OpenDot update integration, not from the agent |

## Where to go next

- [Hardware variants](hardware-variants.md): which chips exist and which were tested
- [Troubleshooting](troubleshooting.md): from a symptom to a fix
- [Release evidence checklist](release-readiness.md): the exact state of every open item
- [Pre-sealing readiness](pre-sealing-readiness.md): what is ready for the bench session, and what must pass before the case is closed
- [Second audit before sealing](presealing-reaudit-v1.md): the audit of 24 December 2026, what blocks the USB session and the sealing, and the checklist
