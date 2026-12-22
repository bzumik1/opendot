# UL9 mute trace

`tools/ul9-mute-trace.c` is a standalone C program for a future bench session. It opens the UL9 capture device once and captures continuously for 45 s while the owner presses the Mute button several times. It prints only timing and zero or non-zero facts: when the Mute key and switch events came, when the debugfs line `mute_state` changed, and when each of the first four channels turned to all zeros and back. It never prints a sample, a level, a sum or any value derived from speech. It is not part of the image, the agent or the voice input crate. **It has not run on a real device.** Everything below was tested only against a fake ALSA, fake input devices and a fake debugfs (see Tests). This page approves no device run and changes none of the permissions in [Before any device step](mic.md#before-any-device-step).

It fills the gap left by the [mute trials](ul9-energy.md#evidence): two one-second runs saw the silence once, each after a press, with the unit idle. They gave no timing, no per-channel order and no view of the moment of the press.

## Usage

```
ul9-mute-trace
```

No arguments and no options. An argument prints `usage: ul9-mute-trace` to stderr and exits with 2 before anything is opened. Exit codes: 0 for a complete run, 1 for a refusal, 2 for a usage error. A refusal prints one line `ul9-mute-trace: refused: <what> (<code>)` to stderr and nothing to stdout. The program never retries and never reopens the PCM.

During a run stderr shows `ul9-mute-trace: capture running, press Mute now` when the measured part starts and `ul9-mute-trace: capture finished` when it ends.

## Geometry

The capture is that of the [energy diagnostic](ul9-energy.md#geometry): `hw:0,9`, interleaved `S32_LE`, 6 channels, 96000 Hz, 960 frames per period, 4 periods. The first 200 ms are discarded, then 4500 reads of one period are measured, 45 s. The identity checks, the direct `snd_ctl_hw_open` and `snd_pcm_hw_open` access, the empty environment, the disabled core dumps and the signal handlers that wipe memory are the same as there. The run has a time limit of 50 s by alarm and a deadline of the nominal duration plus 3 s.

## Sources of timing

All times are in milliseconds from the start of the capture, taken from the monotonic clock.

- **Input events.** The program scans `/dev/input/event0` to `event31` read-only and non-blocking and selects the one device that reports the Mute key (`KEY_MUTE`) and a switch. Zero or more than one match is a refusal. It selects `CLOCK_MONOTONIC` for the event timestamps with `EVIOCSCLOCKID`. It reports every key and switch event with its kernel timestamp. A `SYN_DROPPED` is a refusal.
- **Direct line.** It opens `/sys/kernel/debug/gpio` read-only, once, and a second thread reads it every 20 ms and finds the line labelled `mute_state`. A transition is reported as an interval `t_from` to `t_to`, the times of the last read before and the first read after the change, so its true time is somewhere in between. If debugfs is not mounted, is not readable, has no such line or has more than one, the direct source is `unavailable` with the reason and the run goes on with the input events only. The program never mounts debugfs and never writes a file.
- **Capture.** Each channel's samples are scanned in RAM for runs of at least 480 frames (5 ms) in which every sample of that channel is exactly 0. Only the start frame, the end frame and the length are kept.

To put a frame on the clock the program uses the anchor method `read_return_minus_avail`: the time a read returned minus the frames still available then. The report gives the anchor's `uncertainty_ms` and the `spread_ms` of the offset over all reads. Times of zero runs carry that uncertainty and the input events do not. Compare an input event with a run only up to this bound.

## Output

```
ul9-mute-trace 1
geometry …
sources input=… direct=available label=mute_state
anchor method=read_return_minus_avail uncertainty_ms=… spread_ms=… reads=4500
initial switch value=… t=…
initial direct value=… t_from=… t_to=…
direct reads=… failed=… stalled=… active_low=… max_sample_gap_ms=… max_read_ms=…
key value=… t=…
switch value=… t=…
direct value=… t_from=… t_to=…
zero ch=… start=… end=… frames=…
channel ch=4 always_zero=…
channel ch=5 always_zero=…
interval n=… switch=… from=… to=… ch0_cut_throughout=… … ch0to2_cut_throughout=… ch3_cut_throughout=…
press n=… key_down=… switch=… switch_delay_ms=… direct=… direct_from_delay_ms=… direct_to_delay_ms=…
press n=… ch=… cut_start_delay_ms=… cut_to_switch_ms=… resume_delay_ms=… resume_after_switch_ms=…
press n=… ch3_vs_ch0to2 start_max_diff_ms=… start_within_1ms=… resume_max_diff_ms=… resume_within_1ms=…
complete presses=… key_events=… switch_events=… direct_transitions=…
```

Values that could not be determined are written `none`, or `na` for the 1 ms comparison. A report without the `complete` line is not a result. The report holds at most 64 key, switch, direct and zero-run entries each, and more is a refusal rather than a truncation.

## Procedure

This is a plan. It is not approved and needs its own review and approval.

1. **Prerequisites.** The Echo lock for the unit (`tools/echo-lock.sh root@ECHO acquire "<agent> · ul9 mute trace"`), a risk review of this session plan, and Jakub present at the unit with a recent backup state. Nothing is flashed and no slot changes.
2. **Build.** The [RAM bundle](ul9-ram-bundle.md) builder makes both binaries, with the trace linked against the `libasound.so.2` of the installed image. By hand: static ARM64 builds of `ul9-mute-trace` with `-pthread` against the same `libasound.a` as the energy diagnostic, and of `ul9-session` with `-DUL9_MUTE_TRACE`, which runs `./ul9-mute-trace` instead of `./ul9-energy` with a child limit of 60 s instead of 10 s.
3. **Place.** Copy both binaries into a private directory under `/run` (RAM), mode 0700, one link each. Nothing goes to flash.
4. **Check.** `./ul9-session check` must end with `result=check-passed writes=0`.
5. **Run.** Start the unit unmuted. Start `./ul9-session trial`. When stderr shows `capture running, press Mute now`, the owner presses the Mute button four times about 6 s apart (mute, unmute, mute, unmute) and leaves it unmuted at the end. Nobody speaks, no audio is played and the room stays quiet.
6. **Collect.** Save stdout, the `ul9-session:` lines of stderr and the exit code. Keep the report as it is. Post only the lines of the report to #1, no addresses, no serial numbers.
7. **Way back.** The session restores the mixer settings it wrote in reverse order and tests all 124 at their baseline (`restore=verified`). If `restore=` is not `verified`, or the wrapper is killed, a reboot of the unit clears every mixer setting. The program leaves no file. Delete the RAM directory and release the lock.
8. **Stop on any refusal.** Do not run again. Ask for a new review and a new approval.

## What an outcome means

- **Refusal, no report.** Nothing was measured. The reason names the first failing check.
- **`direct=unavailable`.** No second source for the line. The key and switch events and the zero runs remain, with the input timestamps taken after the driver's debounce (see Limits).
- **`switch=none` or `key` but no `switch` for a press.** That press raised no switch event within the window of 300 ms before the key to the next press. It says nothing about the cut.
- **`zero` runs on ch0 to ch3 that begin after a press and end after the next.** The channel had no non-zero sample for that time. This is the same silence the mute trials saw, now with times.
- **`ch0to2_cut_throughout=yes`, `ch3_cut_throughout=no`.** The three microphone channels were all zero for the whole interval and ch3 was not. Then ch3 was not stopped by the cut, unlike the earlier trials. Read it together with `ch3_uncovered_ms`.
- **`ch3_cut_throughout=yes`.** ch3 was zero too. As in the earlier trials, this cannot tell a cut of the microphones from a stopped converter clock or power.
- **`start_within_1ms=yes` or `resume_within_1ms=yes`.** The first zero frame (or the first non-zero frame) of ch0 to ch2 and ch3 were within 96 frames of each other. A single non-zero sample inside a run ends it, so one sample that is not zero keeps a channel from counting as cut.
- **`start_within_1ms=no`.** At least one channel differed by more than 1 ms in that press. The `*_max_diff_ms` gives the largest difference.
- **`channel ch=4`/`ch=5` with `always_zero=no`.** Contradicts the route state, as in the [energy readings](ul9-energy.md#reading-the-numbers).
- **`direct_from_delay_ms` and `direct_to_delay_ms`.** The interval in which the debugfs line changed, counted from the key event.

None of these outcomes is a verdict. This page and the program say nothing like "verified", and a report does not activate `VERIFIED`, which stays `Evidence::NONE`. [Mute evidence for the satellite](mute-evidence.md) says what a report would and would not settle, and what is left to decide.

## Limits

- **Not a worst-case latency.** Four presses on one unit give four observations. They show no bound for the delay between a press and the cut, no distribution and no behaviour under another temperature, load or firmware state.
- **Not analogue behaviour.** A zero run says every sample was exactly 0 in 32 bits. It cannot show what the converter does below one least significant bit, whether a microphone is disconnected or merely attenuated, or that a quiet room would not give zeros as well. A nonzero sample anywhere in a run ends it.
- **Input timestamps come after the debounce.** The evdev kernel timestamp is taken after the driver debounces twice. `gpio-amzncpld` delays the work by `sw_debounce_ms`, default 50, with `mod_delayed_work`, and gpio-keys adds `debounce-interval = <50>`. A key or switch time is therefore up to about 100 ms after the physical edge, and the true time of the edge cannot be recovered from it. A cut that starts before the key event is not an error: the capture can see the hardware before the driver reports it. The `cut_start_delay_ms` and `cut_to_switch_ms` values are real only relative to those timestamps.
- **The direct line is sampled.** A read every 20 ms bounds a transition to an interval and misses a pulse shorter than that. `max_sample_gap_ms` shows how far the thread fell behind. A stalled thread is reported as `stalled=yes`.
- **The anchor has an uncertainty.** Frame times come from read return times minus available frames. The report gives the bound; differences smaller than it mean nothing.
- **The run is bounded by the program only until the report is written.** As in the energy diagnostic, the alarm is cancelled before the write and a stdout that never drains can block it.
- **Opening the PCM can enable clocks and IRQs**, and the DMA ring keeps the last audio until overwritten or a reboot. The program wipes only its own memory.
- **Report and speech.** Nobody speaks. The report holds no sample and no level, but the zero-run pattern is derived from the signal. Treat it as evidence of the bench session, not as a public record of the room.

## Tests

`tools/ul9-mute-trace-test.c` includes the program with `tools/ul9-energy-fake.h` and `tools/ul9-mute-trace-fake.h` in place of ALSA, the clock, the input devices and debugfs. `tools/test-ul9-mute-trace.sh` builds and runs it with `-Werror` and again under the address and undefined behaviour sanitizers when available, syntax-checks the program against the real ALSA headers when they are installed, and checks that the source holds no comments, a default run time of 45 s, no mount, file write or program execution and a single read-only open of debugfs. The cases cover clean presses in both polarities, the 480-frame and 1 ms boundaries, a single non-zero sample, runs across periods and at the ends, all debugfs failure modes, every input-event refusal, the limits of 64 entries, every capture refusal, signals in a forked child with the memory wiped, a failing write, and an output that never contains a sample value. The `lab` job of the `voice-input` workflow runs the same script. A change under `tools/ul9-mute-trace*` starts the workflow.

`tools/test-ul9-session.sh` also builds and runs the session wrapper tests with `-DUL9_MUTE_TRACE` and checks that this variant and `UL9_ASSIST` exclude each other.

## Build

```
$HOST/bin/aarch64-linux-gcc -std=gnu11 -Wall -Wextra -Werror -O2 -static -pthread -I$ALSA/usr/include -o ul9-mute-trace tools/ul9-mute-trace.c $ALSA/usr/lib/libasound.a
$HOST/bin/aarch64-linux-gcc -std=gnu11 -Wall -Wextra -Werror -O2 -static -DUL9_MUTE_TRACE -o ul9-session tools/ul9-session.c
```

The first line is the energy diagnostic's recipe with the threads added. The source asserts alsa-lib 1.2.15 like it. The Buildroot tree of the image has no `libasound.a`, so the [RAM bundle](ul9-ram-bundle.md) links the trace dynamically instead.
