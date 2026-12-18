# Installing OpenDot (PR #4) into Slot A on `echo1` Without USB

> Study of 2026-12-18 (Gemini 4 Neon), kept as written apart from links. Read-only; nothing on echo1 changed; not reviewed. Summary and decisions: [echo1 install without USB](../echo1-no-usb.md).

**Status:** Read-only research (2026-12-18). Nothing on `echo1`, in Git, or in any other workspace file was changed. No IP addresses, MAC addresses, serial numbers, Wi-Fi credentials, or tokens appear in this document.

**Sources:** `opendot/CLAUDE.md`, `opendot/docs/buildroot.md`, `opendot/docs/upstream.md`, OpenDot draft PR #4 (`bzumik1/opendot#4`, commit `bf5ac0c`), [`echo1-boot-plan.md`](echo1-boot-plan.md), `techo5-dot` (`docs/install-cannoli.md`, `docs/hardware-cannoli.md`, `tools/cannoli-boot-default.py`, `tools/update_boot_cannoli.py`, `tools/update_boot_ubi.py`, `tools/linux/build-cannoli-image.py`, `tools/linux/init-cannoli`, `tools/linux/rootfs/usr/local/sbin/techo5-net`, `tools/linux/rootfs-cannoli/etc/techo5/boot.sh`, `tools/linux/rootfs-cannoli/usr/local/sbin/techo5-wlan-mac`, `cmd/ubiblock/main.go`), `firebreak` (`docs/cannoli.md`, `docs/unlocking.md`, `firebreak/cannoli_build.py`, `firebreak/mediatek/fit.py`, `firebreak/assets/cannoli/*.json`), upstream `echo64` (`b0bs0n/echo64`: `docs/INSTALL.md`, `docs/DEV-WORKFLOW.md`, `flasher/echo64.c`, `flasher/echo64_boards.h`, `aports/echo64-base/echo64-ota.c`, `aports/echo64-base/echo64-init.c`, `scripts/uboot-buttons.S`), and static disassembly of the generic Fire OS 8349 U-Boot payload (`uboot_a.img`, load address `0x44e00000`).

---

## Executive Summary

**The core problem with `echo64 migrate` on a no-USB `echo1`:** `echo1` currently runs TECHO5 v1.0.107 in slot B (`boot_b` + `/data`) as its default boot (`uboot_a` = `TECHO5_SHA256`, class `SB`, Vol+ boots slot A). Its `uboot_a` still has **stock signature-verification bytes** at payload offset `0x14960` (`amzn_verify_onetime_unlock`). To boot an unsigned `boot_a` FIT, `echo64 migrate` patches `0x14960` (in **UBI LEB 0**) and updates the FIT `hash-1` + slot branches (in **UBI LEB 3**). Because LEB 0 and LEB 3 cannot be updated atomically together, patching `uboot_a` requires a full-volume non-atomic `UBI_IOCVOLUP` write. On a closed, no-USB `echo1`, a power cut or bad `uboot_a` image during that write bricks the unit with **only USB BL2 recovery possible** — which is **not allowed** under `opendot/CLAUDE.md`.

**Recommended safest path — Zero-`uboot_a`-Write Installation (CVE-2026-46728 Shadowed `boot_a` FIT + Built-in Stage-1 Initramfs):**
1. **Do NOT touch `uboot_a` at all.** Static disassembly of the 8349 U-Boot binary proves that `uboot_a`'s own `bootm` FIT signature verifier (`fit_config_verify_sig`, `0x44e2fb90..0x44e2fe00`) uses the exact same U-Boot 2019.04 `fdt_find_regions` (`0x44e8455c`) code vulnerable to **CVE-2026-46728** that BL2 uses for `uboot_a`. It checks only that `/configurations/<loadcfg>` appears in `hashed-nodes` and never checks that `/images/kernel-1` or `/images/fdt-*` are hashed instead of `/images/archive/*`.
2. **Embed OpenDot's stage-1 initramfs inside the Linux `Image`** (`CONFIG_INITRAMFS_SOURCE` + `CONFIG_INITRAMFS_COMPRESSION_ZSTD`), because all stock non-recovery configurations in `boot_a` are signed and carry `kernel` + `fdt` with **no `ramdisk` property**. Shadow-sealing `boot_a` from `echo1`'s backed-up stock 8349 `boot_a` FIT preserves the exact signed byte stream across all 15 configurations (verified **15/15 exact byte-for-byte matches** offline) at **~11.40 MiB**, well below U-Boot's actual read limit of **`bootimage_size = 0xC1C000` (12,697,600 B = 12.11 MiB)** discovered in disassembly (`0x44e25ff0`).
3. **Keep `uboot_a` in `SB` (TECHO5 default, Vol+ = slot A).** That already gives a **hardware one-shot boot** of OpenDot: Jakub holds Vol+ at power-on to try slot A once; any `bootm` rejection, kernel panic (`panic=5`), stage-1 error (`reboot -f`), health-gated watchdog timeout (~3.5 min), or power cut **automatically returns `echo1` to TECHO5**.
4. **Fix PR #4's reachability and safety gaps before flashing:** mount `ubi0:userdata` **read-only (`ro`)** on initial bring-up (zero risk to TECHO5's UBIFS store), replace stage-1's infinite USB rescue shell with immediate `reboot -f`, fix Wi-Fi (`idme` MAC address so `echo1` keeps its DHCP IP, `mkdir -p /run/wpa`, `-D nl80211`, `wpa_cli` wait before `udhcpc`, logging), and replace the unconditional BusyBox watchdog with a **health-gated watchdog** (`CONFIG_WATCHDOG_NOWAYOUT=y`) that resets back to TECHO5 if Wi-Fi + Dropbear SSH are not healthy within 180 s.
5. **Flash ONLY inactive `system_a` and `boot_a` from TECHO5 over SSH** using TECHO5's `/usr/local/bin/ubiblock update` inside a detached `setsid` session with SHA-256 readback.

Every failure mode of this path — including the untested possibility that `uboot_a` rejects the shadowed `boot_a` FIT — falls straight back to TECHO5 with **no USB required**.

---

## 1. How TECHO5 and `echo64` Write a Slot and Switch Slots from a Running System

### 1.1 Storage and UBI Layout on `echo1`

`echo1` has raw SPI-NAND under UBI (`mtd7` / `ubi0`, 17 dynamic volumes, usable LEB size `258,048` B = `0x3F000`, **0 free PEBs**). Volume numbers must always be resolved dynamically via `/sys/class/ubi/ubi0_*/name` (never hardcoded). On `echo1`:
- **Slot A (inactive while running TECHO5):** `uboot_a` (`ubi0_0`, 1,032,192 B = 4 LEBs), `boot_a` (`ubi0_7`, 13,676,544 B = 53 LEBs), `system_a` (`ubi0_9`, 131,088,384 B = 508 LEBs). Currently holds rooted Fire OS 8349.
- **Slot B (active TECHO5 v1.0.107):** `uboot_b` (`ubi0_1`, firebreak `recovery-b`), `boot_b` (`ubi0_8`, TECHO5 32-bit 5.4.86 FIT), `system_b` (`ubi0_10`, unused stock Fire OS SquashFS). TECHO5's rootfs, modules, Wi-Fi/SSH settings, and ESPHome state live on `userdata` (`ubi0_12`, UBIFS, ~61.5 MiB free).
- **Boot metadata / firmware:** `misc` (`ubi0_6`, 258,048 B), `tee1`/`tee2` (8349 BL31), `idme_nand`, `persist`, `cache` (5,160,960 B, unused by TECHO5), `mcupm_a/b`, `scp_a/b`.

### 1.2 Writing a UBI Volume from a Running System

Both TECHO5 and `echo64` write UBI volumes from userspace over SSH without USB:
- **Writer binary on `echo1`:** TECHO5 v1.0.107 does not carry `mtd-utils`' `ubiupdatevol`, and its non-login SSH `PATH` omits `/usr/local/bin`. However, TECHO5's rootfs tarball (`techo5-cannoli-rootfs-v1.0.107.tar.gz`) includes **`/usr/local/bin/ubiblock`** (static Go binary from `techo5-dot/cmd/ubiblock/main.go`).
  - `/usr/local/bin/ubiblock remove /dev/ubi0_<N>` issues `UBI_IOCVOLRMBLK` to detach any stale read-only `ubiblock` device (required before writing `system_a` if `ubiblock0_9` exists).
  - `/usr/local/bin/ubiblock update /dev/ubi0_<N> <file>` reads `<file>` completely into RAM (`os.ReadFile`), issues `UBI_IOCVOLUP` (`_IOW('O', 0, __s64)`) with the exact byte length, and writes all bytes. **From the `UBI_IOCVOLUP` ioctl until the final byte is written, UBI sets `upd_marker=1` (corrupted) on that volume.** A power cut mid-write leaves the volume unreadable until written again.
- **Drop-safe execution (`setsid`):** Both `techo5-dot` (`tools/cannoli-boot-default.py:355-383`, `tools/update_boot_ubi.py`) and `echo64` (`flasher/echo64.c:3041-3052`) protect writes against Wi-Fi/SSH drops by:
  1. Staging the image into RAM (`tmpfs`: `/run/techo5/` on TECHO5 or `/tmp/e64/` in `echo64`; note `/tmp` is 32 MiB on `echo1`, while ~400 MiB RAM is available and `ubiblock update` buffers the whole file in RAM).
  2. Verifying the staged file's SHA-256 on the Echo before starting the write.
  3. Launching the write + `sync` + SHA-256 readback (`head -c <bytes> /dev/ubi0_<N> | sha256sum`) inside a detached **`setsid` session** with `HUP`, `INT`, `TERM`, and `PIPE` ignored, polling for a `.rc` status file.
  4. Never rebooting unless `rc == 0` and the readback SHA-256 matches byte-for-byte.
- **How TECHO5 updates itself over the network:**
  - Rootfs updates (`slotctl inplace`): downloads tarball into `/store/techo5/incoming/`, renames to `inplace.tar.gz`, writes `inplace.pending`, reboots; `boot_b`'s ramdisk (`init-cannoli`) unpacks it over `/store/techo5/slots/a` on `userdata` before mounting any slot, with a 2-try health counter (`tries` file on `userdata`, falling back to `boot_b`'s Wi-Fi+SSH rescue environment after failures).
  - `boot_b` updates (`tools/update-boot.py`): builds new `boot_b` locally from backed-up stock `boot_a`, stages in `/run/techo5/`, writes `/dev/ubi0_<boot_b>` with `/usr/local/bin/ubiblock update` in a detached session with readback and automatic restore of `boot_b-prev.img` on mismatch.
- **How `echo64 migrate` installs over Wi-Fi SSH (`flasher/echo64.c:3960-4125`):**
  1. Pre-flight: root SSH, `amazon,cannoli`, active slot `_b`, `ubi0` RW, slot A unmounted and `upd_marker == 0`, 8349 BL31 in `tee1`/`tee2`, `/tmp` and `MemAvailable` headroom, writer available (`ubiupdatevol`, `ubiblock update`, or `--ubiblock`).
  2. Pulls `uboot_a`, validates shadowed FIT + hash-1, builds canonical `uboot_a` (**unlock at `0x14960` + `SA` default slot A**).
  3. Flashes `boot_a`, then `system_a`, then **`uboot_a` last** (with target-side RAM rollback on readback mismatch; `--keep-uboot` skips the `uboot_a` write).
  4. **Important:** `echo64-ota upgrade|add|del|flash-slot b` targets the inactive slot (`boot_b`/`system_b`), which would **overwrite TECHO5**. OpenDot PR #4 intentionally omits `echo64-ota`.

### 1.3 How Slot Switching Works (TECHO5 vs `echo64`)

Neither TECHO5 nor `echo64` switches slots by editing `misc`:
- `misc` at offset `0x360` holds the Android Boot Control Block (`00 'ABB' 01 ff fe` on `echo1`: slot A = priority 15 / tries 7 / successful 1; slot B = priority 14 / tries 7 / successful 1).
- Because slot A has higher priority, **BL2 always loads `uboot_a`**. (`uboot_b` is firebreak's `recovery-b`, which hardcodes `ubi read 41000000 boot_b <size>; bootm 41000000#cannoli-pvt-aluminum-recovery; fastboot usb 0`, has **no** Vol+ button hook, and falls into USB fastboot on failure.)
- Default boot selection lives in **`uboot_a`'s CPLD Vol+ button hook** (`scripts/uboot-buttons.S`, injected by firebreak's `root-a`). Two AArch64 branch instructions at payload offsets `0xD5634` and `0xD5644` (file offsets `0xD5700` and `0xD5710`) plus the payload SHA-256 `hash-1` at file offset `0xF16BC` select the behavior:
  - `SA` (`01 02 00 54` / `81 01 00 54`): default `boot_a` (slot A), Vol+ boots `boot_b` (slot B).
  - `SB` (`a1 00 00 54` / `80 01 00 54` — **`echo1` today**): default `boot_b` (TECHO5), Vol+ boots `boot_a` (slot A).
  - `ONLY` (`a1 00 00 54` / `1f 20 03 d5` + 4 error-branch patches): always `boot_b`, ignores Vol+.
- **How they write the switch:**
  - **TECHO5 (`cannoli-boot-default.py`)** writes all 1,032,192 bytes of `uboot_a` with non-atomic `UBI_IOCVOLUP` (`ubiblock update`).
  - **`echo64` (`echo64-slot-ctl` in `echo64-ota.c:648-935`)** notes that both branch offsets (`0xD5700`, `0xD5710`) AND `hash-1` (`0xF16BC..0xF16DB`) all lie inside **UBI LEB 3** (`0xBD000..0xFBFFF`, static-asserted in `echo64_boards.h:28-32`). Because `uboot_a` is a dynamic UBI volume, changing `SA <-> SB` alone can use one **atomic `UBI_IOCEBCH`** ioctl on LEB 3 (UBI writes a new PEB and atomically remaps LEB 3; a power cut preserves the old LEB 3).
  - **Two critical limits of `UBI_IOCEBCH`:**
    1. `echo64-slot-ctl` is marked *"Verified on churro"* only (`echo64` `README.md:35`), not verified on `cannoli`, and TECHO5's `/usr/local/bin/ubiblock` does not implement `UBI_IOCEBCH`.
    2. **`UBI_IOCEBCH` CANNOT apply `echo64`'s `0x14960` unlock patch:** `0x14960` (file offset `0x14A2C`) is in **LEB 0** (`0x00000..0x3EFFF`), while `hash-1` is in **LEB 3**. Updating LEB 0 and LEB 3 separately still leaves a fatal power-cut window between the two ioctls where `hash-1` mismatches the payload and BL2 refuses `uboot_a`.

---

## 2. One-Shot Boot Analysis: Can We Try Slot A Once and Fall Back to Slot B?

| Mechanism | Works on `echo1` without USB? | Automatic fallback to TECHO5? | Verdict |
|---|---|---|---|
| **Keep `uboot_a` in `SB` + hold Vol+ at power-on** | **Yes (already on `echo1` today)** | **Yes.** `button_hook` sets slot A in RAM only (no flash/`misc` write). Any `bootm` error (`;reset`), kernel panic (`panic=5`), stage-1 `reboot -f`, watchdog reset, or power cut boots TECHO5 automatically. | **RECOMMENDED.** True hardware one-shot boot with zero `uboot_a`/`misc` writes. |
| **Software `reboot recovery` / `misc` `boot-recovery`** | **No.** | N/A | Disassembly of `0x44e17bec..0x44e17c74` and `uboot_buttons.S:16` proves `button_hook` checks only `[x19, #116]` (`is_fastboot`, `0x44e43140`), **not** `[x19, #120]` (`is_recovery`, `0x44e42acc`). `button_hook` overrides recovery and boots `boot_b`; setting `is_fastboot` enters USB fastboot (unusable without USB). |
| **`misc` BCB `ABB` tries countdown (`tries=1, succ=0`)** | **No / Dangerous.** | **Unverified & breaks Vol+.** | (1) With `uboot_a` in `SB`, booting slot A still runs `button_hook` → `boot_b`. (2) At `tries == 0`, U-Boot (`0x44e0149c`) zeros slot A's priority and switches to slot B (`uboot_b` = `recovery-b`, no Vol+ hook, USB fastboot on error). (3) BL2's behavior at `tries == 0` on `cannoli` is untested (other Echoes preloader-looped). (4) Writing `misc` is non-atomic `UBI_IOCVOLUP`. **NOT ALLOWED.** |
| **`kexec` from 32-bit TECHO5 to 64-bit OpenDot** | **No.** | N/A | Amazon's 32-bit armv7 5.4.86 kernel runs in AArch32 EL1; switching AArch32 EL1 → AArch64 EL2 requires EL3/BL31 reset, and `kexec` is unavailable. |
| **Temporary `SB → SA` flip via `UBI_IOCEBCH` (LEB 3)** | **Not one-shot.** | **No.** | Under `SA`, a panic, watchdog reset, or power cut reboots right back into `SA` (OpenDot) forever until Jakub physically holds Vol+. Also unverified on `cannoli`. **Do not use for initial bring-up.** |

**Conclusion:** There is no safe hands-free remote one-shot boot into slot A on `echo1`. Keeping `uboot_a` untouched in **`SB`** + Jakub holding **Vol+ at power-on** + a **health-gated watchdog** inside OpenDot achieves the exact safety guarantee requested: slot A is tried once, and any failure returns `echo1` to TECHO5 either automatically (seconds on `bootm`/kernel/stage-1 failure, ~3.5 minutes on userspace/network failure) or immediately on a power cut.

---

## 3. Eliminating the `uboot_a` Write: Shadowed `boot_a` FIT (CVE-2026-46728)

### 3.1 Why `echo1`'s Unmodified `uboot_a` Rejects PR #4's Current `cannoli-612-boot-a.itb`

Static disassembly of 8349 U-Boot (`uboot_a.img`) shows:
- In `fit_image_load` (`0x44e2f0f8..0x44e2f120`), U-Boot checks `0x44e4548c` (`amzn_target_is_unlocked`, stock) and then `0x44e14960` (`amzn_verify_onetime_unlock`, which is `echo64`'s `E64_UNLOCK_POFF`, still stock on `echo1`). Firebreak's `root-a` only patched `0x44e454e0` (the fastboot lockdown check).
- Therefore, `echo1`'s current `uboot_a` **runs `fit_config_verify()` (`0x44e30384`) on `boot_a`** and rejects PR #4's unsigned `cannoli-612-boot-a.itb`!
- None of the 10 callers of `0x14960` (`0x180c8`, `0x2f100`, `0x3f244`, `0x3f92c`, `0x3fa68`, `0x40e04`, `0x41324`, `0x41b20`, `0x455ac`, `0x4561c`) affect AArch64 `bootm` execution or BL31 SiP SMP entry (`0006-arm64-mt8519-bl31-sip-aarch64-boot.patch` invokes `SMC 0x82000115` directly from `primary_entry`).

### 3.2 How Shadowing `boot_a` Works Without Touching `uboot_a`

Disassembly of `fit_config_verify_sig` (`0x44e2fb90..0x44e2fe00`) proves that U-Boot's own `bootm` verifier has the **same CVE-2026-46728 `hashed-nodes` flaw** that firebreak and `echo64` exploit against BL2 for `uboot_a`:
1. U-Boot reads `hashed-nodes` from `/configurations/<loadcfg>/signature-1`.
2. Its loop (`0x44e2fc64..0x44e2fcc4`) verifies **only** that `/configurations/<loadcfg>` is present in `hashed-nodes`.
3. It passes `hashed-nodes` straight to `fdt_find_regions` (`0x44e8455c`) and feeds the resulting byte regions (which exclude `data` properties) into the RSA-2048 verifier (`0x44e2fdf4`). It **never** checks that the hashed image paths match `/images/kernel-1` or `/images/fdt-*` rather than `/images/archive/kernel-1` and `/images/archive/fdt-*`.
4. After `fit_config_verify` succeeds, `bootm` loads the selected `/images/kernel-1` and `/images/fdt-*` and verifies their **ordinary SHA-256 `hash-1` nodes** (`0x44e2f200`).
5. **Ramdisk constraint:** Every non-recovery configuration in stock 8349 `boot_a` (e.g., `/configurations/cannoli-pvt-aluminum`) is inside `hashed-nodes` and specifies only `kernel = "kernel-1"` and `fdt = "fdt-dvt-aluminum"` — **no `ramdisk` property**. Therefore, OpenDot embeds its ~1.4 MiB stage-1 initramfs **directly inside the Linux `Image`** (`CONFIG_INITRAMFS_SOURCE` + `CONFIG_INITRAMFS_COMPRESSION_ZSTD`; `rdinit=/init` is already in `CONFIG_CMDLINE`).
6. **Shadow-sealing procedure (offline on Mac/Prodesk, starting from `echo1`'s backed-up stock 8349 `boot_a`):**
   - Copy the original `/images/kernel-1` and all 5 `/images/fdt-*` nodes **without their `data` properties** (~1–2 KiB total) under `/images/archive/` followed by an `FDT_NOP` boundary (exact `firebreak/cannoli_build.py:shadow()` pattern).
   - Replace `/images/kernel-1` with OpenDot's arm64 `Image` (including built-in stage-1 initramfs), `arch = "arm64"`, `load = <0x40200000>`, `entry = <0x40200000>`, and updated `hash-1/value`.
   - Replace all 5 `/images/fdt-*` nodes (`fdt-hvt`, `fdt-evt-aluminum`, `fdt-evt-plastic`, `fdt-dvt-aluminum`, `fdt-dvt-plastic`) with OpenDot's `mt8519-amazon-cannoli.dtb` (23.6 KiB each = ~118 KiB total), `arch = "arm64"`, `load = <0x46000000>`, and updated `hash-1/value`.
   - Empty the unused (unsigned) `/images/ramdisk-1` `data` and update its `hash-1/value`.
   - Rewrite `hashed-nodes` in all 15 `/configurations/*/signature-1` nodes: `/images/kernel-1` → `/images/archive/kernel-1` and `/images/fdt-` → `/images/archive/fdt-`.
   - Keep the stock strings table intact (`hashed-strings` covers `0x0..0xc5`, and every property name used already exists in it).
   - **Offline verification result:** Tested against the generic 8349 boot FIT using `firebreak/mediatek/fit.py`'s `signed_stream()` model — **15/15 configurations match the stock signed stream byte-for-byte**.

### 3.3 Newly Discovered Size & Memory Limits on `boot_a`

Disassembly of `uboot_a` (`0x44e25ff0..0x44e26004`) revealed a critical limit not previously noted in PR #4:
- U-Boot executes `mtk_boot=run boot_rd_img;bootm ${loadaddr}#${loadcfg};reset`, where `boot_rd_img=ubi read ${loadaddr} ${boot_partition} ${bootimage_size};iminfo ${loadaddr}`.
- U-Boot hardcodes **`bootimage_size = 0xC1C000` (12,697,600 bytes = 12.11 MiB)** — smaller than `boot_a`'s UBI capacity (`0xD0B000` = 13,676,544 B)! Any `boot_a` FIT larger than `0xC1C000` would be truncated on read.
- **Fit & memory layout check:**
  - OpenDot `Image` (~9.88 MiB) + built-in zstd stage-1 initramfs (~1.39 MiB) + 5× DTB (~0.12 MiB) + FIT metadata (~0.02 MiB) ≈ **11.40 MiB** — **~1.29 MiB below `0xC1C000`**!
  - `ubi read` loads the FIT at `loadaddr = 0x41000000` (`0x41000000..0x41B66000`). `bootm` relocates `Image` to `0x40200000..0x40D40000` (**no overlap with `0x41000000`**, safe up to 14 MiB) and DTB to `0x46000000`.
  - Note on `iminfo`: `boot_rd_img` chains `iminfo ${loadaddr}` and `bootm` with `;` (not `&&`), so even if `iminfo` prints a warning on `/images/archive`, `bootm` still executes; if `bootm` ever fails, `;reset` reboots cleanly back into TECHO5.

**Honest caveat:** Shadowing `uboot_a` against BL2 is battle-tested on `cannoli`, whereas shadowing `boot_a` against `uboot_a` has been verified by disassembly and offline `signed_stream` equivalence (15/15) but **has not yet executed on hardware**. Because `uboot_a` is untouched (`SB`), testing it has **zero brick risk**: if `uboot_a` rejects it for any unforeseen reason, `bootm` fails → `;reset` → `echo1` boots straight back into TECHO5.

---

## 4. What Gets Written and Where

| Target | Written? | Contents / Details | Impact on TECHO5 if power cut mid-write |
|---|---|---|---|
| `/dev/ubi0_<system_a>` (`system_a`, 131,088,384 B) | **YES** (inactive slot A) | OpenDot `system-cannoli-base.sqfs` (~6.5 MiB, zstd SquashFS) via detached `/usr/local/bin/ubiblock update` | **None.** TECHO5 (`boot_b` + `userdata`) boots normally; re-run write. (Fire OS is removed.) |
| `/dev/ubi0_<boot_a>` (`boot_a`, 13,676,544 B; U-Boot reads `0xC1C000`) | **YES** (inactive slot A) | Shadowed OpenDot FIT (~11.40 MiB: arm64 `Image` w/ built-in stage-1 initramfs + DTB + stock 8349 archive signatures) via detached `/usr/local/bin/ubiblock update` | **None.** TECHO5 boots normally; re-run write. |
| `/run/techo5/` (RAM `tmpfs`) | Temporary only | Staging area during flash (~11.4 MiB max), deleted immediately after readback | None (RAM). |
| `uboot_a` (`ubi0_0`) | **NEVER** | Stays `TECHO5_SHA256` (`f6103b5d...`, class `SB`, TECHO5 default, Vol+ = slot A) | N/A — untouched. |
| `uboot_b`, `boot_b`, `system_b` | **NEVER** | TECHO5 boot image and unused stock `system_b` untouched | N/A — untouched. |
| `userdata` (`/data`) | **NO writes on first boot** | Mounted **`ro`** by OpenDot during initial bring-up (read-only access to Wi-Fi/SSH keys) | N/A — zero writes from untested 6.12 UBIFS. |
| `misc`, `tee1/2`, `idme_nand`, `persist`, `cache`, `mcupm_a/b`, `scp_a/b`, `brhgptlk_0..3`, UBI layout | **NEVER** | Untouched | N/A — untouched. |

---

## 5. Required Changes to PR #4 Before Flashing `echo1`

Auditing PR #4 (`buildroot/board/cannoli/`) against `techo5-dot` and `echo64` uncovered **six concrete gaps** that would either prevent OpenDot from booting/joining Wi-Fi+SSH or prevent automatic return to TECHO5 on failure:

1. **Built-in stage-1 initramfs + shadowed `boot_a` FIT + `0xC1C000` size gate:**
   - Pack `initramfs-boot-a.cpio.zst` into the Linux `Image` via `CONFIG_INITRAMFS_SOURCE` / `CONFIG_INITRAMFS_COMPRESSION_ZSTD` (keeping `rdinit=/init`).
   - Add a host-side shadow-sealing tool (never committing Amazon's stock `boot_a`; takes `echo1`'s local backup as input) that emits `opendot-boot_a-shadow.itb` and asserts 15/15 `signed_stream` equality and `size <= 0xC1C000` (12,697,600 B).
2. **Stage-1 initramfs (`stage1-init.sh`) — no infinite USB rescue shell and RO `userdata`:**
   - **Bug in PR #4:** PR #4 uses `echo64`'s `stage1-init.sh` unchanged. On any failure, `rescue_shell()` loops forever waiting on `/dev/ttyGS0` (unreachable without USB) while the background `watchdog -T 30 -t 10` keeps petting `/dev/watchdog` forever — so `echo1` never returns to TECHO5 on its own.
   - **Fix:** Replace `rescue_shell()` with an error log to `/dev/kmsg` followed by immediate `reboot -f` (returns to TECHO5 in seconds).
   - **Fix (protect TECHO5's `/data`):** Mount `ubi0:userdata` **read-only (`-o ro`)** for initial bring-up, **copy** (do not symlink into RO `/data` and do not `chmod` on `/data`) `/data/techo5-linux/wpa_supplicant.conf`, `authorized_keys`, and `dropbear_ed25519_host_key` into the RAM overlay with mode `0600`, and remove the RW `/data` seeding lines (`localtime`, `timezone`, `bluetooth/`). Once 6.12 SPI-NAND/UBIFS stability and `mtd7/ecc_stats` are verified over SSH, a small bounded diagnostic log (e.g., `/data/opendot/last-boot.log` or the unused `cache` volume) can be added in a later PR.
   - **Check:** Confirm `stage1-init.sh` reads `androidboot.slot_suffix=_a` from `/sys/firmware/devicetree/base/chosen/bootargs` (defaults to `_a`) and mounts `system_a`.
3. **Wi-Fi reachability (`rootfs-overlay/etc/init.d/S41wifi`):**
   - **Bug 1 (missing stable MAC):** Unlike `techo5-wlan-mac` and `echo64-init.c:962,1474`, PR #4's `S41wifi` never reads the factory MAC from `/sys/firmware/devicetree/base/idme/{mac_addr,wifi_mac_addr,wifi_mac}/value`. Without it, `mt7663s` gets a random/default MAC and a different DHCP IP (and PR #4 has no mDNS/avahi!). **Fix:** Set `wlan0` MAC from `idme` while the interface is down, before starting `wpa_supplicant`.
   - **Bug 2 (`/run/wpa` directory):** TECHO5's `/data/techo5-linux/wpa_supplicant.conf` sets `ctrl_interface=/run/wpa`. `S41wifi` must run `mkdir -p /run/wpa` before launching `wpa_supplicant`.
   - **Bug 3 (interface up, driver flag, DHCP timing, silent logs):** Bring `wlan0` up (`ip link set wlan0 up`), invoke `wpa_supplicant -B -i wlan0 -D nl80211 -c "$CONF"`, wait up to 45 s for `wpa_cli -p /run/wpa status` = `COMPLETED` before starting `udhcpc -b -S -t 10 -T 2 -A 5 -i wlan0`, verify `/usr/share/udhcpc/default.script` is present in Buildroot's BusyBox, and log stdout/stderr to `/run/wifi.log` instead of `/dev/null`.
4. **SSH reachability (Dropbear + BusyBox init):**
   - Verify Buildroot's `S50dropbear` starts with `DROPBEAR_ARGS="-s"` (key-only) and `-R`, uses `/etc/dropbear/dropbear_ed25519_host_key` copied from `/data/techo5-linux/dropbear/`, and accepts `/root/.ssh/authorized_keys` copied from `/data/misc/echolocal/ssh/authorized_keys` (or `/data/techo5-linux/authorized_keys`) with `/root/.ssh` `0700` and `authorized_keys` `0600`.
   - Verify `/etc/inittab`'s `mount -a` does not halt boot when `/proc`, `/sys`, `/dev` are already moved in by `stage1-init.sh`.
5. **Health-gated watchdog (`CONFIG_WATCHDOG_NOWAYOUT=y`):**
   - **Bug in PR #4:** `CONFIG_WATCHDOG_NOWAYOUT` is off, and the stage-1 BusyBox `watchdog` keeps petting `/dev/watchdog` unconditionally forever even if Wi-Fi or Dropbear fails!
   - **Fix:** Enable `CONFIG_WATCHDOG_NOWAYOUT=y` in the kernel config. Have `S01watchdog` kill stage-1's BusyBox `watchdog` and immediately take over `/dev/watchdog` (well within the 30 s hardware timeout) with a small **health-gated watchdog supervisor**:
     - During a **180 s boot grace window**, pet `/dev/watchdog` every 10 s while Wi-Fi and Dropbear come up.
     - After 180 s (and continuously thereafter, with a ~60 s transient-blip tolerance once healthy), pet `/dev/watchdog` **only if**: (a) `dropbear` is running and listening on TCP port 22, AND (b) `wlan0` has an IPv4 address and default route.
     - If unhealthy past the deadline, **stop petting `/dev/watchdog`** (never write magic `'V'`) → hardware WDT resets `echo1` in ≤30 s → `uboot_a` (`SB`) **automatically boots TECHO5**.
6. **Hardware SKU check (`echo1`):** `echo1` has `MAX98396` (verified by `echo64`) plus `TLV320ADC5140` and `LP5036` (supported in `echo64` DTS/patches but unverified on `cannoli`). If either driver panics or hangs during boot, `panic=5` or the 30 s hardware watchdog reboots `echo1` straight back into TECHO5.

---

## 6. Failure Modes and Explicitly Disallowed Steps

### 6.1 Safe / Self-Recovering Failures (No USB Needed)

| Failure | What happens | Recovery |
|---|---|---|
| Wi-Fi/SSH drops mid-write of `system_a` or `boot_a` | Detached `setsid` script finishes write + readback independently | Reconnect SSH to TECHO5, inspect `.rc` & SHA-256 |
| Power cut mid-write of `system_a` or `boot_a` | Only inactive slot A has `upd_marker=1`; `uboot_a` (`SB`) and TECHO5 (`boot_b`) untouched | Power on (no button) → TECHO5 boots automatically; re-run write |
| `uboot_a` rejects shadowed `boot_a` FIT | `bootm` fails → `mtk_boot` runs `;reset` | Reboots immediately into TECHO5 (`SB` default) |
| Kernel panic, BL31 SiP failure, or driver hang (`TLV320ADC5140`/`LP5036`) | `panic=5` or 30 s hardware WDT resets board | Reboots automatically into TECHO5 (`SB` default) |
| Stage-1 fails to attach `ubi0` or mount `system_a` | Modified `stage1-init.sh` executes `reboot -f` | Reboots automatically into TECHO5 (`SB` default) |
| OpenDot userspace boots, but Wi-Fi/DHCP/SSH fails | Health-gated watchdog stops petting after 180 s → WDT resets in 30 s | Returns to TECHO5 automatically in ≤3.5 min, or immediately on power cut |
| Want rooted Fire OS back in slot A | TECHO5 still runs normally | From TECHO5 SSH, flash backed-up `boot_a` and `system_a` via `/usr/local/bin/ubiblock update` |

### 6.2 Catastrophic Failures Requiring USB — **NOT ALLOWED on `echo1`**

Per `opendot/CLAUDE.md` (*"a step whose failure only USB could repair does not run on `echo1` unless Jakub has written in your own thread that the unit may be lost"*), the following steps are **NOT ALLOWED** on `echo1`:

- **NOT ALLOWED:** Any non-atomic write to `uboot_a` (`echo64 migrate` without `--keep-uboot`, `cannoli-boot-default.py`, or manual `ubiblock update /dev/ubi0_<uboot_a> ...`). A power cut during the write or a bad U-Boot image breaks `uboot_a`, eliminating the Vol+ hook and TECHO5 boot; **only USB BL2 could recover.**
- **NOT ALLOWED:** Running `echo64-slot-ctl` / `UBI_IOCEBCH` on `uboot_a` LEB 3 to switch default boot to `SA` on initial install. Even though `UBI_IOCEBCH` is atomic at the UBI layer, it is unverified on `cannoli`, and `SA` breaks automatic fallback to TECHO5 on crash/power cut.
- **NOT ALLOWED:** Writing `uboot_b`, `boot_b`, or destructively modifying TECHO5's `/data/techo5-store/` once Fire OS is removed from slot A (TECHO5 is the sole fallback).
- **NOT ALLOWED:** Writing `misc` (BCB tries/slot selection), `tee1`/`tee2`, `brhgptlk_0..3`, `scp_a/b`, `mcupm_a/b`, `idme_nand`, raw MTD partitions, or altering the UBI layout.
- **NOT ALLOWED:** Mounting `ubi0:userdata` **read-write** from an untested mainline 6.12 kernel during initial bring-up (UBIFS corruption could wipe TECHO5's rootfs and Wi-Fi/SSH credentials, leaving only USB recovery).
- **NOT ALLOWED:** Running `echo64-ota upgrade|add|del|flash-slot b` or TECHO5 `techo5-only` / `slot-volumes`.

### 6.3 Contingency if `uboot_a` Rejects Shadowed `boot_a`

If Step 6 below runs and `echo1` immediately falls back to TECHO5 because `uboot_a` rejected the shadowed `boot_a` FIT:
- **STOP.** Do **not** fall back to patching `uboot_a` on `echo1` without USB.
- Restore stock `boot_a` and `system_a` from backup if desired, and choose between: (a) debugging on a unit with temporary non-soldered USB pogo/Dupont pins (`techo5-dot/docs/install-cannoli.md:46-51`), or (b) asking Jakub to explicitly decide whether to attach USB or accept the ~3-second power-loss risk of a one-time `uboot_a` unlock write.

---

## 7. Step-by-Step Installation Plan (with Check After Each Step)

> **Governance before any Echo command:** `reviewer` (Opus) reviews the PR #4 fixes and shadow-sealer; `risk-reviewer` (Fable) reviews the `boot_a`/`system_a` write procedure and removal of Fire OS (very risky per `CLAUDE.md`); Jakub gives explicit approval in the executing thread; Echo lock acquired via `opendot/tools/echo-lock.sh root@<echo1> acquire "<agent> · <task>"`; `Start` posted on issue #1 with the way back.

### Step 0 — Build & Offline Verification (Mac / Prodesk, zero Echo contact)
1. Apply the Section 5 fixes to PR #4 (built-in zstd stage-1 initramfs, `0xC1C000` check, `userdata` RO mount, stage-1 immediate `reboot -f`, `S41wifi` MAC/ctrl_interface/logging fixes, health-gated watchdog + `CONFIG_WATCHDOG_NOWAYOUT=y`).
2. Build `Image` + DTB + `system-cannoli-base.sqfs` via `tools/build-image.sh`.
3. Pass `reviewer` (Opus) and `risk-reviewer` (Fable) reviews.
- **Check:** Build succeeds cleanly; `system-cannoli-base.sqfs` has SquashFS magic `hsqs` and size ≤ 24 MiB; zero open blockers or should-fixes from `risk-reviewer`; Jakub approved replacing Fire OS in slot A.

### Step 1 — Pre-Flight Inspection & Fresh Backups from TECHO5 (SSH, read-only)
1. Acquire the Echo lock (`opendot/tools/echo-lock.sh … acquire`) and post `Start` on issue #1.
2. Run read-only checks on `echo1`:
   - Confirm `androidboot.slot_suffix=_b` in `/proc/cmdline` and `/sys/class/ubi/ubi0/ro_mode` = `0`.
   - Resolve `uboot_a`, `boot_a`, `system_a`, `boot_b`, `system_b`, `uboot_b`, `misc`, `tee1`, `tee2` dynamically from `/sys/class/ubi/ubi0_*/name`; confirm all `upd_marker` = `0`.
   - Confirm `boot_a` and `system_a` are not mounted in `/proc/mounts`.
   - Confirm `/usr/local/bin/ubiblock` supports `update` and `remove`.
   - Confirm `uboot_a` SHA-256 = `f6103b5d95a6c885762795593411d77497c9e67a2823e79d426128644a03a246` (`TECHO5_SHA256`, class `SB`) and `tee1`/`tee2` match 8349 BL31.
   - Confirm `/data/techo5-linux/wpa_supplicant.conf`, `/data/misc/echolocal/ssh/authorized_keys` (or `/data/techo5-linux/authorized_keys`), and `/data/techo5-linux/dropbear/dropbear_ed25519_host_key` exist and are non-empty.
   - Confirm `MemAvailable` ≥ 100 MiB and `/run` free space ≥ 25 MiB.
3. Pull fresh backups of `uboot_a`, `boot_a`, `system_a`, `boot_b`, `system_b`, `uboot_b`, and `misc` to `~/.local/share/firebreak-backups/` on the Mac (outside the Git repo), and record SHA-256 hashes of all 17 volumes.
4. Run the shadow-sealing tool offline against `echo1`'s freshly pulled stock `boot_a` backup + Step 0 `Image` + DTB to produce `opendot-boot_a-shadow.itb`.
- **Check:** Every backup's local SHA-256 matches `echo1`; stock `boot_a` matches 8349 (`548dd738...`); shadow-sealer reports **15/15 exact `signed_stream` matches**, valid `hash-1` on `kernel-1` and all 5 `fdt-*` nodes, and `size <= 0xC1C000` (12,697,600 B).

### Step 2 — Stage & Flash `system_a` (Inactive Slot A Rootfs)
1. Push `system-cannoli-base.sqfs` to `/run/techo5/system_a.sqfs` on `echo1` and verify its SHA-256 matches the Mac copy.
2. If `/sys/class/block/ubiblock0_<system_a>` exists, detach it with `/usr/local/bin/ubiblock remove /dev/ubi0_<system_a>`.
3. Launch a detached `setsid` script (ignoring `HUP`/`INT`/`TERM`/`PIPE`) that runs:
   `/usr/local/bin/ubiblock update /dev/ubi0_<system_a> /run/techo5/system_a.sqfs`, then `sync`, then `head -c <bytes> /dev/ubi0_<system_a> | sha256sum`, writing exit code + hash to `/run/techo5/system_a.rc`.
4. Poll `/run/techo5/system_a.rc` until complete; delete `/run/techo5/system_a.sqfs`.
- **Check:** Exit code `0`; readback SHA-256 matches `system-cannoli-base.sqfs`; `upd_marker` on `system_a` is `0`; `uboot_a`, `boot_b`, and `misc` SHA-256s unchanged. *(Fire OS is no longer bootable from this point; TECHO5 stays untouched and default.)*

### Step 3 — Stage & Flash Shadowed `boot_a` (Inactive Slot A Kernel + Built-in Initramfs)
1. Push `opendot-boot_a-shadow.itb` to `/run/techo5/boot_a.itb` on `echo1` and verify its SHA-256 matches the Mac copy.
2. Launch a detached `setsid` script that runs:
   `/usr/local/bin/ubiblock update /dev/ubi0_<boot_a> /run/techo5/boot_a.itb`, then `sync`, then `head -c <bytes> /dev/ubi0_<boot_a> | sha256sum`, writing exit code + hash to `/run/techo5/boot_a.rc`.
3. Poll `/run/techo5/boot_a.rc` until complete; delete `/run/techo5/boot_a.itb`.
- **Check:** Exit code `0`; readback SHA-256 matches `opendot-boot_a-shadow.itb`; `upd_marker` on `boot_a` is `0`; **`uboot_a` SHA-256 STILL matches `TECHO5_SHA256` (`f6103b5d...`)**; `boot_b` and `misc` SHA-256s unchanged.

### Step 4 — TECHO5 Default-Boot Sanity Reboot (No Button Held)
1. Run `reboot` from TECHO5 SSH (no button held).
- **Check:** `echo1` returns to TECHO5 v1.0.107 over SSH within ~60 s; `androidboot.slot_suffix=_b`; Home Assistant voice satellite works normally. Proves slot A writes did not disturb default boot.

### Step 5 — First One-Shot Boot of OpenDot (Jakub Holds Vol+ at Power-On)
1. Jakub unplugs `echo1`'s 15 V power adapter for 5 s, holds **Vol+**, plugs power back in, keeps holding Vol+ for ~5–8 s, then releases.
2. Wait up to 90 s and attempt SSH to `echo1`'s usual address (same Wi-Fi MAC via `idme`).
- **Check (if OpenDot answers SSH):**
  - `uname -a` reports `Linux … 6.12.120 … aarch64` (4 Cortex-A55 cores online via `nproc`).
  - `cat /etc/echo64-slot` = `_a`; `mount` shows `/data` mounted **`ro`**.
  - `dmesg | grep -iE 'cannoli-board|max98396|tlv320|lp50|tsl2540|mt7663|watchdog|ubi'` confirms hardware probe on `echo1`'s SKU (`MAX98396`, `TLV320ADC5140`, `LP5036`, `tsl2540`, `mt7663s`).
  - `cat /sys/class/mtd/mtd7/ecc_stats` shows 0 ECC failures and 0 bad-block growth.
  - `ps` shows the health-gated watchdog, `wpa_supplicant`, `udhcpc`, `dropbear`, and `opendot-agent` (if started).
- **Check (if OpenDot does NOT answer SSH within 4 minutes):**
  - Automatic recovery (`bootm` → `;reset`, `panic=5`, stage-1 `reboot -f`, or health-gated watchdog timeout at 180 s + 30 s) should already have returned `echo1` to TECHO5.
  - If still unreachable at 4 minutes, Jakub unplugs and replugs power with **no button held** → `echo1` returns to TECHO5 immediately.
  - Confirm TECHO5 answers SSH and non-slot-A volume hashes match Step 1.

### Step 6 — Verify Automatic Return to TECHO5 & Release Lock
1. From OpenDot SSH (if Step 5 succeeded), run `reboot` (no button held).
2. Confirm `echo1` boots back into TECHO5 v1.0.107 automatically, with all TECHO5 services healthy and `userdata` untouched.
3. Release the Echo lock (`opendot/tools/echo-lock.sh … release`) and post `Done` on issue #1 with the results and way back.
- **Check:** `echo1` is back on TECHO5; Echo lock reads `free`; issue #1 updated.

---

## 8. Summary: Recommended Path, Open Risks, and What Jakub Must Approve

### Recommended Path
Keep `uboot_a` **100% untouched** (`SB`, TECHO5 default, Vol+ = slot A). Embed PR #4's stage-1 initramfs inside the arm64 Linux `Image`, shadow-seal `boot_a` from `echo1`'s backed-up stock 8349 `boot_a` using CVE-2026-46728 (fitting under U-Boot's `0xC1C000` read limit), fix PR #4's Wi-Fi/RO-`/data`/health-watchdog gaps, and flash **only** inactive `system_a` and `boot_a` from TECHO5 over SSH with detached `/usr/local/bin/ubiblock update` + SHA-256 readback. Try OpenDot once via Vol+ at power-on; every failure returns `echo1` to TECHO5 automatically or on a power cut, with zero USB-only brick windows.

### Open Risks
1. **Shadowed `boot_a` is verified by disassembly and offline `signed_stream` matching (15/15), not yet run on hardware.** Risk is *availability of OpenDot only, not bricking*: if `uboot_a` rejects it, `bootm` runs `;reset` and boots TECHO5 automatically.
2. **Blind debugging on first boot:** With no USB/UART and `userdata` mounted `ro` to protect TECHO5, a boot that fails before SSH leaves no persistent log on disk (only the timing — fast return to TECHO5 suggests `bootm`/kernel/stage-1 failure; ~3.5-minute return suggests Wi-Fi/SSH failure).
3. **Unverified hardware SKU drivers on `cannoli`:** `echo1`'s `TLV320ADC5140` mic ADC and `LP5036` LED driver are untested on `cannoli` in `echo64` (safe to try: a crash triggers `panic=5`/WDT → TECHO5).
4. **Loss of rooted Fire OS in slot A:** Writing OpenDot into slot A removes Fire OS and TECHO5's documented Fire OS recovery path (reversible from TECHO5 over SSH by flashing the Step 1 backups of `boot_a` and `system_a`). TECHO5's own in-place updates from Home Assistant continue to work.

### What Jakub Must Approve Before Execution
1. **Replacing rooted Fire OS in `echo1`'s slot A** with OpenDot (accepting loss of Fire OS while keeping TECHO5 in slot B as default and keeping backups of stock `boot_a`/`system_a` on the Mac).
2. **Implementing the PR #4 no-USB prerequisite changes** (built-in stage-1 initramfs, shadow-sealer tool, `0xC1C000` limit, `userdata` `ro` mount, stage-1 immediate `reboot -f`, `S41wifi` MAC/ctrl_interface/logging fixes, health-gated `NOWAYOUT` watchdog) and running `reviewer` + `risk-reviewer` reviews.
3. **Attended desk participation** for Step 5 (power-cycle holding Vol+ for ~5–8 s, and cutting power if needed).
4. **Explicit confirmation** that no `uboot_a` write (or `SA` default flip) will be attempted on `echo1` without USB; if shadowed `boot_a` were unexpectedly rejected by `uboot_a`, pause and decide whether to use temporary pogo/Dupont USB pins on a unit rather than risking a non-atomic `uboot_a` write.
