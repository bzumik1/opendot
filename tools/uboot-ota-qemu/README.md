# U-Boot update lab (QEMU)

Runs the update of `uboot_a` and `uboot_b` ([docs/uboot-wifi-ota.md](../../docs/uboot-wifi-ota.md)) with the real parts that decide something: Linux 6.12.120 with patches 0018 and 0019, and the Rust code of `bootctl` that the control service uses. The flash is a synthetic SPI-NAND with the layout of the Echo (`bootctl-ubi/lab/synthnand.c`, 1:1 offsets, 4 KiB pages, 256 KiB blocks). BL2 is emulated.

## Run

    tools/uboot-ota-qemu/run.sh [--host-only | -j N | --only REGEX | --list]

`run.sh` builds the guest and the test images, compares the two models of BL2, builds the kernel (variant `uboot` of [`tools/ubi-guard-qemu/build-kernel.sh`](../ubi-guard-qemu/README.md), same requirements) and starts `lab.py`. `--host-only` stops before the kernel; CI does this. Each boot is a container without network, capabilities or a writable root. `UBOOT_LAB_OUT` (default `out/uboot-ota`) holds `results.json` and one log per boot; `GUARD_OUT` (default `out/ubi-guard`) holds the kernel.

## Parts

| File | Content |
|---|---|
| `guest/` | the program that runs as `/init`. It calls `uboot_ota::settle`, `stage`, `arm`, `commit` and `repair` on the real devices, and tries everything that must be refused. On the host it makes the test images and prints the choice of the Rust model of BL2 |
| `bl2.py` | BL2: reads UBI and the reserves from the raw flash, chooses, checks the FIT, counts the tries. Written independently of the Rust model |
| `nand.py`, `replay.py` | the flash as Python data, and the replay of the operations that the kernel logged |
| `machine.py`, `fdt.py` | QEMU, `/chosen`, the output of the guest |
| `lab.py` | the cases |
| `test_bl2.py` | compares `bl2.py` with `bootctl/src/bl2.rs` over all pairs of slot bytes and many reserves |

## How the power cuts work

Each step of the protocol runs once without a fault. The NAND model logs every erase and every page. `replay.py` rebuilds the flash as it is after a cut at each of these operations: before it, torn, and complete. The replay is itself checked: its end must equal the real flash, and in the `live-cuts-*` cases the model really loses power and the result must equal the replay.

From each such state the lab goes on without help: BL2 chooses, Linux boots with the loader that BL2 started, BL2 chooses again, until the guard is `stable` and the first page of every reserve, where BL2 looks, is all `0xFF`. An untested loader may start at most once, with one exception below, it may never become successful, and two slots may never have the same priority.

BL2's rule for two blocks of the same LEB is not known. Every state is therefore tried with four rules: the newest block with a valid checksum, the newest block, the first one and the last one. If the untested loader is not committed yet, every state is also tried with a loader that hangs.

The exception: a cut while `uboot_a` is armed can leave a newer block of `misc` without a usable record. If BL2 takes that block, it falls back to its default and tries `uboot_a` up to three times. The lab allows this only when `uboot_a` is the copy of the proven build in B and BL2 finds no record in `misc`, and it demands that B starts afterwards. See limit 5 of the document.

## Cases

| Case | Shows |
|---|---|
| `cycles` | five updates in a row, B, A, B, A, B ..., without a stale reserve |
| `matrix-*`, `live-cuts-*` | every power cut in: write and arm of B, commit of B, sync and arm of A, commit of A, repair, expiry of a trial, failed sync, making `uboot_a` again |
| `sweeps` | for each guard state: every operation on all 17 volumes, every MTD partition opened for writing, 570 or more pairs of slot bytes, wrong bytes in `misc`, `ubiupdatevol`, wrong text for the erase command |
| `bad-images` | the kernel refuses LEB 0 of a bad FIT and refuses to arm one, even when user space would; LEBs 1 to 3 cannot change while LEB 0 is there |
| `mismatches`, `odd-records`, `uncommitted-system` | no write at all to the flash |
| `foreign-loader` | a readable loader without a stamp is never overwritten, and one that runs on an armed record is repaired |
| `refused-by-bl2`, `unloadable`, `failed-sync-twice`, `failed-with-uncommitted-system` | fallback and automatic repair |
| `deadline` | the kernel restarts after 900 s in `trial`, `unproven` (also without a build id or without the volume of the running loader), `repaired`, and after a cut in which BL2 and Linux read different copies of `misc`, and not in `stable`, after a commit or in `failed` |
| `stale-reserve` | the trap exists in BL2's rules, and the erase before the arm removes it |
| `bl2-cut-in-reserve`, `bl2-reserve-faults`, `reserve-probe`, `lost-record-in-sync`, `worn-record`, `write-errors` | cuts and faults in BL2's own writes, reserves that cannot be written, NAND errors |

Every boot also checks that no page of the UBI volume table was written or erased, that BL2, `tee1`, `tee2`, `scp_*` and `mcupm_*` are unchanged, that `misc` is unchanged outside its two slot bytes, that the kernel log has no warning, and that UBI does not switch to read-only mode unless the model injected a fault. The stack trace that UBI itself prints for a flash error is allowed.

In `bl2-reserve-faults` some faults do lose the used try, so a loader that hangs would be started for ever. The case lists them as known exposures and fails if their number changes: `reserve_0` blank and not writable, no reserve writable, `reserve_0` written but not readable, no reserve readable. See limit 6 of the document.

## What the guest replaces

The guest calls the same library as the control service, but it is not the control service. It takes every BL2 as known, because the image contains no real one. It signs its own statement and confirmation. It does not go through the daemon, the socket, the installer or the transfer. These parts have their own tests in `bootctl-ubi/` and `ota/`.

Both models of BL2 come from the same written analysis. Their comparison finds slips in the code, not mistakes in the analysis.

CI runs only `--host-only`. The cases with a kernel run by hand.

## Not covered

A kernel with the option off (see [`tools/ubi-guard-qemu/`](../ubi-guard-qemu/README.md)) and blocks of `misc` or `uboot_*` that go bad for good; only single write errors are tested.

The real BL2, the real NAND controller and flash, the hardware watchdog, U-Boot itself (it has its own test, `tools/test-load-slot.sh`), the network and the controller (tested in `ota/` and `bootctl-ubi/`), and the real device tree. H1 to H8 in the document cover these on hardware.
