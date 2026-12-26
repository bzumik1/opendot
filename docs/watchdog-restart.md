# Watchdog state during a Linux restart

`tools/watchdog-restart/` is an ARM64 QEMU lab. It shows what the MediaTek watchdog registers hold while Linux 6.12.120 restarts, halts or powers off, with and without two candidate kernel patches, and what the U-Boot slot selection makes of the reboot-mode word that is left. The [restart policy](../tools/watchdog-restart/mt8519.patch) and the [timer protection](../tools/watchdog-restart/stop-feeding.patch) are outside `buildroot/patches/`: the image is built without them. None of the lab kernels is an Echo image.

## Why this matters

In Linux 6.12.120, `mtk_wdt_probe` calls `watchdog_stop_on_reboot`. The watchdog core registers a notifier that calls the driver's stop method when the hardware is running. `SYS_RESTART` and `SYS_DOWN` are the same event, and `CONFIG_WATCHDOG_NOWAYOUT` does not prevent this stop. The notifier runs before `device_shutdown()`, so a driver that hangs there can leave the unit unable to restart on its own.

The first patch sets a flag on a watchdog whose compatible list includes `mediatek,mt8519-wdt`. With the kernel's default `stop_on_reboot=-1`, the notifier then skips the stop for a restart only. Halt and power-off still stop an armed watchdog, and an explicit `watchdog.stop_on_reboot` still takes precedence. The second patch reloads an enabled timer once at the transition, under a lock, and refuses every later change. An inactive timer stays off. With `watchdog.stop_on_reboot=0` no notifier is registered, so the second patch has no effect. Any other kernel path that issues the same restart notification, such as kexec, would be affected too.

## Run

The host needs a POSIX shell, `curl`, `sha256sum`, `realpath`, `tar` with xz and Docker on x86-64. The cross compiler, the kernel build tools and QEMU are in the tools image. The script checks the kernel archive against `buildroot/patches/linux/linux.hash` and needs a new output directory.

```sh
mkdir -p target
curl --fail --location --proto '=https' -o target/linux.tar.xz https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-6.12.120.tar.xz
docker build --iidfile target/restart-tools.id - <tools/watchdog-restart/Dockerfile
LAB_QEMU_IMAGE=$(cat target/restart-tools.id) sh tools/watchdog-restart/run.sh target/linux.tar.xz target/restart
```

The lab builds three kernels with the same small configuration and the same observation hooks: `baseline` with the original driver, `keep` with the restart policy alone and `candidate` with both patches. The container has no network, no capabilities and no device from the host. Each trial starts a fresh QEMU `virt` machine without a network card or disk. The logs, the expected lines and the actual lines stay in the output directory. The script ends with an error at the first difference.

## What is simulated

Linux gets 192 MiB of a 384 MiB machine. An extra device-tree node puts the real MediaTek watchdog driver on a page of the remaining RAM at `0x50000000`, with an interrupt so that the driver selects dual mode. `monitor.c` seeds the page's `NONRST_REG2` with `0x5a5382d7`. Both reboot-mode nodes come from the board's device tree sources, and the lab enables the OpenDot node as U-Boot does.

`init.c` runs as PID 1. It checks the machine, driver and nowayout setting, opens the watchdog, sets 30 seconds, feeds it and asks the guest kernel for a restart, a named restart, a halt or a power-off. In the inherited case EN is set before the driver probes and nothing opens the watchdog. In the inactive case it stays off.

`monitor.c` samples the page at the start and end of the reboot notifiers and again after device shutdown, then powers the machine off through PSCI. The checker compares enable, interrupt, dual mode, length, reload and the whole reboot-mode word.

| Scenario | EN after shutdown, baseline | EN after shutdown, candidate | NONRST_REG2 |
|---|---:|---:|---|
| Active restart | 0 | 1 | `5a53c0d7` |
| Restart with the timer inherited from firmware | 0 | 1 | `5a53c0d7` |
| Restart with the timer inactive | 0 | 0 | `5a53c0d7` |
| Try slot A | 0 | 1 | `5a53a1d7` |
| Try slot B | 0 | 1 | `5a53b1d7` |
| Bootloader request | 0 | 1 | `5a53c1d3` |
| Halt or power-off | 0 | 0 | `5a53c0d7` |
| Board without the MT8519 compatible | 0 | 0 | `5a53c0d7` |
| Forced stop on restart | 0 | 0 | `5a53c0d7` |
| Forced keep on restart | 1 | 1 | `5a53c0d7` |

Further boots cover these cases:

- **Handover from firmware.** EN is set and IRQ and DUAL are clear when Linux opens the timer. Only the candidate reloads it during the notifiers.
- **Feeding during device shutdown.** A synthetic device pauses its shutdown callback while a child process feeds the watchdog and changes both timeouts. With the policy alone all four operations succeed. The candidate refuses them with `ESHUTDOWN` and the registers stay unchanged.
- **Kernel heartbeat.** The same pause with the inherited timer and no open descriptor. The first heartbeat of the `watchdogd` thread succeeds with the policy alone and is refused by the candidate.
- **Two CPUs.** One CPU feeds without sleeping while the other restarts. The monitor requires 64 successful feeds before the transition and 64 consistent results after it.

## Slot selection

After the guest runs the lab compiles the repository's `opendot_ab.c` for the build host and passes the shutdown words from the guests to `od_decide`, with a synthetic valid record, once with each slot committed. It checks that:

- a trial request boots the inactive slot once, and the next decision with the trial state still present returns to the committed slot;
- a trial that fails to load returns to the committed slot;
- a normal restart boots the committed slot and a bootloader request gives manual mode;
- 18 successive resets without a clean shutdown count failures up to 15, fall back at three when that is allowed and report both slots failing from six.

The lab does not check a trial request for a slot whose `BOOTABLE` bit is clear. The selector accepts such a request today, see `trial_request` in `od_decide`.

## Limits

The page only stores what is written. It has no countdown, no check of the write key, no interrupt and no reset, so the lab shows what the kernel writes and not that a timer expires. The reload register shows that a write happened and cannot count repeated writes. Linux can write a length of 1024 counts; whether the hardware field holds it is unknown. Two virtual CPUs do not reproduce the scheduling of the MT8519.

The U-Boot binary does not run, and the lab does not show that the register survives a reset or how long a real shutdown takes. With the candidate a shutdown that works but takes longer than the last reload would be cut off by a reset. Before the patches can go into an image, a unit with tested recovery has to show the timer mode and length at handover, the longest real shutdown and the next boot after an expiry during a requested restart.
