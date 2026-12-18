# Buildroot base image

`buildroot/` is a [BR2_EXTERNAL](https://buildroot.org/downloads/manual/manual.html#outside-br-custom) tree with one defconfig, `opendot_cannoli_defconfig`, for the Echo Dot 5th gen (`cannoli`, MediaTek MT8519, 4× Cortex-A55, 512 MiB). It builds the two files [echo64](https://github.com/b0bs0n/echo64) publishes for a slot, in the same form, so echo64's flasher, `echo64-ota flash-slot` and fastboot can carry them:

| File | What it is | Goes to |
|---|---|---|
| `cannoli-612-boot-a.itb` | FIT: Linux 6.12.120 `Image`, `mt8519-amazon-cannoli` DTB and echo64's stage-1 initramfs | `boot_a` (at most `0xD0B000` bytes) |
| `system-cannoli-base.sqfs` | zstd SquashFS root file system | `system_a` (checked at 24 MiB; the volume itself holds 508 LEBs of 258048 bytes) |
| `cannoli-612-ram.itb` | FIT for a RAM-only boot: the same kernel, the whole root file system as its initramfs, a DTB with every MTD partition read-only | nowhere: `echo64 ramboot --board cannoli` over USB |

Nothing here has run on an Echo yet.

### How these files are meant to reach `echo1`

`echo1` keeps TECHO5 in slot B as its default and its way back. The plan (thread B, coordinator's brief of 2026-12-18) is:
1. RAM-only boot of `cannoli-612-ram.itb` with echo64's flasher, Jakub at the desk. It attaches no UBI, mounts nothing from NAND and cannot write NAND (see [RAM-only FIT](#ram-only-fit)). A power cycle returns to TECHO5. **Conflict:** since the agent rules of 2026-12-18 (`CLAUDE.md`), `echo1` is closed and has no USB, so this step cannot run on `echo1` as written; the RAM FIT is still built for a unit with USB, and how to give OpenDot a first boot on `echo1` that cannot touch NAND is open.
2. Later, `cannoli-612-boot-a.itb` and `system-cannoli-base.sqfs` go into slot A (`boot_a`, `system_a`) in place of Fire OS; TECHO5 stays the default.

Nothing in this tree writes `boot_b`, `system_b`, `uboot_a` or `uboot_b`, and the image has no `echo64-ota` or other A/B slot switching. The 24 MiB limit on the SquashFS comes from step 2: echo64's `migrate` stages the image in TECHO5's 32 MiB `/tmp`.

Without USB, the way back from slot A on `echo1` is Jakub cutting the power, which boots TECHO5 as the default slot. That holds for every failure the watchdog does not catch: a system that boots but never reaches Wi-Fi or SSH, and the stage-1 rescue shell (a missing or broken `system_a`), which waits on `/dev/ttyGS0` forever while the stage-1 watchdog keeps feeding the timer.

## Building

The build runs in a container (`buildroot/Containerfile`: Ubuntu 24.04 pinned by digest, Rust 1.100.0 with the `aarch64-unknown-linux-musl` target through a checksummed rustup 1.29.4) with Docker, rootless Docker or anything that takes `docker build` and `docker run`:

```sh
tools/build-image.sh
```

It clones Buildroot 2026.02.3 (checked against commit `679b9ead`) into `out/`, runs `opendot_cannoli_defconfig` and `make` with `BR2_JLEVEL=8` (`OPENDOT_JOBS` changes it), and leaves the images, with `SHA256SUMS`, in `out/build/images/`. Downloads are kept in `out/dl/`; `out/` is ignored by git. The repository is mounted read-only. Buildroot targets can be given as arguments, for example `tools/build-image.sh linux-rebuild all`.

A clean build on the HP Prodesk (10 CPUs, 8 GB, `-j8`) took 11.5 minutes (`make clean all`, downloads already in `out/dl/`). The `Image` workflow builds the same on GitHub for pull requests that touch the image and uploads the three files for 14 days.

### Per-device files

The images in CI and in a plain build carry no Wi-Fi credentials, SSH keys, host keys or addresses. For a device-specific test build, put any of these files into the git-ignored `local/` folder at the repository root, or point `OPENDOT_LOCAL_DIR` at another folder (mounted read-only into the build container; a folder that does not exist means nothing is injected), before building:

| File | Becomes |
|---|---|
| `local/wpa_supplicant.conf` | `/etc/wpa_supplicant/wpa_supplicant.conf` (mode 0600) |
| `local/authorized_keys` | `/root/.ssh/authorized_keys` (mode 0600) |
| `local/hostname` | `/etc/hostname` |

The build then lists them in `/etc/opendot-local` and warns; such an image must not be published or attached to a release. Files the stage-1 initramfs finds on the Echo's `userdata` volume replace the built-in ones at boot (see below), so on `echo1` the TECHO5 Wi-Fi settings and SSH keys apply without `local/`.

## What is in the image

**Kernel.** Linux 6.12.120 from kernel.org (SHA-256 in `buildroot/patches/linux/linux.hash`), echo64's drop-in drivers copied over the tree and its patches `0001`–`0021` applied by a post-extract hook in `external.mk`, and its `mt8519-612-base.config` unchanged. The hook runs `patch -p1 --batch --forward` as echo64's `build-boot-fit.sh` does, with GNU patch's default fuzz: Buildroot's own patch step uses `-F0`, and `0004`, `0006` and `0014` need fuzz on 6.12.120 (see `docs/upstream.md`). No modules. The command line is forced by the config (`console=ttyS0,921600`, `rdinit=/init`, `panic=5`). echo64's files live unchanged in `buildroot/board/cannoli/echo64/`; see `docs/upstream.md`.

**Boot FIT.** `buildroot/board/cannoli/post-image.sh` builds it the way echo64's `scripts/build-boot-fit.sh` does: the same load addresses (kernel `0x40200000`, DTB `0x46000000`, ramdisk `0x52000000`), the same image names (`kernel-1`, `fdt-1`, `ramdisk-1`, each with a SHA-256 hash), and the same 15 configurations (`conf-1` and every stock U-Boot `#loadcfg` name with its `-recovery` twin, default `cannoli-pvt-aluminum`). The DTB is compiled with plain `dtc` from echo64's sources. Before packing, the script checks what echo64 checks (`ubi0` at `<0x340000 0x1fac0000>`, every other MTD partition `read-only`, required kernel options, an initramfs that needs only musl) and what echo64's flasher requires (`amazon,cannoli` compatible, `/chosen/echo64,install-mode = <0>`, FIT and SquashFS magic and size limits).

**Stage-1 initramfs.** echo64's `stage1-init.sh` as `/init`, with Buildroot's BusyBox, `ubiattach`, `ubiblock`, `ubiupdatevol`, the musl loader, `reboot-bootloader`, the MT7663 firmware and `regulatory.db` (the Wi-Fi and Bluetooth drivers are built in and load firmware before the root file system is mounted). It starts a BusyBox watchdog, attaches `ubi0`, picks `system_a` or `system_b` from U-Boot's `androidboot.slot_suffix`, mounts the SquashFS through `ubiblock` under a tmpfs overlay, mounts `ubi0:userdata` at `/data`, copies TECHO5's or echo64's Wi-Fi settings, `authorized_keys` and Dropbear host key from `/data` into the overlay, and runs `switch_root` to `/sbin/echo64-init`. On any failure it opens a rescue shell on the USB console. It also seeds a few files on `/data` when they are missing (`/data/misc/echolocal/localtime` and `timezone`, empty Bluetooth folders under `/data/techo5-linux/`), as it does for echo64.

### RAM-only FIT

`post-image.sh` unpacks the finished SquashFS, removes every file the `mtd` package installed (`ubiattach`, `ubiblock`, `ubiupdatevol`, `flash_erase`, `nandwrite`, …), adds `buildroot/board/cannoli/ram-init` as `/init` (mount devtmpfs, start BusyBox init) and packs it as the FIT's ramdisk. echo64's stage-1 script is not in this FIT. The DTB is `mt8519-amazon-cannoli-ram.dts`: echo64's DTS with `ubi0` marked `read-only` as well, so the kernel's MTD layer refuses writes to every partition. The kernel command line (forced by the config) has no `ubi.mtd`, so UBI attaches nothing; the build checks both, and checks that no UBI or NAND tool is left in the initramfs. The SPI-NAND driver still probes and reads the chip; Linux keeps the SPI-NAND bad block table in RAM only.

Nothing in the RAM boot persists. Without `local/`, Wi-Fi starts only after a `wpa_supplicant.conf` is typed into `/etc/wpa_supplicant/` on the USB console and `/etc/init.d/S41wifi start` is run; it lives in RAM and is gone at the next power cycle. A build with `local/` carries those files in the RAM FIT too (never written to NAND). The watchdog resets the board only when the kernel hangs: BusyBox's watchdog keeps feeding it while userspace runs, whatever state that userspace is in.

The RAM FIT is held to 16 MiB: echo64's FIT comments put U-Boot's fastboot buffer at `0x47000000`, and SCP's `tinysys` carve-out starts at `0x48000000`. The flasher also refuses a FIT larger than the RAM U-Boot's `max-download-size`, which is not recorded here.

**Root file system.** Bootlin's aarch64 musl stable toolchain (GCC 14), Cortex-A55 tuning, `BR2_REPRODUCIBLE`, and every download checked against a hash (`BR2_DOWNLOAD_FORCE_CHECK_HASHES`).

| Part | How |
|---|---|
| init | BusyBox init; `/sbin/echo64-init` runs `/sbin/init`, so the system also boots behind echo64's own FIT |
| USB console | `CONFIG_USB_G_SERIAL` (CDC-ACM gadget, `0525:a4a7`); a getty on `/dev/ttyGS0`, root without a password, as echo64 gives a shell there |
| Wi-Fi | MT7663 firmware (`opendot-mt7663-firmware`: `mt7663pr2h.bin`, `mt7663_n9_v3.bin` and `LICENCE.mediatek` from linux-firmware tag `20250917`, SHA-256 checked, the same files and hashes as echo64), `wireless-regdb`, `wpa_supplicant` with WPA3 and `wpa_cli`; `S41wifi` waits up to 60 s for `wlan0`, then starts `wpa_supplicant` and `udhcpc` if `/etc/wpa_supplicant/wpa_supplicant.conf` exists |
| SSH | Dropbear with password logins off (`-s`); keys from `local/` or `/data`; without a host key on `/data` it makes a new one at every boot |
| Watchdog | the stage-1 BusyBox watchdog keeps running after `switch_root`; `S01watchdog` starts one (`-T 30 -t 10`) only when none runs, as in the RAM FIT |
| Audio | `alsa-utils`: `amixer`, `aplay`, `arecord` |
| Flash | `mtd-utils` with the UBI tools |
| Agent | `opendot-agent` from `agent/`, built in `post-build.sh` with `cargo --locked` for `aarch64-unknown-linux-musl` (static) |

There is no NTP, Bluetooth stack, audio daemon or update tool yet.

## Sizes

From the build of commit `bf5ac0c` (no `local/`):

| File | Bytes | Limit |
|---|---|---|
| `cannoli-612-boot-a.itb` | 11 296 968 (kernel `Image` 9 875 464, stage-1 initramfs 1 394 107, DTB 23 675) | 13 676 544 (`boot_a`) |
| `system-cannoli-base.sqfs` | 6 512 640 | 25 165 824 (24 MiB, `migrate` via TECHO5's `/tmp`) |
| `cannoli-612-ram.itb` | 15 723 512 | 16 777 216 (fastboot buffer below `tinysys`) |

Two clean builds gave the same `cannoli-612-boot-a.itb` byte for byte (SHA-256 `19bd5065…`). The largest parts of the root file system are OpenSSL's `libcrypto` and `libssl` (about 6.7 MB unpacked, for WPA3 in `wpa_supplicant`), `wpa_supplicant`, `libasound` and BusyBox. The RAM FIT has about 1 MiB to spare; dropping WPA3 would free about 2 MB more. `post-build.sh` removes the toolchain's `libstdc++` and `libgomp` when no installed binary needs them, and `alsamixer` is off so ncurses stays out.

## Verified by echo64 and unverified here

echo64 reports these on its own units: the kernel, patches and DTB boot `cannoli` from `boot_a`/`boot_b`, the stage-1 initramfs mounts `system_<slot>`, Wi-Fi, Bluetooth, audio, LEDs, thermal and the USB console work, and A/B updates through `ubiblock` and sub-page writes keep the NAND healthy. It does not say which `cannoli` board revisions it was tried on; `cannoli-board-probe` chooses between the LED, amplifier and microphone parts at boot.

`echo1`'s board has a MAX98396 amplifier, a TLV320ADC5140 microphone ADC and an LP5036 LED driver. echo64's DTS describes all three (`max98396@38` on `i2c3`, `tlv320adc5140@4c` on `i2c4`, `lp5036@31` on `i2c0`), `cannoli-board-probe` chooses each of them when it finds it, the `mendocino` machine driver selects `SND_SOC_MAX98396` and `SND_SOC_TLV320ADCX140` (with echo64's patches `0017` and `0018` for the ADC5140), and the config enables `LEDS_LP50XX`. echo64 lists them as supported alternatives, but the TLV320ADC5140 and LP5036 are untested on `cannoli` as far as this project knows.

Not verified for OpenDot:
- Nothing of this image has run on any Echo, `echo1` included. `echo1`'s board revision and parts (`cannoli-board-probe` result) are not recorded yet.
- Buildroot's musl BusyBox and mtd-utils in place of Alpine's in the stage-1 initramfs; the script is the same, the binaries are not.
- Bootlin's GCC 14 builds the kernel instead of Alpine 3.25's GCC; echo64's kernel was built with Alpine's.
- BusyBox init behind echo64's stage-1 (`/proc`, `/sys` and `/dev` already moved in; `mount -a` may report them as busy).
- The watchdog. The kernel has `CONFIG_MEDIATEK_WATCHDOG=y` (enabled by default from echo64's config) with `WATCHDOG_NOWAYOUT` off. The stage-1 watchdog is left running instead of being handed over (stopping it would disarm the timer, `echo64-init` does that); whether it survives `switch_root` and keeps feeding has not been seen on a board.
- The Wi-Fi start script with TECHO5's `wpa_supplicant.conf` from `/data`.
- Dropbear with the host key and `authorized_keys` copied from `/data`.

## Open questions

- Should the watchdog be `NOWAYOUT`, and should it be fed by a health check (network up, `sshd` alive) instead of unconditionally, so that a slot A system that loses its only remote path resets into TECHO5 by itself?
- `echo1` has no USB: what replaces the USB RAM boot as its first, NAND-free test (for example another unit with USB, or a RAM-only start from TECHO5)?
- The RAM U-Boot's fastboot `max-download-size` and whether the region from `0x47000000` is free up to `0x48000000` during a USB RAM boot.
- How the slot A system should use `/data` (shared with TECHO5, little free space): echo64's stage-1 script mounts `userdata` read-write and seeds a few files there.
- Should the Dropbear host key, Wi-Fi settings and keys live in an OpenDot folder on `/data` rather than in TECHO5's?
- Is the root console on `/dev/ttyGS0` without a password acceptable beyond development?
- `BR2_REPRODUCIBLE`: the boot FIT reproduced; the SquashFS and RAM FIT have not been compared across two builds of the same commit.
