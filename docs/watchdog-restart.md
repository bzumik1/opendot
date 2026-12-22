# Watchdog state during Linux restart

This is an isolated ARM64 test for the recovery work in #15 and #21. The shipped kernel still requests that the watchdog stop during a restart. The [restart policy](../tools/watchdog-restart/mt8519.patch) and [timer protection](../tools/watchdog-restart/stop-feeding.patch) are outside the Buildroot patch directory. None of the lab kernels is an Echo image.

## Why this matters

In Linux 6.12.120, `mtk_wdt_probe` calls `watchdog_stop_on_reboot`. The watchdog core registers a notifier that calls the driver's stop method directly when the hardware is running. `SYS_RESTART` and `SYS_DOWN` are the same event. `CONFIG_WATCHDOG_NOWAYOUT` does not prevent this stop. The notifier runs before `device_shutdown()`, so a stuck driver can leave the unit unable to restart automatically. This differs from a refused restart syscall that returns to the supervisor.

The candidate sets a per-device flag on a watchdog whose compatible list includes `mediatek,mt8519-wdt`. With the kernel's default `stop_on_reboot=-1`, the notifier skips the stop only for a restart on a flagged device. Under the timer lock, the second patch reloads an enabled timer once before refusing further changes. An inactive timer stays off and cannot be armed after the notifier. Halt and power-off still stop an armed watchdog. Explicit policy overrides still take precedence. Force keep prevents notifier registration, so it allows further feeds. OpenDot's production command-line checks continue to forbid watchdog overrides. Any other kernel path issuing the same restart notification, including kexec where supported, would also be affected.

## Run

Use a Linux x86-64 build host with Docker, the AArch64 GNU cross compiler and its static libc. The workflow installs `gcc-aarch64-linux-gnu` and `libc6-dev-arm64-cross` on Ubuntu 24.04. It uses the same [tools image](../bootctl-ubi/lab/ci.Dockerfile) as the ARM64 OTA lab. The script checks the Linux archive against the repository hash and requires a new output directory.

```sh
mkdir -p target
docker build --iidfile target/restart-tools.id - <bootctl-ubi/lab/ci.Dockerfile
LAB_QEMU_IMAGE=$(cat target/restart-tools.id) sh tools/watchdog-restart/run.sh /path/to/linux-6.12.120.tar.xz target/restart
```

The [workflow](../.github/workflows/watchdog.yml) builds three kernels from that archive with the same minimal configuration and observation hooks. The baseline uses the original policy, `keep` gets the restart policy alone and `candidate` gets both patches. The container runs with no network or device passthrough. Each trial starts a fresh QEMU virt machine with no NIC or disk. No flash, real reboot command on the host or physical watchdog is involved.

## What the tests measure

The guest exposes 192 MiB of a 384 MiB RAM allocation to Linux. An extra device-tree node maps the real MediaTek watchdog driver onto a page of the remaining RAM at `0x50000000`. It includes an interrupt so the driver selects dual mode. The monitor seeds the synthetic NONRST_REG2 with `0x5a5382d7`. The lab imports both reboot-mode nodes from the board sources and enables the OpenDot node in the fixture, as the U-Boot path does. The stock loader is outside this test.

PID 1 verifies the machine, device, driver and nowayout setting. For active tests it opens the watchdog, sets 30 seconds, checks a 15-second pretimeout, feeds it and keeps the descriptor open. The inherited case sets EN before probe and never opens the watchdog. The inactive case leaves it off throughout. Linux receives a real guest restart, halt or power-off syscall.

The monitor samples at the start and end of the reboot notifier chain and again during syscore shutdown after device shutdown. The checker compares all three lines in order, including enable, interrupt, dual mode, length, reload and the complete reboot-mode register. The monitor then powers off QEMU using PSCI before the final machine restart handler. The log, expected and actual lines are retained under the work directory.

| Scenario | Original EN after shutdown | Candidate EN after shutdown | NONRST_REG2 |
|---|---:|---:|---|
| Active restart | 0 | 1 | `5a53c0d7` |
| Restart with timer inherited from firmware | 0 | 1 | `5a53c0d7` |
| Restart with timer inactive | 0 | 0 | `5a53c0d7` |
| Try slot A | 0 | 1 | `5a53a1d7` |
| Try slot B | 0 | 1 | `5a53b1d7` |
| Bootloader request | 0 | 1 | `5a53c1d3` |
| Halt or power-off | 0 | 0 | `5a53c0d7` |
| MT6589 fallback without MT8519 compatible | 0 | 0 | `5a53c0d7` |
| Force stop on restart | 0 | 0 | `5a53c0d7` |
| Force keep on restart | 1 | 1 | `5a53c0d7` |

## Time available for shutdown

The automatic heartbeat can arrive 15.5 seconds after the last feed. With 1024 length counts at 64 Hz and dual mode off, a restart just before the next feed could have only about half a second left. The candidate issues one reload at the transition so the remaining time does not depend on the age of the last feed. The tests clear the synthetic reload register before the first sample in all paused runs and seven additional boots. Three compare firmware handover across all kernels. Four check that there is no reload for inactive restart, halt, power-off and the MT6589-only board.

The handover fixture starts with EN set and IRQ and DUAL clear. Opening the running timer pings it without calling the driver's start method. Setting 30 seconds as the supervisor does then produces 960 counts with both bits still clear, even though Linux reports a 15-second pretimeout. At 64 Hz this represents a single 15-second interval. The test only checks register values. The pinned U-Boot driver at `5508406582f6f7120dce0c4b3059819a41788db2` clears IRQ during probe and enables EN and EXTEN at start without explicitly clearing DUAL. Its timeout calculation caps the count at 1023. Verify the actual handover mode and length field width on a recoverable bench before relying on the Linux value of 1024 or any inferred timing.

## Requests during device shutdown

Four additional boots pause a synthetic platform device's shutdown callback for up to five seconds. The callback clears the simulated reload register as a write detector and signals a child of PID 1 through `/proc/lab_shutdown`. The child uses the inherited open descriptor to request a keepalive, write one byte, set a 28-second timeout and disable the pretimeout. It reports each errno before releasing the callback.

With the restart policy alone all four operations succeed. The reload register changes from zero to 6513, the timer length changes from 960 to 1792 ticks and dual mode turns off. The second patch serializes the restart transition and timer operations with a per-device spinlock. Once the default MT8519 restart notifier sets the flag, the driver rejects ping, start, stop and changes to either timeout. The final restart handler is unchanged. For restart and both trial requests the test requires four `ESHUTDOWN` results (108 on ARM64), zero reload, unchanged timer settings and the expected slot word through syscore shutdown.

## Concurrent keepalives during restart

Four boots use two virtual Cortex-A55 CPUs. PID 1 requests a restart on CPU 0. Its child on CPU 1 alternates `WDIOC_KEEPALIVE` and one-byte writes on the same open descriptor without sleeping. The first reboot notifier registers a probe on the kernel’s `watchdog_ping` tracepoint and waits for 64 successful driver calls from CPU 1. This keeps the test from passing if the child never runs. The child continues through the remainder of the notifier chain.

The last notifier clears the simulated reload register and starts a second observation window. The probe skips one result because the driver call may already have returned when the window opened. It then requires 64 consistent results within five seconds. The checker expects success and a reload with the policy alone. With timer protection it expects `-ESHUTDOWN`, a zero reload register through syscore shutdown and the correct slot request for normal restart and both trial directions. Late successful writes of the same key during the transition itself cannot be counted by this fixture. Scheduling does not guarantee simultaneous execution inside the driver.

## Kernel heartbeat before userspace takes over

Two further boots pause shutdown with the inherited timer running and no open descriptor. Linux schedules its own heartbeat until the 120-second open deadline. For this device the normal interval is half of 31 seconds. The monitor clears the synthetic reload register and registers a probe on the existing Linux `watchdog_ping` tracepoint during the pause. It waits up to 25 seconds for watchdog 0 on the `watchdogd` kernel thread with hardware running and userspace inactive. Missing the call fails the test even if the register stays zero.

With the restart policy alone the worker must return zero and write 6513. With both patches the worker must receive `-ESHUTDOWN` and leave the register at zero through syscore shutdown. Linux can continue to schedule requests after the refusal. This check covers the first observed request in the pause.

## Boot decisions

After all 39 guest runs, the lab compiles the repository's `opendot_ab.c` for the host. For the baseline and the full candidate it reads the four actual shutdown words for trial A, trial B, normal restart and bootloader entry. A third pass uses the three paused candidate runs and the same bootloader word. A fourth uses the three two-CPU candidate runs and the same bootloader word. The test passes these to `od_decide` with a synthetic valid record, first with A committed and then B. Each trial targets the inactive slot. The next decision with the trial state still present must return to the committed slot. The test also requires rollback on a load failure, refusal when the target is unbootable, normal selection on an orderly restart, and manual mode on a bootloader request. It checks that U-Boot clears the failure count on a new trial and preserves unrelated bits.

Each selection pass also models 18 successive resets without a clean shutdown by passing each returned register into the next decision. For both committed slots the test uses four starting cases. The normal shutdown word and its variant with bit 13 set (the E0 state seen on the bench) permit fallback. Two other cases disable fallback permission or mark the other slot unbootable. With a threshold of three, the selector must choose an eligible fallback on failure three, report both failing from failure six and alternate only when fallback is possible. The test checks the slot, state, reason, action and four-bit failure count through saturation at 15. All 144 transitions per pass assume the register survives intact. They exercise the selector on the host without resetting a guest or board.

The guest uses the Linux restart-with-command syscall for the three named requests. BusyBox `reboot` cannot pass that string. On the bench the earlier Design A trials used a separate helper as described in [section 3.13](mainline-uboot.md). No helper is installed in the image by this test.

Before the feeder test was added, a fresh local build passed all 22 boots and both sets of selection checks. The SHA-256 values of these lab kernels were `460d6c8d74bf9bda45983b5f1511903b5fb6ab8ac6b95d206f1519b6e7e62833` for the baseline and `a55d9cdabe7d9044ab425e8b31811834146981251c2f2fc8c3cd64cf8a976756` for the candidate. Substituting another request's register value for each of the four selection inputs in turn caused each check to fail.

A clean local run on 20 December 2026 passed all 26 boots and three sets of selection checks. Substituting the keep-only kernel for the full candidate failed the paused restart test on all four operation results.

A fresh build with tracepoints on 20 December 2026 passed 28 boots. The kernel worker returned 0 and reloaded the timer with the first patch alone. With both patches it returned -108 and the reload register stayed zero.

The subsequent build with the transition reload passed 35 boots and three selector passes. In the opened handover case only the full candidate wrote the reload key during the notifier chain. The simulated register can establish that a write occurred, but cannot count repeated writes of the same key.

The two-CPU extension passed 39 boots and four selection passes. All 20 additional boots across five repeats of the four concurrent cases passed. The policy alone allowed the second CPU to reload the timer. With both patches the observed late calls returned `-ESHUTDOWN`, and the cleared register stayed zero at both samples. Using the policy-only kernel in place of the full candidate on a trial B request failed the result and reload checks. Running without the concurrent feeder failed the first notifier’s wait.

Both lab patches applied without fuzz to a separate copy of the Linux 6.12.120 tree from the Cannoli Buildroot build. With its original four-CPU configuration and cross compiler, `mtk_wdt.o`, `watchdog_dev.o` and `watchdog_core.o` compiled at `W=1` without warnings. The driver object contained `mtk_wdt_prepare_restart`. The board image still uses the original driver.

## Shutdown before the restart syscall

The tests above begin at the restart syscall, but a normal restart reaches it only after init has finished its shutdown actions. In a committed normal boot, the unmodified daemon from `f2e31cb` can keep feeding through that earlier stage. BusyBox init runs the inittab `shutdown` actions before it sends its mass TERM and KILL to all processes. The first is `rcK`, which calls every `S??*` script with `stop` in reverse numerical order. `S99opendot-boot` therefore stops first and removes `/run/opendot-boot-completed`. `S60opendot-agent` stops before `S50dropbear`, so port 22 is normally still open while the agent stops.

The daemon's four alive predicates are that `wlan0` exists, `wpa_supplicant` and `udhcpc` run and port 22 listens. None reads the marker. While all four hold, the daemon feeds however far `rcK` has progressed. After a predicate fails, 60 s of tolerance run from the last passing check. The first 180 s after boot are fed whatever the predicates say, so a restart begun that early has no earlier cutoff. A trial that is not confirmed by 300 s or not committed by 900 s expires, and expiry overrides all of this: the daemon stops feeding. This section is limited to a committed normal boot. The [marker experiments](#experimental-shutdown-marker) below state their own boot kind.

A scratch simulation of the unmodified daemon observed a committed normal boot with a simulated clock and services. The marker was removed at 240 s with all four services left in place. All 1441 checks from 240 s to 7440 s, five seconds apart, reported alive, network up, feeding and a successful keepalive. Each check issued exactly one keepalive. The trial expiry flag stayed clear, and no reboot or sync was requested. A separate control removed the marker the same way and closed port 22 at 245 s. The last alive check was at 240 s, the last feed at 295 s and the first missed feed at 300 s. The listener returned at 395 s and feeding resumed.

Six further runs started without a listener on port 22. In the one where none ever appeared, the daemon fed through 175 s and first withheld a feed at 180 s. In the other five a listener appeared at 170, 180, 185, 205 and 210 s, and they skipped zero, zero, one, five and six feeds.

This covers only the daemon's decisions. The simulation did not run init or a stop script, hang a real script, model the timer or reach a reset, so no run shows a watchdog expiry. It does not assume that the hardware timeout equals the 30 s the daemon requests. It shows that in a committed normal boot no daemon check can notice a stalled `rcK`. It does not show that any script in the image can stall.

The daemon's own recovery path differs. It calls `sync` and the restart syscall from the feeding loop only after a network seen earlier has been lost for 3600 s, and only in a check that feeds. No further keepalive is issued while those calls block. A restart requested through init leaves that loop running during the shutdown actions.

## Experimental shutdown marker

This experiment is private and is not in the image. The committed daemon and `inittab` are unchanged. The variant reads a shutdown marker, an empty directory `/run/opendot-shutdown` that a first `shutdown` line in `inittab` would create with mode 0755. The daemon accepts it only on the tmpfs `/run` of PID 1, owned by root and not writable by group or others. It records the first sighting and never clears it. The normal feed decisions keep applying, and feeding additionally stops 120 s after the sighting. The loop checks every 5 s. While latched, the daemon reports the system as not alive. Variant `ec9a1f62` leaves the reported network flag as measured. Variant `8c2f7fa6` differs only on that line and clears the flag while latched, for consistency with the alive flag. Eight-digit hexadecimal names in this section and the next are SHA-256 prefixes of source files or kernel images, and seven-digit names are commits.

A private QEMU lab ran `ec9a1f62` as a static ARM64 binary under kernel `ffbc5d24` with the softdog driver. The guest used stock BusyBox init and the real `rcK`, with stubs for `S50dropbear`, `S60opendot-agent` and `S99opendot-boot`. Only the last stub could block on stop. The expected results were written down before the first boot and every predeclared check passed. The daemon requested a 30 s timeout. The guest has no `wlan0`, so the liveness predicates always fail and the 180 s grace is the only bound without a latch. It also has no valid `opendot,trial` property, so the daemon treats the boot as a trial. Every reset happens before the 300 s deadline, so the runs exercise only the marker and grace paths.

| Case | Latch | First missed feed | Softdog reset |
| --- | --- | --- | --- |
| Normal restart | none | none | none |
| Stalled `rcK`, marker created | 15.62 | 135.65 | 160.64 |
| Stalled `rcK`, path occupied by a file | none | 180.63 | 205.63 |

Times are kernel seconds. The restart was triggered at 10.7 s. In the normal case the kernel reached its restart message at 13.09 s, and no reset by the softdog occurred. In the second case the daemon latched 4.9 s after the trigger and stopped feeding 120 s later. In the third case the creation of the marker failed, so no latch formed and the first missed feed fell at the grace limit, 44.98 s after the second case. Both stalls reset 25 s after the first missed feed, which matches the 30 s timeout counted from a last feed one loop period earlier.

The kernel has no watchdog sysfs interface, so that last feed was inferred and not measured. The reset evidence is the softdog message, the QEMU change to its shutdown state with exit status 0, and host and kernel clocks that agree within 0.1 s. This shows timer expiry in a synthetic guest. It is not a measured last feed, retention across a reset or a next boot, because QEMU ended at the reset. The masked variant `8c2f7fa6` was not booted in this first lab, and no claim from it is made here. The [healthy-boot lab](#marker-variant-on-a-healthy-boot) below booted it.

A separate host simulation with simulated time ran the stock daemon and `8c2f7fa6`. It did not run `ec9a1f62`. In every edge run port 22 closed at 545 s, so the first stop came at 600 s through the 60 s tolerance and not from the marker. With the marker created at 600 s and port 22 back at 605 or 715 s, `8c2f7fa6` resumed feeding at that check and stopped again at 720 s, which is 120 s after the latch. A return at 720 s or later received no feed. The reports stayed not alive with no network after the listener returned. Without a marker, feeding resumed at each of these times and continued to the end. The stock daemon ignores the marker and behaves the same way.

The same simulation ran five commit cases. In one the marker never appeared. When it appeared as the commit asked for its first liveness check, the commit was refused as not alive and the store stayed unchanged. In the other three it appeared after that check had passed. The marker came at the commit's local probe with the next daemon round answering the final request, at the same probe followed by one extra daemon round 1 s later and before the final request, and as the final request was asked. In all three the commit completed and the store changed although the daemon then reported not alive. The extra round is a simulation step and not a normal 5 s check, and it moved the commit from 35 s to 36 s. A commit already admitted can therefore settle after the latch. The stock daemon completed all five cases.

None of this runs on the board. It does not show how long a real shutdown takes, how the timer behaves on the MT8519 or what the next boot records.

## Marker variant on a healthy boot

A second private QEMU lab repeated the stalled `rcK` case on a committed normal boot whose liveness predicates held. It ran the masked variant `8c2f7fa6` and the stock daemon `ece1dea6`, which is the file at `b3b4cb8` and identical at `f2e31cb`. The guest used kernel `ffbc5d24` with softdog, stock BusyBox init and the real `rcK`. Stubs replaced `S50dropbear`, `S60opendot-agent` and `S99opendot-boot`, and only the last one blocked on stop, forever. The `/chosen` fixture gave slot A, trial 0, boot reason normal and no fail count. The expected results were written down before the first boot, and the preflight and both runs passed every predeclared check.

The fixture makes the liveness predicates true by construction. The loopback interface was renamed `wlan0`, raised and given 127.0.0.1 and a default route on that device. Idle processes named `wpa_supplicant` and `udhcpc` and a stub listener on port 22 stood in for the services. The daemon reported alive, network up and feeding in every report before the trigger. The guest has no radio, association, lease, gateway or `sshd`, so the run says nothing about remote reachability, a real network loss or a dependency of a real script on those services. The [network check](wifi-recovery.md#what-the-network-check-sees) is local in the same way.

| Case | Latch | First missed feed | Last successful feed | End |
| --- | --- | --- | --- | --- |
| Masked variant | 77.41 | 197.51 | 192.50 | Softdog reset at 222.51 |
| Stock daemon | none | none | 297.27 | Guest poweroff at 300.17 |

Times are kernel seconds and the trigger came at about 75 s. The masked daemon latched 2.2 s after the trigger and reported not alive and no network from then on while it kept feeding. It withheld its first feed 120.1 s after the latch, which is after the 180 s grace. Softdog fired 30.01 s after the last successful feed. The guest never reached its finish line, QEMU exited with status 0 and its shutdown event agreed with the kernel clock within 0.1 s. The stock daemon reported alive, network up and feeding to the end, so the same stall was fed until the lab stopped the guest. A masked preflight run with the trigger at 25.3 s latched at 27.05 s and stayed fed until its poweroff at 55.06 s.

The last successful feed here is the `fed` time in the daemon's own supervisor report, which records the last keepalive call that returned success. The first lab could only infer it. The inferred value for this run, 5 s before the first missed feed, is 192.51 s and matches the report within 0.01 s. The report is the daemon's account of its own call and not an observation by the timer. Softdog has no sysfs interface, so the expiry rests on the kernel message and the QEMU shutdown event.

The two ends differ in kind. The masked run ended in a reset after which QEMU exited, so no later boot or retention was observed. The stock and preflight runs ended in a poweroff that the guest requested at a fixed time to bound the run. That poweroff is not a restart and does not show that a real shutdown would finish.

The guest has no U-Boot, fail count, reboot-mode register or second slot, so the lab gives no rollback evidence and no next-boot record. The production daemon, `inittab` and image are unchanged.

## Remaining hardware gates

The page stores writes. It has no countdown, write-key enforcement, interrupt delivery or reset output. The lab checks the values the kernel writes, including the slot request and preserved fail-count bits. The host runs the selection code only. The test does not boot the U-Boot binary, prove retention across a reset or measure how long the board takes to shut down.

A live feeder could extend a stalled restart indefinitely, including a supervisor still running when another process requests a restart. In the inspected BusyBox build, the regular init path runs the shutdown actions, sends TERM and KILL and syncs before a child requests the restart. A direct syscall from another process bypasses this sequence. The supervisor's own recovery syscall blocks its feeding loop. Separate pauses cover the userspace feeder and the kernel worker on one CPU. The two-CPU cases cover a single userspace feeder racing a restart in QEMU. They do not measure actual CPU scheduling or timer expiry on the MT8519. Shutdown could still exceed the reloaded period. The experiment assumes nowayout. With nowayout disabled a refused stop can leave the core running flag inconsistent with hardware. A reset after the normal-mode notifier has written C0 could hide an abnormal end from boot accounting. Both the normal shutdown order and the actual reset path need review before a hardware trial. A dedicated recoverable USB bench would need to demonstrate a normal restart, both trial orders and a deliberately stalled shutdown with independent evidence of the timer expiry and next boot. Keep this experiment off units without tested recovery.

## Evaluation for the v1.0 candidate

On 22 December 2026 the lab ran again on the integrated tree at `889e9e0`, with the tools image from `bootctl-ubi/lab/ci.Dockerfile`. All 39 boots and four selection passes passed. The kernel hashes were `f9ca545d…` for the baseline, `c8e168ab…` for the restart policy alone and `3e555b07…` for the candidate. The patches are still **not** in `buildroot/patches/linux/`, and the image keeps the original driver.

**What the image does without them.** The kernel turns the watchdog off at the start of every restart. If a driver then hangs in `device_shutdown()`, the unit stays down until the power is cut. This also applies to the restart into a trial slot. The power cut also clears the trial request in the reboot-mode register, so U-Boot is expected to start the committed slot; this has not been tried after a real hang. The failure costs a visit to the unit and does not damage a slot or its boot record.

**What the patches would change.** The timer stays armed with one last reload and nothing can feed it again. A hang ends in a reset without a visit. The cost is a fixed limit on a shutdown that works: one that takes longer than the reload gets cut off by a reset, which today it does not.

**Why they stay out.** Four facts decide whether that limit is safe, and the lab models none of them.

| Open question | Why it matters | What would answer it |
|---|---|---|
| Whether DUAL is set at handover | U-Boot does not clear it. In dual mode the first expiry is an interrupt and the time to the reset doubles; without it the limit is about 15 s | Read `WDT_MODE` on a running unit after a U-Boot boot |
| Width of the length field | Linux can write 1024 counts and U-Boot caps at 1023. If 1024 wraps, the last reload may leave almost no time | Read the register back and time an expiry |
| Real time from the notifier to the reset | It has to stay well below the shortest possible limit, including the amplifier, Wi-Fi and UBI shutdown | Kernel log over repeated restarts and trial restarts |
| Register contents after an expiry during a requested restart | The request word is written before the hang. A trial that expires here must count as a failed trial and must not repeat | Hang a test driver on a restart into a trial slot |

Each of the last three needs a deliberate hang or expiry. If the timer behaves differently from the model, only recovery over USB is certain to repair the result, and no unit has USB now. A driver that is wrong here also fails in both slots in turn, because every update restarts through it. The present behaviour has a known way back, so the candidate for v1.0 keeps it.

**To integrate later.** Move both patches into the Linux patch series, rebuild from clean Linux sources, run this lab and the UBI guard lab against the new series, and answer the four questions on a unit with USB recovery. The last reload should then be shown to exceed the longest measured shutdown by a clear margin.
