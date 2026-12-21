# UL9 energy diagnostic

`tools/ul9-energy.c` is a standalone C program for a future bench session: it opens the UL9 capture device once, discards 200 ms, measures one second and prints four numbers per channel. It follows the identity checks and the parameter read-back of the [timing diagnostic](ul9-timing.md) with stricter and direct device access (see Device access) but shares none of its code, and it is not part of the image, the agent or the voice input crate. **It has run on a real device three times, in the first bench trial and in the two mute trials under Evidence.** Everything else was tested only against a fake ALSA (see Tests) or in emulated ARM64 guests without hardware (see Evidence). This page approves no further device run, gives no procedure for one and changes none of the permissions in [Before any device step](mic.md#before-any-device-step).

It says nothing about when a sample was captured, whether anyone spoke, or whether any gate may open. The four numbers are raw evidence for analysis afterwards.

## Usage

```
ul9-energy
```

There are no arguments and no options. Any argument prints `usage: ul9-energy` to stderr and exits with 2 before ALSA is touched. Exit codes: 0 for a complete run, 1 for a refusal, 2 for a usage error. A refusal prints one line `ul9-energy: refused: <reason> (<code>)` to stderr and, except for a failing write of the report (see Limits), nothing to stdout. The program never retries, never reopens the device and never changes a parameter to make it fit.

## Geometry

Capture only, `hw:0,9`, interleaved `S32_LE`, 6 channels, 96000 Hz, 960 frames per period (10 ms), 4 periods, so the buffer is 3840 frames. The constraints derived from the compiled driver in [PCM timing on ARM64](pcm-loopback.md) hold: a buffer of 92160 bytes is 1440 times 64 bytes and below 256 KiB, an integer period count, and an even period of at most 2730 frames. `avail_min` is the period. The values are requested exactly and read back; any difference refuses. Discarding 200 ms is 20 reads and measuring one second is 100 reads, 120 reads in all.

## Device access

The program never resolves a device name and never reads an ALSA configuration. It calls `snd_ctl_hw_open` (card 0, `SND_CTL_READONLY`) and `snd_pcm_hw_open` (card 0, device 9, subdevice -1, capture, `SND_PCM_NONBLOCK`, `mmap_emulation` 0, `sync_ptr_ioctl` 0) of the static alsa-lib, which open `/dev/snd/controlC0` and `/dev/snd/pcmC0D9c` themselves. `snd_ctl_open`, `snd_pcm_open` and the `snd_config` functions are not referenced, so `hw:0` and `hw:0,9` are labels in the report and on the handles, not names that are looked up. Subdevice -1 is deliberate: alsa-lib treats a subdevice of 0 or more as a request to retry the open, up to four attempts, until the kernel hands out exactly that subdevice, so the program opens once and verifies what it got.

## What it does, in order

1. Refuses a non-empty argument list. Sets the core file limit to 0 and clears the dumpable flag. Replaces the environment by `HOME=/nonexistent` alone. The direct open path reads no ALSA configuration, so this is a second barrier: no `ALSA_CONFIG_*` or `LIBASOUND_*` variable reaches the library and no home directory is looked up. Installs handlers for SIGINT, SIGTERM, SIGHUP, SIGQUIT and SIGALRM that wipe the scratch memory and exit 1, and arms a 5 s alarm.
2. Identity through the control of card 0, opened read-only (no mixer element is read or written): the control reports card index 0 with the id or the name `mt-snd-card`; the capture info of device 9, subdevice 0 describes card 0, device 9, subdevice 0 and capture, its id or name is `UL9` or starts with `UL9` followed by a character that is not a letter, a digit or `_`, it has exactly one subdevice, and that subdevice is available. The control is closed before the PCM is opened.
3. Opens the PCM directly for capture, nonblocking, and reads the info of the opened PCM before any parameter call: it must again be card 0, device 9, subdevice 0, capture, `UL9` as above and have exactly one subdevice, otherwise the PCM is closed and the run is refused. Only then does it apply the geometry, prepare and start the stream, and read the monotonic clock once before the start. The deadline is that reading plus 1.5 s and is never extended.
4. For each of the 120 reads: a clock reading, a refusal if it is not before the deadline, `snd_pcm_wait` for at most 500 ms and at most the time left to the deadline (rounded up to whole milliseconds), one `snd_pcm_readi` of exactly one period into the scratch buffer, a state check (must be running), the accumulation of reads 20 to 119, the wipe of the scratch buffer, and a clock reading that must not be later than the deadline. The last read is checked like every other.
5. Closes the PCM. Only if that succeeds, cancels the alarm, blocks the handled signals, formats the report, wipes the accumulators and writes the report to stdout.

A wait timeout or error, an xrun, a state other than running after a read, a read that fails, returns `-EAGAIN` or returns anything but the full period, a clock that fails or goes backwards, the deadline, an identity that does not match (card, device, subdevice, stream, id or name, or a capture device that does not have exactly one subdevice, free before the open) and a failing close of the control or the PCM are refusals. `-EAGAIN` after a ready wait is a refusal on purpose: the program does not loop and never calls `snd_pcm_recover`. No sample, no per-period value and no intermediate result is ever printed.

## Output

```
ul9-energy 1
geometry card=mt-snd-card device=hw:0,9 format=S32_LE access=interleaved channels=6 rate=96000 period_frames=960 periods=4 buffer_frames=3840 discard_ms=200 measure_ms=1000 measure_frames=96000 unit=s32_count
channel index=0 rms=… dc=… zeros=… clips=…
…
channel index=5 rms=… dc=… zeros=… clips=…
complete channels=6
```

Over the 96000 measured frames of each channel, in counts of the signed 32-bit sample (full scale is 2147483648):

- `dc` is the mean. It is the exact sum divided by 96000, written with three decimals and truncated towards zero. A negative value that truncates to zero is written without a sign.
- `rms` is the root mean square after the mean is removed, that is the population standard deviation, written with three decimals and truncated. It is computed as the integer square root of `1000000 * (96000 * sum(x^2) - sum(x)^2)` divided by 96000 in 128-bit unsigned integers, so there is no floating point and no overflow: the largest intermediate value is below 2^116.
- `zeros` is the number of samples equal to 0.
- `clips` is the number of samples equal to -2147483648 or 2147483647.

A report without the `complete` line is not a result.

## Limits

- Evidence, not a measurement of capture time, and not a statement about speech or about the physical mute.
- `clips=0` excludes only samples equal to the two exact 32-bit endpoints. A positive left-aligned 24-bit maximum, `0x7fffff00`, is not counted, unlike the clipping count in `tools/micprobe/src/level.rs`, which counts every sample whose absolute value is at least `0x7fffff00`. A report with `clips=0` therefore does not show that no converter saturated. `rms` excludes the DC, so a constant offset does not raise it and only `dc` shows it.
- The 960-frame period, the 4 periods, the 500 ms wait, the 1.5 s deadline and the 5 s alarm are constants in the source. The deadline and the waits are bounded by the program; a blocking ALSA call (open, prepare, start) is bounded only by the alarm.
- Opening a PCM can enable clocks and IRQs even though no mixer control is written.
- No ALSA configuration file, plugin, user database lookup or device name selects the device. That was checked on the `libasound.a` of the review build (alsa-lib 1.2.15.3) with a call graph built from the relocations of the archive and rooted at the ALSA functions the object file uses: it reaches no `snd_config` function, no plugin loading and no `fopen`, `opendir`, `getpw*`, `dlopen`, `socket` or `stat`, and a control run that adds `snd_ctl_open` and `snd_pcm_open` as roots does reach them. The graph over-approximates (for example it contains the hardware timer helpers that alsa-lib opens only when the period event changes, and the debug dump functions), the check is not in the repository and has to be repeated for another archive. The only environment variables the reached code reads are `LIBASOUND_DEBUG` (debug log) and `LIBASOUND_THREAD_SAFE` (locking), and the environment is empty by then.
- `snd_ctl_hw_open` and `snd_pcm_hw_open` are internal alsa-lib interfaces; their headers say the prototype may change. The source asserts alsa-lib 1.2.15 at compile time and another release needs a new review.
- Control fallback: when `/dev/snd/controlC0` cannot be opened, alsa-lib calls `snd_card_load` once, which opens the same node again read-only and asks it for the card info (an alsa-lib built with aload support would also try `/dev/snd/aloadC0`, the review build has none), and then retries the original open once more. A missing card therefore costs three opens of the node, as a system-call trace of the static ARM64 binary under emulation without a card showed. Nothing loads a driver, and the code in the refusal is the error of the last attempt.
- `snd_pcm_hw_open` opens the control node of card 0 a second time, read-write and not read-only, to set the preferred subdevice (`SNDRV_CTL_IOCTL_PCM_PREFER_SUBDEVICE` with -1), and closes it before it returns. The control checks and the PCM open are not atomic, because the control is closed first and another process can change the card in between. The info of the opened PCM is the check that counts; it is read before the first parameter call, and `snd_pcm_hw_params` prepares the stream itself, so the first prepare comes after it.
- The program wipes its own scratch buffer and accumulators. An independent review recorded that it cannot wipe what the driver keeps. The DMA ring of 3840 frames (92160 bytes, up to 40 ms of audio) is a preallocated buffer. It can hold the last captured audio until it is overwritten or the unit reboots. The `.copy` operation of the PCM skips the ALSA clear of that buffer, and closing the PCM does not wipe it. alsa-lib also maps the status and control pages of the PCM (`sync_ptr_ioctl` 0 falls back to an ioctl only if the mapping fails).
- The alarm is cancelled after the capture and before the report is written, and the handled signals are blocked while it is written. A write to a stdout that never drains can therefore block with nothing in the program to end it. The program has no bound of its own for that write, so only supervision from outside can end it.
- Exit code 0 means only that every read completed and the report was written. It does not say that any channel carries a signal.
- alsa-lib leaks the PCM file descriptor on some early error paths of its own open (an incompatible protocol version, a failing `USER_PVERSION`, `TTSTAMP` or `TSTAMP` ioctl); the process exits right after.
- A static build links whole archive members of libasound, so the binary contains unused ALSA functions (for example control element writes) that the program never calls. The undefined ALSA symbols of the object file are the complete list of what it uses.
- A SIGKILL, a kernel crash or a hardware fault cannot be handled. The memory of a killed process is released by the kernel without being wiped, and core dumps are disabled.
- If writing the report to stdout fails or is partial after a successful close, the exit code is 1 and the program makes no claim about stdout: it may hold nothing, part of the report or all of it. Only exit code 0 together with the last line `complete channels=6` is a result.
- Running it needs the Echo lock like any other measurement that needs the Echo quiet (`CLAUDE.md`), and a risk review of the session plan, not of this program.

## Session wrapper

`tools/ul9-session.c` is a separate standalone C program that runs `./ul9-energy` once inside a supervised mixer session on the bench unit. It is a four-route diagnostic and not the six-route setup of the live agent. It turns on `CH1_ASI_EN` to `CH4_ASI_EN` and the routes `O26 I42`, `O27 I43`, `O28 I44` and `O29 I45`. The playback routes `O30 I40` and `O31 I41` stay off, so channels 4 and 5 carry nothing and the result says nothing about the references the live agent reads. Every run needs its own owner approval and the Echo lock. This page approves none.

```
ul9-session check
ul9-session trial
```

Any other argument prints `usage: ul9-session check | trial` to stderr and exits with 2.

- **Before any write.** Both modes refuse unless the card is `mt-snd-card` bound to `mt8519-mendocino`, the codec at I2C address `3-004c` is the `tlv320adc5140` bound to `tlv320adcx140-codec`, and the PCM devices are the expected twelve, devices 0 to 3 for playback and 4 to 11 for capture, each with one free subdevice and device 9 named `UL9 Capture (*)`. The control list must hold each of the 124 settings once, the 112 routes of the outputs `O04`, `O05` and `O26` to `O41` and three codec settings for each of the four channels, and no further route control of those outputs. Each setting must have the expected type, range and access and read its baseline, which is off for every route and switch, 201 for `Digital CHn Out Volume` and 0 for `Analog CHn Mic Gain Volume`. The working directory must be private to the user and `./ul9-energy` a private regular file with one link.
- **`check`.** It opens the control device read-only, runs those tests and writes nothing. It ends with `result=check-passed writes=0 routes=112`.
- **`trial`.** It opens the control device read-write, takes an exclusive lock on it without blocking and runs the same tests. It then writes the eight settings above in that order and reads each back, tests all 124 settings at their trial values and starts `./ul9-energy` once. The child gets an empty environment, `/dev/null` as input and the original standard output and error streams. It must close all descriptors above 2 with the Linux `close_range` system call before running the probe. On failure it exits with status 127 before capture and the supervisor attempts rollback after reaping it. It receives SIGTERM after 10 s, SIGKILL 2 s later and 3 s more to be reaped. SIGHUP, SIGINT, SIGQUIT and SIGTERM sent to the wrapper, an output that disconnects and a kernel log fault stop it the same way. The report of the child goes to stdout unchanged. The wrapper writes its own lines, prefixed `ul9-session:`, to stderr and ends with `result=`, `restore=` and the number of writes.
- **Kernel log.** `tools/ul9-kmsg.h` opens the kernel log before the first write and reads from its end. During a trial exactly four messages of the audio front end are expected, in order, the ETDM enable, the stream start, the stream stop and the ETDM disable. Any other message is a fault, whether a warning or worse, a hardware-looking message, an unexpected audio front-end message or something else. A gap in the sequence numbers, a malformed record, a flood of records, a read error and fewer than the four events at the end are faults too. A fault before the first write is a refusal. A restore after a fault is reported as unconfirmed even when every setting reads its baseline.
- **Rollback and its limits.** After the child the wrapper writes back only the settings it attempted, in reverse order and once each, and tests all 124 settings at their baseline. It cannot undo what opening the PCM does inside the driver (see Limits). It does not run when the child cannot be reaped, which reports `restore=unknown`. A failing write or test reports `restore=FAILED`. A SIGKILL, a crash or a power loss of the wrapper itself leaves the written settings where they are.
- **No retry.** No open, write or run of the child is repeated after a failure and the session ends there. Only the control list is read up to three times to get a stable count. After a refusal, a failed or unconfirmed restore or a kernel log fault, stop and ask for a new review, a new approval and the Echo lock.
- **Exit codes.** 0 is a complete run or a passed check, 2 a usage error, 10 a refusal with nothing written, 11 a failed run whose restore is verified or was not needed, and 12 a restore that is unconfirmed, unknown or failed.
- **Tests.** `tools/test-ul9-session.sh` builds the wrapper and its fake backend test with `-Werror`, builds and runs the standalone kernel log test, also under the address and undefined behaviour sanitizers when they are available, compares the route table and the PCM table with the vendored driver sources, checks the structure of the source and cross-builds a static ARM64 candidate when `aarch64-linux-gnu-gcc` is present. An optional Linux source tree as its only argument adds checks of the codec names and ranges. It needs no device.

## Build

Real build, static, against the `libasound.a` and the installed headers, including `alsa/control_plugin.h` and `alsa/pcm_plugin.h`, of alsa-lib 1.2.15, the version the source asserts. The Buildroot package builds only the shared library, so the archive has to come from alsa-lib configured with `--enable-static --disable-shared`; no configuration path has to match the image because none is read:

```
$HOST/bin/aarch64-linux-gcc -std=c11 -Wall -Wextra -Werror -O2 -static -I$ALSA/usr/include -o ul9-energy tools/ul9-energy.c $ALSA/usr/lib/libasound.a -lm
```

A dynamic build is not reviewed: the two direct open functions are internal to alsa-lib.

## Tests

`tools/ul9-energy-test.c` includes the program with `tools/ul9-energy-fake.h` in place of the ALSA headers. The fake replaces the used ALSA calls and `clock_gettime`, so every run is deterministic and needs no libasound, no device and no root:

```
gcc -std=c11 -Wall -Wextra -Werror -O2 -DUL9_FAKE_ALSA -DUL9_TEST -o ul9-energy-test tools/ul9-energy-test.c -lm
./ul9-energy-test
```

It prints `276 cases, 0 failures` and exits 0 when everything holds. The cases cover the exact golden report, the numerics (zero input, constants, both INT32 extremes, a DC offset with a square wave, the extremes with their neighbours, a single channel, a negative DC that truncates to zero, the first and the last measured period, and hash-generated data against a long double reference), every argument rejection, the identity checks (card index, device, subdevice, stream, id and name, subdevice count and availability, once for the control and once for the opened PCM), a failure of each setup call and each read-back mismatch, every runtime refusal at the first, the 20th and the last read, the deadline to the nanosecond including the last read and a clock jump before a wait, the wait timeouts, signals in a forked child, a failing close after a complete capture, and a failing write of the report. Each case also checks the exact arguments of the two opens (card 0 with `SND_CTL_READONLY`; card 0, device 9, subdevice -1, capture, nonblocking, no mmap emulation, no sync-ptr ioctl), that the control is read and closed before the PCM is opened, that the info of the opened PCM is read before any parameter call or prepare, that each device is opened once and the stream started once, that nothing is called after the close, that the output is written only after the close, that the scratch buffer is zero before every read and afterwards, that the core limit is 0, that the environment is `HOME=/nonexistent` alone and that no alarm is left armed. The same command with `-fsanitize=address,undefined` passes. The fake declares neither `snd_ctl_open`, `snd_pcm_open` nor any `snd_config` function, so the program does not build against it if it ever uses one.

The `lab` job of the `voice-input` workflow compiles and runs the same fake test on the host without the sanitizers. A change under `tools/ul9-energy*` starts the workflow.

## Reading the numbers

This section describes how to read a report from a run with only the four microphone routes `O26 I42` to `O29 I45` on and the playback routes off. It is not an approval of a run.

- ch0 to ch2 with zero `rms`, or with every sample zero, are inconclusive. A dead converter and other causes of digital zeros look the same.
- ch3 is expected to be the unpopulated comparison channel. A zero `rms` there means there is no usable noise reference.
- ch3 was also all zero while the unit was muted in the mute trials, so a zero ch3 in that state cannot tell a cut of the microphones from a stopped converter clock or power.
- ch4 and ch5 must be all zero, `zeros=96000`, because their routes are off. Any other value contradicts the route state.
- Levels alone are no proof of a signal. A nonzero `rms` or `dc` can come from converter noise or an offset, and no level shows that a microphone heard anything.
- A complete run does not show that the ADC is alive. UL9 timing can run although the ADC is dead, and `adcx140_pwr_ctrl` can ignore errors of its `PWR_CFG` write.

## Evidence

Hardware observations, fake tests and the emulated refusal are kept apart here.

**Hardware observations.** Two exist before the mute trials and only the second, the first bench trial below, comes from this program. The two mute trials below are further runs of it. On 21 December 2026 an idle read of exactly 20 mixer controls found the TI codec driver bound, the four `CHn_ASI_EN` switches off, `Digital CH1-4 Out Volume` at 201, `Analog CH1-4 Mic Gain Volume` at 0, and the routes `O26 I42` to `O29 I45`, `O30 I40`, `O31 I41`, `O04 I40` and `O05 I41` all off. Only these 20 controls were observed. The values could be cached. The PCM was closed before and after and no audio was captured. The summary is in [Microphones](mic.md#what-is-known-and-how).

**First bench trial.** On 21 December 2026 the owner authorized one trial session of the [session wrapper](#session-wrapper) on the bench unit, which ran Linux 6.12.120-echo64. The Mute light was off, no button was pressed and nobody was asked to speak. The stripped wrapper has SHA-256 `52c702f21b32eb655bb95747d8cf82bf3de386c68f990525038166fe6759257d`, and `ul9-energy` was the stripped static ARM64 binary with SHA-256 `d3030a49394a80d1a41278b3fec180d83eac3fe501445c468a38b91ec58f785a` of the emulated refusal below. All 124 settings passed the test before and after the session. The eight writes and the eight reverse writes were verified, the wrapper exited with 0 and the session lasted about 1.2 s. The report held an `rms` of 100986.366, 96862.496, 95805.110, 10696.547, 0 and 0 counts for channels 0 to 5, `zeros` of 0, 0, 1, 3, 96000 and 96000, and no clips. Afterwards all 12 PCM devices were closed, the agent was present and the temporary files were removed. The record is in a [#1 comment](https://github.com/bzumik1/opendot/issues/1#issuecomment-7911258536). Levels alone are no proof of a signal, as under Reading the numbers. The trial gives no proof of speech, polarity, timing or readiness, and the authorization covered that one session only.

**Mute trials.** On 21 December 2026 the owner attended the former USB bench for two more runs of the [session wrapper](#session-wrapper). The unit was in the same boot as the first bench trial, slot A, Linux 6.12.120-echo64, and the same binaries were used. Before any measurement a preflight-only shell read of `/proc/bus/input/devices` blocked. The exact orphaned process was verified and terminated, and a `cat` snapshot of the file was used afterwards. The owner tapped the Mute button twice, only while the unit was idle, and saw the top light go off, on and off. Three quiet runs of the `bench-supervise` mute probe, each of 50 samples at 100 ms, read a cached raw level that was constant at 0, 1 and 0, with no edge and one open of the input each. A `kbd` handler was present. Each press raised the interrupt counts of the mute button, the mute state and the CPLD by 2 and left the Action and Volume counts unchanged. A separate supervised check and trial followed each press on the same four ADC routes as the first bench trial. Both trials exited with 0, with `restore=verified` and 16 writes, and a post-check found all 124 settings correct. Each run showed only the four expected audio front-end log lines. Afterwards all 12 PCM streams were closed, nothing was played, the temporary RAM files were removed and the uptime agent was present. No stimulus was known.

The trial after the first press, with the unit muted, reported `rms` and `dc` of 0 and 96000 samples equal to zero on all six channels. The trial after the second press, with the unit unmuted, reported an `rms` of 68931.347, 65145.682, 64162.016, 10673.831, 0 and 0 counts on channels 0 to 5, with `zeros` of 1, 0, 1, 4, 96000 and 96000. Neither run had a clip. ch3 was zero while muted, so the planned nonzero ch3 control failed and the mechanism stays inconclusive, including a stopped converter clock or power. The silence was reversible and was seen once. It does not activate `VERIFIED`, which stays `Evidence::NONE`, and it gives no latency, no polarity proof and no speech evidence. The installed kernel lacks `mute_diag`, `mute_irq_faults` and `mute_gpio_fault`, which was checked for presence only. The record is in a [#1 comment](https://github.com/bzumik1/opendot/issues/1#issuecomment-7912335073).

**Fake tests.** The test program printed `276 cases, 0 failures` on the host on 21 December 2026, in a private jail with no network, also with `-fsanitize=address,undefined`. The ARM64 build of the same fake test printed 276 cases with no failures under QEMU.

**Emulated refusal.** Run 2 under QEMU used no hardware. The stripped static ARM64 binary `ul9-energy-arm64-static-stripped` has SHA-256 `d3030a49394a80d1a41278b3fec180d83eac3fe501445c468a38b91ec58f785a`. In the guest of that run the only real result of the binary was the refusal for a missing card. Earlier runs had failed on two faults of the harness, a missing `/usr/share` and the sign extension of an ioctl request, and both were fixed in the harness.

**Emulated loopback runs.** Two later ARM64 guest boots of identical inputs both passed on the first run. They used no hardware and no network. Each guest ran under QEMU 8.2.2 with a Cortex-A55 CPU and the cached `aloop-ci` kernel Image, Linux 6.12.120 with HZ 250, SHA-256 `057cfa88879e7fb908a9b4075282ce382ef9121162dfc21a423a7e2d4a581ece`. The kernel has a built-in `snd-aloop` with one substream and Loopback was the only sound card. It carries the change of `tools/player-loop/aloop-drain-offset.patch`, and the drain case that the change alters was not exercised.

The real unmodified binary, the unstripped `ul9-energy` with SHA-256 `b19be4a7d295518b2b7ce5ff3f7c6c19d998057a849fb4a028e07a9af02998c7`, is byte-identical to the unstripped output of the build whose stripped sibling is the binary above. In both boots it refused the wrong card before it opened a PCM. It exited with 1, wrote nothing to stdout and wrote the one line `ul9-energy: refused: card 0 is not mt-snd-card (0)` to stderr. A system-call trace showed one open of the control node and no PCM ioctl.

A disposable variant changed exactly four `#define` lines and nothing else. `PCM_NAME` became `hw:0,0`, `CARD_ID` and `PCM_TOKEN` became `Loopback` and `PCM_DEVICE` became 0. With silent virtual input it exited with 0 and reported `rms=0.000 dc=0.000 zeros=96000 clips=0` for all six channels. With a synthetic feeder it reported the exact aggregates of its input in both boots. The feeder played 96000 Hz `S32_LE` with six channels. Channels 0 to 3 alternated between `+A` and `-A` on successive frames with A equal to 1, 2, 3 and 4 times 16777216, and channels 4 and 5 were zero. Channels 0 to 3 reported `rms` of 16777216.000, 33554432.000, 50331648.000 and 67108864.000, each with `dc=0.000`, `zeros=0` and `clips=0`. Channels 4 and 5 reported `rms=0.000 dc=0.000 zeros=96000 clips=0`. Every report matched, as exact text, an expectation computed independently with exact integers. The feeder had no xruns.

A silent run of the variant under a system-call trace exited with 0 and printed the same report. It made exactly one start call and exactly 120 read calls, with the parameter, prepare, start and read calls in that order and the release of the parameters after the last read. Every stream was closed once its run, or the feeder, had ended. The four untraced captures took 1.206 s to 1.227 s of wall time under emulation. The check for kernel BUG, WARN, Oops, stall and lockup messages found none.

This is emulation of an ALSA loopback card. It says nothing about the UL9 hardware, approves no device run and changes none of the permissions in [Before any device step](mic.md#before-any-device-step).
