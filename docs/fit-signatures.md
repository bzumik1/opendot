# FIT signatures

The optional production payload requires the OpenDot release key's RSA-4096 signature on the selected FIT configuration during normal Design A boot (`required = "conf"`). The development and Phase 3 RAM builds still accept unsigned FITs with valid image hashes. This page covers the build, the signing, the key handling, what stays out of scope and exactly what has been verified. It belongs to the "Updates and trust" part of the roadmap (#21) and builds on the U-Boot port (#6, [mainline-uboot.md](mainline-uboot.md)) and the unsigned FIT (#9).

Status (2026-12-18): implemented and verified offline only (host and sandbox tests). No Echo has run a signed U-Boot or a signed FIT, and no production key exists yet. Nothing here is a procedure for writing anything to an Echo, and `echo1` is out of scope entirely ([section 5](#5-deployment-is-out-of-scope)).

## 1. What is checked, and where

| Step | Development `u-boot.bin` | Production `u-boot-signed.bin` |
|---|---|---|
| Control DTB | no `/signature` node | `/signature/key-<name>`: `required = "conf"`, `algo = "sha256,rsa4096"`, no `required-mode` (so "all") |
| Design A load check, E9 (`od_fit_check()`) | default configuration, a hash on its kernel and fdt (and ramdisk and loadables when present), every hash verified; `fit_config_verify()` finds no key and passes | the same, and `fit_config_verify()` must verify the default configuration's signature with the required key, else the slot fails to load (`-EPERM`) |
| `bootm` (`fit_image_load()`) | hashes | signature of the configuration (as above) and hashes, again |

- `od_fit_check()` calls `fit_config_verify()` on every build. Without a `/signature` node in the control DTB, U-Boot returns 0 (`boot/image-fit-sig.c`, `fit_config_verify_required_keys()`), so the development build behaves as before. Its bytes do change (the new call), so the development `u-boot.bin` of this commit is not the one the bench unit runs since Phase 4b and 6; only its behaviour is unchanged, as the development cases of the tests show.

Which options make the check real, and what checks them:

- Without `CONFIG_FIT_SIGNATURE` the build would **not** fail to link. `include/image.h` then defines `fit_config_verify()` as an inline that returns 0, so signatures would be silently unchecked, in `od_fit_check()` and in `bootm` alike. Without `RSA_VERIFY`, no `rsa4096` verifier would be linked.
- `CONFIG_FIT_SIGNATURE=y` comes from `opendot_cannoli_defconfig`. `RSA` and `RSA_VERIFY` are only implied by it (`imply` in `boot/Kconfig`), so a fragment or a Kconfig change could turn them off.
- `tools/check-uboot-fit-signature.sh` therefore checks the main build's resulting `.config` and its code, `u-boot-nodtb.bin`:
  - `FIT`, `FIT_SIGNATURE`, `RSA`, `RSA_VERIFY` and `SHA256` must be `y`;
  - `Failed to verify required signature` (from `image-fit-sig.c`) and `rsa4096` (the verifier's algorithm entry) must be linked.
- It checks `u-boot-nodtb.bin` rather than `u-boot.bin`, because the production DTB itself contains the string `rsa4096`. `gate_signed` proves the production U-Boot has the same code.
- `build-bootloader.sh` runs this check after `gate_main` and before any production output, and fails the build otherwise.
- `gate_main` itself checks `CLK`, `DM_I2C`, `SYS_I2C_MTK`, `OF_BOARD_SETUP`, `GZIP`, `FIT`, `SHA256`, `CMD_BOOTM` and `CMD_BOOTI`, the autoboot lines, the forbidden options and that the development DTB has no `/signature`.

At boot:

- Because the check sits in E9, an unsigned or foreign slot is a load failure, handled like any other load failure ([section 5.5](mainline-uboot.md#55-u-boot-boot-decision)). If a trial or fallback fails to load, Design A tries the committed slot if still untried. If the committed slot fails, the other slot must be untried and marked `BOOTABLE` in a valid `cache` record. Each attempted slot must pass E9. Without a valid record, the committed choice defaults to A (E5) and a failing A cannot fall back to B. `bootm` checks again on its own, independent of the board code.
- E9 checks the FIT only. It cannot see a broken `system_*`: the rootfs is not covered by the FIT signature, and a fault there shows only once Linux runs. When stage 1 fails to mount or switch to the rootfs, it restarts at once and `OD_STATE` keeps `X2`, `S3` or `Y4` ([section 5.5](mainline-uboot.md#55-u-boot-boot-decision)). E6 counts that failure at the next boots, not in the same boot:
  - a failed trial goes back to the committed slot;
  - a committed slot falls back after `max_fail` abnormal ends, under the same record conditions.

  That path is Design A's own; this work does not change or test it.
- E9 and `bootm` check only the FIT's `default` configuration. `sign-fit.sh` signs every configuration, but a signature on any other configuration is never checked at boot.
- A configuration signature covers the configuration node and every image node it names (with their hash values and properties such as `load`), not the image data. The data is covered by the image hashes, which both checks verify. U-Boot builds the list of signed nodes from the configuration itself and ignores the FIT's `hashed-nodes`.
- Signature algorithm: RSA-4096, PKCS#1 v1.5, SHA-256, verified in software (`RSA_SOFTWARE_EXP`). ECDSA is not an option: U-Boot verifies ECDSA FIT signatures only through a `UCLASS_ECDSA` hardware driver, and MT8519 has none.

## 2. Build

**Development is the default.** Leave both key variables unset for local or RAM work. Setting both creates an additional payload under `production/`. The two top-level BL2 FITs, `u-boot-fit.img` and `u-boot-phase3-ram-linux-fit.img`, always contain their keyless development payloads. CI publishes only development artifacts. There is no production BL2 image in this build. Selecting a different build does not change any running device.

The production U-Boot is the development build plus the public key in the control DTB.

```
OPENDOT_FIT_PUBKEY=/path/to/opendot-release-1.crt \
OPENDOT_FIT_PUBKEY_SHA256="${RECORDED_FINGERPRINT:?}" \
tools/build-bootloader.sh out/bootloader
```

**Checking the key against a trusted fingerprint.** The expected value must not be computed from the certificate being built, or the check proves nothing. Take it from a record made independently of the build input:
1. When the key is made, `tools/fit-key.sh new` prints `modulus SHA-256 <hex>`. Record that value in section 4, in a commit Jakub reviews, and keep it with the offline copy of the key.
2. Before a production build, check the certificate against that record. `tools/fit-key.sh fingerprint /path/to/opendot-release-1.crt` must print exactly the recorded value.
3. Pass the recorded value, not the output of step 2, as `OPENDOT_FIT_PUBKEY_SHA256`. The build refuses the certificate before compiling if its modulus differs, and `gate_signed` checks the key in the finished DTB against it again.
4. After the build, `OUT_DIR/production/KEY` must name the same value, and `sha256sum -c SHA256SUMS` must pass in `OUT_DIR/production/`.

- With neither variable set the script builds only the development artifacts. Providing only one variable is an error. With it, after all existing gates and the reproducibility check, `make_signed` copies the main build's `u-boot.dtb`, adds the key with U-Boot's own `tools/fdt_add_pubkey -a sha256,rsa4096 -r conf`, and appends it to the main build's `u-boot-nodtb.bin`, which is how U-Boot's Makefile builds `u-boot.bin` (the script checks that first). The production outputs go to their own directory, `OUT_DIR/production/`: `u-boot-signed.bin`, `u-boot-signed.dtb`, `KEY` (key name, modulus SHA-256, `required conf`, algorithm) and their own `SHA256SUMS`. The development outputs and `OUT_DIR/SHA256SUMS` are as before and never list a signed file.
- `OPENDOT_FIT_PUBKEY` requires `OPENDOT_FIT_PUBKEY_SHA256`, the expected modulus SHA-256 (`tools/fit-key.sh fingerprint`, 64 lowercase hex digits). The script compares it with the certificate before it builds anything, and `gate_signed` compares it again with the key in the finished DTB.
- After validating the output directory, the build removes the four named files in `OUT_DIR/production/` and the older `u-boot-signed.*`, `SHA256SUMS-signed` and `main-signed.log` names. This happens before checking the fingerprint. The build refuses a symlink at `production/` or unexpected files in that directory.
  - The working tree `OUT_DIR/work/` is deleted later, after the argument and fingerprint checks. A run refused for its fingerprint therefore leaves the earlier run's whole `work/` in place, including any `work/main-signed/`.
  - A run that `gate_signed` refuses leaves its own `work/main-signed/`.
  - These are intermediate build files. Nothing is ever distributed or published from `work/`; only `OUT_DIR/production/` is.
- Only the public certificate goes in. The key name is the file name without `.crt`, `[A-Za-z0-9_-]+`.
- `gate_signed` checks:
  - `u-boot-signed.bin` fits the 921,600-byte limit, and its code is byte-identical to the development `u-boot-nodtb.bin`;
  - the DTB still ends below the early stack minus `SYS_MALLOC_F_LEN` (an RSA-4096 key node fits in the 4 KiB padding U-Boot leaves in its control DTB, so with the test key `u-boot-signed.bin` is 355,184 B, the size of `u-boot.bin`);
  - `/signature` holds exactly `key-<name>`, with `required = "conf"`, `sha256,rsa4096`, 4096 bits, the right `key-name-hint`, no `required-mode`;
  - its `rsa,modulus` matches the certificate and the independently recorded fingerprint;
  - with `/signature` removed, the DTB decompiles to the same source as the development DTB.
- `gate_dtb` runs on the signed build too. The script prints the SHA-256 of the key's modulus (`tools/fit-key.sh fingerprint` prints the same value from a certificate); the expected value comes from the fingerprint recorded in section 4.
- The production and development U-Boot come from one build, so `u-boot-signed.bin` is reproducible from the commit and the certificate.

## 3. Signing a FIT

Sign the unsigned FIT of #9 (`cannoli-612-unsigned.itb`) with the tools built from the pinned U-Boot, inside the pinned build container, so mkimage is exactly `v2026.10`:

```
tools/sign-fit.sh out/bootloader/work/main-a/tools KEY_DIR opendot-release-1 cannoli-612-unsigned.itb cannoli-612.itb
```

- It decrypts the key into a private temporary directory (`umask 077`, removed on exit; mkimage cannot read an encrypted key itself, since it passes the key path as the passphrase), reads the passphrase from `PASS_FILE` or asks.
- It refuses an output that exists, a FIT that is already signed, a configuration name with `@` (U-Boot refuses them), a configuration without a kernel or with any property other than `description`, `kernel`, `fdt`, `ramdisk` and `loadables`, an image without a SHA-256 hash, a key that is not RSA-4096 and a key that does not match its certificate.
- It adds `signature-1` (`sha256,rsa4096`, `key-name-hint`, `sign-images` = the configuration's image properties) to every configuration, so every configuration verifies with `fit_check_sign` (all 15 in #9's FIT), although at boot E9 and `bootm` check only the `default` one; then `mkimage -F -k` signs.
- The signature timestamp is the FIT's own `/timestamp` (from `SOURCE_DATE_EPOCH` when #9 built it), and PKCS#1 v1.5 is deterministic, so the same FIT and key always give the same bytes.
- Before writing the output it checks every configuration with `fit_check_sign` against a DTB holding only the public key, and requires the `sha256,rsa4096:<name>+` line in its output.

Release flow (taken from WallView, below): CI builds the unsigned FIT, and Jakub signs exactly that file on the Mac, checking its SHA-256 against the CI run first. The signature says who released an image, not what CI built. Running a FIT on any unit is a separate, approved step outside this work (section 5).

## 4. Keys

| Key | Where | Purpose |
|---|---|---|
| Release key `opendot-release-<n>` (RSA-4096) | encrypted (`aes-256-cbc`) on the Mac outside every repository, e.g. `~/OpenDot/local/fit-keys/`; a second encrypted copy offline in a place Jakub chooses; passphrase also on paper | signs production FITs |
| Release certificate `opendot-release-<n>.crt` | next to the key; may be committed later, it is public | input to `OPENDOT_FIT_PUBKEY` |
| Test keys | created per run in a temporary directory by CI and `tools/test-fit-signatures.sh`, unencrypted (`--temporary`), never kept | tests only |

- Generate: `tools/fit-key.sh new ~/OpenDot/local/fit-keys opendot-release-1` (asks for the passphrase, or `PASS_FILE`). It writes `NAME.key` (0400) and `NAME.crt`, refuses to overwrite, refuses a directory inside the repository, and prints the modulus fingerprint. The certificate's validity dates mean nothing to U-Boot, which uses only the raw public key.
- Record the fingerprint here when the first release key is made. Release key fingerprints: none yet.
- No release key on GitHub, in CI or in any Echo backup. Every agent writes to GitHub as `bzumik1`, so a repository secret would protect nothing against an agent session.
- The key is used only for `sign-fit.sh`. Its decrypted copy lives only in `sign-fit.sh`'s temporary directory.

## 5. Deployment is out of scope

This page and PR #24 deliver a build, a signing tool and offline tests. They do not deliver, and must not be read as, a way to install anything on an Echo.

**`echo1` is excluded.**
- It has no USB, so nothing gets it out if both slots fail to load.
- A wrong key, a missing signature or a failed write has no way back.
- No path without USB is proven for its firmware 8349, and no write is approved.
- The OpenDot U-Boot, development or production, does not start TECHO5, so putting either in `uboot_*` also removes the TECHO5 way back that `CLAUDE.md` requires.

Nothing here applies to `echo1`.

**Never write `u-boot*.bin` directly.** `u-boot.bin` and `u-boot-signed.bin` are payloads. BL2 loads `uboot_a`/`uboot_b` only as the FIT container that `pack-uboot-fit.sh` builds around a payload ([section 3.5](mainline-uboot.md#35-the-bl2-fit-container)). Writing a payload into `uboot_a`, `uboot_b` or any other volume is wrong on every unit. A U-Boot write of any kind is one of the very risky steps of `CLAUDE.md`.

**When a slot fails E9** (an invalid, unsigned or foreign FIT). Section 1 describes the eligible retries. If no eligible FIT passes, U-Boot stops at its prompt. On the USB bench unit only a RAM boot over USB gets out of that.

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
- verified FIT and `system_*` pairs: each signed FIT matches the rootfs of its slot;
- the record invariant W1 ([section 5.3](mainline-uboot.md#53-the-slot-record-in-cache)), readback of every write, then trial and commit;
- the production control DTB as built, with the fingerprint of the real release key;
- the final 15-configuration FIT of #9, signed; E9 checks only its `default`;
- both slots booting under the signed U-Boot, and the recovery path proven.

## 6. Verified, and not

`tools/test-fit-signatures.sh OUT_DIR KEY_DIR KEY_NAME` runs after a build with a throwaway key (CI: `bootloader.yml`). It makes a FIT with #9's layout (`kernel-1`, `fdt-1`, SHA-256 hashes, default `cannoli-pvt-aluminum`, three configurations), signs it with `sign-fit.sh`, and derives the bad cases from it:

| Case | Host: `fit_check_sign` against `u-boot-signed.dtb` | Sandbox: `od_fit_check()` | Sandbox: `bootm start` |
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

and with the development DTBs: unsigned and signed accepted, changed data rejected. It also checks that signing is reproducible, adds only the signature nodes, signs every configuration, refuses an already signed FIT and never overwrites its output.

The suite also checks the unsigned RAM FIT from the Phase 3 build gate against the actual Phase 3 and development DTBs, expects production to reject it, and exercises it in the development sandbox. These tests use synthetic kernel data. They do not boot Linux.

It checks the configuration gate:
- this build's `.config` and `u-boot-nodtb.bin` pass it, and that code is the code of `u-boot-signed.bin`;
- it refuses copies of the real `.config` with `FIT_SIGNATURE`, `RSA` or `RSA_VERIFY` set to "is not set", or with the line missing;
- it refuses a `u-boot-nodtb.bin` with either required string blanked out.

It checks the build outputs too:
- `production/SHA256SUMS` verifies;
- `production/KEY` names the key and its fingerprint;
- the development outputs hold nothing signed;
- `build-bootloader.sh` refuses a malformed certificate, a fingerprint without a certificate, or a key with no, a wrong, an upper-case or a short expected fingerprint before it builds anything, and removes stale signed outputs from a reused `OUT_DIR` even then.

CI then rebuilds without a key into the same `OUT_DIR` and requires that no `production/` and no signed file remain, and that `SHA256SUMS` is unchanged.

- **Host** uses `fit_check_sign` built from the pinned U-Boot `v2026.10`, the same `image-fit-sig.c` and RSA code as the target, compiled for the host, against the production build's real control DTB.
- **Sandbox** builds U-Boot `v2026.10` `sandbox_defconfig` with a test command around `od_fit_check()`, cut verbatim from `cannoli.c` by the test, so it tests the board's code as committed. The sandbox control DTB gets the same key node (checked property by property against `u-boot-signed.dtb`). For the signed production case, the test requires `sha256,rsa4096:<name>+` in the output of both checks. The synthetic fixture places the FDT at `0x06000000` before signing. Host checks and `od_fit_check()` use the original unsigned Phase 3 RAM FIT. For `bootm start` alone, a copy of that RAM FIT places the FDT at `0x06000000` and the ramdisk at `0x08000000` to fit the sandbox's 256 MiB. The test requires an explicit accept or reject result. A sandbox abort fails the test. The board addresses remain covered by the Phase 3 packaging gates.
- **Packages.** The build needs only `bootloader/u-boot/Containerfile`, which has `openssl` since this work. The sandbox part of the test needs more than that Containerfile has: `swig`, `python3-dev`, `python3-setuptools`, `uuid-dev`, `libgnutls28-dev` (and `efitools` for `sandbox_defconfig`'s EFI capsule key, and `pkg-config`). CI installs them in `bootloader.yml`; the local runs used a scratch container with them added.
- **Local runs** (2026-12-18 and 19, Mac, Colima `aarch64` container, Ubuntu 24.04, native GCC 13.3, the same throwaway key each time):
  - the full `build-bootloader.sh` passed every gate;
  - every test case passed: 39 of 39 at `6d5bc0a`, and 48 of 48 with the configuration gate (2026-12-19);
  - a rebuild without a key into the same `OUT_DIR` left no `production/` and no signed file, and gave the same `SHA256SUMS`;
  - repeated clean builds gave byte-identical `u-boot.bin` (`ca32e53b…`) and `u-boot-signed.bin` (`3595e65d…`).
- **CI** (`ubuntu-24.04`, x86-64, cross GCC, a new throwaway key per run) passed with 39 of 39 at `6d5bc0a` and `b8fae1e`. Its `u-boot.bin` is byte-identical to the local one (`ca32e53b…`). Its `u-boot-signed.bin` differs, as expected, because the key differs. Local and CI production builds with one and the same key have not been compared, so cross-environment reproducibility of `u-boot-signed.bin` is not shown. Within one environment it is.
- **Not verified:** the MT8519 build on hardware (a signed `u-boot-signed.bin` has not run on any Echo); RSA-4096 verification time on the Cortex-A55 against the 15 s watchdog; Design A's same-boot fallback triggered by a signature failure (the code path is the existing load failure path, verified on the bench unit in Phase 5a, T5a and T5b, with a FIT that failed its hash, but not with a signature failure); the real Linux FIT of #9 (the test uses a 1 MiB stand-in kernel with the same layout); the signing of the 15-configuration FIT. The configuration gate reads `.config` and the linked strings; it does not run the target code.

**Limits.**
- BL2 checks nothing OpenDot controls ([Q2b](mainline-uboot.md#8-open-questions)), so there is no chain of trust below U-Boot: anyone with root on Linux can write `uboot_a`. Signatures protect the update path from unsigned, damaged or foreign images, not a device someone already controls.
- A U-Boot prompt with interactive command and memory access is outside the protection of the automatic boot checks.
- No anti-rollback: an older image signed with the same key still boots.

## 7. Taken from WallView, and what differs

WallView (`docs/ota.md` "Signing and keys", `tools/rauc-keys.sh`, `tools/resign-bundle.sh`, `tools/test-rauc.sh`) signs RAUC bundles. Read for this page, not changed.

Taken over:
- No release key on GitHub or in CI; a passphrase-protected key on the Mac and an offline copy with the passphrase on paper.
- A separate production variant, gated: the release build must hold the release key and nothing else (WallView fails a release build that trusts the development root; here `gate_signed` allows exactly one key and checks it is the given certificate).
- The key tool refuses to overwrite, writes the key 0400, takes `PASS_FILE` or asks.
- Release by signing a tested CI artifact, checked by SHA-256, on the Mac; the signature proves who released, not what CI built.
- The idea of rotating through one release that trusts both keys (not implemented here; section 5).
- Tests that sign with throwaway keys and check refusals as well as acceptance, and a written limit ("no secure boot").

Different on NAND/UBI and U-Boot:
- The trust anchor is the control DTB inside the U-Boot payload in `uboot_a`/`uboot_b`, not a keyring in a signed rootfs. Changing it is a U-Boot write, one of the very risky steps, and no safe way to do it exists yet (section 5).
- U-Boot verifies a raw RSA key, not an X.509 chain: no root and signing hierarchy, no validity dates, no revocation. RSA-4096 instead of WallView's EC P-384, because U-Boot has no software ECDSA verifier.
- The check runs in the bootloader at every boot, before Linux. A failure is a Design A slot load failure, with a same-boot fallback only under the conditions of section 1, not a refused install.
- What is signed is a FIT in a UBI volume (`boot_a`/`boot_b`), read by `ubi_leb_read()` up to `used_bytes`; `od_fit_check()` and `fit_check_format()` work on exactly those bytes. The root filesystem in `system_a`/`system_b` is not covered by the FIT signature; protecting it (dm-verity with a root hash in the signed FIT) is future work.
