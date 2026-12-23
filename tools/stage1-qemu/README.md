# stage1 QEMU regression harness

Boots the real, unmodified stage1 initramfs of two build snapshots in an isolated ARM64 QEMU machine and checks thirteen slot-selection, write-guard and system-verification scenarios. No network, no devices, no real userdata.

## Requirements

- POSIX `sh` with the standard utilities (`nice`, `awk`, `du`, `df`, `od`, `tr`, `date`, `tail`, `cut`, `grep`, `dirname`, `basename`) and **rootless** Docker; images are never pulled. The scripts are written for POSIX `sh`; they are meant to run unchanged under `dash` and under `bash --posix`.
- A tools image with `qemu-system-aarch64`, `dtc`, `mkfs.ubifs`, `ubinize`, `python3`, `zstd`, `cpio` and coreutils.
- To build the kernels: a build image with the `aarch64-linux-gnu` cross toolchain, GNU `patch` and the usual kbuild host tools, plus a clean Linux 6.12.120 source tree unpacked from the tarball whose sha256 is pinned in the repository's `buildroot/patches/linux/linux.hash`.
- Two snapshots, each holding `images/{SHA256SUMS,cannoli-612-Image,mt8519-amazon-cannoli-ro.dtb,mt8519-amazon-cannoli-ram.dtb,system-cannoli-base.sqfs,system-cannoli-base.manifest}` and `initramfs_inc_data`. Their systems must differ; the observer snapshot is the default one with the observer features enabled.

Capture each snapshot right after its build and before the next build overwrites it. The Buildroot output directory of `tools/build-image.sh` is `out/build/`; copy its `images/` directory and `build/linux-6.12.120/usr/initramfs_inc_data` (from the repository root: `out/build/images/` and `out/build/build/linux-6.12.120/usr/initramfs_inc_data`) into the snapshot directory, which then holds `images/` and `initramfs_inc_data`. Both are replaced by the next build.

All containers run with `--network none --pull never --read-only --cap-drop ALL --no-new-privileges`, inputs mounted read-only, `nice -n 19` and CPU, memory and pid limits; QEMU runs with `-nic none`. Output directories must not exist yet and are created with mode 0700. `--timeout` and `--max-mb` must be positive whole numbers.

Every path that is bind-mounted into a container (the harness directory, both snapshots, both kernel images, the guard patch, the output and kernel source directories) must be absolute after resolution and may only contain letters, digits and `_ . / + = @ % -`; anything else, including `:`, `,`, quotes, whitespace and newlines, is refused before Docker is touched. Resolution means that directories, and the directory that holds the kernel image or the new output directory, are resolved with `pwd -P`, so the check sees the real location. The last component is not resolved: a `--kernel-image` or `--kernel-image-unguarded` that is a symbolic link is checked by its own name, not by the name of its target, and the check says nothing about where the link points. An `--out` that already exists, also as a symbolic link, is refused.

The cap (`--max-mb`, default 900 MB; a full run takes about 200 MB) is not a hard limit. Free space of at least that size is required at the start, and the size of the output directory is compared with the cap at two checkpoints only: after the flash images were built and after the scenarios ran. Output can pass the cap between checkpoints, and nothing limits what a container writes into its output mount while it runs. Exceeding the cap at a checkpoint stops the run with status 1. The harness never deletes anything, see Cleanup.

## Usage

```
sh build-kernel.sh --tree LINUX_SOURCE --build-image IMAGE --out NEW_GUARDED_DIR \
    --guard-patch buildroot/patches/linux/0018-mtd-ubi-opendot-slot-write-guard.patch
sh build-kernel.sh --tree LINUX_SOURCE --build-image IMAGE --out NEW_UNGUARDED_DIR --no-guard
sh run-matrix.sh --snapshot-default DIR --snapshot-observer DIR \
    --kernel-image NEW_GUARDED_DIR/Image --kernel-image-unguarded NEW_UNGUARDED_DIR/Image \
    --tools-image IMAGE --out NEW_RESULT_DIR
```

For an image built with `OPENDOT_WRITABLE_DATA=1`, whose kernel also lets UBIFS write `userdata` after a committed boot, build the guarded kernel with `--guard-patch FILE --guard-userdata`, take both snapshots from builds with `OPENDOT_WRITABLE_DATA=1`, and run the matrix with `--guard-userdata 1`. The scenarios and the table stay the same; the harness then expects ` userdata` at the end of the two committed guard texts (`cache boot_b system_b userdata`, `cache boot_a system_a userdata`), from the kernel and from stage 1, and nowhere else. A kernel or a flag of the other build fails the run, because the texts are compared whole.

Options of `build-kernel.sh`: `--tree`, `--build-image`, `--out` and `--max-mb` as before, and exactly one of `--guard-patch FILE` (build the guarded kernel with that patch) or `--no-guard` (build without it). Giving both or neither is refused before Docker is used. `--guard-userdata` also sets `CONFIG_MTD_UBI_OPENDOT_GUARD_USERDATA=y` and is refused with `--no-guard`.

Options of `run-matrix.sh`:

| Option | Default | Meaning |
| --- | --- | --- |
| `--snapshot-default DIR` | required | The default snapshot. |
| `--snapshot-observer DIR` | required | The observer snapshot. |
| `--kernel-image FILE` | required | The guarded lab kernel `Image` (built with `--guard-patch`). |
| `--kernel-image-unguarded FILE` | required | The unguarded lab kernel `Image` (built with `--no-guard`). It must differ from the guarded one. |
| `--tools-image IMAGE` | required | The local tools image. |
| `--out NEW_DIR` | required | Output directory, which must not exist yet. |
| `--timeout SEC` | 120 | Limit per VM. |
| `--max-mb N` | 900 | Output cap, checked at checkpoints, see Requirements. |
| `--only NAME` | all scenarios | Run and check one scenario. |
| `--guard-userdata 0\|1` | 0 | Whether the guarded kernel was built with `--guard-userdata`. |

Every option takes exactly one value. An option without a value (also as the last argument) and an unknown option are usage errors (status 2). A value that is present but not acceptable is refused with status 1: an empty value, a `--timeout` or `--max-mb` that is not a positive whole number, a path that is not absolute after resolution or contains a character outside the allowed set. An explicitly empty `--only ''` is refused the same way; it never means "all scenarios", and a full run happens only when `--only` is absent. A name that matches no scenario also ends with status 1.

Exit status of `run-matrix.sh`:

| Status | Final line | Meaning |
| --- | --- | --- |
| 0 | `RESULT: PASS` (stdout) | All thirteen scenarios ran and passed, both self-tests ended with 0 failures, and the harness files still match the recorded hashes. Only a run without `--only` can end here. |
| 1 | `RESULT: FAIL` (stderr, exactly once) | Anything else: a failed step, scenario, self-test or hash recheck, every refused option value, any error before Docker is used, a missing tool or file, and a HUP, INT or TERM received by the running script. |
| 2 | usage text (stderr) | Syntax errors only: an unknown option or an option without a value. Nothing is created and no `RESULT:` line is printed. |
| 3 | `RESULT: PARTIAL` (stdout) | `--only NAME` ran that scenario and it passed. The other twelve scenarios and both self-tests did not run: this verifies nothing about the matrix. |

The statuses are designated states, not the return code of whichever command ran last. The script enters the state for 0 or 3 only in its last lines, after every check passed and the `RESULT:` line was printed; every other way to end, including `set -e` aborts, a HUP, INT or TERM received by the running script and a failed `exec`, is mapped to 1 by an `EXIT` trap that prints the single `RESULT: FAIL` line (with the output directory once it exists). The status of a failed Docker command (2, 3, 125, 126, 127 or any other) is therefore never passed through and cannot be mistaken for the usage or partial status. The split between 1 and 2 is deliberate: bad values (numbers, paths) are reported as failures with status 1, which the harness self-test (`lab_test.py`) relies on, and only a malformed command line is a usage error.

Only HUP, INT and TERM are trapped, and only in the running shell. Other signals are not trapped, and nothing is guaranteed when the script is killed (for example with KILL): there may be no `RESULT:` line, the exit status is not one of the designated ones, and neither the state of containers that were already started nor the content of the output directory is promised.

A partial result must be exactly what a single passed scenario looks like: the checker status must be 3, `summary.txt` must end with `1 of 1 selected scenarios passed, 12 not selected` followed by `PARTIAL: only NAME was checked, this does not verify the matrix`, and it must hold exactly one `PASS NAME (` line. For every run, `harness-recheck.txt` must consist of exactly one line `PASS harness: N files match the hashes recorded when the inputs were verified`; an empty, longer or different recheck is a failure even if the checker returned 0.

## Host-only self-test

```
python3 -IB tools/stage1-qemu/lab_test.py
```

Run from the repository root, this checks the harness scripts and the option validation of the shell scripts on the host alone, without Docker or QEMU; CI runs it. The shell checks use copies of the harness with a test-only `docker` shell function appended (`DOCKER_FUNCTION` in `lab_test.py`). It records its arguments, answers `info` as a rootless daemon and fails everything else, so no container can be started; the real `lib.sh` is not changed.

## What is checked

1. Each snapshot: `SHA256SUMS` matches all five files (including the RAM device tree), the manifest describes the SquashFS, `initramfs_inc_data` occurs exactly once inside the production Image and its embedded `etc/opendot/system.manifest` equals that manifest. The two systems must differ. Both lab kernels must be arm64 Images with the `6.12.120-stage1lab` banner, must differ, the guarded one must contain the string `opendot_guard` (the name of the sysfs file, readable in the uncompressed Image) and the unguarded one must not. The sha256 of every harness file (`*.py`, `*.sh`, `*.tsv`, `*.fragment`; generated files such as `.pyc` and this README are not part of it) is recorded in `inputs/provenance.json`.
2. `scenarios.tsv`: its bytes must match the sha256 pinned in `lab.py`. The pin covers the table bytes only. It says nothing about the code that interprets the table, which is covered by the harness hashes and the self-tests.
3. Three 64 MiB model flash images with UBI volumes `system_a`, `system_b` (16 MiB each) and `userdata` (8 MiB, synthetic dummy Wi-Fi and key files): `flashA` (A = default, B = observer), `flashB` (A = observer, B = default) and `flashC-bitflip-system_a` (`flashA` with bit 0 of byte 1048576 of system A flipped). The sha256 of these images differs from run to run, so it is never compared with a fixed value or across runs: the verdict compares the hash that QEMU was given with a fresh hash of the file and with the build record of the same run.
4. The scenarios in `scenarios.tsv`. The production layout is the normal case: a writable `ubi0` and the guarded kernel. Columns: `reason` is the value of `/chosen/opendot,boot-reason` (`none`: property absent), `kernel` is `guarded` or `unguarded`, `guard` is the text that stage1 logs after `the write guard allows:` (`-`: stage1 logs none).

   | Scenario | Slot, trial, reason | ubi0, kernel | Guard | Expectation |
   | --- | --- | --- | --- | --- |
   | `t1-flashA-default-a-normal` | a, 0, normal | rw, guarded | `cache boot_b system_b` | boot |
   | `t2-flashA-observer-b-trial` | b, 1, trial | rw, guarded | `cache` | boot (trial boot) |
   | `t3-flashA-default-b-wrong-system` | b, 0, normal | rw, guarded | `cache boot_a system_a` | wrong system rejected |
   | `t4-flashA-observer-a-wrong-system` | a, 0, normal | rw, guarded | `cache boot_b system_b` | wrong system rejected |
   | `t5-flashB-default-b-trial-failed` | b, 0, trial-failed | rw, guarded | `cache boot_a system_a` | boot |
   | `t6-flashB-observer-a-trial` | a, 1, trial | rw, guarded | `cache` | boot (trial boot) |
   | `t7-flashC-bitflip-system_a` | a, 0, normal | rw, guarded | `cache boot_b system_b` | bit-flipped system rejected |
   | `t8-slot-suffix-disagree` | a, 0, normal, suffix `_b` | rw, guarded | `-` | rejected before the attach |
   | `t9-no-chosen-slot` | none | rw, guarded | `-` | rejected before the attach |
   | `t10-ubi0-writable-unguarded-kernel` | a, 0, normal | rw, unguarded | `-` | `mtd1 is writable and the kernel has no write guard (/sys/class/ubi/opendot_guard), refusing to attach UBI` |
   | `t11-ubi0-readonly-guarded-kernel` | a, 0, normal | ro, guarded | `-` | boot, `write-protected, attach in read-only mode`, no guard line |
   | `t12-flashA-default-a-reason-fallback` | a, 0, fallback | rw, guarded | `cache` | boot |
   | `t13-flashA-observer-b-no-reason` | b, 0, none | rw, guarded | `cache` | boot |

Not in the table: the `trial-load-failed` reason, which only the kernel tells apart (all reasons are in [`tools/ubi-guard-qemu`](../ubi-guard-qemu/README.md)), and the stock-loader image. The flash image after a run always has the hash it had before, because QEMU writes to a snapshot for `rw` and gets a read-only disk for `ro`. That check guards the inputs of the next scenario; it does not show that stage 1 wrote nothing.

The verdict (`check_log.py`) first recomputes the harness hashes and compares them with `inputs/provenance.json`; any difference fails before a single scenario is judged. The same recheck runs again after the self-tests. A scenario then fails on any of:

- no or stale status, wrong run nonce (the kernel command line carries a per-run nonce), a log that differs from the hash the runner recorded or does not begin at the first kernel line, a timeout, a wrong exit state, a kernel panic, BUG, Oops, WARNING or shell error;
- a status that does not record the hashes of what QEMU was given, or hashes that differ from independent expectations: the lab kernel of the variant the scenario names (guarded or unguarded) against `inputs/provenance.json`, the flash image after the run against the same fresh hash, the flash access mode (`snapshot` for `rw`, `readonly` for `ro`), the initramfs against the snapshot record in `inputs/`, the flash image against both a fresh hash of `flash/NAME.img` and the build record `flash/NAME.img.json`, the generated device tree source and blob against a regeneration from `dtb/base.dts` and the scenario with `mkdtb.py` and `dtc`, and the kept `lab.dts` and `lab.dtb` against the status;
- a flash image whose UBI structure, parsed from the image itself, does not hold what its name promises: `flashA` and `flashB` hold the default and observer systems in the stated order, `flashC-bitflip-system_a` holds the default system with exactly bit 0 of byte 1048576 flipped in `system_a` and the observer system in `system_b`, nothing follows a system in its volume, the build record agrees, and a boot is only expected where the slot holds the scenario's system and a system rejection only where it does not;
- a wrong slot, size or SHA-256 in the stage1 messages, and missing ordered evidence.

A scenario with a writable `ubi0` runs on a flash drive opened with `readonly=off,snapshot=on` whose changes go to a temporary file in the container's tmpfs and disappear with it; the shared flash image stays bind-mounted read-only, and the status records its sha256 before and after the run. A read-only `ubi0` is attached with `readonly=on`. In a writable boot the log needs, in this order, the exact stage1 line `mtd1 is writable; the write guard allows: GUARD` and then the UBI attach, and it must not show the `write-protected, attach in read-only mode` line, stage1's `fell back to read-only` line, a UBI error, warning or read-only message, or a second guard line. A read-only boot needs the write-protected line and no guard line. The guarded kernel must also log its own `ubi: opendot guard: writable volumes: POLICY` exactly once, with the policy that `check_log.py` computes from slot, trial and reason, and the table's guard text must agree with that policy; the unguarded kernel logs no such line. A good boot needs the stage1 hash match, the read-only userdata mount (`R/O mode`; a read-write mount fails the scenario in every boot) and unmount, then the first output of the new root's init (`Saving ... seed`, `Starting syslogd: OK`), which only appears after `switch_root`; the harness stops the VM there. A rejection needs the exact stage1 message followed by the kernel's `sysrq: Resetting` and a clean QEMU exit, and no output of the new root. The three wrong-system rejections (`t3`, `t4`, `t7`) additionally need, in this order and once each, the `booting system_X` line for the scenario's slot, the write guard line, the UBI attach, the `checking N bytes of system_X` line with that slot and the manifest length of the scenario's snapshot, and then the rejection of that same slot.

After the matrix, `check_log_test.py` feeds mutated copies of the real run evidence (truncated, edited, panicked, stale, timed out, wrong hashes, edited device trees, wrong slot or length before a rejection) to the checker, runs the harness recheck on modified copies of the harness files, runs the checker command line on copies of the runs, and runs the layout check on modified in-memory copies of the three real flash images. `lab_test.py` feeds modified copies of the scenario table, copies of the harness and unusable provenance files to the scripts, and tries the shell option validation. Both must end with 0 failures for `RESULT: PASS`.

## Output

`inputs/` (verified hashes, harness file hashes in `provenance.json`), `dtb/` (generated base device tree, tool versions), `flash/` (images and build records), `runs/NAME/` (`serial.log`, `status.json` with the sha256 of the kernel, initramfs, flash image, base device tree and generated device tree source and blob that QEMU was given, `cmdline`, `lab.dts`, `lab.dtb`), `nonces.tsv`, `summary.txt`, `selftest.txt` (checker), `selftest-lab.txt` (harness), `harness-recheck.txt`, `host.txt` (tools image id).

## Rebuilding the kernels from scratch

The lab kernels are `allnoconfig` plus `kernel.fragment` (PL011 console, PSCI, MTD with CFI/physmap, UBI, UBIFS, SquashFS, overlayfs, tmpfs, devtmpfs, zstd initrd, magic sysrq, soft watchdog); the guarded one also has `CONFIG_MTD_UBI_OPENDOT_GUARD=y`.

1. Download `linux-6.12.120.tar.xz`, verify it against the sha256 in `buildroot/patches/linux/linux.hash` and extract it into a clean directory with no `.config`.
2. Run `build-kernel.sh` once with `--guard-patch` and once with `--no-guard`. It checks the version and builds out of tree in a tmpfs with `ARCH=arm64`, `CROSS_COMPILE=aarch64-linux-gnu-`, `KBUILD_BUILD_TIMESTAMP=@0`, `KBUILD_BUILD_USER=lab`, `KBUILD_BUILD_HOST=lab`, `KBUILD_BUILD_VERSION=1`, fails if any fragment line is missing from the final `.config` or if the `6.12.120-stage1lab` banner is not in the Image, and writes `Image`, `config`, `Image.sha256`, `toolchain.txt` (compiler, `variant guarded` or `unguarded`, sha256 of the patch or `none`, image id) and `build.log`. With `--guard-patch`, the source tree stays mounted read-only at `/pristine`, is copied into a scratch volume of the container at `/linux` (the path of the unguarded build, so the paths in both builds agree), the patch is applied there with `patch -p1 -F0` (no fuzz, no leftover `.orig` or `.rej`), and `CONFIG_MTD_UBI_OPENDOT_GUARD=y` is added and must be in the final `.config`. Without it, the tree is built as before and the option must be absent from the `.config`.
3. With the same inputs and build image each Image is byte-identical.

The reference build that the first harness runs used was made in a source tree in which `sound/drivers/aloop.c` carried a local change, so that tree was not pristine and is not claimed to have been. With `CONFIG_SOUND` disabled that file is not compiled. A later build from a clean tree, unpacked from the tarball pinned in `linux.hash`, gave a byte-identical `Image` (sha256 `ffbc5d24746e6ab7602ec26d62fcf3a95a2974b2ab53f79bbbd443bdc8c9e932`) and a byte-identical `config`, built with `aarch64-linux-gnu-gcc` 13.3.0. The change therefore had no effect on the result. Both builds used `build-kernel.sh`, before it had the guard options. This paragraph applies to the unguarded build: `build-kernel.sh --no-guard` from the same clean tree and build image still gives sha256 `ffbc5d24746e6ab7602ec26d62fcf3a95a2974b2ab53f79bbbd443bdc8c9e932` (verified for this version of the script). `--guard-patch` with `buildroot/patches/linux/0018-mtd-ubi-opendot-slot-write-guard.patch` (patch sha256 `c7d955be28754f48ec5091fb06bfe46e6ab70d5774113abaf9500f6600479439`) gave the guarded `Image` with sha256 `7d9b30601bfee113944b965f8fc66b53f9b7d7c0c1293632045a22cca214d206`. A change of the patch changes that hash.

## Generating the device tree from scratch

`run-matrix.sh` regenerates it on every run. By hand, with the tools image:

```
qemu-system-aarch64 -M virt,gic-version=3,dumpdtb=base.dtb -cpu cortex-a55 -smp 1 -m 512M -nodefaults -no-user-config -nic none -display none
dtc -I dtb -O dts -o base.dts base.dtb
python3 -I mkdtb.py base.dts a 0 normal lab.dts [--ubi-rw]
dtc -I dts -O dtb -o lab.dtb lab.dts
```

`mkdtb.py` replaces the `flash@0` node with one 64 MiB CFI flash at `0x4000000` split into `reserve_0` (`0x340000`, read-only) and `ubi0` (rest; read-only unless `--ubi-rw`), and adds `opendot,slot` and `opendot,trial` to `/chosen` unless the slot is `none`, and `opendot,boot-reason` unless the reason is `none`. QEMU supplies the initrd and command line itself.

## Limitations

- The enforcement of the write guard itself (which volumes accept writes, `EPERM` and `EACCES` paths) is tested in `tools/ubi-guard-qemu`. Here only stage1's reaction to the guard is checked: the guard text it accepts for the slot, the attach, and that userdata stays read-only. No scenario writes to a UBI volume; a writable boot only proves that UBI attaches without falling back to read-only mode.
- Only stage1 is exercised. The bootloader is replaced by device tree properties, and the production kernel is only hash- and binding-checked: boots use the lab kernel.
- The lab kernel is `allnoconfig` plus `kernel.fragment`, so `CONFIG_SOUND` is off and no sound code is compiled into it. No production kernel is built or booted here, so sound code of any other kernel is neither built nor tested. Rebuilding the unguarded lab kernel from a clean Linux 6.12.120 tree reproduces the reference `Image` and `config` byte for byte, see Rebuilding the kernel from scratch.
- The model is a QEMU `virt` machine with CFI NOR flash, not the SoC, its NAND or its drivers. UBI volume sizes are scaled to fit 64 MiB.
- `switch_root` itself prints nothing and its success is indirect evidence: the new root's init output (`Saving ... seed`, `Starting syslogd: OK`) that the stage1 script cannot produce. The harness stops the VM at that line. Nothing after `syslogd` (agent, Wi-Fi, SSH, hardware watchdog) is tested.
- The init messages of the new root are identical for both systems, so they prove that some system's init ran after `switch_root`, not which one. The identity of the booted slot rests on the stage1 messages (slot, length, SHA-256) and on the flash layout check, not on the new root's output.
- The checks match the current stage1 messages and the 6.12.120 console output; a changed message needs `scenarios.tsv` and `check_log.py` updated, and a changed `scenarios.tsv` also needs the pin in `lab.py` updated.
- The expectations are independent only to the extent that they come from another step of the same run: the kernel and initramfs hashes come from the input verification, the flash from the flash build and a fresh parse of the image, the device tree from a regeneration. `dtb/base.dts` is produced by the tools image's own QEMU at the start of the run and is not pinned, and the lab kernel hashes are not compared with the `Image.sha256` that `build-kernel.sh` wrote. Writes of a writable boot go to a snapshot overlay and are not inspected.
- The `--max-mb` cap is checked at checkpoints, not enforced, see Requirements.
- The harness hash recheck detects changes of the harness files between the input verification and the end of the run. It cannot detect a harness that was already changed before the run started, or a modified tools image, Docker or host.
- The UBI parser covers the structures `ubinize` writes here (two volume table copies, dynamic volumes, header CRCs); it is not a general UBI implementation.
- Timing is emulated and not representative; only the VM timeout is enforced.

## A hang of QEMU 8.2.2

A scenario can end in a timeout although neither stage 1 nor the kernel did anything wrong. QEMU 8.2.2 (Debian package `1:8.2.2+ds-0ubuntu1.20`, TCG) sometimes loses a wakeup of its main loop: the main thread sleeps in `poll`, the thread of the virtual CPU sleeps on a futex, neither uses any processor time, and the guest stands still, for example between stage 1's `resetting` and the reset. Any event for the main loop ends it. In the runs that looked for the cause, a connection to the QMP socket was enough: the clock of the guest jumped forward, its overdue timers fired and QEMU exited with status 0, as in a good run.

Of 300 boots of `t7-flashC-bitflip-system_a` that were watched for this, 6 hung and went on after such a connection, and 294 reset by themselves. The harness does not work around it. It reports the timeout as a failure, and a run with a timeout is repeated as a whole; keep the failed output directory. A timeout that comes back in the same scenario is not this hang until a run with a QMP socket shows it.

## Cleanup

The harness deletes nothing, not even after a failure, so a run leaves its whole output directory as evidence. Every container runs with `--rm` and keeps its scratch data (`/tmp`, a `tmpfs`) in memory only; that data disappears with the container and is not evidence. What a run keeps is exactly what the containers wrote into their bind-mounted output directories under `--out`. Remove output only by deleting the scratch directory that was created for that run, after looking at what it contains; never a parent directory, a snapshot or the kernel directory.
