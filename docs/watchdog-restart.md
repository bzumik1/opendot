# Watchdog state during Linux restart

This is an isolated ARM64 test for the recovery work in #15 and #21. The shipped kernel still requests that the watchdog stop during a restart. The [candidate](../tools/watchdog-restart/mt8519.patch) is outside the Buildroot patch directory. Neither lab kernel is an Echo image.

## Why this matters

In Linux 6.12.120, `mtk_wdt_probe` calls `watchdog_stop_on_reboot`. The watchdog core registers a notifier that calls the driver's stop method directly when the hardware is running. `SYS_RESTART` and `SYS_DOWN` are the same event. `CONFIG_WATCHDOG_NOWAYOUT` does not prevent this stop. The notifier runs before `device_shutdown()`, so a stuck driver can leave the unit unable to restart automatically. This differs from a refused restart syscall that returns to the supervisor.

The candidate sets a per-device flag on a watchdog whose compatible list includes `mediatek,mt8519-wdt`. With the kernel's default `stop_on_reboot=-1`, the notifier skips the stop only for a restart on a flagged device. It leaves an inactive timer alone and does not reload the counter. Halt and power-off still stop an armed watchdog. Explicit policy overrides still take precedence. OpenDot's production command-line checks continue to forbid watchdog overrides. Any other kernel path issuing the same restart notification, including kexec where supported, would also be affected.

## Run

Use a Linux x86-64 build host with Docker, the AArch64 GNU cross compiler and its static libc. The workflow installs `gcc-aarch64-linux-gnu` and `libc6-dev-arm64-cross` on Ubuntu 24.04. It uses the same [tools image](../bootctl-ubi/lab/ci.Dockerfile) as the ARM64 OTA lab. The script checks the Linux archive against the repository hash and requires a new output directory.

```sh
mkdir -p target
docker build --iidfile target/restart-tools.id - <bootctl-ubi/lab/ci.Dockerfile
LAB_QEMU_IMAGE=$(cat target/restart-tools.id) sh tools/watchdog-restart/run.sh /path/to/linux-6.12.120.tar.xz target/restart
```

The [workflow](../.github/workflows/watchdog.yml) builds two kernels from that archive with the same minimal configuration and observation hooks. Only the second gets the candidate patch. The container runs with no network or device passthrough. Each trial starts a fresh QEMU virt machine with no NIC or disk. No flash, real reboot command on the host or physical watchdog is involved.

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

## Boot decisions

After all 22 guest runs, the lab compiles the repository's `opendot_ab.c` for the host. For each kernel it reads the four actual shutdown words for trial A, trial B, normal restart and bootloader entry. The test passes these to `od_decide` with a synthetic valid record, first with A committed and then B. Each trial targets the inactive slot. The next decision with the trial state still present must return to the committed slot. The test also requires rollback on a load failure, refusal when the target is unbootable, normal selection on an orderly restart, and manual mode on a bootloader request. It checks that U-Boot clears the failure count on a new trial and preserves unrelated bits.

The guest uses the Linux restart-with-command syscall for the three named requests. BusyBox `reboot` cannot pass that string. On the bench the earlier Design A trials used a separate helper as described in [section 3.13](mainline-uboot.md). No helper is installed in the image by this test.

On 20 December 2026 a fresh local build passed all 22 boots and both sets of selection checks. The SHA-256 values of these lab kernels were `460d6c8d74bf9bda45983b5f1511903b5fb6ab8ac6b95d206f1519b6e7e62833` for the baseline and `a55d9cdabe7d9044ab425e8b31811834146981251c2f2fc8c3cd64cf8a976756` for the candidate. Substituting another request's register value for each of the four selection inputs in turn caused each check to fail.

## Remaining hardware gates

The page stores writes. It has no countdown, write-key enforcement, interrupt delivery or reset output. The lab checks the values the kernel writes, including the slot request and preserved fail-count bits. The host runs the selection code only. The test does not boot the U-Boot binary, prove retention across a reset or measure how long the board takes to shut down.

A live feeder could extend a stalled restart indefinitely, including a supervisor still running when another process requests a restart. In the inspected BusyBox build, the regular init path runs the shutdown actions, sends TERM and KILL and syncs before a child requests the restart. A direct syscall from another process bypasses this sequence. The supervisor's own recovery syscall blocks its feeding loop. The guest has no separate feeder. Conversely, shutdown could exhaust the time remaining since the last feed. A reset after the normal-mode notifier has written C0 could hide an abnormal end from boot accounting. Both the normal shutdown order and the actual reset path need review before a hardware trial. A dedicated recoverable USB bench would need to demonstrate a normal restart, both trial orders and a deliberately stalled shutdown with independent evidence of the timer expiry and next boot. Keep this experiment off units without tested recovery.
