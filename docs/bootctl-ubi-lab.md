# The UBI lab against the integrated updater

`bootctl-ubi/` holds the lab that runs the A/B record code on real UBI in a QEMU guest with a synthetic NAND (`lab/synthnand.c`), plus the pair guest that drives the updater of `ota-sim` over that UBI. It was imported unchanged from `t3-hp/require-bootable-trials` (632db5c) in its own commit. The second commit adapts only the transfer extraction and the pair guest to the integrated updater of `t3-hp/cannoli-integration-evidence` (09126f0). Nothing under `bootctl/`, `ota/` or `ota-sim/` is changed.

## What was adapted

- `lab/extract-transfer.sh` pins 09126f02fbff231dc7cb77d13148fa48bead8208 and extracts eight files by blob ID instead of five: `conditions.rs`, `device.rs`, `faults.rs`, `supervision.rs` and `volumes.rs` of `ota-sim`, and `approved.rs`, `files.rs` and `measure.rs` of `ota`.
- `pair/model` and `pair/tests/guest.rs` mount the three new modules next to `device.rs`.
- `pair/store` implements what the new `FileStore` callers use. `ops` counts reads and changes, `reattach` and `clear_faults` do nothing, `powered` is always true, and `inject` panics: record faults do not exist on UBI, the NAND faults of the lab replace them. `FileError` is `UbiError`, which already has `Busy`.
- `pair/tests/guest/trust.rs` makes the signed approved list (`opendot-ota-approved 2`, sequence, Ed25519 signature) with a fixed lab approver key, and the `Bench` of the new `power_on`. The old unsigned list of `prepare-pairs.sh` is still read, for its builds only.
- `Transfer::written` became the infallible `Transfer::reached`. The guest probes `Stage::Written` at `readback`, where `written` was called. `Fault::NotWritten` cannot be produced any more, because the updater has no failure at that point, and is removed from the fault list. The recorded run in `lab/protocol-pair.txt` was made with the old updater and still has its line.
- The guest mounts a tmpfs on `/dev/shm` for the supervisor boards, and `lab/build-pair-guest.sh` builds `/supervisor` with `tools/build-ota-sim-supervisor.sh` for static aarch64.
- `bootctl/tests/common/oracle.rs` no longer reads `OPENDOT_ORACLE`; it compiles the oracle with `$CC`. The guest copies the prebuilt `/oracle` to the place the test would build it and sets `CC=/init`, which exits at once when it is not process 1.
- `trial()` ticks the device for 1.5 s of real time before it asks for the statement, so the supervisor has had time to run its checks.

## Build

```sh
. /workspace/opendot-toolchain/env.sh
sh bootctl-ubi/lab/extract-transfer.sh .
cd bootctl-ubi/pair
nice -n 19 cargo --config VENDOR_TOML test --locked --target aarch64-unknown-linux-musl --test guest --no-run
```

`lab/build-pair-guest.sh` then makes `out/ubi-lab/root-pair` with `init`, `oracle` and `supervisor`; `lab/run.sh` starts it as before.

## Limit: the guest kernel cannot run a trial

`opendot-watchdogd` opens an `AF_INET` datagram socket for its interface ioctls and an `AF_UNIX` datagram socket for the `check` questions of the updater, and the Rust side talks to it over the same Unix socket. The lab kernel is built with `CONFIG_NET` off on purpose (`lab/build-kernel.sh` refuses it and the guest asserts that `/sys/class/net` is empty). Without those sockets the supervisor cannot report alive, and the trial commit is refused with `Refused-Supervisor-NotAlive--` (read from the code and seen in the guest log; the missing sockets are the inferred cause, not a measured one). Every group of the pair guest starts with such a trial, so none can pass on that kernel.

A kernel for the integrated updater needs `CONFIG_NET`, `CONFIG_INET` and `CONFIG_UNIX`, a guest check that allows the loopback device, and `lab/build-kernel.sh` without the `NET` refusal. That changes what the lab guarantees about the guest and was not done here; the container and QEMU keep `--network=none` and `-nic none` either way.

## What was run

The guest builds. In QEMU on the unchanged lab kernel it boots, `check_ordering` passes against the C oracle, and the group `watch` stops at the first trial with the refusal above. No other group, no fault run and no hardware were involved.
