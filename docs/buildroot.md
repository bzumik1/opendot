# Buildroot base image

`buildroot/` is a [BR2_EXTERNAL](https://buildroot.org/downloads/manual/manual.html#outside-br-custom) tree with one defconfig, `opendot_cannoli_defconfig`, for the Echo Dot 5th gen (`cannoli`, MediaTek MT8519, 4× Cortex-A55, 512 MiB). It builds the parts of a slot A system for a first attended start on `echo1`, which has no USB:

| File | What it is | Goes to |
|---|---|---|
| `cannoli-612-Image` | arm64 Linux 6.12.120 `Image` with the stage-1 initramfs built in (zstd) | the kernel of the `boot_a` image |
| `mt8519-amazon-cannoli-ro.dtb` | echo64's `mt8519-amazon-cannoli` DTB with every MTD partition `read-only` | the DTB of the `boot_a` image |
| `system-cannoli-base.sqfs` | zstd SquashFS root file system | `system_a` (checked at 24 MiB; the volume itself holds 508 LEBs of 258048 bytes) |
| `cannoli-612-unsigned.itb` | unsigned Linux FIT with the kernel and read-only DTB, no separate ramdisk | offline validation only |
| `cannoli-612-ram-dryrun.itb` | the `Image` and the DTB above in a FIT for a RAM-only, read-only dry run, see below | RAM only, by `fastboot boot`; never a volume, never `echo1` |

`SHA256SUMS` lists all five files. The [unsigned FIT checks](boot-a-check.md) enforce the 12,697,600-byte limit on the complete file, including metadata and padding. Loader acceptance and recovery remain unverified.

Nothing here has run on `echo1` yet. The full image has booted from NAND on the USB bench unit under mainline U-Boot (`docs/mainline-uboot.md` sections 3.14 and 3.15).

### Proposed first start on `echo1`

The plan depends on TECHO5 remaining the default in slot B and a one-time selection of slot A. The intended reset paths below still need hardware tests. A reset by itself does not prove a return to TECHO5.
- stage 1 logs to the kernel log and resets with sysrq `b` on any error (no rescue shell, nothing waits for USB);
- a supervisor started by stage 1 treats the boot as a trial (the stock loader sets no `/chosen/opendot,trial`): unless Jakub's Mac confirms it over SSH within 300 s (`mkdir -p /run/opendot && : > /run/opendot/reachable`), it stops feeding the hardware watchdog, and the watchdog should reset the board about 30 s later. Booting TECHO5 after that reset remains unverified. It also stops feeding when `wlan0` is gone, `wpa_supplicant` or `udhcpc` has died or nothing listens on TCP port 22 for more than 60 s (180 s after boot); `CONFIG_WATCHDOG_NOWAYOUT=y` keeps the timer running even if the supervisor dies;
- a kernel panic resets after 5 s (`panic=5`).

After confirmation, the watchdog follows local liveness during an access-point or router outage (issue #15). If the network worked earlier in this boot and then stays down for an hour, the supervisor requests one orderly reboot. An outage that prevents confirmation before the deadline ends the trial. See `docs/mainline-uboot.md` section 5.5.

A power cycle may be necessary for a hang the watchdog cannot see (a loader that never starts the kernel, a kernel that stops before the watchdog driver probes with the timer stopped).

Nothing in this tree writes `boot_b`, `system_b`, `uboot_a` or `uboot_b`, and the image has no `echo64-ota` or other A/B slot switching. OpenDot does not write NAND at all: the DTB marks every partition read-only, so UBI attaches read-only (see below). The 24 MiB limit on the SquashFS comes from staging the image in TECHO5's 32 MiB `/tmp` before it is written to `system_a`.

## RAM dry-run FIT

`cannoli-612-ram-dryrun.itb` starts this build's kernel from RAM on the USB test unit, through `u-boot-phase3-ram-linux.bin` of the `Bootloader` workflow (`docs/mainline-uboot.md` section 3.9). `echo1` has no USB and cannot use it. `post-image.sh` packs it with `tools/make-ram-linux-fit.sh --deadman 180` from `cannoli-612-Image`, whose built-in stage-1 initramfs supplies BusyBox, and `mt8519-amazon-cannoli-ro.dtb`; the FIT ramdisk replaces only stage 1's `/init`. That `/init` attaches no UBI, mounts no volume and gives a shell on the USB serial port. The FIT carries no `--extra-bin`, so it is not a flasher.

**Deadman.** After 180 s the session resets with sysrq `b` unless the operator has run `: > /keepalive` in the shell. 180 s is the value of the RAM bench run in `docs/mainline-uboot.md` section 3.11 and equals the supervisor's grace period above; it leaves time to open the serial port and to pass the 60 s uptime check of bench test T1, and a boot whose USB gadget never appears still ends by itself. The timer needs a running `/init`: a hang before that is left to the hardware watchdog. `/init` never opens `/dev/watchdog`, so the kernel feeds it without limit; if `CONFIG_WATCHDOG_OPEN_TIMEOUT=120` of the U-Boot design (`docs/mainline-uboot.md` section 5.5) is ever set, that would end the session at 120 s, before the deadman and despite `/keepalive`.

**Gates.** `post-image.sh` packs the FIT twice and requires identical bytes, then runs `tools/check-ram-linux-fit.sh`, which checks with `fdtget` and `dumpimage`:
- exactly `kernel-1`, `fdt-1`, `ramdisk-1` and `conf-1`, the default, with the load addresses `0x40200000`, `0x46000000` and `0x52000000` and the kernel entry `0x40200000`;
- each `hash-1` against the SHA-256 of the extracted data;
- the unpacked kernel and the DTB byte for byte against the two input files, and every MTD partition of the embedded DTB `read-only`;
- a ramdisk that holds only `/init`, which names no NAND tool, MTD, UBI or watchdog device and has the 180 s deadman.

The packing sets `SOURCE_DATE_EPOCH=0`, the default of `make-ram-linux-fit.sh`, because Buildroot exports its own value. This FIT has not run on hardware.

## Building

The build runs in a container (`buildroot/Containerfile`: Ubuntu 24.04 pinned by digest, Rust 1.100.0 with the `aarch64-unknown-linux-musl` target through a checksummed rustup 1.29.4) with Docker, rootless Docker or anything that takes `docker build` and `docker run`:

```sh
tools/build-image.sh
```

It clones Buildroot 2026.02.3 (checked against commit `679b9ead`) into `out/`, runs `opendot_cannoli_defconfig` and `make` with `BR2_JLEVEL=8` (`OPENDOT_JOBS` changes it), and leaves the images, with `SHA256SUMS`, in `out/build/images/`. Downloads are kept in `out/dl/` and compiled objects in a 1 GB ccache in `out/ccache/`; `out/` is ignored by git. `OPENDOT_DL_DIR` and `OPENDOT_CCACHE_DIR` point at other folders, so several worktrees on one machine can share both: a new worktree then takes the kernel and most packages from the cache and still builds ccache itself with its few host dependencies. ccache keys every object on the preprocessed source, the flags and the content of the compiler (`CCACHE_NODIRECT`, `CCACHE_COMPILERCHECK=content`). To compile everything, for example for the two clean builds of a reproducibility check, remove `out/build`, give each build an empty `OPENDOT_CCACHE_DIR` and set `OPENDOT_RECACHE=true` to prevent reuse even within a build. The repository is mounted read-only. The container first runs `sh -n` and `shellcheck -S warning` on the build, packing and gate scripts. Buildroot targets can be given as arguments, for example `tools/build-image.sh linux-rebuild all`.

A clean build on the HP Prodesk (10 CPUs, 8 GB, `-j8`) takes about 9 to 12 minutes with the downloads already in `out/dl/`. The `Image` workflow builds the same on GitHub for pull requests and pushes to `main` that touch the image, repeats the FIT gates with Ubuntu's `dtc` and `u-boot-tools`, validates the unsigned FIT against both inputs, and uploads the five files and `SHA256SUMS` as `opendot-cannoli` for 14 days. Pushes to `main` and manual runs start with an empty compiler cache and set `CCACHE_RECACHE=1` through `OPENDOT_RECACHE=true`. Each compilation writes a fresh result without using any cached object. These runs save caches after the image and FIT checks pass. Pull requests can restore both caches and never save either one.

### Per-device files

The images in CI and in a plain build carry no Wi-Fi credentials, SSH keys, host keys or addresses. For a device-specific test build, put any of these files into the git-ignored `local/` folder at the repository root, or point `OPENDOT_LOCAL_DIR` at another folder (mounted read-only into the build container; a folder that does not exist means nothing is injected), before building:

| File | Becomes |
|---|---|
| `local/wpa_supplicant.conf` | `/etc/wpa_supplicant/wpa_supplicant.conf` (mode 0600) |
| `local/authorized_keys` | `/root/.ssh/authorized_keys` (mode 0600) |
| `local/hostname` | `/etc/hostname` |

The build then lists them in `/etc/opendot-local` and warns; such an image must not be published or attached to a release. At boot, stage 1 copies TECHO5's Wi-Fi settings over the built-in ones and adds TECHO5's SSH keys to them (see below), so on `echo1` neither needs `local/`.

## What is in the image

**Kernel.** Linux 6.12.120 from kernel.org (SHA-256 in `buildroot/patches/linux/linux.hash`), echo64's drop-in drivers copied over the tree and its patches `0001`–`0021` applied by a post-extract hook in `external.mk`, and its `mt8519-612-base.config` with `buildroot/board/cannoli/linux.fragment` on top. The hook runs `patch -p1 --batch --forward` as echo64's `build-boot-fit.sh` does, with GNU patch's default fuzz: Buildroot's own patch step uses `-F0`, and `0004`, `0006` and `0014` need fuzz on 6.12.120 (see `docs/upstream.md`). OpenDot's own kernel patches live in `buildroot/patches/linux/` (`BR2_GLOBAL_PATCH_DIR`); Buildroot's patch step applies them with `-F0` after the hook, so they are made against the tree with echo64's series applied. `0001-misc-add-opendot-bootstate.patch` adds `opendot-bootstate` (below), enabled by `CONFIG_OPENDOT_BOOTSTATE=y` in the fragment. No modules. The command line is forced by the config (`console=ttyS0,921600`, `rdinit=/init`, `panic=5`, no `ubi.mtd` and no `root=`). The fragment builds the stage-1 initramfs into the `Image` (`CONFIG_INITRAMFS_SOURCE` pointing at the list `opendot-stage1` writes, `CONFIG_INITRAMFS_COMPRESSION_ZSTD`) and sets `CONFIG_WATCHDOG_NOWAYOUT=y`. It also leaves `CONFIG_CFG80211_DEFAULT_PS` unset, so Linux does not ask the Wi-Fi firmware for power save (echo64 turns it off with `iw` at run time). With power save on, the access point holds a packet for an idle station until a beacon: in a `mac80211_hwsim` lab, changed to keep the kernel default, with a 102 ms beacon interval the delay was 51 to 61 ms in the median and above 100 ms at the 95th percentile, against under 1 ms at the 95th percentile with it off. What the MT7663 firmware does on an Echo has not been measured. `post-image.sh` checks that the option stays unset. echo64's files live unchanged in `buildroot/board/cannoli/echo64/`; see `docs/upstream.md`.

**DTB.** `buildroot/board/cannoli/mt8519-amazon-cannoli-ro.dts` includes echo64's DTS and marks `ubi0` `read-only` too, so the kernel's MTD layer refuses writes to every partition. It also adds two children to the TOPRGU watchdog node (`syscon`, `simple-mfd`), for the boot state of mainline U-Boot in `NONRST_REG2` (`docs/mainline-uboot.md` section 5.4, PR #7). Both ship with `status = "disabled"`; mainline U-Boot's `ft_board_setup()` sets them to `okay` at boot, together with the `/chosen/opendot,*` properties. Under the stock loader neither is probed, so OpenDot on `echo1` never writes `NONRST_REG2[15:8]` or `[19:16]`.
- `reboot-mode-opendot`, a second `syscon-reboot-mode` node with `offset = <0x24>` and `mask = <0xff00>`. `syscon-reboot-mode` writes its magic with `regmap_update_bits(map, offset, mask, magic)` and does not shift it, so the values are written in place: `0xc000` (`OD_STATE` `0xC0`, a clean end) for `reboot`, `recovery` and `charger`, `0xc100` (`OD_STATE` `0xC1`) for `reboot bootloader`, `0xa100` and `0xb100` for `reboot try-a` and `try-b`. `reboot bootloader` needs its own value because BL2 writes `3` into bits [3:0] on every boot from the USB download path, so bits [3:0] cannot tell it from a plain `reboot`; U-Boot distinguishes the two by `OD_STATE` alone (`0xC1` against `0xC0`). Any other argument writes nothing. echo64's `reboot-mode` node keeps bits [3:0].
- `bootstate` (`opendot,bootstate`, no `reg`), bound by `opendot-bootstate`. The driver takes the watchdog's syscon regmap and has one write-only attribute, `clear_fail_count`: writing `1` runs `regmap_update_bits(map, 0x24, 0x000f0000, 0)`, which clears `FAIL_COUNT` [19:16] and leaves every other bit. The syscon regmap's lock serialises it with the reboot-mode writes.

`post-image.sh` compiles it with plain `dtc` and checks the `amazon,cannoli` compatible, `ubi0` at `<0x340000 0x1fac0000>`, that no partition is writable, and, inside `watchdog@10007000` only, the properties of `reboot-mode-opendot` and `bootstate` including `status = "disabled"` on both, and `mask = <0x0f>` on echo64's `reboot-mode`, so the two `syscon-reboot-mode` writers cannot overlap; it also checks `CONFIG_MAGIC_SYSRQ`, `CONFIG_SYSCON_REBOOT_MODE` and `CONFIG_OPENDOT_BOOTSTATE` in the kernel config.

**Stage 1** (`buildroot/package/opendot-stage1`, sources in `buildroot/board/cannoli/stage1/`). The package builds `opendot-watchdogd` (static) and writes a `gen_init_cpio` list, `opendot-stage1.list`, that the kernel build turns into its built-in initramfs: `/init`, the supervisor, Buildroot's BusyBox with the applets `/init` uses, `ubiattach`, `ubiblock`, the musl loader, the MT7663 firmware and `regulatory.db` (the Wi-Fi and Bluetooth drivers are built in and load firmware before the root file system is mounted), and `/dev/console`. It checks the BusyBox applets and that every binary needs only musl. An order-only rule in `external.mk` builds it before the kernel is configured; after changing it alone, run `make opendot-stage1-rebuild linux-rebuild all`.

`/init` mounts `/proc`, `/sys` and `/dev`, starts `opendot-watchdogd`, then:
1. finds the `ubi0` MTD partition and refuses to go on if the kernel reports it writable, attaches UBI with `ubiattach` and checks that UBI is in read-only mode;
2. uses `system_b` when `/chosen/opendot,slot` (a string mainline U-Boot sets) is `b`, `system_a` when it is `a`, absent or anything else (so under the stock loader it is always `system_a`), makes it a block device with `ubiblock` and mounts the SquashFS read-only under a tmpfs overlay;
3. mounts `ubi0:userdata` read-only and copies, with `umask 077`, TECHO5's `wpa_supplicant.conf` (`/data/techo5-linux/`, else Fire OS's `/data/misc/wifi/`) to `/etc/wpa_supplicant/` (0600), the keys from `/data/misc/echolocal/ssh/authorized_keys`, `/data/techo5-linux/authorized_keys` and `/data/techo5-linux/ssh/authorized_keys` merged with the image's own into `/root/.ssh/authorized_keys` (0600, folder 0700), TECHO5's Dropbear host key `/data/techo5-linux/dropbear/dropbear_ed25519_host_key` (0600) and TECHO5's kept Wi-Fi address `/data/techo5-linux/wlan-mac`; symbolic links are not followed; then unmounts `userdata`;
4. resets if there is no Wi-Fi configuration or no `authorized_keys` at all, since the system could not be reached;
5. moves `/proc`, `/sys` and `/dev` and runs `switch_root` to BusyBox init.

Any failed step is logged to `/dev/kmsg` and followed by `echo b > /proc/sysrq-trigger` (mounting `/proc` first if it is missing), with `reboot -f` only if that returns. sysrq `b` is an emergency restart that runs no reboot notifiers, so `reboot-mode-opendot` does not write a clean `OD_STATE` and mainline U-Boot counts the failure; `reboot -f` would. The `reboot -f` is only a last resort for a failed write to `/proc/sysrq-trigger`, which `post-image.sh` makes unlikely by requiring `CONFIG_MAGIC_SYSRQ=y`. Nothing is written to `/data`. If `userdata` does not mount, the image's own settings (`local/`) are used.

**Read-only UBI.** With `ubi0` read-only in the DTB, the MTD partition has no `MTD_WRITEABLE` flag and UBI attaches in read-only mode, so neither OpenDot nor a bug in the new kernel's UBI, UBIFS or SPI-NAND code can change TECHO5's volumes: UBI does no wear-levelling, scrubbing or erasing and UBIFS does no journal replay to flash. `ubiblock` and a read-only SquashFS work on top of that, and UBIFS mounts read-only. The cost: UBI cannot move data off a block with correctable bit flips, and an unclean `userdata` is mounted from its in-memory replay only.

**Watchdog supervisor** (`opendot-watchdogd.c`). Opens `/dev/watchdog`, sets 30 s (the MT8519 driver's maximum is 31 s), opens `/proc` and `/dev/kmsg`, then forks into the background with those descriptors, so it keeps running after `switch_root` and is the only one feeding the timer. Every 5 s it checks that the board is alive: `wlan0` exists (`SIOCGIFFLAGS`), a `wpa_supplicant` and a `udhcpc` process run (`/proc/<pid>/comm`), and a TCP socket listens on port 22 (`/proc/net/tcp`, `/proc/net/tcp6`). It feeds during the first 180 s after boot, then while alive or not alive for less than 60 s. Separately it checks the network (`wlan0` up with carrier, an IPv4 address by `SIOCGIFADDR`, a default route on `wlan0` in `/proc/net/route`), which never stops the feeding: when the network was up in this boot and then has been down for 3600 s, it calls `reboot(2)` once (an orderly restart, `OD_STATE` `C0`). A boot whose `/chosen/opendot,trial` is not 0 (absent under the stock loader) is a trial: it stops feeding for good at 300 s of uptime unless `/run/opendot/reachable` exists in the running system by then (read as `/proc/1/root/run/opendot/reachable`); the Mac creates it as root over SSH, and stage 1 deletes any copy in the image before `switch_root`. It ignores `SIGTERM`, `SIGHUP` and `SIGINT`, never writes the magic close character, and logs every state change to the kernel log. BusyBox init's `SIGKILL` at shutdown ends it, and with `NOWAYOUT` the timer then resets the board.

Before forking it also opens `/sys`, which stays usable after `switch_root`, and reads `/chosen/opendot,fail-count` (one big-endian 32-bit cell from mainline U-Boot's `fdt_setprop_u32`; absent or of another size means 0). When that is not 0, the first check after the network has been up for 600 s in a row (on a trial, also after the confirmation) writes `1` to `clear_fail_count` of the device bound to `opendot-bootstate` (found under `/sys/bus/platform/drivers/opendot-bootstate/`), once per boot; a failed write is logged once and retried on the next check. Under the stock loader the property is absent and nothing is written.

**Root file system.** Bootlin's aarch64 musl stable toolchain (GCC 14), Cortex-A55 tuning, `BR2_REPRODUCIBLE`, and every download checked against a hash (`BR2_DOWNLOAD_FORCE_CHECK_HASHES`).

| Part | How |
|---|---|
| init | BusyBox init, started by stage 1 |
| USB console | `CONFIG_USB_G_SERIAL` (CDC-ACM gadget, `0525:a4a7`); a getty on `/dev/ttyGS0`, root without a password, as echo64 gives a shell there (unused on `echo1`) |
| Wi-Fi | MT7663 firmware (`opendot-mt7663-firmware`: `mt7663pr2h.bin`, `mt7663_n9_v3.bin` and `LICENCE.mediatek` from linux-firmware tag `20250917`, SHA-256 checked, the same files and hashes as echo64), `wireless-regdb`, `wpa_supplicant` with WPA3 and `wpa_cli`. `S41wifi` waits up to 60 s for `wlan0`, sets its address to the factory one that Fire OS and TECHO5's `techo5-wlan-mac` use (IDME `mac_addr`, `wifi_mac_addr`, `wifi_mac` from `/proc/idme/` or the loader's `/idme` device-tree node, else read-only from the `idme_nand` UBI volume, which stage 1 left attached: the first 32 KiB through `dd` and `od`, parsed by `awk` as the `beefdeed` header and records of a 16-byte name, a little-endian size, two more 32-bit fields and the value; else the kept `wlan-mac`; all-zero, all-ones and group addresses are refused; the address is never logged, only its source), writes `/run/wifi/wpa_supplicant.conf` with its own `ctrl_interface=DIR=/run/wpa_supplicant`, `update_config=0` and only the `country=` line and `network` blocks of `/etc/wpa_supplicant/wpa_supplicant.conf`, starts `wpa_supplicant -D nl80211`, waits up to 120 s for `wpa_state=COMPLETED` and starts `udhcpc`, which sends the host name (`opendot` unless `local/hostname` says otherwise) so the router lists the board by name even with an unknown address. Both waits are measured on `/proc/uptime` and look every 100 ms for the first 20 s, then once a second; `tools/test-wifi-start.sh` measures them with stubbed Wi-Fi tools. Logs: `/run/wifi/` (not rotated) and the kernel log |
| SSH | Dropbear with password logins off (`-s`); keys from `local/` or TECHO5's; TECHO5's ed25519 host key, so the Mac sees the same key in both slots; without one Dropbear makes a new key at every boot |
| Watchdog | `opendot-watchdogd` from stage 1, see above |
| Audio | `alsa-utils`: `amixer`, `aplay`, `arecord` |
| Flash | `mtd-utils` with the UBI tools; every partition is read-only under the trial DTB |
| Agent | `opendot-agent` from `agent/`, built in `post-build.sh` with `cargo --locked` for `aarch64-unknown-linux-musl` (static) |

There is no NTP, Bluetooth stack, audio daemon or update tool yet.

## Sizes

From the Prodesk build of this revision (no `local/`):

| File | Bytes | Limit |
|---|---|---|
| `cannoli-612-Image` | 11 251 720 (built-in stage-1 initramfs: 2 437 120 as cpio, 1 397 084 as zstd) | together with the DTB and the `boot_a` packaging, 12 697 600 (what the loader reads) |
| `mt8519-amazon-cannoli-ro.dtb` | 23 687 | |
| `Image` + DTB | 11 275 407 | 1 422 193 bytes left for the packaging |
| `system-cannoli-base.sqfs` | 6 512 640 | 25 165 824 (24 MiB, staged in TECHO5's `/tmp`) |

A clean build (`out/build` removed, no compiler cache, downloads kept) took 9 minutes. Two rebuilds of stage 1 and the kernel in a row gave the same `cannoli-612-Image` byte for byte; the kernel takes its file times from `KBUILD_BUILD_TIMESTAMP`. The largest parts of the root file system are OpenSSL's `libcrypto` and `libssl` (about 6.7 MB unpacked, for WPA3 in `wpa_supplicant`), `wpa_supplicant`, `libasound` and BusyBox. `post-build.sh` removes the toolchain's `libstdc++` and `libgomp` when no installed binary needs them, and `alsamixer` is off so ncurses stays out.

## Verified by echo64 and unverified here

echo64 reports these on its own units: the kernel, patches and DTB boot `cannoli` from `boot_a`/`boot_b`, the stage-1 initramfs mounts `system_<slot>`, Wi-Fi, Bluetooth, audio, LEDs, thermal and the USB console work, and A/B updates through `ubiblock` and sub-page writes keep the NAND healthy. Its `cannoli` has a MAX98396, an AK5704 and an IS31FL3246; it does not name the board revision. `cannoli-board-probe` chooses between the LED, amplifier and microphone parts at boot ([hardware reference](hardware.md#4-board-variants-and-probing)).

`echo1`'s board has a MAX98396 amplifier, a TLV320ADC5140 microphone ADC and an LP5036 LED driver, the same parts as the USB bench unit. echo64's DTS describes all three (`max98396: amplifier@38` on `i2c3`, `tlv320adc5140: adc@4c` on `i2c4`, `lp5036: lp5036@31` on `i2c0`), `cannoli-board-probe` picks the TLV320ADC5140 only when it answers and the LP5036 only when its registers match, but falls back to the MAX98396 when no amplifier answers and logs it as detected all the same, the `mendocino` machine driver selects `SND_SOC_MAX98396` and `SND_SOC_TLV320ADCX140` (with echo64's patches `0017` and `0018` for the ADC5140), and the config enables `LEDS_LP50XX`. On the bench unit all three drivers bind and the sound card registers ([#1](https://github.com/bzumik1/opendot/issues/1#issuecomment-7864813638)); microphone capture [works there](https://github.com/bzumik1/opendot/issues/1#issuecomment-7912335073) too. OpenDot has not yet played sound or lit the ring.

On the USB bench unit (2026-12-18), with mainline U-Boot, neither `/proc/idme` nor an `/idme` node exists, so `S41wifi` reads the address from `idme_nand`; it matched the factory `mac_addr` of the unit's backup. Without it, `mt7663s` keeps an address of its own that stayed the same across cold boots but is not the factory one, so DHCP hands out a different address than under Fire OS or TECHO5. On `echo1`, TECHO5's `wlan0` has the IDME `mac_addr`.

The image with this `S41wifi` then ran from NAND on the bench unit, written to the inactive `system_b`, booted once with `reboot try-b` and committed (`cache` record b, seq 4): TECHO5's `wpa_supplicant.conf`, `authorized_keys` and Dropbear host key on `userdata` went through stage 1, `wlan0` took the factory address, associated in 4 to 6 s, `opendot-watchdogd` reported `healthy` at about 11 s, and after a `sysrq b` it logged `cleared fail count 1`. Three cold power cycles in a row reached SSH (key only) 19 to 20 s after power-on, each time on the same address.

Not verified on `echo1` (the bench paragraphs above say what ran on the USB bench unit):
- Nothing of this image has run on `echo1`. `echo1`'s parts are known from a read-only inventory under TECHO5 (above), but `cannoli-board-probe` has not run there, and its PCB revision is not recorded.
- Whether the vendor loader starts this kernel at all, and with which DTB; that belongs to the `boot_a` packaging.
- On `echo1`: whether its loader gives `/proc/idme` or an `/idme` node, and that the `idme_nand` fallback finds `mac_addr` there (TECHO5's `/proc/idme/mac_addr` is valid on `echo1`).
- A read-only UBI attach on the real NAND, `ubiblock` on a read-only UBI, and a read-only UBIFS mount of TECHO5's `userdata` while it may be unclean from a power cut.
- The watchdog on MT8519: that the MediaTek driver accepts 30 s, that the timer keeps running across `switch_root` with the supervisor's descriptor, and that its reset starts TECHO5 rather than slot A again.
- Fire OS's Android `wpa_supplicant.conf` as the fallback (an Android `network` block may carry keys this `wpa_supplicant` rejects; the bench unit's has no `network` block at all).
- Buildroot's musl BusyBox and mtd-utils in place of Alpine's, and Bootlin's GCC 14 for the kernel in place of Alpine 3.25's GCC; echo64's kernel was built with Alpine's.
- BusyBox init after stage 1 (`/proc`, `/sys` and `/dev` already moved in; `mount -a` may report them as busy).
- Dropbear with TECHO5's host key and keys.
- `reboot-mode-opendot` writes `0xC0` (`0xC1` for `reboot bootloader`) into `NONRST_REG2` [15:8] at every orderly reboot, also under the stock loader on `echo1`. That BL2 and Amazon's loader ignore those bits is assumed, not measured (`docs/mainline-uboot.md` section 5.4).
- `opendot-bootstate` and the sysrq reset on the real board.

## Open questions

- Astra's study prefers an acknowledgement from the Mac over the local health check, so that a system reachable only from itself still resets. Not done here.
- How the slot A system should use `/data` later (shared with TECHO5, little free space); today it only reads it.
- Should the Dropbear host key, Wi-Fi settings and keys live in an OpenDot folder on `/data` rather than in TECHO5's?
- Is the root console on `/dev/ttyGS0` without a password acceptable beyond development?
- `BR2_REPRODUCIBLE`: two full clean builds of this revision have not been compared; the SquashFS never has been.
