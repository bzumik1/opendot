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

The daemon's four alive predicates are that `wlan0` exists, `wpa_supplicant` and `udhcpc` run and port 22 listens. None reads the marker. While all four hold, the daemon feeds however far `rcK` has progressed. After a predicate fails, 60 s of tolerance run from the last passing check. The first 180 s after boot are fed whatever the predicates say, so a restart begun that early has no earlier cutoff. A trial that is not confirmed by 300 s or not committed by 900 s expires, and expiry overrides all of this: the daemon stops feeding. Everything below is limited to a committed normal boot.

A scratch simulation of the unmodified daemon observed a committed normal boot with a simulated clock and services. The marker was removed at 240 s with all four services left in place. All 1441 checks from 240 s to 7440 s, five seconds apart, reported alive, network up, feeding and a successful keepalive. Each check issued exactly one keepalive. The trial expiry flag stayed clear, and no reboot or sync was requested. A separate control removed the marker the same way and closed port 22 at 245 s. The last alive check was at 240 s, the last feed at 295 s and the first missed feed at 300 s. The listener returned at 395 s and feeding resumed.

Six further runs started without a listener on port 22. In the one where none ever appeared, the daemon fed through 175 s and first withheld a feed at 180 s. In the other five a listener appeared at 170, 180, 185, 205 and 210 s, and they skipped zero, zero, one, five and six feeds.

This covers only the daemon's decisions. The simulation did not run init or a stop script, hang a real script, model the timer or reach a reset, so no run shows a watchdog expiry. It does not assume that the hardware timeout equals the 30 s the daemon requests. It shows that in a committed normal boot no daemon check can notice a stalled `rcK`. It does not show that any script in the image can stall.

The daemon's own recovery path differs. It calls `sync` and the restart syscall from the feeding loop only after a network seen earlier has been lost for 3600 s, and only in a check that feeds. No further keepalive is issued while those calls block. A restart requested through init leaves that loop running during the shutdown actions.

## Remaining hardware gates

The page stores writes. It has no countdown, write-key enforcement, interrupt delivery or reset output. The lab checks the values the kernel writes, including the slot request and preserved fail-count bits. The host runs the selection code only. The test does not boot the U-Boot binary, prove retention across a reset or measure how long the board takes to shut down.

A live feeder could extend a stalled restart indefinitely, including a supervisor still running when another process requests a restart. In the inspected BusyBox build, the regular init path runs the shutdown actions, sends TERM and KILL and syncs before a child requests the restart. A direct syscall from another process bypasses this sequence. The supervisor's own recovery syscall blocks its feeding loop. Separate pauses cover the userspace feeder and the kernel worker on one CPU. The two-CPU cases cover a single userspace feeder racing a restart in QEMU. They do not measure actual CPU scheduling or timer expiry on the MT8519. Shutdown could still exceed the reloaded period. The experiment assumes nowayout. With nowayout disabled a refused stop can leave the core running flag inconsistent with hardware. A reset after the normal-mode notifier has written C0 could hide an abnormal end from boot accounting. Both the normal shutdown order and the actual reset path need review before a hardware trial. A dedicated recoverable USB bench would need to demonstrate a normal restart, both trial orders and a deliberately stalled shutdown with independent evidence of the timer expiry and next boot. Keep this experiment off units without tested recovery.
