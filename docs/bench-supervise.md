# Supervising a bench run of the agent

`tools/bench-supervise.rs` is a static helper for a temporary smoke test that runs the agent from RAM, for example on an Echo whose BusyBox has no `timeout` and no `nc`. It starts `./opendot-agent` and makes sure that no agent outlives the test. It is not part of the image and not a service.

It starts exactly this, in its working directory, and takes no arguments:

```
./opendot-agent serve --mac 02:00:00:00:00:01 --listen 127.0.0.1:26053 --voice synthetic --encryption-key-file ./key
```

`./key` is a key file made by `tools/opendot-api-key.sh new 02:00:00:00:00:01 FILE` outside the repository. The agent writes its log to the inherited stderr and its console reads the inherited stdin, so `start`, `stop`, `mute` and `status` ([voice-satellite.md](voice-satellite.md)) work as without the helper.

## Build

You need the [cross toolchain](../CONTRIBUTING.md#cross-toolchain).

```
rustc --edition 2024 -C opt-level=2 -C panic=abort -C strip=symbols -C target-feature=+crt-static -C linker=rust-lld --target aarch64-unknown-linux-musl -o bench-supervise tools/bench-supervise.rs
sha256sum bench-supervise
```

Only the standard library is used. Keep the relative source path as shown. A different path can change the binary. With rustc 1.100.0 the SHA-256 is `34bddd5a14c7c2a9154cc4398558a8a59fcba0db6e4b6dcaecfc1faedb1b0597` (458848 bytes, static, stripped). This hash is historical. It was recorded at 268bba6 and was not rebuilt after the later source changes. This default build starts only the agent, as above, and the opt-in builds below cannot be made by accident: they need their own `--cfg`.

## Usage

Use a private directory in RAM that holds `opendot-agent`, `key` and `bench-supervise`, on a unit that the Echo lock and the reviews of `CLAUDE.md` allow:

```
cd "$DIR" && ./bench-supervise
```

The first line on stderr names the child:

```
bench-supervise: child 1234 of supervisor 1230, lifetime 300 s, then TERM, KILL after 5 s
```

To stop the agent by hand, check the pid and send TERM to it, not to the helper, while the helper still runs and has not printed `reaped`:

```
readlink /proc/1234/exe        # is $DIR/opendot-agent
cut -d' ' -f4 /proc/1234/stat  # is the supervisor pid, 1230
kill -TERM 1234
```

While the helper has not reaped the child, the pid cannot belong to another process. After the `reaped` line it can, so do not send anything then.

## What it does

| Case | Result |
|---|---|
| 300 s after the start | TERM to the child, then KILL after 5 s if the child is still not reaped; status 124 |
| the child ends | its status is passed on (128 + n if a signal ended it), after the line `child N reaped` |
| TERM, INT or HUP to the helper | TERM to the child, then as above; the status is the child's |
| the helper is killed or crashes | the kernel kills the child with KILL (`PR_SET_PDEATHSIG`) |
| the program cannot start | status 125 |

- A signal is sent only to a child that the helper has not reaped yet. A child that has ended but is not reaped keeps its pid, so no other process can receive the signal.
- The helper sets the death signal in the child before the exec and then checks that its parent is still the helper. If the helper died in between, the child ends before it runs the agent.
- Stdin, stdout and stderr are the helper's own, not `/dev/null`. The helper never reads stdin.
- The signal mask of the helper is restored in the child.

## Temporary sensor check

Adding `--cfg bench_sensors` to the build command replaces `--voice synthetic` with `--sensors /sys`. The helper takes no arguments. All other options and deadlines stay fixed. With the compiler above its SHA-256 is `b181126eeb03498926cc526010fca85ad698e043ccbe4da1a2a24b6ec2c22388`. This hash is historical. It was recorded at 268bba6 and was not rebuilt after the later source changes. The default agent at 0cffd28 built with `cargo build --frozen --target aarch64-unknown-linux-musl --release -p opendot-agent` had SHA-256 `77c6c29289e455ae04af04820c85328f0c80d724aebf3392b3ada159cfc35d1a`.

This check reads the CPU and light sensor files every ten seconds. An agent built from later sources also polls an accelerometer without a pause if the kernel provides one, and sets its rate to 100 Hz ([sensors-ha-entities.md](sensors-ha-entities.md#options)); review that before using such a build. Reading the light sensor causes I²C traffic. On the former USB bench, require separate owner authorization, review, the Echo lock and a pinned second SSH session. Check normal committed boot, zero failures, read-only UBI, available RAM, executable tmpfs, no existing listener on the lab port and no relevant kernel errors. Use a private RAM directory, verify both hashes, use a disposable key and forward only over loopback to an isolated lab.

Stop on any new I²C, CPLD or thermal error. Verify the child and stop it as above. Require a reaped child, no remaining processes or listener, the same boot and unchanged services before removing the exact test files and releasing the lock. A stuck kernel read can survive KILL. If the helper cannot reap the child or access is lost, stop, retain the lock and files and notify the owner. Never unbind a driver or reboot remotely to clear this. The owner might have to cycle power and restore physical access.

## Temporary wake detector check

Build with `--cfg bench_wake` and the agent with the single feature `simulated-voice-input`. The supervisor keeps the 300 s deadline, lab identity, loopback and disposable key. It uses `--voice simulated-ul9`, the pinned Okay Nabu model in `./model` and four synthetic clips in `./one.pcm` through `./four.pcm`. The clock runs in real time. There is no physical microphone, sensor polling, playback or mDNS. The helper takes no arguments.

The same review, preflight, owner, lock and cleanup rules as the sensor check apply. Rehearse the full transport off device first. Use a private RAM directory, check the hashes of all files, monitor temperature and free memory and stop on kernel errors, overheating or memory pressure. Keep a second pinned SSH session open. The operator may send only the four ordered `say` commands and `status` to the agent console. See the [wake detector checks](wake-word.md).

The operator checks temperature, available memory and relevant kernel messages against the preflight baseline every 3 s. Stop at 65 °C or above, below 64 MiB available, on a new relevant kernel error or on a missing or stale monitor reading. Keep console stdin open until shutdown. Wait for the previous clip to finish and the previous run to end before sending the next command. Use a disposable key file with mode 0600. These SHA-256 values apply to the agent at 783b5fd, the wake helper built as above and the four test recordings. The `bench-supervise` value is historical. It was recorded at 268bba6 and was not rebuilt after the later source changes. Check them on the board before execution.

```
0817b4318e7f94704a382c4a4488393991b0e6fc2728e897c710e759d93f5cb3  opendot-agent
e1ad6e7d2f887d664499b1d600340387b7852abf608036340df91a68647e06cd  bench-supervise
0689abe1912a95a3318a0d8cb2e67bad0cbcfe3e24dd6e050c75debddfb6f891  model
9a7095a6e63030ae147217e6f8f09d7831c6db9f988fa21cba232e1fcc19fe98  four.pcm
83d608e99ae953fa3a6d737d4600daf99b0f63f35d77c9892b44123804959c96  one.pcm
590a3589805e800d1713ce60b9289d955150231d200ef72dacd8d722badbde45  three.pcm
8b97c98eb694c015aff097a1ad68858e4a2a5e62a7f1101fe514e619645aba14  two.pcm
```

## Ring observation build

This is a separate build for [two Mute taps and three ring snapshots](peripherals.md#comparing-mute-with-the-led-ring). It takes no arguments and starts only `./opendot-peripherals mute-ring` in the current directory. The observer has a 60 second input budget. The supervisor sends TERM at 75 seconds and KILL five seconds later if necessary. A blocked kernel transaction can outlast both signals.

```sh
cargo build --locked --release --target aarch64-unknown-linux-musl -p opendot-peripherals
rustc --edition 2024 -O --target aarch64-unknown-linux-musl -C linker=rust-lld -C panic=abort -D warnings --cfg bench_ring tools/bench-supervise.rs -o target/bench-ring
sha256sum target/bench-ring target/aarch64-unknown-linux-musl/release/opendot-peripherals
```

The ARM64 Linux guest exercises this exact pair with the [synthetic ring and keys](peripherals.md#arm64-checks-of-the-mute-observer). The launch path uses a Unix socket pair. The minimal guest failed to spawn the observer with `ENOSYS` until Unix sockets were enabled. The Cannoli base configuration already includes them. The guest has no network interface attached to QEMU. For each of the two simulated ring controllers the runner requires four supervisor start and reap pairs, one refusal followed by three successful comparisons. The 60 second guest watchdog is independent of the longer bench timeout.

For an attended trial on the former USB bench, use the lock text `Astra · Mute ring observation`. Confirm that only power is attached, the owner is present and the trial is authorized. Post Start in #1 and establish two pinned SSH sessions. Follow the [quiet run preflight](#one-quiet-run-on-the-former-usb-bench) for boot, services, kernel messages, the input, RAM and lock. Also check for twelve LP5036 modules and closed PCM substreams. Use a fresh private executable directory on /run tmpfs. Copy only the two static programs, verify both hashes, then run `./bench-ring` there once. Never open audio, change an LED, or intervene in the CPLD.

Use the sample prompts from the observation procedure. Record interrupt counts before and after the test. The Mute key and switch interrupt counters can increase during this test. Count presses from the owner and events, since interrupt counts do not measure taps. Monitor the boot and kernel log from the second session as for the quiet run. Stop for unexpected input, new driver errors, monitor loss or a changed boot. Do not request further presses to repair a failed observation.

Require a final complete line, a reaped child with status zero and an unchanged boot. Recheck services, PCM, readers and the kernel log after ten seconds. Follow the quiet procedure for verified early termination, cleanup and reporting. Remove only the two identified files and their private directory after reaping and checks. Release only this trial's lock. Report Done in #1 including any missing second tap. If the helper is stuck or access is lost, leave the lock and files in place, report the hold and alert the owner. Never reset remotely. A power cut by the owner clears RAM and may require renewed physical access. It cannot be assumed to restore the previous mute state.

## Mute build

**Do not press any button or run either mute probe while the USB wires are attached.** The owner confirmed disconnection on 19 December 2026. This does not approve any button or microphone test. A separate trial needs owner approval and the Echo lock. Review access and recovery without USB before a separate trial.

`--cfg bench_mute` builds the same supervisor for a future mute test. It supervises a bounded run of a static `micprobe` for aarch64, nothing else. It takes exactly one argument and starts `./micprobe` in its working directory with fixed arguments:

| Argument | Command | Lifetime |
|---|---|---|
| `quiet` | `./micprobe mute --input /dev/input/event0 --source events-once --samples 50 --interval-ms 100` | 20 s, then TERM, KILL after 5 s |
| `presses` | `./micprobe mute --input /dev/input/event0 --source events-presses` | 50 s, then TERM, KILL after 5 s |

The `events-presses` source fixes its own schedule of 300 samples every 100 ms, so the supervisor passes no `--samples` or `--interval-ms` for `presses` and the probe refuses both. The 100 ms is a configured sleep between samples and not a measured spacing. The source belongs to `mute` and the probe refuses it with another `--source`, with a polarity other than `unverified` and with its other commands ([mic.md](mic.md#diagnostic-without-audio)).

Any other argument, none, or more than one ends with status 125 before anything starts. There is no `--source direct`, no polarity option, no other input and no audio, and the build reads nothing from the environment (`BENCH_*` has no effect). The bounded supervision (TERM, KILL, reaping, the death signal, passing the status on) is the same code as in the default build, and `--cfg bench_test` cannot be combined with it.

You need the [cross toolchain](../CONTRIBUTING.md#cross-toolchain).

```
rustc --edition 2024 -C opt-level=2 -C panic=abort -C strip=symbols -C target-feature=+crt-static -C linker=rust-lld --target aarch64-unknown-linux-musl --cfg bench_mute -o bench-supervise-mute tools/bench-supervise.rs
sha256sum bench-supervise-mute
```

Build the matching probe from the repository root and verify both static executables before starting. The sources of both programs changed with the fixed commands above, so build both again.

```
cargo build --manifest-path tools/micprobe/Cargo.toml --locked --release --target aarch64-unknown-linux-musl
sha256sum bench-supervise-mute tools/micprobe/target/aarch64-unknown-linux-musl/release/micprobe
```

The SHA-256 values below were verified on 21 December 2026 with rustc 1.100.0 for the current sources of both programs, using the commands above. The guest check in [Final verification on 21 December 2026](#final-verification-on-21-december-2026) ran this pair.

```
760b082eca8d9d82acf3733f68f054030e770f191b9a763541001751f67ebba2  bench-supervise-mute
72bcc4ff0c691a196e3d3c48fd6b22ec8fe1e36244100e68001bae407f12d57b  micprobe
```

The first failed poll ends the probe with status 4. Do not retry. Keep the output and check the kernel log. After an input failure the original `events` mode can reopen the device, which can refresh the switch state. The supervisor selects only [events-once](mic.md) for `quiet` and [events-presses](mic.md#diagnostic-without-audio) for `presses`, and the checker rejects the header of any other source. Status 4 is inconclusive. A press can race with the state query or the event drain, so a run can end this way even on working hardware. The probe cannot see all kernel errors. Continue to monitor the kernel independently and stop at any CPLD, input or I²C error.

### Passive observation on 20 December 2026

The former USB bench completed one owner-approved quiet run using the e350859 tools. The kernel listed `kbd event0` for gpio-keys. All 50 samples at 100 ms intervals returned raw 0 with no edges. The supervisor reaped the probe with exit 0. The log checker passed. The full kernel log and tracked interrupt counts were unchanged through 11 seconds after reap. The same normal boot on A remained at sequence 7 with zero failures. Pinned SSH confirmed that the temporary directory and lock were gone.

The existing kernel handler can keep the input open. This result establishes only the cached level during the run. It cannot establish a fresh GPIO read, polarity or electrical microphone isolation. The single-run authorization is spent.

### One quiet run on the former USB bench

This procedure covers only `quiet`. It does not authorize the run. Before taking the lock, confirm the owner's specific consent for this unit, USB still disconnected, the buttons untouched and the owner available to cut power. Post Start in #1 with the way back below. Use two pinned SSH sessions. Stop before opening the input if any prerequisite cannot be checked.

1. Match the booted image to the reviewed gpio-amzncpld driver and device tree using the build records. Confirm the CPLD is cpld45575. Check the same normal committed A boot with zero failures, sequence 7, read-only UBI, available RAM, service PIDs and system mounts before and under the lock.
2. Check event0 in sysfs and the device node. Require gpio-keys, physical path gpio-keys/input0, matching device numbers and no user process holding the node. Save Handlers from /proc/bus/input/devices and CONFIG_VT from /proc/config.gz. A kernel keyboard handler can already hold the device. With kbd present, report a cached observation only. Without an existing holder, opening can read four CPLD lines over I²C. A stray interrupt can cause a CPLD acknowledgement.
3. Under the owned lock use a new private directory with mode 0700 on executable /run tmpfs. Check both executable hashes on the unit. Save the boot ID, CPLD and gpio-keys interrupt counters across CPUs and a full kernel log baseline. Check the device identity and numbers again immediately before launching the supervisor once.
4. Monitor at one-second intervals. Compare the entire kernel log after the baseline marker. A lost marker, missing monitor reading, changed boot ID, increased interrupt count or new relevant message ends the test. Include I²C, CPLD, gpio-keys, failed to get gpio state, failed to clear irq, hung tasks, oops and watchdog messages. A failed GPIO read can leave a plausible cached level even when the probe exits successfully.
5. For an early stop verify the supervisor and child executable paths, the child's parent PID, lock ownership and absence of a reap message. Send TERM to the verified supervisor so its five-second escalation applies. Never signal after reap. Treat status 125 or missing reap as stuck. Check the kernel log and counters again at least ten seconds after reap. Require an unchanged boot, services, mounts and counters, no surviving probe or helper, clean kernel log and the full log check below.
6. Keep private verified copies off the unit of stdout, stderr, status, kernel log and before/after state before removing only the named files and directory. Release only the owned lock after checks. Report Done in #1. Status 4 is inconclusive. Record any anomaly and do not retry.

The way back after a clean reap is removal of the temporary files. No persistent installation is involved. If stuck or disconnected, leave the files and lock, keep an explicit hold in #1 and notify the owner. Never unbind, write the CPLD, press a button to clear an error or reboot remotely. The owner may need to cut power. A watchdog or panic may reset the unit automatically and erase the tmpfs lock. A new boot ends the trial. If reachable, check the slot, failure count and sequence read-only and report them.

### Checking the log

A clean probe exit does not check the number or spacing of presses. `tools/mute-log-check.py` runs on the host, on a copy of the log, and never touches a device:

```
./bench-supervise-mute quiet > mute.log 2> mute.err; echo $? > mute.rc
python3 tools/mute-log-check.py quiet mute.log --exit-code "$(cat mute.rc)" --stderr mute.err --kernel kernel.before kernel.after
```

It fails, and exits 1, unless all of this holds:

- the exit status is 0 (124 is the supervisor's deadline) and the log has the exact header of its mode, the exact last line `opens=1 failures=0` and no other line than `edge` and `sample` lines. The `quiet` header is `input=/dev/input/event0 polarity=unverified source=events-once state=kernel-cache`. The `presses` header has `source=events-presses` and ends with `samples=300 interval_ms=100`;
- there are 50 (`quiet`) or 300 (`presses`) samples, numbered 0, 1, 2 and so on in order, each edge line directly before the sample line with its number;
- every sample reads `readings=[Unknown]`, `raw=0` or `raw=1`, `name=gpio-keys`, and the status `verifying` for sample 0. Every other sample has `polarity-unverified`, and in `presses` also `changed`. Every other status fails, namely `ok`, `changed` in `quiet`, `events-lost`, `event-flood`, `bad-sequence`, `bad-timestamp`, `state-mismatch`, `partial-read`, `identity-changed` and every open, read or query failure (`open-failed:…`, `read-failed:…`, `query-failed:…`);
- the raw value of a sample is the level after the edges up to and including that sample, and every edge changes the level;
- `quiet`: no edge and one constant raw value;
- `presses`: samples 0 to 4 are stable, the first being the `verifying` sample. A stable sample has status `verifying` or `polarity-unverified` and no edge. Exactly two groups of consecutive `changed` samples follow, separated by at least one stable sample. Each group holds exactly one edge in all of its samples. A `changed` sample can have no edge, but an edge in any other sample fails. The first group starts at sample 5 or later, and the last `changed` sample is 296 or earlier, so at least 3 stable samples end the run. The final raw value equals the first one.

These rules do not show that the key was idle throughout samples 0 to 4, since key activity from before the run can surface at the next poll. The log gives no exact physical press count, spacing, polarity, timing or microphone cut-off. The 100 ms interval is the configured sleep between samples and not a measured period.

Every supervised run, `quiet` or `presses`, needs `--stderr` and `--kernel` together, and the checker fails any `--stderr` run without `--kernel BEFORE AFTER`. Save the complete timestamped kernel log in two distinct private files before launch and at least ten seconds after reap. Use the same command for both snapshots. The checker requires a nonempty baseline, complete lines and an exact prefix match. It rejects new GPIO, I²C, CPLD, watchdog and kernel fault messages without printing their contents. The same three interrupt fault patterns are rejected in the new part of the log, regardless of letter case. An earlier watchdog startup message in the baseline is allowed. Earlier failures to clear an interrupt or read GPIO state, and earlier interrupt faults (`irq N: nobody cared`, `irq event N: bogus return value` and `Disabling IRQ #N`), invalidate the baseline even when the probe itself is quiet. A kernel without the diagnostic can lose a status read without logging it. Continue to compare boot IDs and interrupt counters independently. A probe-only check without `--stderr` still passes a valid log and prints `probe output only, supervisor unchecked`, and `kernel log unchecked` without `--kernel`. It is insufficient for a board result. The check cannot tell when or on which boot the snapshots were taken and knows only its own list of message patterns, so it does not replace the interrupt counters. This requirement authorizes no run, changes no physical instruction and adds no reading of which raw level is muted.

The `events-once` source of `quiet` stops on `Changed from KEY_MUTE`. The `events-presses` source of `presses` accepts `Changed` samples only inside the two groups described above, and its fixtures are synthetic. No press has been taken through `micprobe` on a unit, so no attended `presses` run is ready or authorized. This caveat is separate from sensor safety. None of this changes the physical instructions or the production gate.

With `--stderr`, the supervisor's stderr must be exactly its two lines (the start line with the lifetime of the mode and `child N reaped: exit status: 0`), so anything `micprobe` wrote to stderr, a TERM or a KILL fails.

The check says which raw levels were seen and when they changed. It makes no claim about which level means muted: the polarity stays unverified, and so does the question whether `gpio-keys` reports each press. A `state-mismatch` in the sample of a press (the state query came just before the edge) fails the run. Keep the log and investigate before considering another run. The first open of the input can repair a lost state (see [mic.md](mic.md)), and a log without such a loss does not show that none happened.

## Limits

- A lost SSH session with a terminal sends HUP to the helper, which sends TERM to the agent; the agent gets the HUP too if it is in the same process group, and ends. Without a terminal (`ssh host cmd`) nothing is sent: stdin gets end of input, which closes the agent's console only, and the agent and the helper go on until the 300 s are over. Use `ssh -tt` to have the hangup, or stop the helper from another session.
- The death signal is KILL, so after the helper's death the agent does not stop in order and sends no stop to Home Assistant.
- Only one helper per directory and port; a second one fails to bind and ends.

## Tests

`tools/test-bench-supervise.sh [AGENT]` builds six host variants of the helper, one with the fixed command, one with `--cfg bench_mute`, one with `--cfg bench_sensors`, one with `--cfg bench_wake`, one with `--cfg bench_ring` and one with `--cfg bench_test`, which takes the program, its arguments and the times from the environment (`BENCH_PROGRAM`, `BENCH_LIFETIME_MS`, `BENCH_GRACE_MS`, `BENCH_RACE_MS`). The shipped builds have none of this. With an agent built for the host as `AGENT` the script also runs the actual agent.

It checks: the lifetime and TERM; a child that ignores TERM, killed only after the grace time; status pass-through; a start failure; no arguments; the death of the helper with a polite and a stubborn child; the helper killed in the window before the exec; stdin passing and end of input; TERM, HUP and INT to the helper; for the fixed build that it starts the agent with exactly its arguments and a lifetime of 300 s; for the mute build everything under "Mute build"; and with the agent the fixed arguments, the name in `/proc/PID/comm`, the console, TERM sent to the verified pid, end of input, the death of the helper, HUP and the lifetime, each with the listening port freed afterwards.

`tools/mute_log_check_test.py` (stdlib `unittest`, 89 tests) covers the log check with simulated outputs. It exercises both quiet levels and `presses` from both initial levels, with groups of one sample and long groups, the edge anywhere in a group, one stable sample between the groups, groups that touch, a first group that starts too early, the exit statuses, a log of failed reads with exit status 0, every status but the allowed ones, `changed` in a `quiet` log, other headers and last lines, the header of the other mode, a missing or wrong schedule, wrong counts and numbering, readings and names, edges out of place, a group with no edge or two, a third group, an edge outside a group, the stderr check and the command line. Supervised `quiet` and `presses` runs are covered with both initial levels, valid, missing, invalid, truncated and rotated kernel snapshots, one file for both snapshots, new GPIO, interrupt and I²C warnings, interrupt faults (`nobody cared`, `bogus return value` and `Disabling IRQ`) in the baseline and in the new part of the log with several prefixes and letter cases, a supervisor with another child or deadline, and the probe-only warnings. None of the tests prints kernel text. The `micprobe` host tests cover the `events-presses` gate and its command line with fake input devices.

The mutation counts of the earlier checker are historical. It had 59 tests. Fourteen single changes to the checker in a copy, among them dropping the `presses` requirement, each failed a test. Thirteen conditions of the check (the exit status, the footer, the readings, the name, the status, the numbering, the level rules, the head and tail limits and the two-edge rule) were switched off one at a time in a copy, and a test failed every time. None of these runs was repeated for the current checker.

On 20 December 2026 both ARM64 programs of the earlier tools ran under QEMU user emulation on an HP host without /dev/input, with a shell wrapper invoking QEMU for the probe. Each mode emitted one failed sample, zero successful opens and one failure. The supervisor reaped the child and returned 4. The checker rejected both logs. No switch was exercised.

The earlier aarch64 mute build was also run under `qemu-aarch64` with a shell script as `./micprobe`: the script got exactly the fixed arguments of `quiet`, and a wrong argument ended with 125. The aarch64 build was also run under `qemu-aarch64` with the aarch64 agent behind a wrapper script: the agent listened, TERM to it ended it with status 0, and killing the helper ended the agent.

### Intermediate ARM64 evdev check

An intermediate ARM64 QEMU Linux guest check drove both modes through a synthetic evdev device. It ran before the command line and interrupt fault fixes, so it does not cover them. Its predeclaration listed 19 numbered conditions (S1 to S4, Q1 to Q3, P1 to P7 and I1 to I5) and 17 matched. The `quiet` run had 50 samples. The only valid `presses` case had 300 samples and its two presses carried one and then two key repeats. Raw went 0, 1, 0 with the edges at samples 11 and 31, and the changed samples were 10 to 13 and 30 to 34. The invalid case released the key before the edge and stopped after 12 samples with status 4. Sample 11 read `bad-sequence` where `changed` had been predicted (I3). S3 predicted 19 framed files and the guest emitted 18, all of which were verified. On the host the checker accepted the two good logs and rejected the invalid one, and the kernel log had no delta. The switch was synthetic, so this shows neither real timing nor the behavior of a unit. It authorizes no run and changes neither the earlier physical evidence, the physical instructions nor the production gate. The final verification below is a separate run.

### Final verification on 21 December 2026

The final sources of both programs passed 286 `micprobe` tests on the host, the 89 tests of the log check and 74 checks of `tools/test-bench-supervise.sh` with a debug agent. Clippy was clean for `micprobe` on the host and on ARM64. The ARM64 programs of the current build have the SHA-256 values in [Mute build](#mute-build).

One new synthetic ARM64 QEMU guest ran after the command line and interrupt fault fixes. It was launched once and nothing was retried. The guest ran the supervisor in each case and saved its stderr and its kernel snapshots before the start and ten seconds after the reap. The `quiet` run had 50 samples and 0 failures. The `presses` run had 300 samples and 0 failures, with raw edges at samples 11 and 31. The invalid run stopped after 12 samples with `bad-sequence` at sample 11 and status 4. The host checker with `--stderr` and `--kernel` exited 0, 0 and 1. A replay of the three logs through the checker on private copies gave the same exit statuses.

The evaluator reported 21 of 22 predictions as matched. Its K1 check compared the contents of the six kernel snapshots and failed, while the written K1 asked for distinct files. All six were separate nonempty files with identical bytes ending in a newline. Each snapshot starts with the previous one, so the prefix chain holds, and the kernel log shows no new messages. No interrupt count change was exercised in the guest, and the host synthetic tests cover the interrupt fault patterns.

The switch was synthetic and no hardware was involved. This result claims no physical authorization, physical timing, press count, polarity or microphone cut-off. It authorizes no run and changes neither the physical instructions nor the production gate.
