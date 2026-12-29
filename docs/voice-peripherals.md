# Buttons, mute, LED ring and output volume of the voice satellite, simulated

With the feature `simulated-peripherals` the agent connects the crate `peripherals/` ([peripherals.md](peripherals.md)) to its Assist satellite ([voice-satellite.md](voice-satellite.md)). The feature `simulated-output`, which it includes, adds an output volume and mute that Home Assistant and the panel share. **The buttons, the switch, the LED ring and the output are simulated. A build with this feature opens no microphone, sound output, input device or LED, and no result below says anything about the Echo's hardware.**

```sh
cargo build --locked -p opendot-agent --features simulated-peripherals
opendot-agent serve --encryption-key-file PATH --voice simulated-ul9 --peripherals simulated-lp5036:20:set-is-muted --ring-history /dev/shm/opendot-ring-1 --output simulated
```

| `--peripherals` (feature build only) | Meaning |
|---|---|
| `simulated-lp5036:CEILING` | simulated LP5036 ring and `gpio-keys` device; the polarity is unverified, so the mute state stays unknown, no run starts and the ring stays released |
| `simulated-is31fl3246:CEILING` | the same with the other LED controller |
| `...:set-is-muted`, `...:set-is-unmuted` | an assumed polarity for the simulation; neither is known to be the real one |

| `--output` (feature `simulated-output`) | Meaning |
|---|---|
| `simulated` | a `media_player` entity for the volume and mute of a software output; it needs `--encryption-key-file`, and neither `--voice` nor `--peripherals`. In a build with `announce` a voice satellite also [plays through it](announcements.md#which-way-an-answer-takes), even without `--announce-source`; `--playback-disabled` leaves only volume and mute |

| `--ring-history` (feature build only) | Meaning |
|---|---|
| `DIRECTORY` | required with `--peripherals`, refused without it: where the [history of the ring's faults](#the-history-of-faults-over-a-restart) is kept. It has to be on a tmpfs, and every agent needs its own |

- Nothing is on by default: without `--peripherals` there is no panel, without `--output` no media player, and the default build refuses both options. The default Buildroot image builds the agent without features; the [satellite build](satellite.md) uses the real button and ring instead of the simulated ones.
- With `--peripherals` but without `--output` the buttons change a volume that only the panel knows.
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
| `slow MS` | every LED write takes this long, up to 1000 ms |
| `wake` | a detected wake word |
| `output-mute on`, `off`, `toggle` | a way to mute the output at the panel; no gesture for it is decided |
| `status` | prints ring, output volume and mute, switch, microphone mute, phase, voice control, ring problem, wake and the highest duty cycle so far |

With `--output`, `output volume 0-100`, `output mute on|off|toggle`, `output status` and `output measure` work on the console without a panel too.

## How it is connected

- **The real transitions, not a copy.** `Voice` has one observer, called whenever its lock is released after the mute state or the phase changed. Every transition of the satellite goes through that lock: start, answer, abort, disconnection, gate and switch. The panel then reads `Voice::status` and shows it.
- **The strictest mute wins.** The satellite keeps the state of the microphone gate and of the switch apart. A run needs both to be `off`; `on` or `unknown` from either ends the run. Neither can overrule the other.
- **Split input reports.** If the reader receives a mute switch record without its closing sync, the panel stops an active stream on that read. The simulated test on both ring types sends audio first, checks that the ring goes dark and wake is disabled before sync, then checks that no further audio frame went out. This covers the panel after the event reaches it. It gives no timing guarantee for physical mute.
- **A short mute is not merged away.** A counter (`closings`) rises each time the mute state leaves `off`. If it changed, the ring is released first, even when the state is `off` again by the time the panel looks.
- **Buttons.** The simulated panel waits for Action release. A tap of at most one second outside the [Improv window](improv-ble.md) starts or stops Assist if the same run is still active or the agent stayed idle. A hold of 5 to 15 seconds opens the simulated window. Taps inside the window and the hold to close it never toggle Assist. No Bluetooth operation runs in this profile. Volume changes the output volume below by 5 %. A Mute press interrupts voice immediately. Until the key is released and a switch transition has been observed, the panel treats an otherwise open microphone as unknown. A press seen before its closing report or in a discarded batch still requires a subsequent switch transition, even across device reconnection. A repeat, release, unchanged switch value or state snapshot after event loss cannot by itself reopen voice. An already muted switch continues to report muted. The panel ignores button events in a read that reports loss or starts with unknown switch state. This includes volume changes inferred from held keys during recovery. A switch change or Mute key event during Action, including either read containing its press or release, cancels the gesture even if the final state is unmuted. Release and press again after unmuting to start a run.

### What wins on the ring

1. Mute `on` or `unknown`, or a phase the panel does not know: the ring is released at once. OpenDot draws no mute light, so the hardware's own indication, whatever it is, has the LEDs.
2. **Ready to speak** (blue): a run whose audio is being captured now.
3. The output volume, for 2 s after any change of it or of the output mute, whoever made it. A muted output shows as 0 %.
4. Waiting (cyan), from the moment all audio of the run is captured until the end of the answer.
5. Otherwise the ring is released, also while a run has started but captures nothing yet.

**Ready means captured, not requested.** The state comes from the audio source, not from the run's phase, see [voice-input.md](voice-input.md). It does not wait for the client, because what is said until the client answers is kept for it.

**No audio from before the light.** The panel writes the blue once the input has taken its first block after the start. When the blue is written and read back, the capture starts again from that moment: what was queued is dropped and the reserve for the clock error is counted anew. So the first sample that can leave was captured after the decision to start, after the blue, and after the reserve that follows the later of the two. The first colour of a run is always blue.

If the ring cannot show it, because a write fails or somebody else uses a module, that is a fault, see below: the run is aborted and its audio dropped. The same holds for an error while the ring is being released right before a new run. A run whose audio has all been sent is not aborted by the ring; one that is captured but not yet sent is.

Unknown covers an unverified polarity, lost events, a removed input, a panel thread that ended and the time before the first reading. A failed release is repeated every 100 ms. The simulated IS31FL3246 test makes the cache look dark after a failed clear during mute. The panel must keep retrying and refuse voice until the transfer succeeds. Success alone cannot lift mute or clear the fault history. A ring whose modules somebody else uses is refused and left alone.

### When the ring fails

This is the decision of the project's UX specialist of 2026-12-19, implemented **in the simulation only**. The times are UX proposals; nothing here was measured on an Echo.

**What counts as a fault.** A module that cannot be written or read back as written, that holds something OpenDot did not write, or a check that comes too late. "Written" never means that a light is on, and no message says so.

| When | What happens |
|---|---|
| the microphone's mute is `on` or `unknown` | this comes first and stops everything. The ring is only released, never tested |
| after the start of the agent | mute and ring are both unverified. The ring counts as verified after 5 s of good checks |
| the ring is not verified | no run starts, whoever asks: `refused, the signalling is not verified`. The wake is off |
| a run starts | the blue has to be confirmed within 500 ms of source opening. A panel step that began before opening cannot confirm it and [rechecks immediately](assist-https.md). Audio from before that is discarded and no frame leaves earlier |
| until all audio of the run has left | the ring is written again and read back every 200 ms, also when nothing changes; without a check in the last 250 ms no further frame leaves, without one for 500 ms the run is aborted |
| a fault while listening | the run is aborted at once, waiting audio is dropped, no frame follows, a late answer is dropped, and no run starts by itself |
| a fault after the end of listening | the answer may finish; the next start is blocked |
| after a fault | 5 s of good checks without a gap, then a *new* request may start a run |
| the third fault within 10 min | 10 min of good checks instead of 5 s |

- The test of an unverified ring writes the dark state of every module again and reads it back, every 200 ms. It lights nothing.
- A fault is not a mute: the microphone's mute state, the output and the media player stay as they are. A release because of a mute is no fault, unless it fails.
- Time spent muted counts neither as good checks nor as quiet. A ring that was verified before a mute stays verified after it.
- **The wake is off during a fault** because there is no safe error tone yet. The detector of [wake-word.md](wake-word.md) gets no audio while the ring is not verified or the mute is not `off`, so a word spoken then starts nothing later either. `panel wake` simulates a detected word and follows the same rule.
- **A cancelled request may have had an effect.** Whenever a run with sent audio is cut short, by a fault, a mute, the stop button or a disconnection, the log says `Home Assistant may have acted on part of the request; check the result`, and the notice below says it until the next run starts.
- **No remote bypass.** Home Assistant sees the state and has no command that changes it.

Every voice profile includes [Voice notice](voice-satellite.md#checking-a-cancelled-request). The panel adds Ring problem and Voice control with `--peripherals`. All three diagnostics are read-only. A configured player also exposes [Output problem](announcements.md#output-health). A permanent output failure leaves the ring result independent and disables the wake indication.

| Entity | Values |
|---|---|
| binary sensor `ring_problem` | on, off, or unknown before the first result |
| text sensor `voice_control` | the first that applies: `muted`, `mute_unknown`, `blocked` (ring fault, excessive ring faults or permanent output failure), `verifying`, `ready` |
| text sensor `voice_notice` | `none`, or `The last request was cancelled, check its result` |

While waiting for the answer the ring is turquoise and changes its brightness once a second.

Limits:

- Up to 250 ms of audio can leave after the ring broke and before the check finds it. Sent frames cannot be recalled.
- A frame whose transmission has begun is finished: the rest of at most one frame can leave after the limit.
- An idle ring is not tested once it is verified. A fault is then found at the next write, before the first frame. `ring_problem` is the result of the last check.
- The history of faults ends with the boot; see [below](#the-history-of-faults-over-a-restart) for what it does not cover.
- A module whose writes keep failing cannot be darkened; it stays as it is.
- The read-back is the state of the simulated LED. On the hardware this check does not work as it is; see the ring under [What real wiring still needs](#what-real-wiring-still-needs).

### Releasing the simulated ring when the agent dies

With `--peripherals`, the agent starts another copy of its own executable in a separate process group. This process owns the simulated LEDs and the indicator's original state for each module. The agent sends one request at a time through a private Unix socket. There is no listener or socket path. The child gets the socket on standard input and a duplicate of the history directory lock on standard output. It inherits the diagnostic stream but receives no API key or agent environment. The two Python checks with `--runner` pass the emulator path to the parent in `OPENDOT_SIMULATED_RING_RUNNER` so it can also launch the child under QEMU user mode.

The owner checks the connection before each simulated write. EOF, an invalid request or a broken reply ends the session. Cleanup runs in the owner even when the agent exits without running destructors. It removes the artificial delay, restores only modules that still match the indicator's records and retries failed transfers at 100 ms intervals for up to ten attempts. The final log reports how many modules are dark. A foreign module may still be lit. Exhaustion produces an error and a failing exit. A new agent using the same directory cannot acquire the lock during cleanup.

Run `python3 -I tools/test-ring-owner.py target/debug/opendot-agent` on Linux after the all-features build. The [process test](../tools/test-ring-owner.py) lights the volume display on each simulated chip and sends SIGKILL or SIGTERM to the agent. SIGTERM allows a clean agent exit. Neither exit status proves that cleanup finished. With three injected write failures the owner still holds the directory lock after the agent exits, restores all twelve modules on the fourth attempt and allows a fresh agent to start. The [encrypted voice test](../tools/ha-peripherals-check.py) also kills each process separately during speech and checks for cleanup or a single voice abort, respectively.

If the owner exits first, the panel records a fault and blocks voice. A failed socket exchange closes the connection. The agent does not replace the owner mid-session. The simulated state disappears when the owner dies. Killing both processes, losing power and permanent bus faults still require a hardware recovery policy. In particular, a new simulation starts dark even after an unsuccessful cleanup.

### The history of faults over a restart

A killed and restarted agent must not open a ring that was held a second ago. `DIRECTORY/ring-faults` keeps, for the same boot, whether the ring is held and when the last three faults were. **It keeps neither a verified ring nor a mute state nor audio**: after every start both are unverified as before.

| When the agent starts | What happens |
|---|---|
| no file, or one of another boot | a clean history |
| one or two faults in the last 10 min | they count together with new ones |
| a held ring | it stays held, and the 10 quiet minutes start again |
| the file is damaged, cut off or has a fault in the future | the ring is held |
| the directory cannot be read or written, is not on a tmpfs, or another agent uses it | the agent does not start |

- The times are from `CLOCK_BOOTTIME`, the boot is the kernel's `boot_id`. The time of day and its corrections play no part.
- The agent creates the last part of the path with mode 0700; the parent has to exist. The agent and the ring owner share one lock on the directory. It ends when both processes close it. There is no default path, so two simulations cannot meet by accident.
- The file has a fixed 256 bytes with a checksum and is overwritten in place, so a full tmpfs does not stop it.
- A fault closes the microphone first and is written then. The ring counts as verified only after the state was written.
- When a write fails, the ring is held, and the 10 quiet minutes count only from a write that worked. The file is emptied, so a restart finds it damaged and holds the ring too.

It does not cover:

- A kill in the moment between closing the microphone and writing: that fault is lost for the next agent.
- A tmpfs on which neither the write nor the emptying works, and which works again just when the agent restarts: the old record is then believed.
- Somebody who deletes the file or starts the agent with another directory. A service has to name one fixed directory; no init script does that yet, because none starts the panel.
- Systems other than Linux: there the agent refuses `--ring-history`, so the panel and its Python checks run only on Linux. The unit tests have their own clock and do not need a tmpfs.

"At once" means: before any other state is shown, as soon as the panel thread runs. Audio stops earlier, in the same locked step that changes the mute state.

## Output volume and mute

One `Output` in the agent holds the volume in percent and the mute. The API, the panel and the console change it; nothing keeps a copy.

- **Entity.** One `media_player`, object id `announcer`, key FNV-1 of it, messages 63, 64 and 65. It advertises volume, mute and volume steps (4, 8 and 1024), no pause, no playback, no announcement and no format, and its state is always *idle*. The [player](media-player.md) extends this entity and adds no second one.
- **Reports.** Every change gives the state a new revision and wakes every connection, which sends the present state if it has not sent this revision. A slow client may miss steps in between, never the last one. A new subscription gets the state at once. Field 3 of message 64 is the real volume.
- **Refused as a whole**, with the log line `output: refused, ...` and the unchanged state sent back: a volume that is not a number from 0 to 1, a command other than mute, unmute, volume up and down, and any media or announcement. The log never holds the URL. A command for another key or device is ignored. A malformed message closes the connection.
- **The microphone is separate.** `Output` has no access to `Voice`. Unmuting the output, from anywhere, changes neither the gate nor the switch, and starts no run.
- **The volume buttons do not unmute** the output.

### The software output

`Attenuated` wraps any `Sink` with `begin(Format)`, `write(pcm, cancel) -> bool` and `drain(cancel) -> bool` for 16-bit little-endian PCM, mono or stereo, and follows the shared state:

- The gain is linear and never above 1, so nothing is amplified; results are cut to the 16-bit range.
- A volume change ramps over 20 ms, equally for both channels.
- Mute is immediate: from the next piece of 5 ms on every sample is 0, without a ramp. Unmuting ramps up from 0.
- A frame split across two writes is put together; an unsupported format is refused before it reaches the sink.

Nothing plays through it yet. `output measure` sends a full-scale square wave through it into a sink that only counts, and prints the extremes.

## No live input

- `--voice` accepts `synthetic` and, with the feature, `simulated-ul9...`. Every other name is refused in both builds, `simulated-ul9:live` included.
- `voice-input` accepts only micprobe's synthetic profile. The live and the simulated profile are refused, with and without evidence, and its switch type is sealed.
- micprobe opens its live profile only with an unbroken chain of `HardwareReading`s. The Linux switch reader can supply only unknown hardware confirmation until polarity and timing are established. Simulated confirmation uses a separate call ([mic.md](mic.md)). The agent makes no confirmation of either kind.

### A lost short press

Two different losses have different results:

| What is lost | Result |
|---|---|
| evdev drops events and says so (`SYN_DROPPED`) | the state is unknown, the run is aborted and the ring released, also when the switch is back by then |
| the kernel never produces the event, for example after a failed read of the mute line | **not seen by the gate in the simulation or by the panel.** Both use evdev, which keeps the old value with status `ok`; the run and the ring go on |

Only readings of the hardware can contradict the second case, and they are samples. The library closes at the confirmation when two of them are 100 or 101 ms apart and stays open at 99 ms. So a press shorter than the distance between two readings, up to almost 100 ms, that the kernel also loses **is released whole**. The tests show it as a limit for 20, 60 and 99 ms gaps. The agent has no source for such readings, and nothing here excludes a lost short press.

## The input of the USB bench

A passive listing of one Echo (2026-12-19) has `gpio-keys` as `event0`, device 13:64, with keys 113, 114, 115 and 138 and switch 14. The discovery is tested with these parameters. [Physical taps the following day](peripherals.md#sources) confirmed all four button codes and two changes of switch 14 with only power connected. The switch polarity remains unverified.

## Tests

| Test | Covers |
|---|---|
| `cargo test -p opendot-agent --features simulated-peripherals` | panel, strictest mute, observer, refused options, the history of faults over restarts and storage errors |
| `cargo test -p opendot-agent --features simulated-output` | shared state, messages, reports to several connections, amplitude, saturation, ramp and mute of the PCM |
| `tools/ha-core-check.sh AGENT simulated-lp5036` or `simulated-is31fl3246` | a real Home Assistant without a route to the network: volume and mute both ways, refused values and services, another client, the microphone's mute, a fault of the ring during a run, the three diagnostics, a disabled entry, a killed and restarted agent. The output has no player (`--playback-disabled`); `https-choice` checks the satellite with one |
| `tools/ha-peripherals-check.py` | the real aioesphomeapi over Noise with both LED chips and both simulated sources: run, stop, volume, mute during the stream, lost events, removed input, failed writes, faults of the ring before, during and after a run and while muted, a blue that comes too late, the hold after three faults, the diagnostics and that no client can change them, output volume and mute from several clients, the panel and the console, reconnects, refused commands, a ring in use, disconnection, a late answer, restart of the agent, also while the ring is held, a damaged history, a directory in use, unverified polarity, refused live inputs. The output takes only volume and mute there (`--playback-disabled`); a last part starts the satellite without that option and checks the player it then has |

```sh
cargo build --locked -p opendot-agent && cp target/debug/opendot-agent default-agent
cargo build --locked -p opendot-agent --all-features
python -I tools/ha-peripherals-check.py target/debug/opendot-agent --default-build ./default-agent
```

On 2026-12-20 the independent ring owner passed all 58 checks in `test-ring-owner.py` with the x86-64 debug agent. With the static all-features agent and aioesphomeapi 46.30.0, four isolated runs of `ha-peripherals-check.py` passed. Each chip had 279 successful checks with synthetic input and 263 with simulated UL9, including repeated setup checks across runs. Home Assistant Core 2026.12.2 passed 140 checks per chip. These are simulated peripherals. The separate [ARM64 Linux test](peripherals.md#tests) checks the indicator against kernel sysfs under failed transfers.

### Mute during an Assist request

The [Core panel test](../tools/ha-core-output-check.py) starts an encrypted voice request and waits for more than ten frames of synthetic audio at the test recognizer. It then interrupts the request in two ways.

- The test sends a simulated Mute press and waits for the agent to stop streaming, release the ring and cancel recognition in Core before sending a switch change to 1, one repeat and a release. The return press sends a change to 0 and two repeats. These follow the [observed order](peripherals.md#two-physical-mute-presses). The simulator assumes 1 means muted. This does not establish hardware polarity.
- A lost input report makes the switch unknown. The test tries wake while the state is still unknown. A subsequent Action tap provides a sync for reading the current switch again. That tap must not start a request.

Both cases require cancelled recognition, only a prefix of the transmitted PCM, no transcript or intent stage, a released ring and an idle satellite. Changing output mute cannot open the microphone. Core must retain the cancellation notice through recovery. Only a fresh request may start a new pipeline, which must complete with the expected PCM and clear the notice.

On 2026-12-20 the static x86-64 release agent with all features and stock Core 2026.12.2 passed 207 checks per simulated ring (LP5036 and IS31FL3246) in containers with networking disabled. Both profiles are included in the voice-input workflow.

This checks the connected case. If the connection breaks before Core receives the cancellation, [stock Core can still act on a partial sentence](voice-satellite.md#limits). The test uses no real microphone, LED output or hardware switch.

### Earlier runs

With the rules for a faulty ring, on 2026-12-19, without network, one shared CPU core, aioesphomeapi 46.35.1 and Home Assistant 2026.12.2:

| Check | Build | Result |
|---|---|---|
| `cargo test`, default; `-p opendot-agent` with `simulated-output`, `simulated-peripherals` and all features | x86-64 debug | PASS |
| `ha-peripherals-check.py` | x86-64 debug | PASS, 882 checks, three times |
| `ha-peripherals-check.py`, without the default-build part | aarch64 release, QEMU user mode | PASS, 874 checks |
| `ha-core-check.sh` with `simulated-lp5036` and `simulated-is31fl3246` | x86-64 static | PASS, 140 checks each; failures below |
| `ha-core-check.sh`, synthetic, `simulated-ul9:stepped`, `simulated-ul9` | x86-64 static | PASS, 169, 305 and 305 checks; failures below |
| `ha-api-check.py`, `ha-voice-check.py` | x86-64 debug, aarch64 and armv7 release under QEMU | PASS, 88 and 131 checks |
| `ha-voice-input-check.py`, both parts | x86-64 debug, aarch64 release under QEMU | PASS, 465 and 71 checks |

**Five of the Home Assistant runs failed** while other work on the host raised its load average, seen at 45 and 70. Three were runs without the panel: in two the connection was too slow, in one the simulated capture ran 15 s late. With the panel one run was aborted because the ring was not confirmed within 500 ms, and once Home Assistant did not show the verified ring within 15 s. No limit was changed, and every one of these checks passed when repeated. So a starved CPU ends a run as if the ring had failed, which is the safe side but has to be measured on the Echo.

After the merge with the wake word, on 2026-12-19, x86-64 debug, without network, one shared CPU core, nice 19, aioesphomeapi 46.35.1, synthetic input only:

| Check | Result |
|---|---|
| `cargo test`: `voice-input`, `opendot-peripherals`, `wake-word`, `opendot-agent` default, with each feature and with all | PASS |
| the ignored test of the detector in the agent, with the model and synthesised speech | PASS |
| `ha-peripherals-check.py`, both chips, both sources | PASS, 882 checks; the run before failed because the check did not wait for the first of two clients |
| `ha-voice-check.py`, default build | PASS |
| `ha-wake-latency-check.py --repeat 0`, both chips | PASS, 258 and 136 checks |
| `ha-wake-word-check.py` | PASS, 74 checks |

Home Assistant Core, QEMU and the Arm builds were not run again after this merge.

With the history of faults over a restart, the same day and the same setup:

| Check | Result |
|---|---|
| `cargo test`, whole workspace with all features; `opendot-agent` default and with each feature | PASS |
| `ha-peripherals-check.py`, both chips, both sources, agents killed with SIGKILL | PASS, 918 checks |
| `ha-wake-latency-check.py --repeat 0`, both chips | PASS, 394 checks |
| `cargo check` for aarch64 and armv7 musl | PASS, nothing was run there |

`ha-core-output-check.py` got the new option but was not run with it. Five deliberate faults were each caught by the unit tests: a restored history that does not hold, a fault that is not saved, a failed write that does not hold the ring, a ring verified without a saved state, and a failed write that leaves the older record.

The times of 5 s, 10 min and 250 ms are tested in the unit tests on a virtual clock, the 10 min also over restarts; `ha-peripherals-check.py` waits for the 5 s in real time and only sees that the third fault holds the ring longer, before and after a restart.

Seven deliberate faults were each caught: frames sent before the blue, no check while nothing changes, a fault that ends a pending answer, 1 s instead of 5 s, a wake that stays on, no hold after three faults, and a ring tested while muted. No test caught the last one at first; the unit test now looks at the writes.

With the output volume, earlier on 2026-12-19, without network, one shared and busy CPU core (load 10 to 22), aioesphomeapi 46.35.1:

| Check | Build | Result |
|---|---|---|
| `cargo test -p opendot-agent`, default, `simulated-voice-input`, `simulated-output`, `simulated-peripherals`, all features | x86-64 debug | PASS |
| `ha-peripherals-check.py` | x86-64 debug | PASS, 744 checks, three times after the repair of the check below |
| `ha-peripherals-check.py`, without the default-build part | aarch64 release, QEMU user mode | PASS, 736 checks |
| `ha-core-check.sh` with `simulated-lp5036` and `simulated-is31fl3246` | x86-64 musl | PASS, 130 checks each |
| `ha-core-check.sh`, synthetic, `simulated-ul9:stepped`, `simulated-ul9` | x86-64 musl | PASS, 169, 305 and 305 checks |
| `ha-api-check.py`, `ha-voice-check.py` | x86-64 debug, aarch64 and armv7 release under QEMU | PASS, 88 and 131 checks |
| `ha-voice-input-check.py`, both parts | x86-64 debug, aarch64 release under QEMU | PASS, 465 and 71 checks |

Two of these runs failed first. `ha-peripherals-check.py` looked for a log line before its own thread had read it; the check now waits for a later line. `ha-voice-check.py` on aarch64 failed once because the starved Python client did not answer in time and the agent rightly ended the run; no limit was changed, and it passed twice afterwards.

Four deliberate faults were each caught by `ha-peripherals-check.py`: a volume always reported as 1.0, an output unmute that opens the microphone, a fault of the ring that does not abort the run, and a change reported to the first client only.

Before the output volume was added, on 2026-12-19 on an x86-64 host without network, one CPU, aioesphomeapi 46.35.1, one run each:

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

The [current bench](recovery-limits.md#current-bench-access) lacks USB recovery. Each of these needs a bench unit with a USB way back, the Echo lock and a review; the measurements are listed in [peripherals.md](peripherals.md).

1. **The switch.** Its polarity and the microphone cutoff must be proved by silent microphones. Single taps gave the [Linux codes of the volume and Action keys](peripherals.md#sources) and of [Mute and its switch](peripherals.md#two-physical-mute-presses), and the owner saw the top Mute button light follow the raw switch in one [attended run](peripherals.md#comparing-mute-with-the-led-ring) with no change in the cached ring values. Still missing are holds and repeats of the volume and Action keys, key selection during early boot, the hardware that drives that light and whether it uses these LEDs.
2. **The ring.** Still missing are the measured LED currents, a ceiling for the IS31FL3246 and the order of the modules. The optional [`PanelRing`](peripherals.md#optional-linux-ring-writer) writes to sysfs behind `ring-write`. It checks synchronous support on every module and rejects short writes. The LP5036 has an [approved ceiling](peripherals.md#measurements-still-needed) of 26 of 255, calculated and not measured. The IS31FL3246 has none, so the UL9 agent refuses it. The [kernel transfer checks](peripherals.md#what-sysfs-does-not-tell) cover both drivers in the lab. Transfer errors still need confirming on each board. Cached values cannot confirm darkness. The check also adds I2C traffic every 200 ms, not measured.
3. **A killed agent.** The independent owner above runs with simulated LEDs only. For the satellite service, the supervisor [darkens a ring left lit](satellite.md#ring) after a crash, tested on a synthetic LED tree only. Actual darkness after a stop, a crash, a failed transfer and an owner killed during a transfer still has to be seen on a unit, and that the recovery leaves a hardware mute indication alone.
4. **One switch.** In the simulation the gate and the panel have separate switches. On the hardware both must follow the same device, each with its own evdev client and queue.
5. **The input loop.** The panel reads when a simulated event is pending. A real one has to wait on the descriptor.
6. **The microphone:** a source of `HardwareReading`s that is latched or fast enough for the press that must not be missed, and everything in [mic.md](mic.md).
7. **Decisions:** the times of the ring's faults, proved with real writes and people; a safe error tone, without which a fault turns the wake off; a gesture for the output mute.
8. **The output:**
   - The volume is linear; ears are not. A curve has to be chosen with the real amplifier and speaker, with a limit that protects them.
   - The state is not saved: every start begins at 50 %, not muted.
   - Audio that a real sink already holds in its buffer plays on after a mute. The sink has to drop it or keep the buffer short.
   - A mute and unmute within one 5 ms piece may leave no trace in the sound.
   - `Sink` follows the interface of the player that is not merged here; it has to be checked against it, `begin` without a result included.
   - Volume is kept in whole percent, so a client that sets 0.333 is told 0.33.

Simulated peripherals must never be combined with a real microphone: a simulated switch would then be the only thing that says "unmuted". The option refuses any source that is not simulated, and that has to stay so when a real source is added.

## Origin of the parts

Merged on 2026-12-19 from local commits: voice input `297abf4514f0fc3e396838ef1ac11b072631b3aa`, peripherals `429f3af7b50511f2ac6fbcf9ea32ecd987693496`, microphones `c09a243e369d56980469d5a1ef399439e05740a4`. The Python checks' common end and micprobe's test runner come from a later merge of the voice input branch, `1c536a8d26391723bf9f3e55cf0fa54dc5838dd3`. The same day the wake word (`c75f434`), the voice input fixes (`39cbec6`, `b9ca8da`, `1c536a8`) and the voice satellite (`c5a7b0c`) were joined in another branch, which came here with `c02d615`.
