# FIT signatures

OpenDot's production U-Boot boots only a FIT whose selected configuration carries a valid RSA-4096 signature by the OpenDot release key (`required = "conf"`). The development U-Boot is unchanged: it has no key and boots any FIT whose SHA-256 hashes match. This page covers the build, the signing, the key handling, what stays out of scope and exactly what has been verified. It belongs to the "Updates and trust" part of the roadmap (#21) and builds on the U-Boot port (#6, [mainline-uboot.md](mainline-uboot.md)) and the unsigned FIT (#9).

Status (2026-12-18): implemented and verified offline only (host and sandbox tests). No Echo has run a signed U-Boot or a signed FIT, and no production key exists yet. Nothing here is a procedure for writing anything to an Echo, and `echo1` is out of scope entirely ([section 5](#5-deployment-is-out-of-scope)).

## 1. What is checked, and where

| Step | Development `u-boot.bin` | Production `u-boot-signed.bin` |
|---|---|---|
| Control DTB | no `/signature` node | `/signature/key-<name>`: `required = "conf"`, `algo = "sha256,rsa4096"`, no `required-mode` (so "all") |
| Design A load check, E9 (`od_fit_select()`) | the configuration `default` names, a hash on its kernel, fdt and ramdisk, every hash verified, addresses and sizes ([section 1.1](#11-one-configuration-from-e9-to-bootm)); `fit_config_verify()` finds no key and passes | the same, and `fit_config_verify()` must verify that configuration's signature with the required key, else the slot fails to load (`-EPERM`); no ramdisk and no compression |
| `bootm` (`fit_image_load()`), started by `opendot_boot` with the name E9 verified | hashes | signature of that configuration (as above) and hashes, again |

- `od_fit_select()` calls `fit_config_verify()` on every build. Without a `/signature` node in the control DTB, U-Boot returns 0 (`boot/image-fit-sig.c`, `fit_config_verify_required_keys()`), so the development build behaves as before. Its bytes do change (the new call), so the development `u-boot.bin` of this commit is not the one the bench unit runs since Phase 4b and 6; only its behaviour is unchanged, as the development cases of the tests show.

Which options make the check real, and what checks them:

- Without `CONFIG_FIT_SIGNATURE` the build would **not** fail to link. `include/image.h` then defines `fit_config_verify()` as an inline that returns 0, so signatures would be silently unchecked, in `od_fit_select()` and in `bootm` alike. Without `RSA_VERIFY`, no `rsa4096` verifier would be linked.
- `CONFIG_FIT_SIGNATURE=y` comes from `opendot_cannoli_defconfig`. `RSA` and `RSA_VERIFY` are only implied by it (`imply` in `boot/Kconfig`), so a fragment or a Kconfig change could turn them off.
- `tools/check-uboot-fit-signature.sh` therefore checks the main build's resulting `.config` and its code, `u-boot-nodtb.bin`:
  - `FIT`, `FIT_SIGNATURE`, `RSA`, `RSA_VERIFY` and `SHA256` must be `y`;
  - `Failed to verify required signature` (from `image-fit-sig.c`) and `rsa4096` (the verifier's algorithm entry) must be linked.
- It checks `u-boot-nodtb.bin` rather than `u-boot.bin`, because the production DTB itself contains the string `rsa4096`. `gate_signed` proves the production U-Boot has the same code.
- `build-bootloader.sh` runs this check after `gate_main` and before any production output, and fails the build otherwise.
- `gate_main` itself checks `CLK`, `DM_I2C`, `SYS_I2C_MTK`, `OF_BOARD_SETUP`, `GZIP`, `FIT`, `SHA256`, `CMD_BOOTM` and `CMD_BOOTI`, the autoboot lines, the forbidden options and that the development DTB has no `/signature`.

At boot:

- Because the check sits in E9, an unsigned or foreign slot is a load failure, handled like any other load failure ([section 5.5](mainline-uboot.md#55-u-boot-boot-decision)). Design A tries the other slot in the same boot only when the `cache` record is valid and the other slot is `BOOTABLE` in it. That slot's FIT must then pass E9 itself. Without a valid record, only slot A is bootable (E5), so a failing A stops at the prompt. `bootm` checks again on its own, independent of the board code.
- E9 checks the FIT only. It cannot see a broken `system_*`: the rootfs is not covered by the FIT signature, and a fault there shows only once Linux runs. When stage 1 fails to mount or switch to the rootfs, it restarts at once and `OD_STATE` keeps `X2`, `S3` or `Y4` ([section 5.5](mainline-uboot.md#55-u-boot-boot-decision)). E6 counts that failure at the next boots, not in the same boot:
  - a failed trial goes back to the committed slot;
  - a committed slot falls back after `max_fail` abnormal ends, under the same record conditions.

  That path is Design A's own; this work does not change or test it.
- E9 checks only the configuration the FIT's `default` names, and `bootm` gets exactly that one by name ([section 1.1](#11-one-configuration-from-e9-to-bootm)). `sign-fit.sh` signs every configuration, but a signature on any other configuration is never checked at boot.
- A configuration signature covers the configuration node and every image node it names (with their hash values and properties such as `load`), not the image data. The data is covered by the image hashes, which both checks verify. U-Boot builds the list of signed nodes from the configuration itself and ignores the FIT's `hashed-nodes`.
- Signature algorithm: RSA-4096, PKCS#1 v1.5, SHA-256, verified in software (`RSA_SOFTWARE_EXP`). ECDSA is not an option: U-Boot verifies ECDSA FIT signatures only through a `UCLASS_ECDSA` hardware driver, and MT8519 has none.

### 1.1 One configuration from E9 to bootm

Before this change E9 verified the configuration `default` named, and `bootm ${loadaddr}` then looked `default` up again. Nothing tied the two lookups together. `default` is outside the signature, so a change between them that named another signed configuration would have passed both checks. Now the choice is made once and carried through (`fit_boot.c`, `opendot_fit.c`):

1. **Read.** `od_load_slot()` reads the volume's whole `used_bytes`, or nothing: more than `OD_BOOT_MAX` (`0xd0b000`) is `-EFBIG`, more than the volume holds `-EINVAL`, none `-ENODATA`. It used to cut a longer volume to `OD_BOOT_MAX` silently. `boot_a` and `boot_b` are dynamic volumes of 53 LEBs, exactly `OD_BOOT_MAX`, so `used_bytes` is the whole volume and the padding after the FIT is normal. A FIT cut short is refused.
2. **Select.** `od_fit_select()` resolves `default` once, verifies that configuration and records its name, its image nodes, addresses and lengths. The name may hold only letters, digits, `-`, `_` and `.`, at most 63, and must lead back to the same node. A FIT that keeps the data of any image outside its own `fdt_totalsize` (`data-offset`, `data-position`) is refused with `-ENODATA`, whether the configuration uses that image or not, because the hash of step 3 would not cover it.
3. **Hand over.** `bootcmd` is the constant `opendot_boot; reset`. `opendot_boot` takes no argument. It inspects the FIT again without hashing and stops with `-ESTALE` if anything differs from the record. It takes the SHA-256 of the first `fdt_totalsize` bytes of the copy in RAM ([section 1.2](#12-the-identity-of-the-fit-that-boots)). Then it calls `bootm_run()` with `<address>#<name>`. No text from the FIT passes through the shell or the environment. `verify`, `skip_board_fixup`, `fdt_high` and `initrd_high` are first set to the values the check assumed.
4. **Confirm.** `ft_board_setup()`, the last board code before the jump, calls `od_fit_confirm()`. It compares what `bootm` really loaded (configuration name, kernel, fdt and ramdisk nodes, load and entry addresses, end of the kernel, `verify`) with the record. A difference fails the fixup, and U-Boot resets. Only after it does `/chosen` get `opendot,fit-sha256`.

**Addresses and sizes** are compared with what U-Boot will use, not only with the signature. `gate_memory` checks the constants against the memory map of every build:

| Image | Required |
|---|---|
| kernel | `load` = `entry` = `0x40200000`; arm64 Linux `Image` with the magic, `text_offset` 0, a nonzero `image_size` and the flag that allows any 2 MiB base; file and `image_size` end by `0x42fc0000` |
| fdt | `load` = `0x46000000`; a valid DTB; with `CONFIG_SYS_FDT_PAD` it ends by `0x46800000` |
| ramdisk | `load` = `0x52000000`; ends by `0x5c000000`, below relocated U-Boot |
| every one | the window lies in the DRAM U-Boot found; exactly one node per role |

E9 uses the kernel window (for gzip) and the fdt window for these checks, so `ab-dryrun` now writes there too.

**Production and development.** The difference is the control DTB: a key with `required = "conf"` makes it production.

| | Development | Production |
|---|---|---|
| signature | not required | required |
| ramdisk | allowed | refused (`-EPROTONOSUPPORT`) |
| kernel compression | none, or gzip, unpacked in E9 to check its real size | none only |
| `loadables`, other compression | refused | refused |

So the FIT of #9 and the RAM FITs of `make-ram-linux-fit.sh` still pass. `loadables` used to be accepted; no OpenDot FIT has any.

**On failure** Design A is unchanged:
- A FIT refused in E9 is a failed load: the other slot is tried in the same boot under the same conditions as before.
- A failure after E9 makes `opendot_boot` return, and `; reset` follows. `OD_STATE` still says boot in progress, so the next boot counts it. `opendot_boot` never tries another configuration or slot itself.
- A failed fixup ends in `panic()`, which resets, because `CONFIG_PANIC_HANG` is off (checked by `gate_main`).

**Verified is not started.** The messages and telemetry marks keep these apart:

| Evidence | Says |
|---|---|
| `OpenDot: verified <name>` | E9 accepted the configuration |
| `OpenDot: handing <address>#<name> to bootm`, mark `h` | `bootm` was called |
| `OpenDot: bootm loaded verified <name>` | `bootm` loaded exactly that configuration |
| mark `b` | U-Boot is about to jump |
| `OpenDot: kernel not started: <error>`, mark `H` | `bootm` came back |
| `/chosen/u-boot,bootconf` read in Linux | a kernel runs, and from which configuration |

Only the last one proves that a kernel started. It does not prove a healthy system; that stays with the health check of Design A.

**Where the configuration names come from.**
- The stock 8349 U-Boot runs `bootm ${loadaddr}#${loadcfg}`, so the `cannoli-<revision>-<case>` names are Amazon's, and the stock U-Boot picks one through `loadcfg` (`docs/research/echo1-no-usb-neon.md` on branch `t3-jakub-macbook-pro/echo1-second-stage`, `d0e13e7`). How it computes `loadcfg` is not documented there.
- #9's `cannoli-612.its` (`b5a6c70`) repeats the names. All 15 point to the same `kernel-1` and `fdt-1`, and `default` is `cannoli-pvt-aluminum`.
- No source shows how OpenDot's U-Boot could read the revision or the case of the unit. [Section 6](mainline-uboot.md#6-factory-calibration-idme_nand) leaves the board ID to Linux.

OpenDot's U-Boot therefore does not guess the hardware. It boots what `default` names. With one DTB for all names the result is the same; before a FIT carries different DTBs, the choice by hardware needs its own measured source.

### 1.2 The identity of the FIT that boots

`/chosen/opendot,fit-sha256` holds 32 raw bytes: the SHA-256 of the FIT this boot runs. Linux needs it to commit a trial; `bootctl` refuses a boot without it.

- **What is hashed:** the first `fdt_totalsize` bytes at `0x48200000`: the whole FIT with its signatures, and none of the `0xFF` padding of the 53-LEB volume. For a FIT as `sign-fit.sh` writes it, that is `sha256sum` of the file. Nothing is read from NAND again.
- **When:** once, in `opendot_boot`, after E9 and the second inspection and as the last reading of the FIT before `bootm`. `bootm` then verifies the signature and the hashes over the same bytes. After a fallback the bytes are those of the slot that took over; a slot that failed to load is never hashed.
- **Who may write it:** `ft_board_setup()`, only while `opendot_boot` runs `bootm` and a slot was loaded by `board_late_init()`. It first deletes any value the DTB brings, on every path. A `bootm` typed by hand, a FIT sent over USB and the diagnostic builds therefore hand over no identity.
- **Failure:** if the deletion or the write fails, the fixup fails, `bootm` does not start the kernel and the `; reset` of `bootcmd` runs. The attempt counts as an abnormal end (E6).
- **What it is not:** a proof that the FIT is genuine. It is a measurement; only the signature says who made the FIT. The development build measures unsigned FITs too.

**Cost.** `u-boot.bin` grows from 358,024 to 358,032 B (limit 921,600): 412 B of code, nearly all of it inside the alignment padding `.text_rest` already had. The RAM builds grow by 8 to 4,104 B, the most in `ram-bringup` (257,664 to 261,768 B), again through alignment; they only got the deletion (and, with UBI, the same `fit_boot.c`).

**Watchdog.** `sha256_csum_wd()` hashes 64 KiB at a time and calls `schedule()` after each chunk; the disassembly of the main build shows the call, and `CONFIG_WATCHDOG=y` with 15,000 ms. A single chunk would have to take 15 s, so anything above about 4.4 KB/s is safe, and a FIT of 13,676,544 B has 209 chunks. That is arithmetic and code reading. **Not shown:** the time on the Cortex-A53 (software SHA-256, no ARMv8 crypto instructions), so how much longer a boot takes, and that the feed reaches the MT8519 watchdog there. The sandbox has no such watchdog, and its speed says nothing. The hash adds one pass over the FIT to the passes E9 and `bootm` already make over the kernel.

## 2. Build

The production U-Boot is the development build plus the public key in the control DTB:

```
OPENDOT_FIT_PUBKEY=/path/to/opendot-release-1.crt \
OPENDOT_FIT_PUBKEY_SHA256=<expected modulus SHA-256> \
tools/build-bootloader.sh out/bootloader
```

**Checking the key against a trusted fingerprint.** The expected value must not be computed from the certificate being built, or the check proves nothing. Take it from a record made independently of the build input:
1. When the key is made, `tools/fit-key.sh new` prints `modulus SHA-256 <hex>`. Record that value in section 4, in a commit Jakub reviews, and keep it with the offline copy of the key.
2. Before a production build, check the certificate against that record. `tools/fit-key.sh fingerprint /path/to/opendot-release-1.crt` must print exactly the recorded value.
3. Pass the recorded value, not the output of step 2, as `OPENDOT_FIT_PUBKEY_SHA256`. The build refuses the certificate before compiling if its modulus differs, and `gate_signed` checks the key in the finished DTB against it again.
4. After the build, `OUT_DIR/production/KEY` must name the same value, and `sha256sum -c SHA256SUMS` must pass in `OUT_DIR/production/`.

- Without `OPENDOT_FIT_PUBKEY` the script builds exactly what it built before. With it, after all existing gates and the reproducibility check, `make_signed` copies the main build's `u-boot.dtb`, adds the key with U-Boot's own `tools/fdt_add_pubkey -a sha256,rsa4096 -r conf`, and appends it to the main build's `u-boot-nodtb.bin`, which is how U-Boot's Makefile builds `u-boot.bin` (the script checks that first). The production outputs go to their own directory, `OUT_DIR/production/`: `u-boot-signed.bin`, `u-boot-signed.dtb`, `KEY` (key name, modulus SHA-256, `required conf`, algorithm), `SOURCE` (an id of the U-Boot sources, `tools/uboot-source-id.sh`) and their own `SHA256SUMS`. `u-boot-signed.bin` carries an empty build stamp, which `tools/make-uboot-pair.sh` fills in when it makes the images for `uboot_a` and `uboot_b` ([Updating U-Boot over Wi-Fi](uboot-wifi-ota.md#the-build-id)). The development outputs and `OUT_DIR/SHA256SUMS` are as before and never list a signed file.
- `OPENDOT_FIT_PUBKEY` requires `OPENDOT_FIT_PUBKEY_SHA256`, the expected modulus SHA-256 (`tools/fit-key.sh fingerprint`, 64 lowercase hex digits). The script compares it with the certificate before it builds anything, and `gate_signed` compares it again with the key in the finished DTB.
- Every run first deletes the production outputs: `OUT_DIR/production/` and the older `u-boot-signed.*`, `SHA256SUMS-signed` and `main-signed.log` names. It does this before checking its arguments, so no stale production U-Boot or manifest is left in a reused `OUT_DIR`, whether a later run had no certificate or was refused. Only those outputs are deleted.
  - The working tree `OUT_DIR/work/` is deleted later, after the argument and fingerprint checks. A run refused for its fingerprint therefore leaves the earlier run's whole `work/` in place, including any `work/main-signed/`.
  - A run that `gate_signed` refuses leaves its own `work/main-signed/`.
  - These are intermediate build files. Nothing is ever distributed or published from `work/`; only `OUT_DIR/production/` is.
- Only the public certificate goes in. The key name is the file name without `.crt`, `[A-Za-z0-9_-]+`.
- `gate_signed` checks:
  - `u-boot-signed.bin` fits the 921,600-byte limit, and its code is byte-identical to the development `u-boot-nodtb.bin`;
  - the DTB still ends below the early stack minus `SYS_MALLOC_F_LEN` (an RSA-4096 key node fits in the 4 KiB padding U-Boot leaves in its control DTB, so with the test key `u-boot-signed.bin` is 355,184 B, the size of `u-boot.bin`);
  - `/signature` holds exactly `key-<name>`, with `required = "conf"`, `sha256,rsa4096`, 4096 bits, the right `key-name-hint`, no `required-mode`;
  - its `rsa,modulus` is the certificate's modulus;
  - with `/signature` removed, the DTB decompiles to the same source as the development DTB.
- `gate_dtb` runs on the signed build too. The script prints the SHA-256 of the key's modulus (`tools/fit-key.sh fingerprint` prints the same value from a certificate); the expected value comes from the fingerprint recorded in section 4.
- The production and development U-Boot come from one build, so `u-boot-signed.bin` is reproducible from the commit and the certificate.

## 3. Signing a FIT

Sign the unsigned FIT of #9 (`cannoli-612-unsigned.itb`) with the tools built from the pinned U-Boot, inside the pinned build container, so mkimage is exactly `v2026.10`:

```
tools/sign-fit.sh --profile cannoli-612 --image cannoli-612-Image --dtb mt8519-amazon-cannoli-ro.dtb \
  --system system-cannoli-base.sqfs \
  out/bootloader/work/main-a/tools KEY_DIR opendot-release-1 cannoli-612-unsigned.itb cannoli-612.itb
```

- `--profile cannoli-612` also holds the FIT to the production profile ([section 3.1](#31-the-production-profile-cannoli-612)), before and after signing. `--image` and `--dtb` name the kernel and DTB it must carry, and `--system` the SquashFS that goes into `system_X` with it. All four files are copied first and checked as copies, and all of it must hold before the key is even read. Without the profile the script signs any FIT that passes the rules below, as the tests need, and says so in its output. A key named `opendot-release-*` signs only with the profile. That rule goes by the name, so it stops a mistake, not someone who renames the key.

- It decrypts the key only into memory, for the time of the signing ([section 3.2](#32-the-decrypted-key)), and reads the passphrase from `PASS_FILE` or asks. The FIT's structure is checked before that, so a FIT that is refused for its form never causes the key to be read.
- It refuses an output that exists, a FIT that is already signed, a configuration name with `@` (U-Boot refuses them), a configuration without a kernel or with any property other than `description`, `kernel`, `fdt`, `ramdisk` and `loadables`, an image without a SHA-256 hash, a key that is not RSA-4096 and a key that does not match its certificate.
- It adds `signature-1` (`sha256,rsa4096`, `key-name-hint`, `sign-images` = the configuration's image properties) to every configuration, so every configuration verifies with `fit_check_sign` (all 15 in #9's FIT), although at boot only the one `default` names is checked; then `mkimage -F -G` signs.
- The signature timestamp is the FIT's own `/timestamp` (from `SOURCE_DATE_EPOCH` when #9 built it), and PKCS#1 v1.5 is deterministic, so the same FIT and key always give the same bytes.
- **Size.** In every mode the signed file itself must be at most 12,697,600 B, the most the stock 8349 loader reads from `boot_a` (#9, `docs/boot-a-check.md`). Signing adds about 17 KB, so `build-fit.sh`'s check of the unsigned file is not enough. The size is measured on the private copy right after `mkimage`, before any output exists.
- **Input.** It is only read: the script signs a private copy. The `in` line of the report is the SHA-256 of that copy, so of the bytes that were signed.
- **Output.** OUT appears complete or not at all, and nothing is overwritten:
  1. An existing OUT is refused at the start: a file, a directory, a link (also a dangling one) or the input itself.
  2. After all checks the signed file is copied to `.sign-fit.XXXXXX` next to OUT, synced and compared with the checked file.
  3. `ln` gives it the name OUT. That is atomic, and it fails if OUT has appeared meanwhile. Then the temporary name is removed and the directory synced.

  On any failure, and on HUP, INT, PIPE and TERM, the temporary files are removed and the exit status is not 0. If only the last sync of the directory fails, OUT is complete and the script still exits with an error. OUT has mode 0600.
- **What that does not cover.** SIGKILL or a power cut can leave `.sign-fit.*` next to OUT and the temporary directory `sign-fit.*` in `TMPDIR`. They hold copies of the FIT, the kernel, the DTB, the system and the certificate, and no key (section 3.2); delete them. OUT must be on a filesystem with hard links; elsewhere publishing fails and writes nothing.
- Before writing the output it checks every configuration with `fit_check_sign` against a DTB holding only the public key, and requires the `sha256,rsa4096:<name>+` line in its output.

### 3.1 The production profile cannoli-612

`tools/check-cannoli-fit.sh [--signed KEY_NAME] FIT IMAGE DTB SYSTEM` holds a FIT to the layout that #9 builds. The sources are #9 at `b5a6c70`: `buildroot/board/cannoli/cannoli-612.its`, `tools/check_boot_a.py` and `docs/boot-a-check.md`. #9 is not merged, so the script carries its own copy of the names and addresses; a change there must be made here too.

| What | Required | Source |
|---|---|---|
| size | at most 12,697,600 B, and the length in the FIT's header | `boot-a-check.md`: `bootimage_size` `0xc1c000` of the 8349 loader |
| configurations | exactly 15: `conf-1`, `cannoli-hvt`, and `cannoli-{evt,dvt,pvt}-{aluminum,plastic}`, each of those seven `cannoli-` names also with `-recovery` | `cannoli-612.its`, `check_boot_a.py` |
| `default` | `cannoli-pvt-aluminum` | the same |
| every configuration | `kernel = "kernel-1"`, `fdt = "fdt-1"`, no other image | the same |
| images | exactly `kernel-1` (arm64 Linux, uncompressed, load and entry `0x40200000`) and `fdt-1` (arm64, uncompressed, load `0x46000000`), each with one SHA-256 hash | the same |
| kernel and DTB | `data` is byte for byte the given `--image` and `--dtb`, and the hash is theirs | `check_boot_a.py --image --dtb` |
| target | the kernel is an arm64 `Image`; the DTB's `compatible` is exactly `amazon,cannoli`, `mediatek,mt8519` | `post-image.sh` |
| slot policy | the kernel's `/etc/opendot/system.manifest` is format 1 with `slot-policy uboot`; `stock-loader`, `unbound`, anything else or no manifest is refused | `b446564c`: `system-manifest.sh`, `docs/buildroot.md` "System binding" |
| system | the manifest's `bytes` and `sha256` are those of the given SquashFS, compared as the whole text | the same |
| with `--signed` | one `signature-1` per configuration: `sha256,rsa4096`, the key name, `sign-images` `kernel`, `fdt`, the expected `hashed-nodes`, a 512-byte value | `sign-fit.sh` |

The two rows on the system follow `b446564c16cd6b520685d14bbb7c8e5fa4cb7bc1`, which is not merged either. Section 3.1.1 describes that check.

Unknown nodes and properties are refused. Descriptions are not compared. All 15 names lead to the same kernel and DTB. Which name the stock loader asks for is not shown here.

**It is a check of the package, not of the boot.** It does not guarantee what a device selects or runs. Each check sees things the other does not:

| | Package: `check-cannoli-fit.sh` | Boot: E9, `od_fit_select()` | Boot: `bootm`, started by `opendot_boot` |
|---|---|---|---|
| when | on the host, before and after signing | at each boot, on the bytes read from `boot_<slot>` | right after E9, on the same copy in RAM |
| size | 12,697,600 B | `OD_BOOT_MAX`, 13,676,544 B | none of its own |
| configuration names and count | exactly the 15 | not checked | not checked |
| `default` | must be `cannoli-pvt-aluminum` | whatever it names is used | not looked up: it gets the name E9 verified |
| the other 14 configurations | checked | ignored | ignored |
| which kernel and DTB | byte for byte the given files | not checked: any that the signature covers | the same |
| load and entry addresses, types | the fixed values | the fixed values of section 1.1 | used, and compared with what E9 recorded |
| image hashes | SHA-256, of all images | of the images `default` uses | the same |
| slot policy and system | in the kernel, against the given SquashFS | **not checked**, and nor is `system_X` | not checked |
| signature | only its form; **not verified** | verified with the key in the control DTB (production build) | the same |

`sign-fit.sh` adds the cryptographic check of all 15 configurations with `fit_check_sign`. `test-cannoli-fit.sh` shows the difference in both directions, with the board's own `od_fit_select()`:

- `default` moved to another signed configuration: the package check refuses, E9 accepts. `default` is not covered by the signature.
- A signed FIT with three configurations and another kernel: the package check refuses, E9 accepts.
- A damaged signature value: the package check alone accepts, E9 refuses.

So a FIT that was changed after signing, or that was signed without the profile by the same key, can still boot. The profile changes nothing on the device; making E9 hold it too would be a change to the boot path with its own review. Nor does a pass show that the stock loader or BL2 accepts the FIT, that the kernel boots, or that the SquashFS written to `system_X` is the one that was checked.

#### 3.1.1 Slot policy and system binding

A FIT signature covers the kernel with its built-in initramfs and the DTB, not the system. Since `b446564c` the initramfs names the one system it starts, and says whether it was built for U-Boot's slots (`uboot`) or as the development build for the stock loader (`stock-loader`), which must never be signed for production. `tools/check-system-binding.py IMAGE SYSTEM.sqfs` reads that from the kernel that is about to be signed:

1. The system must be SquashFS, a multiple of 4096 B, with the length its superblock gives, by the rules of `system-manifest.sh`.
2. It finds the initramfs: a zstd frame followed, at the next multiple of 8, by its own length as a 64-bit number, which is how the kernel links it (`__initramfs_size`). There must be exactly one. The build's own `check-binding.sh` uses `System.map`, which the signer does not get.
3. It unpacks it and reads the cpio archive strictly: no path twice, none with `.`, `..` or an empty part, nothing after the trailer, `/init` and the manifest regular files with one link, `/etc` and `/etc/opendot` directories.
4. The manifest must be, byte for byte, the one computed from the given system with `slot-policy uboot`.

Before all that it refuses a kernel that is not for a slot: one whose command line sets the USB numbers of `g_serial`, or one without the slot write guard. The [kernel of the installer system](buildroot.md#the-kernel-of-the-installer-system) is both, and holds the same manifest as the installed kernel. A kernel from before the guard is refused as well.

It needs Python 3 and `libzstd.so.1`, both in the pinned build container's Ubuntu 24.04. If the library is missing it refuses. A kernel with another initramfs compression is refused too.

Who checks what:

| | Before signing | Stage 1, at each boot (`b446564c`) |
|---|---|---|
| `slot-policy` | must be `uboot` | obeys what it finds, also `stock-loader` |
| system | the file given with `--system` | what it reads from `system_<slot>`, against the same manifest |
| slot, trial flag, volume state | not known | checked |

U-Boot and E9 check none of it: they start a signed FIT whatever its policy. A `stock-loader` FIT signed without the profile would boot; with `opendot,*` set by U-Boot, stage 1 applies the `uboot` rules there too.

Limits:
- The check reads the manifest, not what `/init` does with it. It stops a mistake (wrong build, wrong file, old kernel), not a builder who wants to deceive the signer.
- It does not show that the system is good, or that it is what will be written to `system_X`. Whoever installs must write exactly the file whose SHA-256 the script prints as `system`.
- An older kernel and system that match each other pass. There is no rollback protection.

**Historical kernels.** The kernels of #9, #14 and #22 in section 6.1 were built before the manifest, so the production path refuses them, and there is no switch in `sign-fit.sh` to let them through. The tests sign them in general mode, with a throwaway key, and check the layout with `check-cannoli-fit.sh --historical-test`, which starts its output with `HISTORICAL TEST ONLY`.

### 3.2 The decrypted key

`mkimage` cannot read an encrypted key itself, since it passes the key path as the passphrase. Up to `4581e2b`, `sign-fit.sh` therefore wrote the decrypted key to a file in `TMPDIR`, and SIGKILL or a power cut left it there. Now `tools/sign-with-key.py` (Python 3, no other package) holds it:

1. It makes an anonymous file in memory (`memfd_create`, mode 0600). Such a file has no name in any file system, and the kernel frees it when the last descriptor is closed, however the process ended.
2. `openssl pkey` writes the decrypted key straight into it. The helper never reads it.
3. `openssl` checks from it that the key is RSA-4096 and belongs to the certificate. `mkimage -F -G /proc/<helper>/fd/<n>` signs; it opens that path once per configuration.
4. The helper ends, and the memory with it. The size limit, the signatures and the profile are checked after that, without the key.

`openssl` while it decrypts and the helper are the only processes with a lasting descriptor. `mkimage` runs `sh -c cp ...`; neither that nor any other child of it inherits the key. The helper is killed with `sign-fit.sh`, and `openssl` and `mkimage` with the helper (`PR_SET_PDEATHSIG`). HUP, INT and TERM take effect after the running `openssl` or `mkimage` ends, as before.

**No fallback.** If any of this is missing, the script refuses before it reads the key and writes nothing: another system than Linux, no `memfd_create` (Linux before 3.17, Python before 3.8, a seccomp filter), no `/proc`, or core dumps that cannot be stopped (below). On the Mac, sign inside the Linux build container.

**What this covers, and what not:**

- **Files:** neither the decrypted key nor the passphrase is written to a file, an argument, the environment or the log. The path of the key, `PASS_FILE` and `/proc/<pid>/fd/<n>` are visible as arguments.
- **Swap is not covered.** The pages of the anonymous file and the heaps of `openssl` and `mkimage` can be swapped out, and stay readable in the swap area after the processes end; hibernation writes them too. Locking the anonymous file would not help the heaps, so the script does not pretend to. Sign on a machine without swap or with encrypted swap. Where Docker can limit memory, `docker run --memory 2g --memory-swap 2g` gives the container no swap; the swap of the host under a virtual machine is a separate matter.
- **Core dumps** of the helper, `openssl` and `mkimage` are off: their core limit is 1, soft and hard. It must be 1 and not 0, because Linux ignores 0 when `core_pattern` is a pipe (`systemd-coredump`, `apport`) and treats 1 as "no dump" (`fs/coredump.c`); for a core file 1 is too small to write any. A `core_pattern` with a socket (`@`, Linux 6.16) knows no limit, so the script refuses. It also refuses a pipe together with a hard limit of 0, which cannot be raised to 1; start the container with `--ulimit core=1`. Root can change `core_pattern` during the signing, and a kernel crash dump (kdump) or a snapshot of a virtual machine holds all memory.
- **The same user and root** can read the key while it is in use, through `/proc/<pid>/fd`, `/proc/<pid>/mem` or a debugger. This is protection against leftovers, not against an attacker on the signing machine.
- **Freed memory** is not overwritten by the script. The kernel clears pages before it gives them to another process, but until then they are in RAM.
- **The death signal** reaches `mkimage` and `openssl` only, not what they started. Their children hold no key.
- **The key file itself and `PASS_FILE`** are the caller's. A key stored unencrypted is in a file already.

**The other scripts.** `build-bootloader.sh`, `check-uboot-fit-signature.sh` and `check-cannoli-fit.sh` use only the certificate. `fit-key.sh new` encrypts in `openssl` before it writes. Only `--temporary` writes an unencrypted key, for tests: the test scripts remove theirs on exit, but SIGKILL leaves those throwaway keys in `TMPDIR`.

### 3.3 Release flow

Release flow (taken from WallView, below): CI builds the unsigned FIT and the system, and Jakub signs exactly that FIT on the Mac, checking the SHA-256 of both against the CI run first, with that run's kernel, DTB and SquashFS as `--image`, `--dtb` and `--system`. The signature says who released an image, not what CI built. The build of a release has [`OPENDOT_RELEASE=1`](web-flasher.md#before-a-release-key-is-added). Running a FIT on any unit is a separate, approved step outside this work (section 5).

## 4. Keys

| Key | Where | Purpose |
|---|---|---|
| Release key `opendot-release-<n>` (RSA-4096) | encrypted (`aes-256-cbc`) on the Mac outside every repository, e.g. `~/OpenDot/local/fit-keys/`; a second encrypted copy offline in a place Jakub chooses; passphrase also on paper | signs production FITs |
| Release certificate `opendot-release-<n>.crt` | next to the key; may be committed later, it is public | input to `OPENDOT_FIT_PUBKEY` |
| Test keys | created per run in a temporary directory by CI and `tools/test-fit-signatures.sh`, unencrypted (`--temporary`), never kept | tests only |

- Generate: `tools/fit-key.sh new ~/OpenDot/local/fit-keys opendot-release-1` (asks for the passphrase, or `PASS_FILE`). It writes `NAME.key` (0400) and `NAME.crt`, refuses to overwrite, refuses a directory inside the repository, and prints the modulus fingerprint. The certificate's validity dates mean nothing to U-Boot, which uses only the raw public key.
- Record the fingerprint here when the first release key is made. Release key fingerprints: none yet.
- No release key on GitHub, in CI or in any Echo backup. Every agent writes to GitHub as `bzumik1`, so a repository secret would protect nothing against an agent session.
- The key is used only for `sign-fit.sh`. Its decrypted copy lives only in memory while `mkimage` signs (section 3.2).
- Handling of this key over its lifetime (custody, backups, loss, suspected compromise, replacement) appears only as a [proposal](fit-key-lifecycle.md). It adopts no policy, and release evidence item [6](release-readiness.md#6-fit-required-conf-and-private-key-handling) stays open.

## 5. Deployment is out of scope

This page and PR #24 deliver a build, a signing tool and offline tests. They do not deliver, and must not be read as, a way to install anything on an Echo.

**`echo1` is excluded.**
- It has no USB, so nothing gets it out if both slots fail to load.
- A wrong key, a missing signature or a failed write has no way back.
- No path without USB is proven for its firmware 8349, and no write is approved.
- The OpenDot U-Boot, development or production, does not start TECHO5, so putting either in `uboot_*` also removes the TECHO5 way back that `CLAUDE.md` requires.

Nothing here applies to `echo1`.

**Never write `u-boot*.bin` directly.** `u-boot.bin` and `u-boot-signed.bin` are payloads. BL2 loads `uboot_a`/`uboot_b` only as the FIT container that `pack-uboot-fit.sh` builds around a payload ([section 3.5](mainline-uboot.md#35-the-bl2-fit-container)). Writing a payload into `uboot_a`, `uboot_b` or any other volume is wrong on every unit. A U-Boot write of any kind is one of the very risky steps of `CLAUDE.md`.

**When a slot fails E9** (an invalid, unsigned or foreign FIT). The same-boot fallback of section 1 needs a valid record and a `BOOTABLE` other slot whose FIT passes E9; otherwise U-Boot stops at its prompt. The proposed recovery requires a RAM boot over USB. With the bench wiring disconnected there is no demonstrated remote recovery from that prompt.

**When a `system_*` is broken.** E9 passes, Linux starts, and the failure appears only in Linux. Recovery then rests on Design A's failure counting over later boots (section 1), not on the FIT check. A valid signed FIT does not show that its rootfs works.

**Key loss, compromise and rotation are unsolved.**
- U-Boot here carries exactly one key (`gate_signed`) and has no revocation.
- Replacing that key by itself would invalidate the FITs in both slots at once, so it is not a procedure.
- A lost key means no new image can be signed.
- A compromised key stays trusted until a way to change U-Boot's key safely exists.
- That needs a reviewed design (for example a transitional U-Boot holding both keys with `required-mode = "any"`) under the roadmap item "Updating U-Boot itself safely" (#21).

**Open before any deployment, on any unit.** Each of these needs its own evidence and review, and Jakub's approval where `CLAUDE.md` asks for it:
- compatibility with firmware 8349 and its BL2, and behaviour after power cuts and other interruptions at every step, unverified;
- protecting the running slot and the slot the record names as active: neither may be written;
- verified FIT and `system_*` pairs: each signed FIT matches the rootfs of its slot (`sign-fit.sh` checks the pair as files before signing, not what is written to the slot);
- the record invariant W1 ([section 5.3](mainline-uboot.md#53-the-slot-record-in-cache)), readback of every write, then trial and commit;
- the production control DTB as built, with the fingerprint of the real release key;
- the final 15-configuration FIT, built by CI from merged sources and signed with the release key (section 6.1 tests real payloads with a throwaway key only); E9 checks only its `default`;
- both slots booting under the signed U-Boot, and the recovery path proven.

## 6. Verified, and not

[Section 6.3](#63-what-counts-as-a-sandbox-result) says what the tests below accept as a result of a sandbox run.

`tools/test-fit-signatures.sh OUT_DIR KEY_DIR KEY_NAME` runs after a build with a throwaway key (CI: `bootloader.yml`). It makes a FIT with #9's layout (`kernel-1`, `fdt-1`, SHA-256 hashes, default `cannoli-pvt-aluminum`, three configurations), signs it with `sign-fit.sh`, and derives the bad cases from it:

| Case | Host: `fit_check_sign` against `u-boot-signed.dtb` | Sandbox: `od_fit_select()` | Sandbox: `bootm start` |
|---|---|---|---|
| signed with the build's key | accept | 0 | accept |
| unsigned | reject | `-EPERM` | reject |
| signed with a foreign key of the same name | reject | `-EPERM` | reject |
| signed with a foreign key of another name | reject | `-EPERM` | reject |
| kernel data changed, hash left | reject | `-EBADMSG` | reject |
| kernel data changed, hash recomputed | reject | `-EPERM` | reject |
| kernel `load` address changed | reject | `-EPERM` | reject |
| default configuration's signature removed | reject | `-EPERM` | reject |
| `default` moved to a configuration without signature | reject | `-EPERM` | reject |
| signed with the build's key, but the FDT image is not a DTB | accept | `-ENOEXEC` | reject |

and with the development DTBs: unsigned and signed accepted, changed data rejected. In the last row of the table the signature is right and checked (the host tool looks at nothing else); E9 refuses the header of the DTB, and `bootm` refuses to load it. It also checks that signing is reproducible, adds only the signature nodes, signs every configuration, refuses an already signed FIT and never overwrites its output.

It checks the configuration gate:
- this build's `.config` and `u-boot-nodtb.bin` pass it, and that code is the code of `u-boot-signed.bin`;
- it refuses copies of the real `.config` with `FIT_SIGNATURE`, `RSA` or `RSA_VERIFY` set to "is not set", or with the line missing;
- it refuses a `u-boot-nodtb.bin` with either required string blanked out.

It checks the build outputs too:
- `production/SHA256SUMS` verifies;
- `production/KEY` names the key and its fingerprint;
- the development outputs hold nothing signed;
- `build-bootloader.sh` refuses a key with no, a wrong, an upper-case or a short expected fingerprint before it builds anything, and removes stale signed outputs from a reused `OUT_DIR` even then.

CI then rebuilds without a key into the same `OUT_DIR` and requires that no `production/` and no signed file remain, and that `SHA256SUMS` is unchanged.

`tools/test-cannoli-fit.sh OUT_DIR KEY_DIR KEY_NAME [BOUND_DIR]` runs after it on the same `OUT_DIR` (CI: `bootloader.yml`). It tests `sign-fit.sh` and the production profile with a synthetic kernel, DTB and system, so it needs no CI artifact. 233 cases, and 6 more with `BOUND_DIR`:
- **The limit**, the same number in `sign-fit.sh`, `check-cannoli-fit.sh` and `post-image.sh`. FIT sizes of this layout move in steps of 4 B:

  | Input | Signed | Result |
  |---|---|---|
  | 12,680,592 B | 12,697,598 B | accepted, the largest |
  | 12,680,596 B, valid by itself | 12,697,602 B | refused, only because of the signatures |
  | 12,697,600 B, valid by itself | 12,714,606 B | refused, the same |
  | 12,697,604 B | - | refused before signing |
  | without the profile | exactly 12,697,600 B | accepted |
  | without the profile | 12,697,601 B | refused |

- **The output:** every kind of existing OUT, one that appears while the script signs, and failures of `mkimage`, the copy, `sync` and `ln`, and the signals. After each refusal the input, the existing output and the directory listing must be unchanged and no temporary file left.
- **The profile:** names, count, default, references, payloads, addresses, hashes, extra nodes and properties, wrong targets, and the arguments.
- **The system binding:** the refusals of section 3.1.1 before signing, with the key not read and nothing written, among them `stock-loader`, `unbound`, no manifest, a damaged manifest, a swapped or changed system, and archives made to hide a second manifest.
- **Package against boot:** the differences of section 3.1.
- **Real builds, only with `BOUND_DIR`** (not in CI): the `uboot` and the `stock-loader` build of `b446564c`'s tree, made on the home server on 2026-12-19, in the local cache of section 6.1. The `uboot` kernel is signed with its own system and E9 accepts the result; the `stock-loader` kernel, and the `uboot` kernel with one byte of its system changed, are refused.
- **The input cache** of section 6.1: what `verify` and `fetch` refuse, on a small manifest of its own.

As a check of the test itself, nine deliberately broken copies of the scripts were run through it on 2026-12-19: no size check after signing, the limit one byte too low, `cp` instead of `ln`, the old signal handling, no profile check after signing, no comparison of the copy, and no check of the default, of the kernel reference and of the payloads. It failed on every one. So it did on four broken copies of the binding check: the binding checked only after signing, `stock-loader` accepted, a second archive ignored, and the digest not compared.

`tools/test-sign-key.sh OUT_DIR` (CI too) tests section 3.2 with keys it makes itself, and needs only the host tools of the build. It requires that an encrypted key signs and gives the bytes of `mkimage -k` with a key file; that a wrong passphrase, another certificate, RSA-2048, a failing or killed `mkimage` and each missing condition of section 3.2 are refused; and it sends SIGKILL to the script, the helper or its child after the decryption, before `mkimage` signs and after it signed. Each time it looks at who holds the key, the arguments, the environments and the core limits before the kill, and afterwards for processes, descriptors, files and output that are left. Once `mkimage` leaves a child of its own running; the key must be gone all the same. Missing conditions are simulated inside Python. It does not test swap, and it provokes no core dump.

- **Host** uses `fit_check_sign` built from the pinned U-Boot `v2026.10`, the same `image-fit-sig.c` and RSA code as the target, compiled for the host, against the production build's real control DTB.
- **Sandbox** builds U-Boot `v2026.10` `sandbox_defconfig` with the board's own `fit_boot.c` and `opendot_fit.c`, the arm64 `booti_setup()`, 1.5 GiB of RAM so that the real addresses exist, and a small test command in place of `od_load_slot()`. The sandbox control DTB gets the same key node (checked property by property against `u-boot-signed.dtb`). For the accepted FIT, the test also requires `sha256,rsa4096:<name>+` in the output of `od_fit_select()` and of `bootm`.
- **From the selection to the handoff** the sandbox runs `od_fit_select`, then the first command of the real `OD_BOOTCMD`, through the real `bootm` up to the point where U-Boot would jump. No kernel runs, and `opendot_boot` must report exactly that. Two configurations with different kernels and DTBs show which one was loaded. The cases:
  - production and development, `conf-b` as `default`, ramdisk, gzip, a full 53-LEB volume, a hostile environment, `conf-a#conf-b` as `default`;
  - refused in E9: a volume one byte too long, a cut FIT, external data (by offset, at a fixed position, or of an unused image), every wrong address, size, type, compression or header above, unhashed images, bad names;
  - verified and then stopped: `default`, an address or the kernel data changed in RAM after E9, and each compared field of `bootm`'s state changed before the confirmation.
- **Packages.** The build needs only `bootloader/u-boot/Containerfile`, which has `openssl` since this work. The sandbox part of the test needs more than that Containerfile has: `swig`, `python3-dev`, `python3-setuptools`, `uuid-dev`, `libgnutls28-dev` (and `efitools` for `sandbox_defconfig`'s EFI capsule key, and `pkg-config`). CI installs them in `bootloader.yml`; the local runs used a scratch container with them added.
- **Local runs** (2026-12-18 and 19, Mac, Colima `aarch64` container, Ubuntu 24.04, native GCC 13.3, the same throwaway key each time):
  - the full `build-bootloader.sh` passed every gate;
  - every test case passed: 39 of 39 at `6d5bc0a`, and 48 of 48 with the configuration gate (2026-12-19);
  - a rebuild without a key into the same `OUT_DIR` left no `production/` and no signed file, and gave the same `SHA256SUMS`;
  - repeated clean builds gave byte-identical `u-boot.bin` (`ca32e53b…`) and `u-boot-signed.bin` (`3595e65d…`).
- **CI** (`ubuntu-24.04`, x86-64, cross GCC, a new throwaway key per run) passed with 39 of 39 at `6d5bc0a` and `b8fae1e`. Its `u-boot.bin` is byte-identical to the local one (`ca32e53b…`). Its `u-boot-signed.bin` differs, as expected, because the key differs. Local and CI production builds with one and the same key have not been compared, so cross-environment reproducibility of `u-boot-signed.bin` is not shown. Within one environment it is.
- **This change** (2026-12-19, home server, x86-64 container, one CPU, a new throwaway key): `build-bootloader.sh` passed every gate, the host test of `opendot_fit.c` 320 of 320, `test-fit-signatures.sh` 102 of 102. The figures above are of the code before it, so `u-boot.bin` is no longer `ca32e53b…`. CI has not run on it.
- **The identity** ([section 1.2](#12-the-identity-of-the-fit-that-boots); 2026-12-19, same machine and container, a new throwaway key): `build-bootloader.sh` passed every gate, `test-fit-signatures.sh` 103 of 103, `test-load-slot.sh` 181 of 181 ([section 6.2](#62-od_load_slot-on-modelled-nand)). CI has not run on it.
- **All of it together** (2026-12-19, same machine, a new throwaway key): the merged loader, one build, every test of section 6.4; results [there](#64-all-of-it-offline). `u-boot.bin` is 358,032 B, `9132df432559e3fcd729679d109ad6d10a1e68f3d94de85d26b937d84d228aa7`. CI has not run on it.
- **`od_load_slot()`** with its UBI reads runs in the sandbox on modelled NAND ([section 6.2](#62-od_load_slot-on-modelled-nand)).
- **Not verified:** `od_load_slot()` on the real NAND driver; the confirmation on the target, where a failed fixup must end in a reset; the MT8519 build on hardware (a signed `u-boot-signed.bin` has not run on any Echo); the time RSA-4096 takes on the Cortex-A53 at that stage of boot (expected milliseconds, against the 15 s watchdog); Design A's same-boot fallback triggered by a signature failure (the code path is the existing load failure path, verified on the bench unit in Phase 5a, T5a and T5b, with a FIT that failed its hash, but not with a signature failure); a real Linux FIT signed with the release key, or booted at all (section 6.1 checks real 15-configuration FITs offline; `test-fit-signatures.sh` itself uses a 1 MiB stand-in kernel). The configuration gate reads `.config` and the linked strings; it does not run the target code.

**Limits.**
- BL2 checks nothing OpenDot controls ([Q2b](mainline-uboot.md#8-open-questions)), so there is no chain of trust below U-Boot: anyone with root on Linux can write `uboot_a`. Signatures protect the update path from unsigned, damaged or foreign images, not a device someone already controls.
- At a U-Boot prompt (MANUAL mode, or the UART) `setenv verify n` turns off the check of a `bootm` typed by hand, and `md`/`mw` reach memory. E9 stays on and `opendot_boot` turns `verify` back on, but someone with UART access does not need it.
- No anti-rollback: an older image signed with the same key still boots.

### 6.1 The real Linux FIT with 15 configurations

This is a historical test, outside the production path: its kernels carry no system manifest. They are signed in general mode with a throwaway key, and the test shows that `sign-fit.sh --profile cannoli-612` refuses each of them with the system of its own CI run (section 3.1.1).

`tools/test-linux-fit-signatures.sh OUT_DIR KEY_DIR KEY_NAME INPUTS_DIR` runs after `test-fit-signatures.sh` on the same `OUT_DIR` with the same throwaway key. It uses the production control DTB (`production/u-boot-signed.dtb`), the host tools and the sandbox of that run, and the Linux kernels and DTBs that CI built.

**Inputs.** The artifact `opendot-cannoli` (no longer produced) of three `image.yml` runs and the packaging of #9. `tools/linux-fit-inputs.txt` pins the SHA-256 of each artifact's zip and of every file the test uses. `tools/linux-fit-inputs.sh verify` checks them before anything else runs, and the test stops on any difference.

| Directory | Run | Built from | File | SHA-256 |
|---|---|---|---|---|
| `pr9/` | 50259665153 | #9 `b5a6c70` merged into `844b6e4` | `cannoli-612-Image` | `10f9066864381209878b6219d2a71f1501682a7b74e0e1f22d79def2c5e48326` |
| | | | `mt8519-amazon-cannoli-ro.dtb` | `60bde479ff52892aa3c961eb74e905e9e89a875f3100da975e224c84e68002e3` |
| | | | `cannoli-612-unsigned.itb` | `e6850cc5e65b84e55ce301de68a5aa3cea2db92d053eaaf66fb8f6cd60fece28` |
| `pr14/` | 50306517235 | #14 `1d9ab18` merged into `33b930a` | `cannoli-612-Image` | `2eb566c14f820da5af808a0933bfbb0f6b77d88f6cd23300cb90b040ee8ea9fb` |
| | | | `mt8519-amazon-cannoli-ro.dtb` | `5a002bbf92e34a160133742876f8a14d1cfd68d793c63ad0e77f6d76b914a3d1` |
| `pr22/` | 50412696503 | #22 `8810a57` merged into `a4838b5` | `cannoli-612-Image` | `9e5c6cf3a06b5dcc62f0482c169a2570f2e5850997d562665779661b91c402d0` |
| | | | `mt8519-amazon-cannoli-ro.dtb` | `5a002bbf92e34a160133742876f8a14d1cfd68d793c63ad0e77f6d76b914a3d1` |

```
tools/linux-fit-inputs.sh fetch INPUTS_DIR
tools/linux-fit-inputs.sh verify INPUTS_DIR
PYTHON=venv/bin/python tools/test-linux-fit-signatures.sh OUT_DIR KEY_DIR opendot-test INPUTS_DIR
```

- `fetch` is historical: it needs `gh`, the network and the artifacts, which GitHub kept for 14 days, and CI uploads no such artifacts any more. Without a saved copy of the inputs, use the files of a clean local build of the reviewed commit. It refuses a directory inside the repository or one that exists, checks every digest, and leaves a read-only directory with the original zips, the files, `PROVENANCE` (run, commit, branch, dates, digest), `MANIFEST` and `SHA256SUMS`.
- `verify` and the test need no network, no `gh` and no git history. After the artifacts expire the test therefore repeats from a saved `INPUTS_DIR`, and only from one: without it, new runs and new pins are needed.
- The saved copy is on the home server in `~/.local/share/opendot-fit-inputs/linux/`, private, not in the repository and not backed up elsewhere. Next to it are the two builds for `BOUND_DIR` (`bound/`), the pinned U-Boot sources, the test container image and `pylibfdt`; `replay.sh REPO WORK [CPU]` there repeats the build and all three tests with `--network none`, on one CPU, with a new throwaway key. It holds public inputs only, no keys.
- `PYTHON` needs `pylibfdt` (used: 1.7.2.post2) for #9's checker.
- CI does not run this test, because it must not depend on artifacts that expire. CI lints it, and covers `verify`, the refusals of `fetch`, the profile and the limit through `test-cannoli-fit.sh`. The download itself is not covered by CI.

The packaging (`build-fit.sh`, `cannoli-612.its`, `check_boot_a.py` and its tests) is #9 at `b5a6c709caf2dcee6bd4cb65a33048623afe14a3`, because #9 is not merged.

**What is real, composed or synthetic.**
- **Real:** the FIT that #9's CI built, signed as it is.
- **Composed by the test from real parts:** the main FIT, the payload of #22 (#14's A/B code plus #22) in the packaging of #9, with the timestamp of #9's CI FIT. No CI run has built this combination.
- **Synthetic:** the throwaway keys; the edits that make the bad cases; and the two FITs padded with zeros to test the size limit, named `synthetic-*`.
- No production value is made up: there is no release key, so none is used or imitated.

**Checked for each of the 15 configurations, one by one:**

| Case | Host: `fit_check_sign -c` | Sandbox |
|---|---|---|
| references `kernel-1` and `fdt-1`; one `signature-1` with the right algorithm, key name and images | yes | |
| signed main FIT | accept, key checked | `bootm start ADDR#conf` accepts, key checked; as `default`: `opendot_boot` hands it to `bootm` by name and `bootm` loads it |
| signed CI FIT of #9 | accept, key checked | `od_fit_select()` 0 (its own default only) |
| unsigned | reject (development DTB: accept) | `bootm` rejects |
| foreign key of the same name | reject | `bootm` rejects |
| real kernel of #14 instead of #22's, hash left | reject | `bootm` rejects |
| the same, hash recomputed | reject | `bootm` rejects |
| real DTB of #9, hash recomputed | reject | `bootm` rejects |
| its own signature removed | reject, the other 14 accept | as `default`: `-EPERM`, `bootm` rejects |
| the signature of another configuration | reject | |

Three controls show that the edits themselves are not the cause: the same DTB or the same signature written back by the same edit is still accepted, and the recomputed FITs pass the development DTB.

**Also checked:**
- **Origin:** packing #9's payload again with `mkimage` 2026.10 gives #9's CI FIT byte for byte. `dumpimage` takes #22's `Image` and DTB out of the signed FIT unchanged. #9's `check_boot_a.py` accepts both unsigned FITs, and its tests pass. The checker does not accept signed FITs.
- **Default:** it is `cannoli-pvt-aluminum`, and `bootm` without a name uses it. A missing default, or one that names no configuration, is rejected (`-ENOENT`).
- **Reproducibility:** packing and signing twice gives identical bytes, and signing adds only the 15 signature nodes.

**Limits measured:**

| | Size | Limit | Spare |
|---|---|---|---|
| signed main FIT, `boot_a` limit of #9 | 11,361,294 B | 12,697,600 B | 1,336,306 B |
| signed main FIT, `OD_BOOT_MAX` | 11,361,294 B | 13,676,544 B | 2,315,250 B |
| unpacked kernel (`image_size`) | 11,730,944 B | 47,972,352 B | 36,241,408 B |
| DTB | 24,009 B | 8,388,608 B | 8,364,599 B |

**Findings.**
- Signing adds 17,006 B, and `build-fit.sh` checks the size before signing, so a FIT just under the limit passes the build and would exceed it once signed: the synthetic FIT of exactly 12,697,600 B would become 12,714,606 B. `sign-fit.sh` now refuses it and writes nothing (section 3). Today's FITs are far from the limit.
- `default` is not covered by the signature. Moving it to another validly signed configuration before E9 is accepted; after E9 it stops the boot ([section 1.1](#11-one-configuration-from-e9-to-bootm)). It is harmless while all 15 name the same kernel and DTB; it would matter if they ever differ. `sign-fit.sh --profile` checks the default of the file it writes; nothing compares it with a fixed name at boot (section 3.1).

**Local runs** (2026-12-19, home server, x86-64 container, throwaway keys). Before E9 and `bootm` shared one selection, `u-boot.bin` again `ca32e53b…`:
- before the production profile, on two cores: `test-fit-signatures.sh` 48 of 48, this test 246 of 246. With DTBs that carry no key 168 of the 246 failed, and swapped inputs were refused;
- with it, from the saved inputs, on one CPU and with `--network none`: this test 250 of 250, `test-cannoli-fit.sh` 151 of 151;
- with the system binding, the same way: this test 253 of 253, `test-cannoli-fit.sh` 232 of 232 with `BOUND_DIR`.

With one selection, but without the profile: the script runs `od_fit_select()` and `opendot_boot`. At `39edda2` it ran on the real inputs (one CPU, a new throwaway key): 246 of 246. Before that a copy with other pins ran on stand-in kernels and DTBs (random data behind a valid `Image` header) in #9's real packaging: 246 of 246. That tests the script and the 15 names, not the real kernels.

**Not shown:** anything on hardware; that BL2 8349 or the stock U-Boot accepts such a FIT; that the kernel boots (the sandbox stops before it); that `system_*` on a device matches the FIT; the exact kernel that will come from merging #9 and #22.

### 6.2 `od_load_slot()` on modelled NAND

`tools/test-load-slot.sh OUT_DIR KEY_DIR KEY_NAME` runs after a build, with the same throwaway key (CI: `bootloader.yml`). It answers whether the loader takes a valid FIT from a dynamic volume, where `used_bytes` is the capacity and not the FIT's length, and what it does with damaged volumes.

**What runs.** A U-Boot sandbox linked with the board's unchanged `cannoli.c`, `opendot_ab.c`, `opendot_fit.c` and `fit_boot.c`, and the UBI of the pinned U-Boot (both compared with the bootloader build). `od_ubi_attach()`, `od_load_slot()` and `board_late_init()` are the real ones; the test holds no copy of their logic.

**What is modelled** (`bootloader/u-boot/tests/sandbox/opendot_load_slot_test.c`):
- The NAND chip: 512 MiB in RAM, 256 KiB blocks, 4 KiB pages. The partitions come from the board's own DTS, read-only, through `add_mtd_partitions_of()`.
- The contents: the pinned UBI itself formats the chip with the 17 volumes of the bench unit, `boot_a` and `boot_b` of 53 LEBs, and 2,048-byte sub-pages as Linux had. Then the chip is made read-only with no sub-pages, as `mtk-snand` is, and the loader attaches it again: 2027 blocks, all reserved, read-only mode.
- The faults: errors by flash page, returned as the MTD read callback may return them. The driver always reports an error with a short read, so "a short read called a success" is a fault the real driver does not have.
- `NONRST_REG2`, the exception level (EL1) and the telemetry. `CONFIG_IO_TRACE` is off, because it would lead `readl()` past the modelled register.

Every check also requires no write or erase after the attach, and no byte changed in the 64 KiB before and after the load window.

| Case | dynamic, `used_bytes` = capacity | static, `used_bytes` = length |
|---|---|---|
| valid FIT | 0 | 0 |
| never written | `-ENOEXEC` | `-ENODATA`, nothing read |
| update interrupted (`upd_marker`) | `-EBADF`, nothing loaded | `-ENODATA`, nothing read |
| flipped kernel byte | `-EBADMSG` | `-EBADMSG` |
| lost VID header | refused | refused |
| lasting EIO in the first, a middle or the last LEB | `-EIO` | `-EIO` |
| uncorrectable ECC error | `-EBADMSG` | `-EBADMSG` |
| short read with an error | `-EIO` | `-EIO` |
| short read called a success | `-EBADMSG`, from the FIT hash | `-EBADMSG` |
| corrected bitflips | 0 | 0 |
| FIT cut at a LEB boundary, or without the last 4 B of its content | refused | refused |
| FIT without the last 4 B of `mkimage`'s zero padding | 0 | refused |
| FIT of exactly 13,676,544 B in 53 LEBs | 0 | 0 |
| 54 LEBs | `-EFBIG`, nothing read | 0 with 13,676,544 B used, `-EFBIG` with 1 B more |

Also: an EIO that ends within UBI's four attempts loads; a missing volume, an unsigned FIT and a foreign key are refused. `board_late_init()` then runs with boot records for A and B, trials, and corrupt, unreadable, half-updated and oversized slots. The test checks the slot, the reason, the `OD_STATE` written, `bootargs`, the configuration `bootm` loads and `/chosen`.

The sandbox also supplies a stale trial request for a slot excluded by the current record in each direction. Both FITs are valid. The committed slot must win with reason `normal`. Without a valid record a request for B must leave A selected with reason `no-record`. For an unconfirmed trial the test supplies the trial-in-progress register and the original committed record. It checks the return to that record's slot in both directions. These inputs model the state after a reset without causing one.

**The identity ([section 1.2](#12-the-identity-of-the-fit-that-boots)).** The test saves the DTB `bootm` would hand to Linux and compares `opendot,fit-sha256` with `sha256sum` of the FIT file on the host. The DTB is read from `fdtaddr` after `bootm`, because `bootm` may move it and fix up only the moved copy. It also requires that the property occurs once, that the file is `fdt_totalsize` long, and that the value is not the hash of the padded volume. Cases:
- every boot of the `board_late_init()` part, so both slots, trials and every fallback;
- one system image in `system_a` and `system_b`, with FITs that differ everywhere, only in the kernel, or only in the DTB: four FITs, four identities;
- a FIT of exactly 13,676,544 B, with no padding;
- a DTB that brings a value of 32 or of 40 bytes: replaced;
- a FIT with external data: refused in E9, and the other slot boots with its own identity;
- boot A, boot B, a manual `bootm`, boot B again in one session: A, B, nothing, B;
- a manual `bootm` and a RAM boot of a DTB that brings a value, and a RAM boot after a slot boot that returned: no property;
- the write fails (injected into libfdt): no handoff to Linux.

`OPENDOT_RUNNING_SYSTEM` adds the reader's side. It names a build of `bootloader/u-boot/tests/running_system.rs` against the `bootctl` crate (as an example of the crate: `cargo build --example running_system`). The test writes the saved `/chosen` out as the files Linux would show, adds a boot id and a stage 1 file, and `RunningSystem::read_from()` must return the slot, the reason, the host's SHA-256 and the system identity, or refuse a manual `bootm` with `NoFitIdentity`. The Bootloader workflow builds this reader with the workspace lockfile and requires a non-trial handoff with reason `trial-failed` for both A and B. Local runs without the reader report the omission.

**Result for the NAND reads: the loader is right, and nothing in it changed.** 53 × 258,048 = 13,676,544 = `OD_BOOT_MAX`, so the capacity of a dynamic 53-LEB volume passes the size check exactly at the limit. A dynamic volume of 54 LEBs is refused whatever FIT it holds; that geometry is not supported, and the limit stays.

The last-padding row is no hole: those bytes are in the FIT's `totalsize`, but hold no node, hash or signature.

**Real and substitute data.** The cases above use substitute FITs: a generated kernel behind a valid `Image` header and a two-property DTB. Optional inputs add real ones, each on both slots, with the SHA-256 of the whole loaded window compared with the file padded by `0xFF` on the host:
- `OPENDOT_LINUX_FIT`: a real Linux FIT signed with the test key, such as `linux-fit-test/signed.itb` of section 6.1.
- `OPENDOT_DEPLOYED_FIT`: the development FIT of #22 deployed on the bench, 5,697,536 B, SHA-256 `0279cfc3b1eeff623a1448629381beaddf92ee042163285d3184cc3ec9799e0f`, checked before use. It is unsigned, so it runs with the development DTB. It is not the 15-configuration FIT of section 6.1, and one says nothing about the other. Without it the test prints `UNVERIFIED`.
- `OPENDOT_TRIO_INPUTS`: the local input cache of section 6.1. It adds the trio below.
- `OPENDOT_OTHER_SYSTEM`: an older real SquashFS, SHA-256 `cfdd9b6941cebc821b274220ad91c9768637ddcd527f1df488c490081894a1f5`, checked before use, which signing a trio must refuse.
- `OPENDOT_IMAGE_TRIO`: the directory with the trio of the image built from `f9d9bca`, below. It needs `OPENDOT_TRIO_INPUTS` too, for #9's packaging.

**A real kernel, DTB and system through the production profile.** The trio is the `uboot` build that section 6 uses as `BOUND_DIR`; the test pins all three files:

| File | Size | SHA-256 |
|---|---|---|
| `cannoli-612-Image` | 11,317,256 B | `e2c291cae9361b2ac9f47445f23a9dfb5a153d7fd070fbbcb6be15eb89805949` |
| `mt8519-amazon-cannoli-ro.dtb` | 24,009 B | `5a002bbf92e34a160133742876f8a14d1cfd68d793c63ad0e77f6d76b914a3d1` |
| `system-cannoli-base.sqfs` | 6,520,832 B | `6adb260b0ac1b0bdb5c1466f79610e70880a06f979455991e33e5dda75947290` |

`OPENDOT_IMAGE_TRIO` runs the same cases on a second trio, pinned as well. It comes from an incremental Buildroot build of the image commit `f9d9bca4aa5f37207108c46d0ae07403f552bb93`; its DTB is the one above. Nobody has booted its kernel yet.

| File | Size | SHA-256 |
|---|---|---|
| `cannoli-612-Image` | 11,251,720 B | `fc4a038fa9add6c7b65996720cf3707c22b10a2622694313cf8b72293052e0ba` |
| `mt8519-amazon-cannoli-ro.dtb` | 24,009 B | `5a002bbf92e34a160133742876f8a14d1cfd68d793c63ad0e77f6d76b914a3d1` |
| `system-cannoli-base.sqfs` | 6,606,848 B | `ea0dd9a8afd3a9c29267d5b2ec12666eccf7767fd1f08252187ac3d2d7d505bb` |

1. #9's `build-fit.sh` packs the kernel and the DTB, and `sign-fit.sh --profile cannoli-612 --image --dtb --system` signs. It must refuse the system with one bit changed, the system of another build and the `stock-loader` kernel, and write nothing.
2. The signed FIT goes into `boot_a`, then into `boot_b`, 53 dynamic LEBs each, and its system into the same slot. `od_load_slot()` must take it.
3. `board_late_init()` and `opendot_boot` then run up to the jump. The loaded window must be the file padded with `0xFF`, and the kernel at `0x40200000` the `Image`, both by SHA-256.
4. With the FIT in both slots and one of them damaged, the other one boots, with the reason `fallback`.
5. Unsigned, the same FIT is refused by the production DTB.

**For the test of `bootctl`.** For each trio the test leaves `load-slot-test/trio/NAME/handoff/`: the signed FIT, the DTB `bootm` would hand to Linux from each slot (`boot_a.dtb`, `boot_b.dtb`, cut to their `totalsize`), and `handoff.txt` with the length and SHA-256 of the FIT, the system, the kernel and the DTBs. `opendot,fit-sha256` in both DTBs must be the hash of that FIT, and with `OPENDOT_RUNNING_SYSTEM` the reader gets the trio's real system as the stage 1 identity. No key is in there. The FIT is signed with the throwaway key, so no production loader takes it, and the DTBs carry the sandbox's values where U-Boot asks the hardware (memory, exception level, `CNTFRQ_EL0`).

**The system is checked when signing, not when booting.** The same run puts a wrong system next to the right FIT and requires that U-Boot boots all the same and reads exactly as much flash as with the right one: U-Boot never reads `system_X`. The refusal belongs to stage 1 in the kernel (section 3.1.1), which this test does not run.

**The loader's limit is above the package's.** `sign-fit.sh` signs nothing over 12,697,600 B, while the loader takes up to 13,676,544 B. The FIT of exactly 13,676,544 B is therefore signed by `mkimage` directly, and the test also requires `sign-fit.sh` to refuse it.

**Limits of the model.** It has no `mtk-snand`, no ECC engine, no bad blocks, no NAND timing and no real registers; the caches, the 15 s watchdog and the speed of the Cortex-A53 are not there either. It stops where U-Boot would jump, so no kernel, no stage 1 and no system starts.

**Action and Mute diagnostic image, 21 December 2026.** A separate offline run rebuilt the sandbox with the board code at `e4e1400`. The kernel and DTB match the [RAM diagnostic inputs](audio.md#offline-replay-with-the-mute-diagnostic-kernel). The kernel manifest matched SquashFS SHA-256 `9fea62eded5f366f6bebe09b13c93e36a4840e6d8714597287616cecc5b21582`. A temporary RSA-4096 key with `required = "conf"` produced a signed FIT of 11,427,122 bytes, leaving 1,270,478 bytes under the packaging limit. Signing again with the same inputs, key and timestamp reproduced the file.

Two passes covered 20 handoffs in total. Both directions passed normal selection, trial, return after an unconfirmed trial, recovery from a corrupt trial and fallback from a corrupt committed slot. Each handoff checked the kernel digest, FIT identity, slot, reason, trial flag and register. Both slots rejected unsigned inputs. The sandbox stopped before Linux execution. Hardware telemetry was simulated and no physical reset or release signing occurred.

**Local run** (2026-12-19, home server, x86-64 container, one CPU, a throwaway key), loader of `39edda2`: 101 of 101, with the signed #22 FIT of section 6.1 (11,361,294 B, `5e6d73be9d23f5f808ce826a11e6938c35630812ef3de32fd7ec5a7223f36a0c`). The deployed FIT was not at hand in that run.

**Local run with the identity** (same day and machine, a new throwaway key): 181 of 181, none skipped, with the deployed #22 FIT, the 15-configuration #22 FIT signed anew (11,361,294 B) and the reader built from `bootctl` at `660c9fb`. Both real FITs booted from both slots, and the reader returned the host's SHA-256 each time, `0279cfc3…` for the deployed one. The system image and the stage 1 file are stand-ins of the test.

**Check of the test itself** (same day, the same commands on deliberately broken copies of the loader, the 93 runs without the real FIT):
- `>=` instead of `>` at `OD_BOOT_MAX`: 56 runs change; every dynamic 53-LEB volume is refused.
- No limit at all: 3 runs change, all with a volume over the limit; the loader writes past the window.
- The result of `ubi_leb_read()` ignored: 13 runs change, all on dynamic volumes. On a static volume UBI checks every LEB when it is opened, so a read error there never reaches the loop.

**Not shown:** the real `mtk-snand` driver, its timing and its ECC; bad blocks; a kernel that runs.

### 6.3 What counts as a sandbox result

A refusal is the easy result to fake: a sandbox that crashes, hangs or prints nothing also does not boot. `bootm start` copies the DTB to `0x46000000`, and until the sandbox had RAM there, that copy ended in SIGABRT right after the verification; the tests took the verdict from the output and ignored the exit status. `tools/sandbox-run.sh` now runs the sandbox for all four tests and gives a result only when:
- the sandbox ended by itself, within the time limit, with the exit status that belongs to the result (0, or 1 for a negative errno);
- the result was printed exactly once, also when it is a refusal;
- an accepted `bootm` really placed the DTB at `0x46000000`.

Anything else becomes `unfinished(exit N, result '...')`, which matches no expected value. `test-load-slot.sh` also requires the last command of a boot path to be reached, and one line each of the flash counters and the guard areas.

`test-sandbox-run.sh` (CI too) checks this on a stand-in for the sandbox, so it needs no build. The three tests that judge `bootm` (`test-fit-signatures.sh`, `test-linux-fit-signatures.sh` and `test-load-slot.sh`) first make their real sandbox crash on purpose (a read outside its RAM, exit 134), hang, print nothing, print twice and accept without a DTB, and require each to be no result.

Only in the sandbox: 1.5 GiB of RAM, so that the real addresses exist, and `CONFIG_WDT_ALARM_SANDBOX` off, because its 5 s alarm kills a slow run on a busy machine. The limit from outside stays (120 s, 300 s for `test-load-slot.sh`). The target's configuration and its 15 s watchdog are unchanged.

Core dumps of the sandbox are off, with a limit of 1 and not 0, for the reason in section 3.2. Where the hard limit is already 0 it stays 0; then a `core_pattern` with a pipe can still receive one. `replay-fit-offline.sh` starts its container with `--ulimit core=1`.

### 6.4 All of it offline

```
OPENDOT_DEPLOYED_FIT=/path/boot.itb OPENDOT_OTHER_SYSTEM=/path/other.sqfs OPENDOT_IMAGE_TRIO=/path/f9d9bca OPENDOT_RUNNING_SYSTEM=/path/running_system tools/replay-fit-offline.sh CACHE WORK [CPU]
```

It clones the commit that is checked out, builds U-Boot from the sources in the cache and runs `test-sandbox-run.sh`, `test-fit-signatures.sh`, `test-sign-key.sh`, `test-cannoli-fit.sh` with `BOUND_DIR`, `test-linux-fit-signatures.sh` and `test-load-slot.sh` with all its optional inputs. The container has no network, one CPU and `nice` 19. The throwaway key is made on a tmpfs of the container and goes with it. WORK must be new and outside the repository; the logs are in `WORK/log`. The variables are optional.

**Results** (2026-12-19, home server, x86-64 container, one CPU, no network, a new throwaway key per run):

| Test | `690cab0`, before section 6.3 | `04ece92` |
|---|---|---|
| `test-sandbox-run.sh` | did not exist | 39 of 39 |
| `test-fit-signatures.sh` | 102 of 102 | 115 of 115 |
| `test-sign-key.sh` | not in the run | 143 of 143 |
| `test-cannoli-fit.sh` with `BOUND_DIR` | 211 passed, 22 failed | 239 of 239 |
| `test-linux-fit-signatures.sh` | stopped after 226 passed, 2 failed | 261 of 261 |
| `test-load-slot.sh` | not reached | 246 passed, 1 failed |

The failure at `04ece92` was the test's own: it expected one load of a slot in a case that loads two. `7f03a1a` corrects only that check, and only `test-load-slot.sh` ran again, on the same build with a 15-configuration FIT signed anew: 247 of 247, none skipped. So no single run of the whole script has passed from start to end.

The signed trios, in 53 dynamic LEBs of 258,048 B:

| Trio | Signed FIT | Left to 12,697,600 B (package) | Left to 13,676,544 B (loader) |
|---|---|---|---|
| `uboot` build | 11,361,294 B | 1,336,306 B | 2,315,250 B |
| `f9d9bca` | 11,295,758 B | 1,401,842 B | 2,380,786 B |

Both boot from `boot_a` and from `boot_b` up to the jump, each signer's refusal of a wrong system holds, and the reader returns the FIT's SHA-256 and the system's.

The deployed #22 FIT (`0279cfc3…`), three separate statements:
- development DTB: it boots from both slots in the sandbox, up to the jump, with its own SHA-256 in `/chosen`;
- production DTB: refused in both slots, because it is unsigned, and nothing boots;
- hardware: not measured here.

## 7. Taken from WallView, and what differs

WallView (`docs/ota.md` "Signing and keys", `tools/rauc-keys.sh`, `tools/resign-bundle.sh`, `tools/test-rauc.sh`) signs RAUC bundles. Read for this page, not changed.

Taken over:
- No release key on GitHub or in CI; a passphrase-protected key on the Mac and an offline copy with the passphrase on paper.
- A separate production variant, gated: the release build must hold the release key and nothing else (WallView fails a release build that trusts the development root; here `gate_signed` allows exactly one key and checks it is the given certificate).
- The key tool refuses to overwrite, writes the key 0400, takes `PASS_FILE` or asks.
- Release by signing, on the Mac, the files of a clean local build of the reviewed commit that passed the checks, checked by SHA-256 (WallView signs a CI artifact; OpenDot's CI uploads no binaries). The signature proves who released, not who built.
- The idea of rotating through one release that trusts both keys (not implemented here; section 5).
- Tests that sign with throwaway keys and check refusals as well as acceptance, and a written limit ("no secure boot").

Different on NAND/UBI and U-Boot:
- The trust anchor is the control DTB inside the U-Boot payload in `uboot_a`/`uboot_b`, not a keyring in a signed rootfs. Changing it is a U-Boot write, one of the very risky steps, and no safe way to do it exists yet (section 5).
- U-Boot verifies a raw RSA key, not an X.509 chain: no root and signing hierarchy, no validity dates, no revocation. RSA-4096 instead of WallView's EC P-384, because U-Boot has no software ECDSA verifier.
- The check runs in the bootloader at every boot, before Linux. A failure is a Design A slot load failure, with a same-boot fallback only under the conditions of section 1, not a refused install.
- What is signed is a FIT in a UBI volume (`boot_a`/`boot_b`), read by `ubi_leb_read()` up to `used_bytes`; `od_fit_select()` and `fit_check_format()` work on exactly those bytes. The root filesystem in `system_a`/`system_b` is not covered by the FIT signature; protecting it (dm-verity with a root hash in the signed FIT) is future work.
