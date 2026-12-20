# UL9 timing diagnostic

See [ARM64 loopback results](pcm-loopback.md) for the subsequent system QEMU checks and the buffer constraints derived from the Cannoli driver.

`tools/ul9-timing.c` is a standalone C program for a future bench session: it opens the UL9 capture device once, reads a few periods and prints the PCM geometry together with ALSA's own timing metadata. It is not part of the image, the agent or the voice input crate, nothing builds or installs it, and **nothing here has run against a real device**. Everything below was tested only against a fake ALSA (see Tests).

The program prints no audio, no sample values, no levels, no statistics and writes no file. It says nothing about when a sample was captured and nothing about whether any gate may open: the numbers are raw evidence for analysis afterwards.

## Usage

```
ul9-timing PERIOD_FRAMES READS
```

`PERIOD_FRAMES` is 1–4800 and `READS` is 1–16, both plain decimal numbers without sign, space or leading zero. Any other argument, a missing one or an extra one prints the usage line to stderr and exits with 2 before ALSA is touched. There are no options.

Exit codes: 0 for a complete run, 1 for a refusal, 2 for a usage error. A refusal prints one line `ul9-timing: refused: <reason> (<code>)` to stderr and nothing to stdout, even when earlier periods had been read. The program never retries, never reopens the device and never changes a parameter to make it fit.

## What it does, in order

1. Opens the control `hw:0` (no mixer element is read or written) and refuses unless card 0 has the id or the name `mt-snd-card`.
2. Reads the capture PCM info of device 9, subdevice 0 and refuses unless its id or name is `UL9` or starts with `UL9` followed by a character that is not a letter, a digit or `_` (for example `UL9 (*)`). The exact strings the mainline driver reports are not known yet; a mismatch refuses before the device is opened.
3. Closes the control and opens `hw:0,9` for capture only, nonblocking. The name is fixed in the source. No playback stream is opened and no mixer, routing or mute control is touched.
4. Requires exactly interleaved read/write access, `S32_LE`, 6 channels, 96000 Hz, the requested period size and 4 periods (buffer = 4 × period). The values are requested exactly and read back after the install; any difference refuses. If the driver cannot do 4 periods of the requested size, the run refuses and the operator picks another period size.
5. Enables ALSA timestamps with the monotonic type and reads both settings back. `avail_min` is the period size.
6. Prepares the stream, then starts it explicitly, bracketed by two `CLOCK_MONOTONIC` readings.
7. For each of the `READS` periods: `snd_pcm_wait` for at most 500 ms, a `CLOCK_MONOTONIC` reading, `snd_pcm_status`, a second reading, then one `snd_pcm_readi` of exactly one period into a scratch buffer. The scratch buffer is zeroed before and after every read, at the start and on every way out; its content is never looked at.
8. Closes the PCM and only then prints the report.

## Refusals

A wait timeout or wait error, an xrun (from the wait, the status state or the read), any state other than running, a status error, a missing or invalid status or trigger timestamp (all zero, or nanoseconds out of range), a status timestamp that goes backwards, a clock that fails or goes backwards, `avail` or `avail_max` larger than the buffer, a read that fails, returns `-EAGAIN` or returns anything but the full period, a run longer than 5 s from the start of the stream, and a failing close of the control or the PCM. `-EAGAIN` after a ready wait is a refusal on purpose: the program does not loop.

## Output

All integers are decimal; times are nanoseconds on `CLOCK_MONOTONIC`.

```
ul9-timing 1
geometry card=mt-snd-card device=hw:0,9 format=S32_LE access=interleaved channels=6 rate=96000 period_frames=480 periods=4 buffer_frames=1920 tstamp=monotonic
start before_ns=… after_ns=…
period index=0 before_ns=… status_ns=… after_ns=… trigger_ns=… avail=… avail_max=… delay=…
…
complete reads=3
```

- `start before_ns` / `after_ns` bracket the `snd_pcm_start` call.
- `before_ns` and `after_ns` bracket the `snd_pcm_status` call of that period.
- `status_ns` is the status timestamp ALSA returned (`snd_pcm_status_get_htstamp`) and `trigger_ns` the trigger timestamp. The program does not check that `status_ns` lies between its two readings and does not interpret it. What the driver's timestamp means (the last pointer update, the interrupt, the hardware counter) is exactly what the analysis has to find out.
- `avail`, `avail_max` and `delay` are the status values in frames, taken in the same call; `delay` can be negative.
- A report without the `complete` line is not a result.

## Limits

- Evidence, not a measurement of capture time. The report does not say when any sample was recorded and the program does not compare it with anything.
- One status call per period, taken before the read; there is no status after the read.
- `hw:` names resolve through the ALSA configuration of the running system, so a different configuration (`ALSA_CONFIG_PATH`, `/etc/asound.conf`) can redirect them; the program does not clear the environment. The identity check goes through the same configuration, which is why an ALSA `null` device cannot pass it.
- The 4-period buffer, the 500 ms wait and the 5 s limit are constants in the source.
- Running it needs the Echo lock like any other measurement that needs the Echo quiet (`CLAUDE.md`), and a risk review of the session plan, not of this program.

## Build

Real build, against the Buildroot sysroot (`$SYSROOT` is `…/host/aarch64-buildroot-linux-musl/sysroot` of the build tree, `$HOST` is `…/host`):

```
$HOST/bin/aarch64-linux-gcc --sysroot=$SYSROOT -std=c11 -Wall -Wextra -Werror -O2 -o ul9-timing tools/ul9-timing.c -lasound
```

## Tests

The `lab` job in `voice-input.yml` runs both the fake ALSA program and the Python analyzer tests on Linux. It opens no microphone.

`tools/ul9-timing-test.c` includes the program with `tools/ul9-timing-fake.h` in place of the ALSA headers. The fake replaces the used ALSA calls and `clock_gettime`, so every run is deterministic and needs no libasound, no device and no root:

```
gcc -std=c11 -Wall -Wextra -Werror -O2 -DUL9_FAKE_ALSA -DUL9_TEST -o ul9-timing-test tools/ul9-timing-test.c
./ul9-timing-test
```

It prints `110 cases, 0 failures` and exits 0 when everything holds. The cases cover complete runs with an exact expected report (and the smallest and largest period), every argument rejection, the identity checks, a failure of each setup call, each read-back mismatch, and the runtime refusals above. Each case also checks that the names opened are `hw:0` and `hw:0,9`, that the PCM is capture and nonblocking, that the clock is monotonic, that no handle or ALSA object is left open and that the scratch buffer is zero afterwards. The same command with `-fsanitize=address,undefined` passes.

## Offline analysis

`tools/ul9_timing_analyze.py` reads one report from stdin (Python standard library only, at most 16384 bytes, nothing else is opened, no network, no device) and prints a summary. `tools/ul9_timing_analyze_test.py` tests it:

```
python3 -B -m unittest tools/ul9_timing_analyze_test.py
python3 -I -B tools/ul9_timing_analyze.py < report.txt
```

Exit codes: 0 for a valid report (flags do not change it), 1 for a rejected report (one line on stderr, nothing on stdout), 2 for a usage error.

A report is rejected unless it is exactly one complete report in the grammar of the Output section: the header, the geometry with `card=mt-snd-card device=hw:0,9` and the fixed fields, 4 periods and a buffer of 4 × period, a period of 1–4800 frames, the start line, period lines with indexes 0, 1, 2 … without gap, and a `complete reads=N` line that matches the count and is the last line. Integers are plain decimal without sign, space or leading zero (`delay` may be negative); lines end in a single newline; any other byte is rejected. Brackets must be ordered (`start before ≤ start after ≤ before ≤ after`, each period starting at or after the end of the previous one), the trigger timestamp must be the same on every line, `status_ns` must not go backwards, and `avail` and `avail_max` must not exceed the buffer. Identity strings are compared exactly, so a report from another environment has to be remapped to the two identity strings before it is analysed.

A `status_ns` earlier than the `before_ns` of the same line is normal and is not rejected, and a `status_ns` repeated from the previous line is accepted as an observation.

The summary gives, per period and as min/max:

- the age of the status timestamp, `before_ns − status_ns` (negative when the status lies after `before_ns`),
- the bracket `after_ns − before_ns` and its maximum,
- the number of repeated status timestamps and how many of them have the same pointer,
- the pointer estimate `index × period + avail` (frames captured since the start: the periods already read plus the frames waiting) and the residual `(status_ns − trigger_ns) − pointer / rate`,
- the same residual for the naive pointer `(index + 1) × period`, and which of the two has the smaller worst residual.

All arithmetic is exact (integers and rational numbers, no floating point); printed nanoseconds are rounded half up, and the flags compare the exact values. The tolerance is one nominal period (5 ms for 480 frames at 96 kHz), and a deviation of exactly that size is not flagged. Flags (`flag index=N <code>`, or `flag report <code>`) mark: a trigger outside the start bracket, a status after `after_ns`, a status before the trigger, `avail_max` below `avail`, a pointer that goes backwards, a status that advances without the pointer, a repeated status with a changed pointer, a residual larger than one nominal period, and a status step that differs from the pointer step by more than one nominal period. Separately from the flags, one output line `excursions_over_5000000ns pointer_residual=N naive_residual=N pointer_step_error=N` counts, for every period size, the reads whose absolute pointer residual, absolute naive residual or absolute pointer step error (status step minus pointer step, over consecutive reads) is strictly more than a fixed 5 000 000 ns, compared exactly (5 000 000 ns itself is not counted, 5 000 000 ns plus a fraction is). The count does not depend on the nominal period, so at 960 frames (10 ms) it counts what the period flags do not. A flag is an observation about the numbers; the output states that no capture time, mute, gate or safety conclusion follows from it, and nothing in it authorizes any.

Illustrative only, not from a device: in a QEMU `snd-aloop` lab with a period of 480 frames the first status showed `avail=1152` and the second `avail=672` with an identical status timestamp. With the estimate above both lines give the pointer 1152, so the repeated timestamp is one observation of one pointer (residual 0), while the naive `(index + 1) × period` puts the two lines at 480 and 960 frames and leaves a residual of several milliseconds. The test `test_the_summary_of_the_qemu_shaped_report` uses synthetic numbers of that shape. How a real driver stamps its status is still what a bench session has to find out.
