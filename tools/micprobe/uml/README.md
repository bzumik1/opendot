# The mute driver against a simulated CPLD

A test of `buildroot/patches/linux/0003-gpio-amzncpld-add-mute-state-diagnostic.patch`, `0004-gpio-amzncpld-count-irq-failures.patch`, `0005-gpio-amzncpld-retain-mute-read-failure.patch`, `0017-gpio-amzncpld-observe-mute-irq-windows.patch`, `gpio-keys` and `micprobe --source` in User Mode Linux. Nothing here goes into an image. What the results mean is in `docs/mic.md`, "The driver against a simulated CPLD".

## Run

```
OPENDOT_LINUX_TARBALL=/path/to/linux-6.12.120.tar.xz tools/micprobe/uml/run.sh all
```

It needs an x86_64 Linux host with a kernel toolchain (`gcc`, `make`, `flex`, `bison`, `bc`), a Rust toolchain with the `x86_64-unknown-linux-gnu` target, `unshare`, and the crates of `micprobe` already downloaded. It does not need root and does not use the network.

| Command | Does |
| --- | --- |
| `run.sh all` | the driver as Buildroot builds it, then every mutant |
| `run.sh driver` | the driver only |
| `run.sh NAME` | one mutant from `mutants/` |
| `check.sh` | no kernel: lints, and checks that the patches apply and mutants pass both git apply and GNU patch with zero fuzz. The separate kernel build checks `um-build.patch` |

| Variable | Default | |
| --- | --- | --- |
| `OPENDOT_LINUX_TARBALL` | Buildroot's `out/dl/linux/` | checked against `linux.hash` |
| `OPENDOT_UML_WORK` | `out/micprobe-uml` | tree, build and logs; must not be mounted `noexec` |
| `OPENDOT_UML_CPU` | the first allowed CPU | the only CPU it uses |
| `OPENDOT_UML_CLOCK` | `time-travel=inf-cpu` | simulated time |
| `OPENDOT_UML_TIMEOUT` | `600` | seconds for one boot |

The last line is `PASS` or `FAIL`. `evidence.txt` is the output of `run.sh all`; replace it when the driver, `micprobe` or the test changes.

## Continuous integration

The `mute-driver` job in [micprobe.yml](../../../.github/workflows/micprobe.yml) downloads the kernel archive and fetches Cargo dependencies before isolation. It creates a new network namespace and drops back to the runner user with no supplementary groups and no privilege gain before executing the build. The kernel source hash must match `buildroot/patches/linux/linux.hash`. The job uses a fresh work directory.

After `run.sh all` succeeds, run `python3 -IB tools/micprobe/uml/verify.py out/micprobe-uml/logs` from the repository root, substituting the log directory if you set `OPENDOT_UML_WORK`. The verifier takes only the expected check names from `evidence.txt`. It reads the live results separately. Each boot must report each named check once, a matching failure count and a final power-down line. The unchanged driver must pass every check. The modified drivers must fail the cases in `mutants/expected` on both models. Failures of isolation or kernel health invalidate the run. Changes to the set of checks require reviewing the evidence and the expected count.

The CI runner uses simulated GPIO, I²C and mute events. It cannot establish physical switch polarity, microphone cut-off or a hardware latency bound.

## Files

| File | |
| --- | --- |
| `cpldsim.c` | the I2C adapter and the CPLD: registers, one interrupt, counters by caller, controls in sysfs |
| `board.dts` | one bus for each model, each with a driver and a `gpio-keys` switch |
| `guest.rs` | the only process in the guest: runs the checks and `micprobe`, then powers off |
| `um-build.patch`, `kernel.config` | what User Mode Linux needs to build the driver |
| `mutants/` | broken drivers; `expected` names the checks that each must fail, for both models |

## The simulator's controls

Written to `ctl` of the simulated bus; reading it gives the counters and registers `f0`–`ff`.

| Command | |
| --- | --- |
| `level 0`, `level 1` | move the switch and raise the interrupt |
| `silent 0`, `silent 1` | move the switch with no interrupt |
| `irq STATUS` | raise the interrupt with this status |
| `fail ORIGIN ERRNO AFTER COUNT` | let `AFTER` transfers of this caller pass, then fail `COUNT` |
| `delay US` | make each diagnostic transfer longer |
| `hold POINT`, `release` | stop the caller after a given transfer, outside the bus lock |
| `clear-masks 1` | interrupts are lost while the clear bit is set; the real CPLD's behaviour is unknown |

The `*_inside` counters count reads of the mute register between the status read and the end of the clear. A failed driver transfer also ends the window, because the driver gives up and releases its lock.

The simulator knows the driver's functions by name. After a rename in the driver it reports an unknown caller and the run fails.
