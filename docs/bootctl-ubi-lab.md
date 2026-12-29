# The UBI lab against the integrated updater

The [subsequent QEMU run](ubi-current-results.md) covers the supervised pair profile and the restored OPENDOT_ORACLE support at 2be3e80. The initial results below predate that run.

`bootctl-ubi/` holds the lab that runs the A/B record code on real UBI in a QEMU guest with a synthetic NAND (`lab/synthnand.c`), plus the pair guest that drives the updater of `ota-sim` over that UBI. It was imported unchanged from `t3-hp/require-bootable-trials` (632db5c) in its own commit. The second commit adapts only the transfer extraction and the pair guest to the integrated updater of `t3-hp/cannoli-integration-evidence` (09126f0). Nothing under `bootctl/`, `ota/` or `ota-sim/` is changed.

Current builds extract the nine transfer sources at `e6771a3` and check the shared approval parser in bootctl against the same revision. Its device code uses `repair_trial` during a trial, reads back the running pair before disabling the fallback and rechecks the disabled record before each volume update. The earlier revisions below identify historical runs.

## What was adapted

- `lab/extract-transfer.sh` originally pinned 09126f02fbff231dc7cb77d13148fa48bead8208 and extracted eight files by blob ID instead of five: `conditions.rs`, `device.rs`, `faults.rs`, `supervision.rs` and `volumes.rs` of `ota-sim`, and `approved.rs`, `files.rs` and `measure.rs` of `ota`.
- `pair/model` and `pair/tests/guest.rs` mount the three new modules next to `device.rs`.
- `pair/store` implements what the new `FileStore` callers use. `ops` counts reads and changes, `reattach` and `clear_faults` do nothing, `powered` is always true, and `inject` panics: record faults do not exist on UBI, the NAND faults of the lab replace them. `FileError` is `UbiError`, which already has `Busy`.
- `pair/tests/guest/trust.rs` makes the signed approved list (`opendot-ota-approved 2`, sequence, Ed25519 signature) with a fixed lab approver key, and the `Bench` of the new `power_on`. The old unsigned list of `prepare-pairs.sh` is still read, for its builds only.
- `Transfer::written` became the infallible `Transfer::reached`. The guest probes `Stage::Written` at `readback`, where `written` was called. `Fault::NotWritten` cannot be produced any more, because the updater has no failure at that point, and is removed from the fault list. The recorded run in `lab/protocol-pair.txt` was made with the old updater and still has its line.
- The guest mounts a tmpfs on `/dev/shm` for the supervisor boards, and `lab/build-pair-guest.sh` builds `/supervisor` with `tools/build-ota-sim-supervisor.sh` for static aarch64.
- `bootctl/tests/common/oracle.rs` no longer reads `OPENDOT_ORACLE`; it compiles the oracle with `$CC`. The guest copies the prebuilt `/oracle` to the place the test would build it and sets `CC=/init`, which exits at once when it is not process 1.
- `trial()` ticks the device for 1.5 s of real time before it asks for the statement, so the supervisor has had time to run its checks.

## Build

You need the [cross toolchain](../CONTRIBUTING.md#cross-toolchain).

```sh
sh bootctl-ubi/lab/extract-transfer.sh .
cd bootctl-ubi/pair
nice -n 19 cargo --config VENDOR_TOML test --locked --target aarch64-unknown-linux-musl --test guest --no-run
```

`lab/build-pair-guest.sh` then makes `init`, `oracle` and `supervisor` in the pair profile's own output directory (below), and `lab/run-net.sh` starts it.

## The two kernel profiles

| | standard (record guest) | pair (supervised trial guest) |
|---|---|---|
| kernel config | `lab/kernel.config`, built by `lab/build-kernel.sh` | `lab/kernel.config` without its version line, plus `lab/kernel-net.config`, built by `lab/build-kernel-net.sh` |
| network | `CONFIG_NET` off, `/sys/class/net` empty | `NET`, `INET` and `UNIX` on, `lo` only |
| guest | `bootctl-ubi/tests/guest.rs`, `lab/build-guest.sh`, `lab/run.sh` | `bootctl-ubi/pair/tests/guest.rs`, `lab/build-pair-guest.sh`, `lab/run-net.sh` |
| outputs | `out/ubi-lab/` | `out/ubi-lab-net/` |

The standard profile is unchanged. The pair profile is opt-in and never writes into `out/ubi-lab/`; it reads the sources and inputs from there (`kernel/tree`, `transfer/`, `pairs/`) and `lab/net-out.sh` refuses an output directory inside it. A pair guest started on a standard kernel stops at its network check.

`opendot-watchdogd` opens an `AF_INET` datagram socket for its interface ioctls and an `AF_UNIX` datagram socket for the `check` questions of the updater, and the Rust side talks to it over the same Unix socket. Without them the supervisor cannot report alive and every trial is refused with `Refused-Supervisor-NotAlive--` (the missing sockets are the inferred cause, not a measured one). That is why the standard kernel cannot run the pair groups.

### What the pair kernel allows

`lab/kernel-net.config` adds `CONFIG_NET=y`, `CONFIG_INET=y` and `CONFIG_UNIX=y`, sets `CONFIG_LOCALVERSION="-ubilab-net"`, and turns off `NETDEVICES`, `IPV6` and `WIRELESS`, which `olddefconfig` would otherwise default to on (`IPV6` and `WIRELESS` did in the resolution described below). The only network device is the loopback device: in 6.12 `drivers/net/loopback.c` is built by `CONFIG_NET` alone, and `NETDEVICES`, with `NET_CORE` and every NIC driver under it, stays off. `lo` is not configured or brought up; the supervisor shim answers the interface ioctls.

`lab/check-net-config.sh DOTCONFIG` enforces this on any resolved `.config`, including one built elsewhere. It requires every line of `kernel.config` (except the version) and of `kernel-net.config`, and fails on any of these set to `y` or `m`: `NETDEVICES`, `NET_CORE`, `ETHERNET`, `NET_VENDOR_*`, `PHYLIB`, `PHYLINK`, `MDIO*`, `WLAN`, `WIRELESS`, `CFG80211`, `MAC80211`, `RFKILL`, `BT`, `NFC`, `CAN`, `WAN`, `ATM`, `HAMRADIO`, `TUN`, `VETH`, `DUMMY`, `IFB`, `MACVLAN`, `MACSEC`, `BONDING`, `WIREGUARD`, `PPP`, `SLIP`, `NETCONSOLE`, `NETPOLL`, `VIRTIO` and `VIRTIO_*`, `USB_SUPPORT`, `USB`, `USB_COMMON`, `USB_GADGET`, `PCI`, `MODULES`, `IPV6`, `NETFILTER`, `BRIDGE`, `VLAN_8021Q`, `PACKET`, `XFRM`, and on any `=m` line. It is a denylist: a NIC driver outside this list cannot be set without `NETDEVICES`, `PCI`, `USB` or `VIRTIO`, which are on it. `lab/test-check-net-config.sh` runs it against good and bad configs.

### Build and run

The optional [weekly read test](weekly-boot-reads.md) checks both FIT volumes with simulated ECC reports and a controlled clock.

See [50 full-size installs and 25 rollbacks](ota-rounds.md) for the shared inputs, separate Home Assistant and ARM64 runs, and checks after each round.

You need the [cross toolchain](../CONTRIBUTING.md#cross-toolchain).

```sh
LAB_KERNEL_TREE=/path/to/clean/linux-6.12.120 sh bootctl-ubi/lab/build-kernel-net.sh
sh bootctl-ubi/lab/build-pair-guest.sh
sh bootctl-ubi/lab/run-net.sh [groups]
```

- `build-kernel-net.sh` mounts the source tree read-only (default `out/ubi-lab/kernel/tree`, which `build-kernel.sh` prepares), builds into `out/ubi-lab-net/kernel/out`, runs `check-net-config.sh` on the resolved config before it compiles, requires the tree to carry the current `synthnand.c` and its Makefile line instead of patching it, and refuses to run when that directory already holds an `Image`. `LAB_NET_CONFIG_ONLY=1` stops after the check. The container has `--network=none`. It compiles on one CPU; `LAB_KERNEL_JOBS=N` uses N, as the OTA lab workflow does.
- `build-pair-guest.sh` now writes `init`, `oracle` and `supervisor` to `out/ubi-lab-net/root-pair` with its own cargo target directory. `out/ubi-lab/root-pair`, `target-pair` and `build-pair.json` from earlier runs are not touched and are stale.
- `run-net.sh` takes the `Image` from `out/ubi-lab-net` (or `LAB_NET_IMAGE`), runs `check-net-config.sh` on the `.config` beside it (or `LAB_NET_CONFIG`) and stops if it fails, refuses to overwrite an existing log, and starts QEMU with `--network=none` and `-nic none`, otherwise like `run.sh`. The check proves the config, not that the `Image` was built from it; the guest check below is the run-time backstop.

### Unreadable running image before an install

Run `LAB_LOG=active.log sh bootctl-ubi/lab/run-net.sh active`. The test first starts normally with a usable fallback. It then injects an uncorrectable read on the page holding the last byte of the running system or FIT, in each slot direction. The device must refuse with `running-pair-unverified` before announcing readiness. The test checks the kernel reports `EBADMSG`, permits only reads in the NAND operation log and compares the raw boot records after reattachment. The original pair must still be bootable. After removing the fault, an explicit installation must succeed in each direction.

On 20 December 2026 the guest using updater `1cd8777` refused all four attempts with zero NAND writes. Both later installs succeeded. All 16 lease cases below also passed. The file-backed Home Assistant test with the signed Buildroot pairs passed 349 checks including two changed last bytes, the rollback offer and the subsequent rollback. The test restored the original bytes before rolling back. The separate Home Assistant series passed 177 checks. No physical device participated.

### Refusal after transfer and after the rollback precheck

Run `LAB_LOG=refusal.log sh bootctl-ubi/lab/run-net.sh refusal` as a separate boot. This group uses a fresh controller ledger in the guest and small generated payloads. Each trial request is held until the controller stops. The restarted controller must close the original job on signed original-boot evidence, first with a read error on the running FIT and then with a second error on the retained system. The check requires a rise in MTD uncorrectable errors during each refusal, an empty synthetic NAND mutation log and identical record copies. It checks `EBADMSG` directly after sampling the error count.

On 20 December 2026 both orders ended without a trial. Removing only the retained system fault allowed one explicit rollback to commit slot B at sequence 5. The old FIT still returned `EBADMSG` after that commit. Clearing the injected error and reattaching UBI allowed the guest to verify both pairs and check the C boot decision. The guest uses a simulated restart and a synthetic partition. This procedure does not repair NAND on a physical device.

### Unreadable records during a transfer

Run `LAB_LOG=lease.log sh bootctl-ubi/lab/run-net.sh lease` with the pair guest. The group uses small generated payloads. For each target slot and each of the two record copies, it injects an uncorrectable read error in the first data page of that copy. Both copies must already agree that the target is disabled. The transfer must report `Unreadable` and leave the following contents on the target after UBI reattachment.

| Injection point | System | FIT |
| --- | --- | --- |
| Transfer ready, before clearing the FIT | Previous | Previous |
| Empty FIT synced, before starting the system | Previous | Empty |
| System transfer started, before its first chunk | New | Empty |
| Both payloads written, before readback | New | New |

The third case deliberately allows the ongoing system write to finish. The lease is checked at update boundaries. It does not monitor individual chunks. The test verifies the read fault before removing it, checks that both records still disable the target and that the active pair survived, then explicitly retries. Each retry must produce two matching records and a bootable new pair. A second record writer must get `Busy` at the probe and again after refusal. It must be able to open the store after the device handle closes and the fault is removed. This does not establish exclusion against an independent writer on a production device.

### What the pair guest requires

At every boot, resumed ones after a power cut included, before any group, `pair/tests/guest/net.rs` requires:

- `/sys/class/net` readable (a missing sysfs fails; the old check counted it as zero interfaces) and its entries exactly `lo`, so an extra interface, another name or none fails;
- `lo/type` is `772` (`ARPHRD_LOOPBACK`), and a missing or other value fails;
- `lo` has no `device` link to a bus device, and resolves to `devices/virtual/net/lo`.

`pair/tests/netcheck.rs` runs the check against sysfs fixtures on the host (`cargo test --test netcheck` in `bootctl-ubi/pair`); the guest itself is built with `harness = false`.

## What was run

Here, on x86-64 without a kernel build and without QEMU:

- The pair guest builds with `lab/build-pair-guest.sh` into `out/ubi-lab-net/root-pair`; nothing under `out/ubi-lab/` was written.
- `cargo test --test netcheck` passes its 12 cases; `lab/test-check-net-config.sh` passes its cases; all scripts pass `sh -n`.
- `lab/build-kernel-net.sh` with `LAB_NET_CONFIG_ONLY=1` resolved the configuration (`allnoconfig`, the fragments, `olddefconfig`) on a clean 6.12.120 source mounted read-only, in a scratch directory, and `check-net-config.sh` accepted it. No kernel was compiled. That tree was not the one with `synthnand`, so the `synthnand` checks of the build step did not run.

Not done: no pair kernel `Image` was built and no pair guest was run, so whether the supervisor then reports alive, whether `lo` appears as the guest expects, and whether any group passes are all unmeasured. The earlier QEMU result on the standard kernel (`check_ordering` passes, group `watch` refused at its first trial) is from before this change and unaffected.
