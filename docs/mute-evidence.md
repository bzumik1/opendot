# Mute evidence for the satellite

The [satellite](satellite.md) opens no microphone until `VERIFIED` in [hardware/switch.rs](../tools/micprobe/src/hardware/switch.rs) holds a polarity and a latency bound. It is `Evidence::NONE` today, so `HardwareSwitch::prepare` refuses before any path lookup, ALSA control or PCM open. Evidence, once it exists, counts for [one board variant](#one-board-variant) only. This page says which evidence is missing, which check would supply it and what is left for Jakub to decide. It approves no device run and no value.

## What is missing

`Evidence` has two fields. Both are needed.

| Field | Meaning | What we have | What is missing |
|---|---|---|---|
| `polarity` | which raw level of CPLD line 4 means muted | Raw level 0, 1, 0 with two presses. The microphone data was non-zero, all zero and non-zero in the same states, and the top light was off, on and off ([mic.md](mic.md), row on the two Mute taps) | The same result repeated in one continuous capture, so that the change of the data and of the level belong to one press. ch3 was zero too, so it is open whether the latch stops the microphones or the whole converter |
| `latency_bound_ms` | the longest time from the physical press to the moment the agent can know of it, at most 1000 ms | Two debounces of 50 ms each in the kernel ([the path of a press](mic.md#the-path-of-a-press-in-the-kernel)) | A bound that holds by construction. A bouncing line restarts the debounce, and an I2C transfer can stall for 2 s |

The gate delays released audio by 100 ms plus the bound and throws the delay line away when a press is reported. The bound therefore protects the samples captured after the press and before the report.

## One board variant

The trace runs on a unit with the TLV320ADC5140 converter and the LP5036 ring controller. Another unit may carry an AK5704 converter or another ring controller, and its Mute circuit is then unmeasured. The code therefore ties the evidence to `BoardVariant::Tlv320Adc5140Lp5036` in [board.rs](../tools/micprobe/src/board.rs). `admit(evidence, board)` returns the evidence for this variant and `Evidence::NONE` for `Ak5704` and `Unknown`. The admitted variant is written in the function and is no parameter, option or variable.

`HardwareSwitch::prepare` takes the converter that the caller claims and checks in this order. Each refusal comes before the CPLD or input lookup, the mixer and the PCM.

1. `VERIFIED` is incomplete: refused with no lookup. This is the state today, for every board.
2. The caller claims an AK5704: refused with no lookup, whatever `VERIFIED` holds.
3. The caller claims a TLV320ADC5140: the names and drivers under `/sys/bus/i2c/devices` decide. Admitted is exactly one `tlv320adc5140` bound to `tlv320adcx140-codec` together with exactly one `lp5036` bound to `lp50xx`, and no other known converter or ring controller, bound or not. Anything else is refused, including a client that cannot be read.

The admitted evidence is stored in the open switch, and the gate, the event reader and the Mute button use that copy. The diagnostic reader (`micprobe mute`) never gets any evidence.

The converter does not identify itself. The board probe enables the TLV320ADC5140 node when a chip acknowledges its I2C address, and the AK5704 node when none does. The check is therefore as good as that probe. The ring controller is a second, independent sign of the variant.

The tests supply synthetic evidence. `a_claimed_ak5704_is_refused_with_full_evidence_and_no_lookup` and `a_ti_claim_is_admitted_only_when_the_board_agrees` (`board.rs`) cover the decision. `a_board_without_its_own_mute_evidence_never_opens_alsa` (`voice-input/src/alsa/tests.rs`, cfg `opendot_ul9`) runs the UL9 opening path and requires that the fake ALSA saw no call.

## The shortest check

One run of the [mute trace](ul9-mute-trace.md) under `ul9-session`, from RAM, on the system that is installed now. It takes about 45 s. Jakub presses Mute four times and nobody speaks. It needs the Echo lock, a review of the session and Jakub's approval, like any device step. The [RAM bundle](ul9-ram-bundle.md) holds the binaries and the procedure.

It answers these questions:

1. Is every sample of ch0 to ch2 zero for the whole time the level is 1, in both muted intervals, and non-zero in all intervals with level 0? If so, the polarity is `SetMeansMuted`, measured twice in one capture.
2. Does the cut begin before the kernel reports the switch, in all presses? Then no software takes part in the cut, because the only path from the CPLD to software is that report.
3. How long after the cut does the report come, at most, in four presses?

It cannot answer how long the report could take in the worst case. No number of presses can.

A result that contradicts any of these (a non-zero sample while the level is 1, a report before the cut, a press without a switch event) ends the plan. `VERIFIED` stays as it is.

## What Jakub decides

If the trace answers 1 and 2 with yes, the second field stays unproven in the sense of [mic.md](mic.md#two-profiles). There are three choices.

**A. Accept the hardware cut as the protection and a declared bound for the software.** After the cut the data holds zeros whatever the software does, so a late report leaks no speech. The bound then guards only against a defect of the latch. The proposed value is the larger of 250 ms and twice the longest time measured from the cut to the report, rounded up to 50 ms and at most 1000 ms. The cost is the delay of the voice, 350 ms with a bound of 250 ms. The remaining risks are:

- a fault of the latch itself that leaves the microphones on while the light shows muted, which this software sees only as non-zero data while muted
- four presses on one unit, one temperature and one board variant (TLV320ADC5140 with LP5036)
- a level change that the kernel loses. The agent reads the line directly as well and closes on a disagreement, but a press shorter than about 100 ms can pass unseen
- the direct reading needs the `mute_diag` driver patches, which the new image has and the installed one does not

**B. Require a bound by construction first.** That is new kernel work: a driver path that reads the latch at a fixed rate, reports every error and treats a late reading as unknown, with its own review. The satellite stays without a microphone until then.

**C. Leave the microphone off.** The rest of the image works: updates, Home Assistant connection, sensors and output.

The recommendation is A, because in the hardware cut the protection does not depend on our software at all. It is a decision about privacy, so it is Jakub's and not an agent's.

## After the decision

With A, the change is one constant in `tools/micprobe/src/hardware/switch.rs`:

```rust
const VERIFIED: Evidence = Evidence { polarity: Polarity::SetMeansMuted, latency_bound_ms: NonZeroU32::new(BOUND) };
```

It goes in a commit of its own that quotes the trace report and Jakub's approval, passes a review and updates the tests that pin `Evidence::NONE`. The trace report must name the board variant. The constant then opens the microphone on that variant only; an AK5704 unit needs its own trace and its own change to `admit`. There is no option, file or environment variable that sets the evidence on the unit, and there must not be one. The image is then rebuilt.

The order with the least work on the unit is: run the trace from RAM, decide, commit, rebuild, and flash once. If the image is flashed first, the microphone is enabled later by an ordinary signed update over Wi-Fi.
