# Buildroot base image

`buildroot/` is a [BR2_EXTERNAL](https://buildroot.org/downloads/manual/manual.html#outside-br-custom) tree with one defconfig, `opendot_cannoli_defconfig`, for the Echo Dot 5th gen (`cannoli`, MediaTek MT8519, 4× Cortex-A55, 512 MiB). This page describes the base image and an unverified stock-loader proposal. See [recovery limits](recovery-limits.md) before interpreting the historical bench results.

| File | What it is | Goes to |
|---|---|---|
| `cannoli-612-Image` | arm64 Linux 6.12.120 `Image` with the stage-1 initramfs built in (zstd) | the kernel of the `boot_a` image |
| `mt8519-amazon-cannoli-ro.dtb` | echo64's `mt8519-amazon-cannoli` DTB with OpenDot's sound limits and boot-state nodes. Every MTD partition except `ubi0` is `read-only`; the kernel's [write guard](#writes-to-nand) limits what can change inside `ubi0` | the DTB of the `boot_a` image |
| `mt8519-amazon-cannoli-ram.dtb` | the same DTB with `ubi0` `read-only` too | nowhere; for Linux started from RAM (`tools/make-ram-linux-fit.sh`) |
| `system-cannoli-base.sqfs` | zstd SquashFS root file system | `system_a` (checked at 24 MiB; the volume itself holds 508 LEBs of 258048 bytes) |
| `system-cannoli-base.manifest` | length and SHA-256 of that SquashFS and the slot policy, as built into that `Image` | nowhere; for the FIT signer and the checks of an update |

`Image` and SquashFS of one build are a pair: stage 1 in the `Image` starts no other SquashFS (see "System binding"). Mixing components from different builds can cause a reset.

`SHA256SUMS` lists all five. These names stay stable, also `-ro`, which dates from the time when `ubi0` was read-only in that DTB as well: the `boot_a` packaging for the vendor loader is built elsewhere from `cannoli-612-Image` and `mt8519-amazon-cannoli-ro.dtb`, and the whole `boot_a` image must stay at or below 12,697,600 bytes, the most the loader reads. `post-image.sh` fails when `Image` and DTB alone exceed that and prints what is left for the packaging.

Earlier development images ran on the USB bench unit ([boot history](mainline-uboot.md), sections 3.12–3.16). The [integrated build](cannoli-integration-20261219.md) was tested offline.

### Proposed stock-loader trial on the no-USB unit

The proposal keeps TECHO5 in B as the default. A one-time boot of A and a return to B after a reset were never tested on a unit with Amazon's loader. No installation is supported.
- Only the development `stock-loader` policy permits the missing slot information under the vendor loader. The default `uboot` policy resets in stage 1.
- stage 1 logs to the kernel log and resets with sysrq `b` on any error (no rescue shell, nothing waits for USB);
- A missing trial property makes the supervisor require remote confirmation before 300 seconds of uptime. Without it, the supervisor stops feeding the watchdog. The expected hardware timeout is another 30 seconds. Local liveness also requires the wireless interface, supplicant, DHCP client and SSH listener after the startup grace period.
- a kernel panic resets after 5 s (`panic=5`).

After confirmation the watchdog follows local liveness. An hour of network loss after previous connectivity in that boot can trigger one orderly restart. The vendor loader decides which slot starts next. See [Wi-Fi recovery](wifi-recovery.md).

A hang before watchdog coverage begins could strand a unit without remote access. No autonomous recovery has been demonstrated for that case.

The base image has no A/B updater. `OPENDOT_OTA=1` adds [one](ota-device.md). The 24 MiB limit on the SquashFS comes from staging the image in TECHO5's 32 MiB `/tmp` before it is written to `system_a`.

The RAM-only FIT of earlier revisions is gone: it needs echo64's flasher over USB, which no unit has now.

## Building

The build runs in a container (`buildroot/Containerfile`: Ubuntu 24.04 pinned by digest, Rust 1.100.0 with the `aarch64-unknown-linux-musl` target through a checksummed rustup 1.29.4) with Docker, rootless Docker or anything that takes `docker build` and `docker run`:

```sh
tools/build-image.sh
```

It clones Buildroot 2026.02.3 (checked against commit `679b9ead`) into `out/`, runs `opendot_cannoli_defconfig` and `make` with `BR2_JLEVEL=8` (`OPENDOT_JOBS` changes it), and leaves the images, with `SHA256SUMS`, in `out/build/images/`. Downloads are kept in `out/dl/`; `out/` is ignored by git. The repository is mounted read-only. Buildroot targets can be given as arguments, for example `tools/build-image.sh linux-rebuild all`. `OPENDOT_STOCK_LOADER=1` makes the development build for Amazon's loader (see "System binding").

The kernel extraction step records the hashes and paths of the echo64 drivers and patches, the Linux patch series and source hash, the base configuration and the configuration fragment. Before binding, the build compares those inputs with the record and checks the applied patch order. A changed patch under the same name requires a new extraction. A missing record on an older build also stops the build. After changing Linux inputs, run `tools/build-image.sh linux-dirclean` followed by `tools/build-image.sh all`. This retains downloaded sources and the toolchain.

Set `OPENDOT_IMPROV=1` to package the [optional Wi-Fi service](improv-ble.md#standalone-provisioning), S43 script and dependency notices. This requires OpenDot U-Boot. The default is 0. The current read-only mount prevents service startup. This option alone cannot provision a device without a bootable Wi-Fi profile.

Set `OPENDOT_UL9_RING=1` to package the [optional UL9 ring agent](voice-input.md#dedicated-ul9-agent). The default is `0`; both build scripts accept only `0` or `1`. The option requires OpenDot U-Boot and conflicts with `OPENDOT_STOCK_LOADER=1`. A manual Image workflow run can select `ul9_ring`. The workflow skips image and log uploads for that variant.

Set `OPENDOT_UL9_BUTTON=1` to package the [UL9 agent with its Action button worker](voice-input.md#optional-action-and-improv-worker) and without the Improv writer or the LED ring worker. It installs the same dynamically linked `/usr/bin/opendot-agent-ul9` and builds it with the `ul9-button` feature and the `opendot_ul9` cfg only. A long Action press is cancelled and never starts Bluetooth provisioning. The default is `0` and both build scripts accept only `0` or `1`. The option requires OpenDot U-Boot. It conflicts with `OPENDOT_STOCK_LOADER=1` and with `OPENDOT_UL9_RING=1`, and both scripts refuse a conflict before any build step. The package reuses the toolchain, sysroot and library checks of the ring build, adds no autostart, wake model or keys and writes its [dependency notice](agent-notices.md#standalone-ul9-button-build) as `ul9-button-crates.txt`. The binary still stops at the missing mute evidence. The Image workflow has no input for this option.

Set `OPENDOT_BOOT_OBSERVER=1` to include the [read-only boot observer](bootctl.md#optional-read-only-cannoli-observer). The default is 0. Both build scripts reject other values, including an empty value. This option requires the OpenDot U-Boot handoff and can be combined with `OPENDOT_AGENT_HTTPS=1`. No observer service starts at boot. No observation seed is provisioned. The Image workflow checks the packaged files on every build. Pull requests also rebuild with the observer enabled and then disabled, checking that the final files match the original default checksums. A manual run can select `boot_observer`. The workflow skips image and log uploads for a selected optional profile.

Set `OPENDOT_OTA=1` to package the OTA install and control components: `/usr/bin/opendot-ubi-install`, `/usr/bin/opendot-ota-control`, `/usr/sbin/opendot-ota-restart` and the init script `S45opendot-ota`, plus the notice file `ota-crates.txt`. The default is 0, and both build scripts reject other values. The option requires the OpenDot U-Boot handoff. The image carries no keys: the init script copies them at boot from `opendot/ota/` on the userdata volume, see [OTA keys](ota-keys.md). `tools/check-observer-image.sh` takes the option as a fifth argument (`0` or `1`). With 1 it requires the four files and compares them with the build output, and with 0 it refuses them. It always refuses key material in the image. No CI job builds an image with `OPENDOT_OTA=1`: `tools/test-check-image-ota.sh` tests the check on made-up trees, so run `sh tools/check-observer-image.sh out/build 0 0 0 1` by hand after such a build.

Set `OPENDOT_UBOOT_UPDATES=1` to build the kernel with `CONFIG_MTD_UBI_OPENDOT_GUARD_UBOOT`, so that the unit can [replace its U-Boot over Wi-Fi](uboot-wifi-ota.md). The default is `0`, and a release image is built with `0` until the hardware checks H1 to H8 have passed. The option needs `OPENDOT_OTA=1` and OpenDot U-Boot; `tools/build-image.sh` refuses every other combination and value. It adds `buildroot/board/cannoli/uboot-updates/linux.fragment` to the kernel configuration, and `check-uboot-updates.sh` compares the built kernel with the option: with `0` neither the symbol nor the interface of patch `0019` may be in it, with `1` both must be. Changing the option needs `tools/build-image.sh linux-dirclean` first.

A clean build on the HP Prodesk (10 CPUs, 8 GB, `-j8`) takes about 9 to 12 minutes with the downloads already in `out/dl/`. The `Image` workflow builds the same on GitHub for pull requests that touch the image and uploads its logs, `system-cannoli-base.manifest` and `SHA256SUMS` for 14 days, but [no binary](licensing.md#before-publishing-an-image). For the files themselves, build the reviewed commit locally from a clean checkout.

### Incremental packaging evidence (2026-12-20)

An offline Buildroot run reused the existing build container and a copy of `out/`. Earlier attempts refused stale Linux and stage1 inputs. After `linux-dirclean` and `opendot-stage1-dirclean`, the run went from default to observer + Improv + UL9 ring and back to default, with `OPENDOT_AGENT_HTTPS=0` throughout.

| Profile | SquashFS bytes | SHA-256 prefix |
| --- | ---: | --- |
| Default, both passes | 6,791,168 | `165a54e4e397` |
| Observer + Improv + UL9 ring | 7,884,800 | `22faff85c1da` |

Returning to default reproduced all four SHA-256 sums exactly (kernel, DTB, SquashFS and manifest). The regular `opendot-agent` was byte-identical across all three builds. Packaging checks found the Improv S43 script only in the optional image. No startup hooks were found in the paths the checker covers: the observer `etc/init.d`, and the UL9 `etc`, `sbin` and `usr/sbin`. All three kernel builds included the IS31FL3246 and LP50XX LED drivers. Each kernel's embedded initramfs contained one manifest binding it to the matching SquashFS size and SHA-256 under the U-Boot slot policy.

Both matching pairs produced 11,344,580-byte unsigned FITs and 11,361,706-byte signed FITs, within the 12,697,600-byte `boot_a` limit. The `sign-fit.sh` used for handover verified all 15 configurations in each signed FIT with `fit_check_sign`, using a temporary DTB with the test public key marked required for configuration signatures (`-r conf`). Both SquashFS swaps were refused without signed output. The evidence covers incremental packaging and offline verification with a temporary test key.

`tools/test-rootfs-binding.sh` init, run with `REAL_SQFS` and `REAL_MANIFEST` for each final variant (default and observer), passed 676/676 checks per variant. It ran in `bwrap` with the real `/init` against file-backed simulated slots, with stubbed mounts, reboot and `switch_root`. No hardware boot or target execution took place.

### Per-device files

The images in CI and in a plain build carry no Wi-Fi credentials, SSH keys, host keys or addresses. For a device-specific test build, put any of these files into the git-ignored `local/` folder at the repository root, or point `OPENDOT_LOCAL_DIR` at another folder (mounted read-only into the build container; a folder that does not exist means nothing is injected), before building:

| File | Becomes |
|---|---|
| `local/wpa_supplicant.conf` | `/etc/wpa_supplicant/wpa_supplicant.conf` (mode 0600) |
| `local/authorized_keys` | `/root/.ssh/authorized_keys` (mode 0600) |
| `local/hostname` | `/etc/hostname` |

The build then lists them in `/etc/opendot-local` and warns; such an image must not be published or attached to a release. At boot, stage 1 copies TECHO5's Wi-Fi settings over the built-in ones and adds TECHO5's SSH keys to them (see below), so a unit with TECHO5's userdata needs neither from `local/`.

## What is in the image

**Kernel.** Linux 6.12.120 from kernel.org (SHA-256 in `buildroot/patches/linux/linux.hash`), echo64's drop-in drivers copied over the tree and its patches `0001`–`0021` applied by a post-extract hook in `external.mk`, and its `mt8519-612-base.config` with `buildroot/board/cannoli/linux.fragment` on top. The hook runs `patch -p1 --batch --forward` as echo64's `build-boot-fit.sh` does, with GNU patch's default fuzz: Buildroot's own patch step uses `-F0`, and `0004`, `0006` and `0014` need fuzz on 6.12.120 (see `docs/upstream.md`). OpenDot's own kernel patches live in `buildroot/patches/linux/` (`BR2_GLOBAL_PATCH_DIR`); Buildroot's patch step applies them with `-F0` after the hook, so they are made against the tree with echo64's series applied. `0001-misc-add-opendot-bootstate.patch` adds `opendot-bootstate` (below), enabled by `CONFIG_OPENDOT_BOOTSTATE=y` in the fragment. Patches `0002`, `0006` and `0007` enforce the [audio limits](audio.md) and handle [amplifier faults](amp-probe.md). `0003-gpio-amzncpld-add-mute-state-diagnostic.patch` adds a bench diagnostic for the mute line that is off by default. Only `OPENDOT_MUTE_DIAG=1` adds `tools/micprobe/kernel/mute-diag.fragment` to the [development build](mic.md#direct-reading-of-the-mute-line-diagnostic). No modules. The command line is forced by the config (`console=ttyS0,921600`, `rdinit=/init`, `panic=5`, no `ubi.mtd` and no `root=`). The fragment builds the stage-1 initramfs into the `Image` (`CONFIG_INITRAMFS_SOURCE` pointing at the list `opendot-stage1` writes, `CONFIG_INITRAMFS_COMPRESSION_ZSTD`) and sets `CONFIG_WATCHDOG_NOWAYOUT=y`, `CONFIG_WATCHDOG_HANDLE_BOOT_ENABLED=y` and `CONFIG_WATCHDOG_OPEN_TIMEOUT=120`: the kernel feeds a running watchdog only until 120 s after the driver's probe, then userspace must have opened it (`docs/mainline-uboot.md` section 5.5). Patch `0019` stops the kernel from switching the DSP power domain on or off at boot, and `0023` stops reads of other ADC channels from disturbing the thermal controller; [the review](kernel-dts-upstream-review.md) explains both and holds the patch numbers. echo64's files live in `buildroot/board/cannoli/echo64/`, unchanged except for node names and the USB PHY addressing in the device tree; see `docs/upstream.md`.

**DTB.** `buildroot/board/cannoli/mt8519-amazon-cannoli-ro.dts` includes echo64's DTS, which marks every partition except `ubi0` `read-only`, so the kernel's MTD layer refuses writes to the preloader copies and the reserved areas. `ubi0` is writable for UBI, within the [write guard](#writes-to-nand). `mt8519-amazon-cannoli-ram.dts` includes that file marks `ubi0` `read-only` as well and deletes [`opendot,playback-enabled`](audio.md#decision-for-jakub), so such a system cannot play through the speaker. It is for systems started from RAM, which must not change the flash at all; its DTB (`83922584…`) differs from the installed one (`1737f7d8…`) only in these two properties. Systems installed before the write guard used a read-only DTB with the hash `11389e9f…`, which lacks the amplifier's data monitor properties. The OpenDot DTS also adds two children to the TOPRGU watchdog node (`syscon`, `simple-mfd`), for the boot state of mainline U-Boot in `NONRST_REG2` (`docs/mainline-uboot.md` section 5.4, PR #7). Both ship with `status = "disabled"`; mainline U-Boot's `ft_board_setup()` sets them to `okay` at boot, together with the `/chosen/opendot,*` properties. Under the stock loader neither is probed, so OpenDot under that loader never writes `NONRST_REG2[15:8]` or `[19:16]`.
- `reboot-mode-opendot`, a second `syscon-reboot-mode` node with `offset = <0x24>` and `mask = <0xff00>`. `syscon-reboot-mode` writes its magic with `regmap_update_bits(map, offset, mask, magic)` and does not shift it, so the values are written in place: `0xc000` (`OD_STATE` `0xC0`, a clean end) for `reboot`, `recovery` and `charger`, `0xc100` (`OD_STATE` `0xC1`) for `reboot bootloader`, `0xa100` and `0xb100` for `reboot try-a` and `try-b`. `reboot bootloader` needs its own value because BL2 writes `3` into bits [3:0] on every boot from the USB download path, so bits [3:0] cannot tell it from a plain `reboot`; U-Boot distinguishes the two by `OD_STATE` alone (`0xC1` against `0xC0`). Any other argument writes nothing. echo64's `reboot-mode` node keeps bits [3:0].
- `bootstate` (`opendot,bootstate`, no `reg`), bound by `opendot-bootstate`. The driver takes the watchdog's syscon regmap and has one write-only attribute, `clear_fail_count`: writing `1` runs `regmap_update_bits(map, 0x24, 0x000f0000, 0)`, which clears `FAIL_COUNT` [19:16] and leaves every other bit. The syscon regmap's lock serialises it with the reboot-mode writes.

`post-image.sh` compiles it with plain `dtc` and checks the `amazon,cannoli` compatible, `ubi0` at `<0x340000 0x1fac0000>`, that `partition@340000` is the only writable partition, that the RAM DTB has none and differs in nothing but `read-only` and the missing `opendot,playback-enabled`, and, inside `watchdog@10007000` only, the properties of `reboot-mode-opendot` and `bootstate` including `status = "disabled"` on both, and `mask = <0x0f>` on echo64's `reboot-mode`, so the two `syscon-reboot-mode` writers cannot overlap; it also checks `CONFIG_MAGIC_SYSRQ`, `CONFIG_SYSCON_REBOOT_MODE`, `CONFIG_OPENDOT_BOOTSTATE` and `CONFIG_MTD_UBI_OPENDOT_GUARD` in the kernel config, that the guard is in `System.map`, and that no option is set that could write the partition behind UBI (`mtdblock`, gluebi, UBI fastmap, `mtdoops`, `mtdpstore`, `mtdswap`, a master MTD device, JFFS2, `spidev`) or defeat the guard (UBI fault injection, loadable modules, kexec). In a stock-loader build it expects no writable partition in either DTB. `check-sound-dtb.sh` enforces the five control settings and three readback checks in `/sound` and requires `opendot,playback-enabled` in the installed DTB, and with `--playback-disabled` its absence in the RAM DTB. `stage1/check-watchdog.sh` refuses a kernel without the finite open timeout, in the production and the stock-loader build alike.

`check-chosen.sh` stops the build when `/chosen` of the compiled DTB has any property whose name starts with `opendot,`, whatever its value, also an empty or unknown one. Only U-Boot may set them at boot: one that is already in the DTB would reach Linux as U-Boot's word whenever U-Boot does not overwrite it. It also stops when `dtc` cannot parse the whole DTB, when `fdtget` fails, and when there is not exactly one `/chosen` with at least one property. `fdtget` alone is not enough: it lists `/chosen` of a DTB that is cut off further on. `tools/test-check-chosen.sh` normally compiles the current DTS and tests altered copies. `REAL_DTB=FILE` selects the archived PR #22 DTB (`5a002bbf…`) for the historical tests. `BUILD_OUT=DIR` additionally runs `post-image.sh` against a completed Buildroot output tree and checks both new DTBs (`1737f7d8…` for the installed system, `83922584…` for RAM). The output directory is read-only during this test.

**Stage 1** (`buildroot/package/opendot-stage1`, sources in `buildroot/board/cannoli/stage1/`). The package builds `opendot-watchdogd` (static) and writes a `gen_init_cpio` list, `opendot-stage1.list`, that the kernel build turns into its built-in initramfs: `/init`, the supervisor, Buildroot's BusyBox with the applets `/init` uses, `ubiattach`, `ubiblock`, the musl loader, the MT7663 firmware and `regulatory.db` (the Wi-Fi and Bluetooth drivers are built in and load firmware before the root file system is mounted), and `/dev/console`. It checks the BusyBox applets and that every binary needs only musl. An order-only rule in `external.mk` builds it before the kernel is configured. After changing stage 1, run `tools/build-image.sh opendot-stage1-dirclean` followed by `tools/build-image.sh all`. When both sets of inputs have changed, use `tools/build-image.sh opendot-stage1-dirclean linux-dirclean` before `all`. The `Image` is only complete after `all`, which binds it to the SquashFS; a kernel from `linux-rebuild` alone may hold no manifest or an old one.

Before binding, the build compares the package copies of `init`, `assemble.sh` and `opendot-watchdogd.c` with the checkout, checks the source and binary hashes saved when compiling the watchdog and compares the staged files. After binding it reads the initramfs from the kernel and requires exactly one copy each of `init` and `sbin/opendot-watchdogd` matching the staged bytes. These checks detect stale build outputs. They assume a trusted build machine.

`/init` mounts `/proc`, `/sys` and `/dev`, starts `opendot-watchdogd`, then:
1. reads its system manifest and chooses the slot from `/chosen` (see "System binding");
2. finds the `ubi0` MTD partition. If the kernel reports it writable, stage 1 goes on only when `/sys/class/ubi/opendot_guard` exists and names exactly what this boot may write (see [Writes to NAND](#writes-to-nand)); a read-only partition needs no guard. It then attaches UBI with `ubiattach`. On a read-only partition UBI must be in read-only mode; on a writable one stage 1 logs it when UBI fell back to read-only mode and goes on;
3. finds the one volume named `system_<slot>`, checks its state and size, makes it a block device with `ubiblock`, checks its SHA-256 against the manifest, and only then mounts the SquashFS read-only under a tmpfs overlay;
4. mounts `ubi0:userdata` read-only and copies, with `umask 077`, TECHO5's `wpa_supplicant.conf` (`/data/techo5-linux/`, else Fire OS's `/data/misc/wifi/`) to `/etc/wpa_supplicant/` (0600), optionally replaces that RAM copy with a [validated OpenDot profile](improv-ble.md#reading-a-profile-at-boot), then copies the keys from `/data/misc/echolocal/ssh/authorized_keys`, `/data/techo5-linux/authorized_keys` and `/data/techo5-linux/ssh/authorized_keys` merged with the image's own into `/root/.ssh/authorized_keys` (0600, folder 0700), TECHO5's Dropbear host key `/data/techo5-linux/dropbear/dropbear_ed25519_host_key` (0600), TECHO5's kept Wi-Fi address `/data/techo5-linux/wlan-mac`, and also imports OpenDot's Home Assistant API key `/data/opendot/api.key` as `/etc/opendot/api.key` (a regular file of 1 to 256 bytes, not when `/data/opendot` is a link, written as a private `.new` file and renamed to 0600) and [the optional Home Assistant CA](agent-image-https.md) from `opendot/ha-ca.pem` (1 to 65536 bytes, no group or other write access on the file or its directory) as `/etc/opendot/ha-ca.pem` (0600). The supervisor does not use the CA by itself. The key is not filtered by the mode of its source, so provision it private. A larger file is refused and never cut. A refused or missing key leaves a clean image without one, so the agent runs on loopback only without mDNS and the local encrypted health probe fails (see `docs/home-assistant.md`). A failed cleanup can leave an unused private `.new` file. The content is not checked until the agent starts. Under the same rules it copies [the satellite name](satellite.md#key-and-name) `opendot/name` (1 to 64 bytes) as `/etc/opendot/name` (0644), [the extra arguments](satellite.md#extra-arguments) `opendot/satellite.args` (1 to 4096 bytes) as `/etc/opendot/satellite.args` (0600) and `opendot/room-temp.conf` (1 to 4096 bytes) as `/etc/opendot/room-temp.conf` (0644). Stage 1 skips symbolic links, and folders whose links lead out of `userdata` ([writable userdata](writable-userdata.md#stage-1)), and then unmounts `userdata`;
5. resets if there is no Wi-Fi configuration or no `authorized_keys` at all, since the system could not be reached;
6. writes what it verified to `/etc/opendot/running-system` (see "System binding");
7. moves `/proc`, `/sys` and `/dev` and runs `switch_root` to BusyBox init.

Any failed step is logged to `/dev/kmsg` and followed by `echo b > /proc/sysrq-trigger` (mounting `/proc` first if it is missing). sysrq `b` is an emergency restart that runs no reboot notifiers, so under mainline U-Boot `reboot-mode-opendot` does not write a clean `OD_STATE` and the failure counts. If the write fails and stage 1 is still running, `/init` exits: the kernel panics (`Attempted to kill init!`) and, with `panic=5`, does the same kind of emergency restart after 5 s. The panic stops every process, the supervisor included, so nothing feeds the watchdog any more, and a running watchdog resets the board within about 32 s even if the restart does nothing. If the write succeeds but the restart does not, it never returns: arm64 `machine_restart()` stops the other CPUs and spins with interrupts off, so again nothing feeds the watchdog [S]. Stage 1 never calls `reboot -f`: that runs the notifiers and would turn the failure into a clean end (`C0`). `post-image.sh` requires `CONFIG_MAGIC_SYSRQ=y` and `panic=5`. The moves of `/proc`, `/sys` and `/dev` into the new root are checked too, in this order, so the log is still reachable when one fails; `/proc` has then left the old root, and the failed step mounts it again for sysrq. Nothing is written to `/data`. If `userdata` does not mount, the image's own settings (`local/`) are used.

### System binding

A signature on the FIT covers the kernel, its built-in initramfs and the DTB, not `system_X`. The initramfs therefore carries the expected length and SHA-256 of the SquashFS in `/etc/opendot/system.manifest`:

```
format 1
slot-policy uboot
bytes 6520832
sha256 <64 hex digits>
```

Nothing that stage 1 reads from NAND or from `/chosen` can change these values. In particular it does not use `build_id_a/b` of the `cache` record, which is not signed. The binding is only as strong as the check of the FIT: until U-Boot verifies a signature (issue #21) it catches corruption and mismatched pairs, not an attacker who can also write `boot_X`.

**Build.** The SquashFS does not contain the kernel, so the order is: kernel (its manifest says `unbound`, and stage 1 resets on it), root file system, manifest, kernel again. `opendot-bind-system` in `external.mk` is the last file-system target of `make all`. It runs `bind-system.sh`, which writes the manifest into the staged initramfs and touches the list when it changed, and repeats the kernel's `Image` step, which rebuilds only the initramfs and the link. `post-image.sh` then runs `check-binding.sh`: it cuts the initramfs out of the final `Image` at `__initramfs_start`, unpacks the manifest and compares it with one computed afresh from the final SquashFS, so a kernel bound to another build or to none fails the build. `system-manifest.sh` accepts only a SquashFS padded to 4096 bytes whose superblock length matches the file.

**Slot.** With `slot-policy uboot`, the default, stage 1 resets unless all of this holds:
- `/chosen/opendot,slot` is exactly `a` or `b` with its terminating NUL;
- `/chosen/opendot,trial` is exactly one cell, 0 or 1. OpenDot's U-Boot always sets it with the slot; the RAM diagnostics command `oem board:ab-chosen` sets a slot without it, so that handoff never starts a NAND system (the diagnostic FIT replaces `/init` and never gets here);
- `/chosen/bootargs`, when present, holds at most one `androidboot.slot_suffix`, and it names the same slot.

There is no default slot. `slot-policy stock-loader` is the development build for a unit that still has Amazon's loader (the bench unit has OpenDot's U-Boot) (`BR2_PACKAGE_OPENDOT_STAGE1_STOCK_LOADER`, or `OPENDOT_STOCK_LOADER=1` for `tools/build-image.sh`). It starts `system_a` only when `/chosen` has no `opendot,*` property at all and the suffix, if any, is `_a`; with any `opendot,*` property the rules above apply. The SHA-256 check is the same. Such a build must never be signed for a production slot; the `slot-policy` line of the manifest is there for the signer to refuse it.

**Telling the two builds apart.** Both write the same file names, and the SquashFS of both can be byte-identical (it was for the two builds of 2026-12-19), so neither a file name nor `system-cannoli-base.sqfs` says which build it is. Only these do:

| | Production | Stock loader |
|---|---|---|
| `/etc/opendot/system.manifest` inside the `Image` (decides at boot) | `slot-policy uboot` | `slot-policy stock-loader` |
| `system-cannoli-base.manifest` (a copy, not signed) | the same line | the same line |
| stage 1 under Amazon's loader | resets, `no /chosen/opendot,slot` | starts `system_a`, logs `development build for the stock loader` |

The [offline signer](fit-signatures.md#31-the-production-profile-cannoli-612) checks the embedded policy and matching system before and after signing with `--profile cannoli-612`. It rejects `stock-loader`. The unprofiled test path omits this check. There is no production deployment.

**Volume.** Checked from `/sys/class/ubi/ubi0/ubi0_N/` before the first read, and once more after the hash and before the mount, because the first open or a failed read of a static volume can set `corrupted` after the first check:

| State | Linux 6.12 behaviour [S] | Stage 1 |
|---|---|---|
| `upd_marker` 1 (interrupted `ubiupdatevol`) | reads fail with `EBADF` | resets |
| static volume | `data_bytes` is the exact written length; the first open checks every LEB's CRC and sets `corrupted`, but still succeeds | length must be equal; `corrupted` must be 0 both times; the SHA-256 decides |
| dynamic volume | `data_bytes` is the whole capacity; no data CRC; unmapped LEBs read as `0xFF` | capacity must be at least the length; the SHA-256 decides |
| two volumes with the name, or none | | resets |

It then reads exactly `bytes` from `/dev/ubiblock0_N` in 4096-byte blocks. Padding inside the file is part of the hash. Whatever follows in a dynamic volume is neither hashed nor used: SquashFS does not read past its superblock length. An uncorrectable ECC error, a short device or a failed `dd` gives a shorter stream and so a wrong hash; the `dd` error goes to the kernel log. There is no retry within a boot.

**When the check fails**, stage 1 resets through sysrq `b` like for any other error, before it mounts anything from NAND. Under mainline U-Boot a trial returns to the committed slot, and a committed slot counts towards `max_fail`. If both slots fail, U-Boot's both-failing rule applies (`docs/mainline-uboot.md` section 5.5). If a read hangs instead, the supervisor, started before the check, stops feeding at 180 s of uptime because Wi-Fi and SSH never came up, and the timer resets the board within about 30 s more. Under Amazon's loader none of this bookkeeping exists: the two boot-state nodes stay `disabled`, so Linux writes no `OD_STATE`, neither `C0` nor a failure, and nothing counts towards `max_fail`. Which slot starts after the reset is that loader's decision; that it is TECHO5 on a unit that has it is expected, not yet tested (see "Verified by echo64 and unverified here").

**Time.** The check runs after `opendot-watchdogd` has set its 30 s timeout and feeds it, so it does not use up U-Boot's 15 s, which end when `mtk_wdt` probes (0.62 s of kernel time on the test unit). It does delay Wi-Fi and SSH, and counts against the 180 s grace period and the 300 s trial deadline. Reading and hashing 6.5 MB on the MT8519 has not been measured; BusyBox 1.37.0 hashes in plain C there (its SHA-256 acceleration is x86 only).

**What userspace learns.** Just before `switch_root`, stage 1 writes `/etc/opendot/running-system` (0444) into the overlay, replacing whatever the image has there:

```
format 1
boot-id <boot_id of this boot>
slot b
slot-policy uboot
bytes 6520832
sha256 <64 hex digits>
```

The length and the hash are the ones it compared with the volume, not a claim of the image. The file is in `/etc` because the image's `fstab` mounts a new tmpfs over `/run`, and in the tmpfs layer of the overlay, so it is gone after a reset; `boot-id` shows a copy from another boot. If it cannot be written, stage 1 logs it and starts the system without the file: the system is verified and must stay reachable, but this boot cannot be confirmed or committed. It is not the watchdog's `/run/opendot/reachable` and has no effect on it. It says nothing about the kernel, the initramfs or the DTB; that needs U-Boot ([`bootctl`](bootctl.md), "Identity of the running system").

**What it does not cover.**
- SquashFS reads from NAND again after the check. Data that changes later (a block that decays, or an attacker on the SPI bus) is not caught by the hash, only by ECC and the decompressor. `dm-verity` would check every read; it needs a hash tree, `CONFIG_DM_VERITY` and a root hash in the same manifest.
- `userdata` is not signed. Wi-Fi settings, the Dropbear host key and `authorized_keys` come from it after the check, so whoever can write `userdata` can add an SSH key.
- UBI's own headers and volume table are parsed by the kernel before any check.
- An older `boot_X` and `system_X` pair, correctly signed, still starts; there is no rollback protection here.
- Every boot reads the whole SquashFS once more. With a writable `ubi0`, UBI moves a block with correctable bit flips to a fresh one; from the RAM DTB it only reports it. The extra reads are small next to what read-disturb limits usually are, but the limit of this NAND and its bit-flip trend are not known.

**Tests.** `tools/test-rootfs-binding.sh init` runs the real `/init` in a `bwrap` sandbox on files in place of the volumes, with stubs for `mount`, `ubiattach`, `ubiblock`, `switch_root`, `reboot` and the supervisor: both slots, a bad or missing slot or trial flag, a swapped, changed, short or erased system, read errors, volume states (also ones that change during the hash) and manifests. `/init` runs as PID 1 of its own PID namespace and sysrq `b` is a plain file, so every refusal also tests a reset that fails: `/init` must end with nothing mounted from NAND and no `reboot`, and a feeder it started must be gone. The same holds when `/proc`, `/sys` or `/dev` does not move to the new root. The namespace stands in for the kernel panic; the panic and the resets themselves need the board. Each start must hash before the mount, and a start must leave exactly this boot's `running-system`, also when the image brings its own file or link; a refusal leaves none. `tools/test-rootfs-binding.sh build` tests the three build scripts. `REAL_SQFS` and `REAL_MANIFEST` put a built pair in place of the synthetic one. The `rootfs-binding` CI job runs both.

**Simulated boot.** On 21 December 2026 (Prague time; 23:13 UTC on 20 December) the [stage 1 QEMU harness](../tools/stage1-qemu/README.md) booted the real stage 1 initramfs of two builds from `f2e31cb`, default and observer, in an isolated ARM64 QEMU `virt` machine with synthetic flash images. The full run ended with status 0 (`RESULT: PASS`) and 10/10 scenarios. Four boots reached the first output of the new root. Six refusals each logged the exact stage 1 message followed by the sysrq reset, in that order: a wrong system in a slot (twice), a single flipped bit, a slot suffix that disagrees with the slot, no chosen slot and a writable `ubi0` partition. A separate single-scenario run of `t7` ended with status 3 (`RESULT: PARTIAL`) and verifies nothing about the matrix.

The lab kernel was a fresh, clean Linux 6.12.120 build (SHA-256 `ffbc5d24746e6ab7602ec26d62fcf3a95a2974b2ab53f79bbbd443bdc8c9e932`). The `cannoli-612-Image` and SquashFS of the default and observer snapshots are byte-identical to `1.0` and `1.1` of the [UL9 ring profile](ota-rounds.md#alternative-profile-with-the-ul9-ring). In each `Image`, `__initramfs_start` minus `_text` (8,610,404) and the initramfs size from `System.map` (1,403,584 bytes default, 1,403,578 observer) locate exactly the embedded initramfs bytes.

On 22 December 2026 the harness ran again with the image of the integrated tree, which has the slot write guard (`OPENDOT_OTA=1 OPENDOT_SATELLITE=1`), and its observer build. The full run ended with status 0 and 13/13 scenarios, on the lab kernel above and on one with the guard (SHA-256 `7d9b30601bfee113944b965f8fc66b53f9b7d7c0c1293632045a22cca214d206`).

The machine is a synthetic QEMU `virt` with a synthetic `/chosen`, a lab kernel and CFI flash. There was no U-Boot or FIT boot, no MT8519 and no real NAND, so the run confirms nothing about the board and its resets are those of the lab kernel.

### Writes to NAND

The installed system may write to the UBI device, but only an update into the slot that is not running and the A/B record in `cache`. `0018-mtd-ubi-opendot-slot-write-guard.patch` (`CONFIG_MTD_UBI_OPENDOT_GUARD=y`) enforces this in the kernel. It works out the policy once, at init, from what U-Boot put in `/chosen`, and shows it in `/sys/class/ubi/opendot_guard` (mode 0444, readable before UBI attaches):

| `/chosen` | `opendot_guard` |
|---|---|
| `opendot,slot` missing or anything but `a` or `b` | `none` |
| valid slot, but a trial, or a missing or malformed `opendot,trial` or `opendot,boot-reason`, or another reason | `cache` |
| slot `a`, `opendot,trial` 0, reason `normal`, `trial-failed` or `trial-load-failed` | `cache boot_b system_b` |
| the same with slot `b` | `cache boot_a system_a` |

The last two rows are the rule by which `bootctl` accepts a boot as committed (`require_committed_boot` in `bootctl/src/txn.rs`). A trial can still write `cache`, because that is how it is committed.

- **`cache`.** Only the atomic change (`UBI_IOCEBCH` with data) of logical eraseblock 0 or 1, which hold the two copies of the A/B record, and in the [writable userdata](writable-userdata.md#a-volume-that-does-not-mount) build also of eraseblock 2, which holds the mark for a `userdata` that does not mount. `ubiupdatevol`, erase, map, unmap, a direct write and any other eraseblock fail with `EPERM`, because they could destroy both copies at once. Truncating a `cache` that another system used is therefore a job for the flasher, before the first start of the installed system.
- **The inactive slot.** Erase, map, unmap, the atomic change and a direct write. The volume update is refused here too (next point), so an installer has to write eraseblock by eraseblock.
- **The volume update.** `UBI_IOCVOLUP`, the request behind `ubiupdatevol`, fails with `EPERM` for every volume, the inactive slot included, before the update marker is set. The marker is a field of the volume table, so each volume update rewrites both copies of the table twice, and a power cut between the two copies leaves a table that a read-only attach refuses. [The decision and its limits](ota-preseal-fixes.md#the-layout-volume-guard).
- **Everything else.** `ubiupdatevol`, an atomic change, erase, map, unmap, a direct write and a read-write UBIFS mount fail with `EPERM` before the update marker or any flash write. That covers the running slot, `uboot_*`, `tee*`, `scp_*`, `mcupm_*`, `idme_nand`, `persist`, `misc` and also `userdata`. Only an image built with `OPENDOT_WRITABLE_DATA=1` can write `userdata`, through UBIFS alone and after a committed boot ([writable userdata](writable-userdata.md)).
- **The volume table.** Creating, removing, resizing and renaming volumes, detaching, a second attach and the formatting of an empty flash fail with `EPERM` for every volume. Auto-resize is skipped. The table itself is an internal volume, and the guard refuses every change of it after the attach: a path that reaches `ubi_change_vtbl_record()` in a guarded boot writes nothing. During the attach UBI still repairs a table whose two copies differ, as before; that repair is what brings a unit back after a cut in an older table write.
- **Raw MTD.** Opening any `/dev/mtdN` for writing fails with `EACCES`. The preloader copies and the reserved areas are also `read-only` in the DTB.
- **UBI's own work goes on, but not everywhere.** UBI moves the blocks of `boot_*`, `system_*`, `cache` and `userdata` for wear levelling and when it sees correctable bit flips, and erases old copies. The content stays the same, only its place changes. Blocks of `uboot_*`, `tee*`, `scp_*`, `mcupm_*`, `idme_nand`, `persist` and `misc`, and those of the volume table, are never moved: a power cut during a move leaves two copies of a block, and how Amazon's BL2 chooses between them is unknown. As with the read-only system, nothing in Linux refreshes these volumes or the volume table: a weak block in them stays as it is. When it attaches, UBI erases blocks whose headers it cannot read, as every UBI system does. The cost against the read-only system: a bug in the kernel's UBI or SPI-NAND code can now reach every volume, in a trial boot too.
- **Fallback.** If UBI meets a write error it switches to read-only mode; the running system goes on and updates fail with `EROFS`.

The guard protects against mistakes in OpenDot's own programs. It is not a boundary against a hostile root. What is left needs intent: `/dev/mem`, the UBI switches in debugfs that simulate faults, `UBI_IOCRPEB` and `UBI_IOCSPEB` (they only read or move a block, under the rule above) and the `bitflip_threshold` attribute of the MTD device. The image has no loadable modules, kexec, UBI fault injection, MTD block devices, gluebi or spidev; `post-image.sh` checks that.

Stage 1 compares the attribute with its own reading of `/chosen` before it attaches a writable partition: `cache` in a trial, and in any other U-Boot boot `cache` or, only with the boot reason `normal`, `trial-failed` or `trial-load-failed`, `cache boot_<other> system_<other>`, with ` userdata` at the end in the [writable userdata](writable-userdata.md) build. Anything else, and a kernel without the guard, resets as a writable `ubi0` always did. The stock-loader development build refuses every writable `ubi0`, and its `mt8519-amazon-cannoli-ro.dtb` is built from the RAM device tree, so it keeps the whole NAND read-only. The [RAM DTB](#what-is-in-the-image) does the same in every build: UBI then attaches in read-only mode, moves nothing and UBIFS replays an unclean `userdata` in memory only.

`CONFIG_MTD_UBI_OPENDOT_GUARD_UBOOT` (patch `0019`, off) extends the guard so that U-Boot itself can be replaced. Its interface, `/sys/class/ubi/opendot_uboot` and `opendot_uboot_reserve`, and the conditions for turning it on are in [Updating U-Boot over Wi-Fi](uboot-wifi-ota.md).

**Tests.** [`tools/ubi-guard-qemu/`](../tools/ubi-guard-qemu/README.md) boots the patched kernel with every combination of slot, trial and boot reason and with missing or malformed properties on a synthetic 17-volume NAND, tries every write path on each volume and compares the flash before and after, with an unpatched kernel as the negative control. [`tools/stage1-qemu/`](../tools/stage1-qemu/README.md) boots the real stage 1 with a writable `ubi0`. Neither uses a real NAND.

**Not yet seen on hardware.** The RAM flasher, also a Linux 6.12, attached the real NAND read-write in December 2026 and wrote whole volumes with `ubiupdatevol`; they read back correctly and the unit booted from them after a cold power cut ([boot records](mainline-uboot.md), sections 3.12 to 3.16). An installed system has never done so. Not tried on the chip: the guard, a forced move of a block, a power cut during a flash write, and UBI running for days. The layout volume (UBI's volume table) deserves attention: each `ubiupdatevol` rewrites its two eraseblocks one after the other, when it sets and when it clears the update marker. A power cut there can leave two copies of one of them, or two copies of the table that differ. Linux repairs that in a read-write attach and refuses a read-only attach; what BL2 does with it is unknown, and if BL2 or U-Boot no longer found `uboot_*`, only USB could repair the unit. The guard therefore refuses the volume update, and an installed system no longer writes the table at all. The RAM flasher has no guard and still does. Step 7 below stays the only answer to what BL2 does with such a table.

These checks belong on a unit that can be restored over USB. No unit has USB at present ([recovery limits](recovery-limits.md)), so they need Jakub's approval and the wiring first. The commands and tools for steps 0 to 6 are in [usb-session-procedures.md](usb-session-procedures.md#checks-0-to-6).

0. Restore USB. Show in today's wiring that a RAM boot through BL2 works and that the flasher can write a volume back. Take a new full backup and read it back.
1. Install and start. `/sys/class/ubi/ubi0/ro_mode` is 0, `opendot_guard` has the expected text, `bad_peb_count` is as in the backup, `upd_marker` of `cache` is 0, and the kernel log has no UBI or SPI-NAND error. Remove the power completely and start again.
2. Write a record to `cache`, remove the power, and check that U-Boot reads it.
3. Write the inactive slot and read it back. Remove the power, start from the same slot, then from the other one.
4. Force a move with `UBI_IOCSPEB` on a block of the inactive slot, of the running slot and of `userdata`: the block gets another number in the VID headers and the contents stay the same. The same request on a block of `uboot_b` and on both blocks of the volume table must leave their numbers and erase counters as they were.
5. Run `ubiupdatevol` on a volume of the inactive slot: it fails with `EPERM`, `upd_marker` stays 0 and the erase counters of both blocks of the volume table stay as they were. Then cut the power in the middle of an update, during a `cache` write and during a forced move of a block of the running slot. Start cold after each.
6. After steps 1, 3, 4 and 5, boot the RAM flasher and dump the raw partition. Compare it with the backup block by block through the VID headers: nothing may have changed in `uboot_*`, `tee*`, `scp_*`, `mcupm_*`, `idme_nand`, `persist` and `misc`, their place included. The volume table must be where it was, with its two copies equal. Compare the running slot and the contents of `userdata` with the backup from this dump too. This does not rely on the kernel under test.
7. From the RAM flasher, make the state on purpose that a cut during a volume table write leaves: two copies of one of its blocks, the newer one complete, then the newer one torn; the same for the other block. Start cold after each of the four and check that BL2 still loads U-Boot. This writes the raw partition, so it has [its own procedure](usb-flasher-kit.md#check-7-the-volume-table), which has run only on a synthetic NAND. It can cost the unit if BL2 reads the table before it opens its USB window, so it needs evidence on that or Jakub's written acceptance first.

**Volumes and mounts.** `ubiblock` devices are read-only, the SquashFS on top of one as well, and stage 1 mounts `userdata` read-only. With `OPENDOT_WRITABLE_DATA=1` an init script [mounts it again at `/data`](writable-userdata.md#the-mount), read-write when this boot allows it.

**Watchdog supervisor** (`opendot-watchdogd.c`). Opens `/dev/watchdog`, sets 30 s (the MT8519 driver's maximum is 31 s), opens `/proc` and `/dev/kmsg`, then forks into the background with those descriptors, so it keeps running after `switch_root` and is the only one feeding the timer. Every 5 s it checks that the board is alive: `wlan0` exists (`SIOCGIFFLAGS`), a `wpa_supplicant` and a `udhcpc` process run (`/proc/<pid>/comm`), and a TCP socket listens on port 22 (`/proc/net/tcp`, `/proc/net/tcp6`). It feeds during the first 180 s after boot, then while alive or not alive for less than 60 s. Separately it checks the network (`wlan0` up with carrier, an IPv4 address by `SIOCGIFADDR`, a default route on `wlan0` in `/proc/net/route`), which never stops the feeding: when the network was up in this boot and then has been down for 3600 s, it calls `reboot(2)` once (an orderly restart, `OD_STATE` `C0`). A boot whose `/chosen/opendot,trial` is not 0 (absent under the stock loader) is a trial: it stops feeding for good at 300 s of uptime unless it has seen `/run/opendot/reachable` in the running system before that (read as `/proc/1/root/run/opendot/reachable`); both directories below PID 1’s root must be on tmpfs, and the marker must be an empty regular file with one link. The supervisor rejects symlinks in those directories or at the marker itself. The Mac creates it as root over SSH, and stage 1 deletes any copy in the image before `switch_root`. It ignores `SIGTERM`, `SIGHUP` and `SIGINT`, never writes the magic close character, and logs every state change to the kernel log. BusyBox init's `SIGKILL` at shutdown ends it, and with `NOWAYOUT` the timer then resets the board.

If an orderly restart after loss of connectivity returns an error, the supervisor logs the errno and waits another hour before trying again. Network recovery cancels the pending retry. The hardware watchdog can stop during a kernel restart before device shutdown. A hung shutdown is a separate, unverified recovery case. See [Design A](mainline-uboot.md) section 5.5.

The supervisor first fills any closed standard descriptor with `/dev/null`, or with the root directory when `/dev/null` does not open. If one of the three is still closed after that, it logs it and does not start, so stage 1 resets. PID 1 has none of the three when the kernel reports `unable to open an initial console` (no working `ttyS0`); without this step `/dev/kmsg` and `/dev/watchdog` would get the numbers 0 to 2, the supervisor's own redirection to `/dev/null` would replace them, and the board would reset 30 s after every start without a message. In the background it points all three to `/dev/null`; one that cannot be redirected keeps its old target, which is logged and changes nothing else. `tools/test-watchdog-handover.sh supervisor` and `bootctl/tests/faults.rs` cover it.

The first line of the supervisor's log is the timeout in force: the 30 s it set, the driver's own value when the driver refuses 30 s, or `timeout unknown` when it answers neither ioctl. The times in this document that count on 30 s hold only with the first of these lines.

After each check the supervisor passes its result, including whether the driver accepted the keepalive, to a second process, `opendot-report`, which publishes it as `/run/opendot/supervisor` for the commit of a trial. The feeding never waits for that process, and nothing is written outside a tmpfs. The supervisor also answers `bootctl` on a Unix socket right before a commit, at its regular checks only. A trial started by OpenDot U-Boot that is confirmed but not committed ends at 900 s; under the stock loader there is no such limit. The format and the rules are in `docs/mainline-uboot.md` section 5.5.

Before forking it also opens `/sys`, which stays usable after `switch_root`, and reads `/chosen/opendot,fail-count` (one big-endian 32-bit cell from mainline U-Boot's `fdt_setprop_u32`; absent or of another size means 0). When that is not 0, the first check after the network has been up for 600 s in a row (on a trial, also after the confirmation) writes `1` to `clear_fail_count` of the device bound to `opendot-bootstate` (found under `/sys/bus/platform/drivers/opendot-bootstate/`), once per boot; a failed write is logged once and retried on the next check. Under the stock loader the property is absent and nothing is written.

**Root file system.** Bootlin's aarch64 musl stable toolchain (GCC 14), Cortex-A55 tuning, `BR2_REPRODUCIBLE`, and every download checked against a hash (`BR2_DOWNLOAD_FORCE_CHECK_HASHES`).

| Part | How |
|---|---|
| init | BusyBox init, started by stage 1 |
| USB console | `CONFIG_USB_G_SERIAL` (CDC-ACM gadget, `0525:a4a7`); a getty on `/dev/ttyGS0`, root without a password, as echo64 gives a shell there (unused while no unit has USB) |
| Wi-Fi | MT7663 firmware (`opendot-mt7663-firmware`: `mt7663pr2h.bin`, `mt7663_n9_v3.bin` and `LICENCE.mediatek` from linux-firmware tag `20250917`, SHA-256 checked, the same files and hashes as echo64), `wireless-regdb`, `wpa_supplicant` with WPA3 and `wpa_cli`. `S41wifi` waits up to 60 s for `wlan0`, sets its address as TECHO5's `techo5-wlan-mac` does (IDME `mac_addr`, `wifi_mac_addr`, `wifi_mac` from `/proc/idme/` or the loader's `/idme` device-tree node, else the kept `wlan-mac`; all-zero, all-ones and group addresses are refused), writes `/run/wifi/wpa_supplicant.conf` with its own `ctrl_interface=DIR=/run/wpa_supplicant`, `update_config=0` and only the `country=` line and `network` blocks of `/etc/wpa_supplicant/wpa_supplicant.conf`, writes `/run/wifi/address-set` once the address is settled (the agent service waits for it), starts `wpa_supplicant -D nl80211`, waits up to 120 s for `wpa_state=COMPLETED` and starts `udhcpc`, which sends the host name (`opendot` unless `local/hostname` says otherwise) so the router lists the board by name even with an unknown address. Logs: `/run/wifi/` (not rotated) and the kernel log |
| SSH | Dropbear with password logins off (`-s`); keys from `local/` or TECHO5's; TECHO5's ed25519 host key, so the Mac sees the same key in both slots; without one Dropbear makes a new key at every boot |
| Watchdog | `opendot-watchdogd` from stage 1, see above |
| Audio | `alsa-utils`: `amixer`, `aplay`, `arecord`. Kernel patch `0002` starts the MAX98396 at its lowest levels, caps `Digital Volume` and `Speaker Volume` from `/sound` in the DTB, checks the chip's registers outside the regmap cache, and refuses every speaker PCM while the DTB lacks `opendot,playback-enabled` (the OpenDot DTS for the installed system has it, pending [Jakub's decision](audio.md#decision-for-jakub), and the one for RAM starts deletes it). The root filesystem leaves speaker routing unchanged ([audio.md](audio.md)) |
| Flash | `mtd-utils` with the UBI tools; what they can write is limited by the [write guard](#writes-to-nand) |
| Agent | `opendot-agent` from `agent/`, built in `post-build.sh` with `cargo --locked` for `aarch64-unknown-linux-musl` (static); `S60opendot-agent` runs `opendot-agent-supervise`, which starts `serve` on loopback without a key and on the network with Noise and mDNS when `/etc/opendot/api.key` exists, and restarts it with a backoff (`docs/home-assistant.md`); [optional HTTPS build](agent-image-https.md) with `OPENDOT_AGENT_HTTPS=1`. Both variants carry [agent notices](agent-notices.md). |
| UL9 ring agent | Optional, dynamically linked `/usr/bin/opendot-agent-ul9` with its own [dependency notice](agent-notices.md#standalone-ul9-ring-build) at `/usr/share/licenses/opendot-agent/ul9-ring-crates.txt`. The package adds no autostart, wake model or keys. Physical startup requires verified mute evidence, and ring writes require an approved LED current limit. With `OPENDOT_UL9_BUTTON=1` the same path holds a build with the Action button worker only and its notice is `ul9-button-crates.txt`. |
| Boot observer | Optional static `opendot-boot-observe` under `/usr/bin`, with [notices](agent-notices.md). It can report the signed boot state over loopback and [verify a stored slot](bootctl.md#verify-a-stored-slot-against-a-signed-release) locally against a signed list. It cannot order or confirm a trial. |
| Logs | BusyBox `syslogd` (`S01syslogd`) and `klogd` from Buildroot's default BusyBox configuration, into `/var/log/messages` on the tmpfs `/tmp`, rotated by size; checked in the `Image` artifact of `f127b31`. The agent logs through `logger`, and `post-build.sh` fails when `logger`, `syslogd` or its start script are missing |

There is no NTP, Bluetooth stack or audio daemon. The update programs are in the image only with `OPENDOT_OTA=1` ([ota-device.md](ota-device.md)).

`S41wifi` measures its waits for `wlan0` and for the association on `/proc/uptime` and looks every 100 ms for the first 20 s, then once a second. `tools/test-wifi-start.sh` measures them with stubbed Wi-Fi tools.

## Sizes

Historical measurements recorded at `b446564` without local settings. For the later build at `04a71a7`, see [integration checks](cannoli-integration-20261219.md).

| File | Bytes | Limit |
|---|---|---|
| `cannoli-612-Image` | 11 317 256 (built-in stage-1 initramfs: 2 593 792 as cpio, 1 425 048 as zstd) | together with the DTB and the `boot_a` packaging, 12 697 600 (what the loader reads) |
| `mt8519-amazon-cannoli-ro.dtb` | 24 009 | |
| `Image` + DTB | 11 341 265 | 1 356 335 bytes left for the packaging |
| `system-cannoli-base.sqfs` | 6 520 832 | 25 165 824 (24 MiB, staged in TECHO5's `/tmp`) |

A clean build (`out/build` removed, downloads kept) took 9 minutes. Two rebuilds of stage 1 and the kernel in a row gave the same `cannoli-612-Image` byte for byte, and so does a repeated `make all`. A clean build and a later rebuild of stage 1 alone differ (11 317 256 and 11 251 720 bytes): the first takes BusyBox, the mtd tools and musl from `target/` before Buildroot strips it, the second after. Both carry the same system manifest. Sign the `Image` of a clean build; the kernel takes its file times from `KBUILD_BUILD_TIMESTAMP`. The largest parts of the root file system are OpenSSL's `libcrypto` and `libssl` (about 6.7 MB unpacked, for WPA3 in `wpa_supplicant`), `wpa_supplicant`, `libasound` and BusyBox. `post-build.sh` removes the toolchain's `libstdc++` and `libgomp` when no installed binary needs them, and `alsamixer` is off so ncurses stays out.

## Verified by echo64 and unverified here

echo64 reports these on its own units: the kernel, patches and DTB boot `cannoli` from `boot_a`/`boot_b`, the stage-1 initramfs mounts `system_<slot>`, Wi-Fi, Bluetooth, audio, LEDs, thermal and the USB console work, and A/B updates through `ubiblock` and sub-page writes keep the NAND healthy. It does not say which `cannoli` board revisions it was tried on; `cannoli-board-probe` chooses between the LED, amplifier and microphone parts at boot.

The proposed hardware profile includes a MAX98396 amplifier, a TLV320ADC5140 microphone ADC and an LP5036 LED driver. echo64's DTS describes all three (`max98396@38` on `i2c3`, `tlv320adc5140@4c` on `i2c4`, `lp5036@31` on `i2c0`), `cannoli-board-probe` chooses each of them when it finds it, the `mendocino` machine driver selects `SND_SOC_MAX98396` and `SND_SOC_TLV320ADCX140` (with echo64's patches `0017` and `0018` for the ADC5140), and the config enables `LEDS_LP50XX`. echo64 lists them as supported alternatives. On the bench unit the TLV320ADC5140 delivered captures ([mic.md](mic.md)) and the LP5036 answered its probe; no light of the LP5036 has been seen on an Echo with OpenDot.

Open questions for the proposed stock-loader trial on the no-USB unit:
- No OpenDot boot on this unit has been established. The exact combination of board components still needs confirmation.
- Whether the vendor loader starts this kernel at all, and with which DTB; that belongs to the `boot_a` packaging.
- Whether the loader's DTB carries an `/idme` node, and whether `/proc/idme` exists under this kernel. Without either, `wlan0` uses TECHO5's kept `wlan-mac` when `userdata` has one, else the driver's address, and DHCP may hand out a different address than under TECHO5.
- A read-write UBI attach on the real NAND under the [write guard](#writes-to-nand), `ubiblock` on it, and a read-only UBIFS mount of TECHO5's `userdata` while it may be unclean from a power cut.
- The watchdog on MT8519: that the MediaTek driver accepts 30 s, that the timer keeps running across `switch_root` with the supervisor's descriptor, and that its reset starts TECHO5 rather than slot A again.
- The 180 s grace period against the real time to Wi-Fi, DHCP and Dropbear.
- TECHO5's `wpa_supplicant.conf` through `S41wifi`'s filter, and Fire OS's Android one as the fallback (an Android `network` block may carry keys this `wpa_supplicant` rejects).
- Buildroot's musl BusyBox and mtd-utils in place of Alpine's, and Bootlin's GCC 14 for the kernel in place of Alpine 3.25's GCC; echo64's kernel was built with Alpine's.
- BusyBox init after stage 1 (`/proc`, `/sys` and `/dev` already moved in; `mount -a` may report them as busy).
- The SHA-256 check of `system_X` on the board: how long it takes, and the resets after a wrong hash, an ECC error and a read that hangs. Also the count of corrected bit flips over many boots.
- Dropbear with TECHO5's host key and keys.
- The agent service: the time from boot to `address-set` and the agent's start, `getifaddrs` and multicast on `wlan0`, and a key copied from `userdata`.
- Under Amazon's loader, `reboot-mode-opendot` is `disabled` and writes nothing, so `0xC0` says nothing there. How Amazon's loader treats a panic, a sysrq or a watchdog reset of slot A has not been measured. Under mainline U-Boot it writes `0xC0` (`0xC1` for `reboot bootloader`) into `NONRST_REG2` [15:8] at every orderly reboot (`docs/mainline-uboot.md` section 5.4).
- `opendot-bootstate` and the sysrq reset on the real board.

## Open questions

- Astra's study prefers an acknowledgement from the Mac over the local health check, so that a system reachable only from itself still resets. Not done here.
- How the slot A system should use `/data` later (shared with TECHO5, little free space). By default it only reads it; [writable userdata](writable-userdata.md) describes the opt-in build, which has not run on hardware.
- Should the Dropbear host key, Wi-Fi settings and keys live in an OpenDot folder on `/data` rather than in TECHO5's? The Home Assistant API key already does (`/data/opendot/api.key`, written under TECHO5), and so do the files that `opendot-data-save` writes.
- Is the root console on `/dev/ttyGS0` without a password acceptable beyond development?
- `BR2_REPRODUCIBLE`: two full clean builds of this revision have not been compared; the SquashFS never has been.
