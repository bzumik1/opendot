# Buttons, mute and LED ring of the voice satellite, simulated

With the feature `simulated-peripherals` the agent connects the crate `peripherals/` ([peripherals.md](peripherals.md)) to its Assist satellite ([voice-satellite.md](voice-satellite.md)). **The buttons, the switch, the volume and the LED ring are simulated. No build opens a microphone, an input device or an LED, and no result below says anything about the Echo's hardware.**

```sh
cargo build --locked -p opendot-agent --features simulated-peripherals
opendot-agent serve --encryption-key-file PATH --voice simulated-ul9 --peripherals simulated-lp5036:20:set-is-muted
```

| `--peripherals` (feature build only) | Meaning |
|---|---|
| `simulated-lp5036:CEILING` | simulated LP5036 ring and `gpio-keys` device; the polarity is unverified, so the mute state stays unknown, no run starts and the ring stays released |
| `simulated-is31fl3246:CEILING` | the same with the other LED controller |
| `...:set-is-muted`, `...:set-is-unmuted` | an assumed polarity for the simulation; neither is known to be the real one |

- Nothing is on by default: without `--peripherals` there is no panel, and the default build refuses the option.
- `CEILING` (1–255) has no default, because no safe LED value is known. The numbers in the tests are arbitrary.
- The option needs a simulated `--voice` source. There is no value for a real device, a path or a live input.

The panel takes these lines on stdin; all other lines go to the voice console as before:

| `panel ...` | Simulates |
|---|---|
| `press`, `repeat`, `release`, `tap` + `volume-up`, `volume-down`, `action` or `mute` | a button |
| `switch 0`, `switch 1` | the raw mute switch |
| `drop`, then `report` | `SYN_DROPPED`, and the next report, after which the state is read again |
| `unplug`, `plug` | the input device goes away and comes back |
| `fail MODULE TIMES` | failing LED writes |
| `take MODULE`, `give MODULE` | somebody else uses an LED module |
| `status` | prints ring, volume, switch, mute and phase |

## How it is connected

- **The real transitions, not a copy.** `Voice` has one observer, called whenever its lock is released after the mute state or the phase changed. Every transition of the satellite goes through that lock: start, answer, abort, disconnection, gate and switch. The panel then reads `Voice::status` and shows it.
- **The strictest mute wins.** The satellite keeps the state of the microphone gate and of the switch apart. A run needs both to be `off`; `on` or `unknown` from either ends the run. Neither can overrule the other.
- **A short mute is not merged away.** A counter (`closings`) rises each time the mute state leaves `off`. If it changed, the ring is released first, even when the state is `off` again by the time the panel looks.
- **Buttons.** Action starts a run, or stops the one in progress. Volume changes a simulated volume by 5 %, which starts at 50 % and is shown for 2 s; no real volume and no Home Assistant entity changes. The mute button only logs: the switch decides. A press that arrives together with lost events is ignored.

### What wins on the ring

1. Mute `on` or `unknown`, or a phase the panel does not know: the ring is released at once. OpenDot draws no mute light, so the hardware's own indication, whatever it is, has the LEDs.
2. **Ready to speak** (blue): a run whose audio is being captured now.
3. The volume.
4. Waiting for the end of the answer (cyan), from the moment all audio of the run is captured.
5. Otherwise the ring is released, also while a run has started but captures nothing yet.

**Ready means captured, not requested.** The state comes from the audio source, not from the run's phase: the input has passed the first sample it may keep, see [voice-input.md](voice-input.md). It does not wait for the client, because what is said until the client answers is kept for it. The ring is updated by the panel thread after the capture has begun, so the light can be late but never early.

If the ring cannot show it, because a write fails or somebody else uses a module, the run is aborted (`the ring cannot show it`) and its audio dropped: OpenDot does not listen for a command without a visible sign. The same holds for an error while the ring is being released right before a new run. A run that has all its audio is not aborted by the ring.

Unknown covers an unverified polarity, lost events, a removed input, a panel thread that ended and the time before the first reading. A failed release is repeated every 100 ms. A ring whose modules somebody else uses is refused and left alone.

"At once" means: before any other state is shown, as soon as the panel thread runs. Audio stops earlier, in the same locked step that changes the mute state.

## No live input

- `--voice` accepts `synthetic` and, with the feature, `simulated-ul9...`. Every other name is refused in both builds, `simulated-ul9:live` included.
- `voice-input` accepts only micprobe's synthetic profile. The live and the simulated profile are refused, with and without evidence, and its switch type is sealed.
- micprobe opens its live profile only with an unbroken chain of `HardwareReading`s. Only micprobe's own unit tests can make one; a test crate, the agent or `voice-input` cannot, and a simulated confirmation is another call with another type ([mic.md](mic.md)). The agent makes no confirmation of either kind.

### A lost short press

Two different losses have different results:

| What is lost | Result |
|---|---|
| evdev drops events and says so (`SYN_DROPPED`) | the state is unknown, the run is aborted and the ring released, also when the switch is back by then |
| the kernel never produces the event, for example after a failed read of the mute line | **not seen by the gate in the simulation or by the panel.** Both use evdev, which keeps the old value with status `ok`; the run and the ring go on |

Only readings of the hardware can contradict the second case, and they are samples. The library closes at the confirmation when two of them are 100 or 101 ms apart and stays open at 99 ms. So a press shorter than the distance between two readings, up to almost 100 ms, that the kernel also loses **is released whole**. The tests show it as a limit for 20, 60 and 99 ms gaps. The agent has no source for such readings, and nothing here excludes a lost short press.

## The input of the USB bench

A passive listing of one Echo (2026-12-19) has `gpio-keys` as `event0`, device 13:64, with keys 113, 114, 115 and 138 and switch 14. The discovery is tested with these parameters. They are the **codes the driver announces**. They confirm neither which physical button sends which code nor the polarity of the switch; nobody pressed anything.

## Tests

| Test | Covers |
|---|---|
| `cargo test -p opendot-agent --features simulated-peripherals` | panel, strictest mute, observer, refused options |
| `tools/ha-peripherals-check.py` | the real aioesphomeapi over Noise with both LED chips and both simulated sources: run, stop, volume, mute during the stream, lost events, removed input, failed writes, a ring in use, disconnection, a late answer, restart of the agent, unverified polarity, refused live inputs |

```sh
cargo build --locked -p opendot-agent && cp target/debug/opendot-agent default-agent
cargo build --locked -p opendot-agent --features simulated-peripherals
python -I tools/ha-peripherals-check.py target/debug/opendot-agent --default-build ./default-agent
```

Results on 2026-12-19 on an x86-64 host without network, one CPU, aioesphomeapi 46.35.1, one run each:

| Check | Build | Result |
|---|---|---|
| `cargo test`, default, all features and micprobe | x86-64 debug | PASS, with the 99, 100 and 101 ms gaps |
| `ha-peripherals-check.py` | x86-64 debug | PASS, 357 checks |
| `ha-peripherals-check.py`, without the default-build part | aarch64 release, QEMU user mode | PASS, 350 checks |
| `ha-api-check.py`, `ha-voice-check.py` | default, x86-64 debug | PASS, 88 and 131 checks |
| `ha-voice-input-check.py`, both parts | x86-64 debug | PASS, 464 and 71 checks; one drift check depends on the timing, so the first number is 464 or 465 |

Five deliberate faults were each caught by a test: no release after a short mute, a short mute not noticed, lost events not treated as unknown, a panel that ends without closing the microphone, and a `voice-input` that accepts micprobe's simulated profile.

The check uses `simulated-ul9:stepped`, whose clock follows the capture. On a loaded host the real-time variant closes its gate for lateness and refuses the start, which is correct but says nothing about the panel.

## What real wiring still needs

Each of these needs a bench unit with a USB way back, the Echo lock and a review; the measurements are listed in [peripherals.md](peripherals.md).

1. **The switch:** its polarity, proved by silent microphones; which button sends which code; how the hardware shows mute and whether it uses these LEDs.
2. **The ring:** LED currents and from them a ceiling, the order of the modules, and a `Leds` that writes to sysfs. The crate has none. Writes run later in a work queue and their errors reach only the kernel log, so a release is not confirmed, and up to one frame of writes may still be ahead of it.
3. **A killed agent.** The release runs in `Drop`. After SIGKILL, SIGTERM or a panic (the release profile aborts) real LEDs would stay lit, and the next agent would find the ring `Busy`. An independent reset at service stop and start is needed.
4. **One switch.** In the simulation the gate and the panel have separate switches. On the hardware both must follow the same device, each with its own evdev client and queue.
5. **The input loop.** The panel reads when a simulated event is pending. A real one has to wait on the descriptor.
6. **The microphone:** a source of `HardwareReading`s that is latched or fast enough for the press that must not be missed, and everything in [mic.md](mic.md).
7. **Decisions:** whether a run may go on when the ring cannot be shown (today it is aborted while it still needs audio), and a real volume with its Home Assistant entity.

Simulated peripherals must never be combined with a real microphone: a simulated switch would then be the only thing that says "unmuted". The option refuses any source that is not simulated, and that has to stay so when a real source is added.

## Origin of the parts

Merged on 2026-12-19 from local commits: voice input `297abf4514f0fc3e396838ef1ac11b072631b3aa`, peripherals `429f3af7b50511f2ac6fbcf9ea32ecd987693496`, microphones `c09a243e369d56980469d5a1ef399439e05740a4`. The same day the wake word (`c75f434`), the voice input fixes (`39cbec6`, `b9ca8da`, `1c536a8`) and the voice satellite (`c5a7b0c`) joined them; `ha-peripherals-check.py` passed again with the ready state, 357 checks.
