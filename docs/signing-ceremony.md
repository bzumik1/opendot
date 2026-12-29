# Signing ceremony

The exact steps to make the keys, sign v1.0, approve the package and pack the loader for the first Echo. Only Jakub runs the steps with real keys. No real key exists yet. The whole procedure has been run with throwaway keys, see [the rehearsal](#rehearsal).

This page holds commands. The policy behind them is in [FIT key lifecycle](fit-key-lifecycle.md), the roles are in [OTA keys](ota-keys.md) and the formats in [FIT signatures](fit-signatures.md).

## The choices

The tools pack only a loader that carries a FIT key. `opendot-uboot pack`, `tools/make-uboot-pair.sh` and with them `opendot-flash write-pair` refuse one without a key, on purpose. So the loader of the first flash checks signatures, and the choice is whose key it carries.

| | FIT key in the loader | For | Against |
|---|---|---|---|
| **1. A development key first (recommended)** | `opendot-dev-1` | the test builds are never signed with the release key. A lost or leaked development key costs a USB session, not the release key | before sealing, a second session writes both slots and the pair again |
| 2. The release key at once | `opendot-release-1` | one session less | the test builds C, D and F of the [plan](non-usb-update-plan.md#session-checklist) would need the release key too, and every loader with that key starts them for good. The release key would be made in a hurry |
| 3. A loader without a key | none | a mistake with keys cannot stop a start | not possible with the tools of today. It needs a change of the tools, their checks and a review, and a loader that starts any FIT could reach an update by mistake. Not recommended |

**Recommendation: choice 1.** Before sealing, the release key is made without haste, and one more USB session writes both slots and the pair in one start of the flasher, with the same steps as the first flash. It has to be one start, because a loader with one key does not start a FIT that is signed with the other.

**The risk of choices 1 and 2:** if the FIT and the loader do not belong together, no slot starts and only USB repairs it. `oem board:ab-dryrun` does not find this, because the RAM build of the loader never carries the key. The proof is the check in [step 7](#7-build-and-pack-the-loader) of exactly the FIT and the loader that will be flashed, and the comparison after writing. That check must have passed before the session begins. It has a limit: no Echo has ever started a loader that checks signatures. So far this ran only in [U-Boot's sandbox](fit-signatures.md#6-verified-and-not), and the first cold start of the session is its first test on hardware, with USB as the only repair.

The approver key is a real key in both choices. The Echo stores its public half at the first flash, and nothing over the network can replace it.

## The signing computer

| Option | For | Against |
|---|---|---|
| **A. An x86-64 computer started from a Linux USB stick, without a network (recommended for the release key)** | nothing stays on it, no agent works there | Docker has to be on the stick |
| B. An x86-64 Linux VM on the Mac | at hand, enough for the development key | agents work on the Mac, and the VM's memory can reach the Mac's swap. Not tried |
| C. The `t3-dev` container | everything is there already | agents have full access to it. Never for a real key |

Conditions for A and B:

- x86-64 Linux with GNU tools, `git`, `openssl`, `python3` and `/dev/shm` as a tmpfs. The scripts do not run in the macOS shell, and the pinned programs are x86-64.
- Docker with the containerd image store, the default of new installations since version 29. `docker info --format '{{.DriverStatus}}'` must name `io.containerd.snapshotter.v1`. With the older store the pinned image gets another ID and the tools refuse it.
- No network from the first key to the end: cable out, Wi-Fi off. The containers of the tools have no network either.
- No swap: `swapon --show` prints nothing. No hibernation.
- No agent session on that computer during the ceremony.

## 1. The signing set, made on the build machine

It contains no secret. `R` is the release commit, `IMAGES` the folder `out/build/images` of its image build, `LOADER` the output folder of a loader build without a key, which is used only for its three programs, and `CACHE` the FIT input cache ([section 6.1](fit-signatures.md#61-the-real-linux-fit-with-15-configurations)), which is on the build machine.

```sh
tools/build-bootloader.sh "$LOADER"

mkdir -p "$SET/cache/linux" "$SET/uboot-tools" "$SET/build"
git bundle create "$SET/opendot.bundle" HEAD
cp "$CACHE/env/odfit-ci.tar.gz" "$SET/"
cp -R "$CACHE/linux/packaging" "$SET/cache/linux/"
cp "$CACHE/SHA256SUMS" "$SET/cache/"
cp "$LOADER/work/main-a/tools/mkimage" "$LOADER/work/main-a/tools/fit_check_sign" "$LOADER/work/main-a/tools/fdt_add_pubkey" "$SET/uboot-tools/"
cp "$IMAGES"/cannoli-612-Image "$IMAGES"/mt8519-amazon-cannoli-*.dtb "$IMAGES"/system-cannoli-base.* "$IMAGES/SHA256SUMS" "$SET/build/"
(cd "$SET" && find . -type f ! -name SET.sha256 | LC_ALL=C sort | xargs sha256sum >SET.sha256 && sha256sum SET.sha256)
```

Run this in a clean clone of `R`. The loader build needs the packages that [the workflow](../.github/workflows/bootloader.yml) installs, or the container `odfit-ci`. Write the last SHA-256 on paper, together with `R`. Both are compared on the signing computer.

## 2. Start on the signing computer

```sh
cd SET_FOLDER
sha256sum SET.sha256
sha256sum -c --quiet SET.sha256
docker load -i odfit-ci.tar.gz
git clone opendot.bundle "$HOME/opendot"
cd "$HOME/opendot"
git rev-parse HEAD
```

| Check | Must be |
|---|---|
| `sha256sum SET.sha256` | the value on paper |
| `sha256sum -c` | no output |
| `git rev-parse HEAD` | `R` from the paper |
| `docker image inspect --format '{{.Id}}' odfit-ci` | `FIT_IMAGE` in `tools/handover-tools.sh` |
| `sha256sum SET_FOLDER/build/SHA256SUMS` | the image hash in [pre-sealing readiness](pre-sealing-readiness.md) |

Then disconnect the network, if it is not off already, and set:

```sh
SET=SET_FOLDER
KEYS=/dev/shm/opendot-keys
NAME=opendot-dev-1
export OPENDOT_TOOLS_COMMIT=$(git rev-parse HEAD)
umask 077
mkdir "$KEYS"
```

`NAME` is `opendot-release-1` for the release key. No path may contain a space or a comma.

## 3. Make the keys

```sh
unset PASS_FILE
tools/fit-key.sh new "$KEYS/fit" "$NAME"
tools/ota-keys.sh approver "$KEYS/approver"
tools/ota-keys.sh device "$KEYS/device"
```

`fit-key.sh` asks for the new passphrase twice and then once more for the certificate. Type it, never put it in a file, a variable or a command.

| Check | Must be |
|---|---|
| `head -1 "$KEYS/fit/$NAME.key"` | a `BEGIN` line with the word `ENCRYPTED` |
| `tools/fit-key.sh fingerprint "$KEYS/fit/$NAME.crt"` | the value `modulus SHA-256` that was printed. **Write it on paper** |
| `cat "$KEYS/approver/approver.pub"` | the printed approver key. **Write it on paper** |
| `stat -c '%a %n' "$KEYS"/*/*` | `400` for the FIT key, `600` for `approver.pem` and `device.seed` |

The device key belongs to one Echo. A second Echo needs its own.

## 4. Store and test the copies

Do this before anything is signed, so that no signature depends on a key that exists once.

1. Copy the folder `fit` and the folder `approver` to **two** encrypted media. The approver key has no passphrase of its own, so only the encryption of the medium protects it. `cryptsetup luksFormat` makes such a medium on Linux.
2. Keep the two media in **two places**. The passphrases of the FIT key and of the media are on paper, in neither of these places together with a medium.
3. Test each copy: unmount the medium, connect it again, open it and compare.

```sh
openssl pkey -in COPY/fit/$NAME.key -pubout -outform DER | sha256sum
openssl x509 -in COPY/fit/$NAME.crt -noout -pubkey | openssl pkey -pubin -outform DER | sha256sum
tools/fit-key.sh fingerprint COPY/fit/$NAME.crt
openssl pkey -in COPY/approver/approver.pem -pubout -outform DER | tail -c 32 | od -An -v -tx1 | tr -d ' \n'
```

The first two values must be equal, which proves that the passphrase on paper opens this copy and that key and certificate belong together. The third must be the fingerprint on paper and the fourth the approver key on paper. The command prints only public values. Before the release key signs anything, repeat the test on a computer that never held the original, as the [lifecycle](fit-key-lifecycle.md#4-custody-and-approvals) asks.

## 5. Sign the build

```sh
OPENDOT_BUILD_COMMIT=$OPENDOT_TOOLS_COMMIT tools/make-ota-package.sh \
	. "$SET/uboot-tools" "$SET/cache" "$KEYS/fit" "$NAME" "$HOME/package-1" 1.0="$SET/build"
```

It asks for the passphrase once. `certificate modulus SHA-256` must be the fingerprint on paper. The FIT is `package-1/1.0/cannoli-612.itb`.

If the image was built from another commit than `R`, `OPENDOT_BUILD_COMMIT` is that commit, here and in the next step.

## 6. Approve the package

```sh
OPENDOT_BUILD_COMMITS=$OPENDOT_TOOLS_COMMIT tools/approve-package.sh \
	"$HOME/package-1" "$KEYS/fit/$NAME.crt" FINGERPRINT_FROM_PAPER \
	"$KEYS/approver/approver.pem" APPROVER_PUBLIC_FROM_PAPER 1 \
	. "$SET/uboot-tools" "$HOME/approved-1"
```

Type the two public values from the paper, do not copy them from the files. The tool checks the signature of all 15 configurations with U-Boot's own `fit_check_sign`, the profile, the binding of the kernel to its system and every hash. It writes `approved`, `report` and `builds/`, and nothing at all if one check fails.

Check of the result: `report` names version 1.0, the commit `R`, the approver key on paper and `sequence 1`. **From here on only these exact files go on the Echo.** A FIT that is signed again has another hash.

## 7. Build and pack the loader

The loader contains only the public certificate. It is therefore built on the build machine and never on the signing computer. Take `NAME.crt` and the signed `cannoli-612.itb` there, and the fingerprint **from the paper**. `SIGNED` is a new, empty output folder, not `LOADER` of step 1.

```sh
OPENDOT_FIT_PUBKEY=/path/to/$NAME.crt OPENDOT_FIT_PUBKEY_SHA256=FINGERPRINT_FROM_PAPER \
	tools/build-bootloader.sh "$SIGNED"
cargo build --release --locked -p opendot-ota-controller --bin opendot-uboot --bin opendot-ota-controller
tools/make-uboot-pair.sh target/release/opendot-uboot "$SIGNED" 1.0 1 "$OUT/uboot-1"
```

`modulus-sha256` in `uboot-1/ORIGIN` must be the fingerprint on paper. Then prove that this loader accepts exactly the FIT that will be flashed, with the programs of the signing set:

```sh
sha256sum cannoli-612.itb
for conf in $(fdtget -l cannoli-612.itb /configurations); do
	fit_check_sign -f cannoli-612.itb -k "$SIGNED/production/u-boot-signed.dtb" -c "$conf" >/dev/null || echo "REFUSED $conf"
done
fdtget -l cannoli-612.itb /configurations | wc -l
```

The SHA-256 must be the one in `report` from step 6. No line may say `REFUSED`, and the count must be 15. A FIT signed with another key must be refused: the rehearsal has shown that.

```sh
python3 tools/usb-flasher/check_uboot.py --pair uboot_a.fit uboot_b.fit
opendot-uboot describe uboot_a.fit
opendot-uboot describe uboot_b.fit
```

- `check_uboot.py` must report `anti-rollback-version 2 in every configuration` twice and `one build 1.0 with sequence 1 for both slots`. It refuses a pair whose `os` is not `linux`. It needs `fdtget`, which is in the images `odfit-ci` and `opendot-usb-flasher`. BL2 burns the eFuse up to a higher number, so never flash a container that this check refuses.
- `describe` prints `keys`, a hash of the keys in the loader. It must be the same for both files. Note it: a pair with the release key has another value.

`tools/usb-flasher/check_fit.py` belongs to another file: it checks the FIT of the RAM flasher, not a signed release FIT. The release FIT is checked by `tools/approve-package.sh` in step 6 and by the loop above.

## 8. What leaves the signing computer

| Leaves it, on the stick | Never leaves it, except as an encrypted copy |
|---|---|
| `package-1/`, `approved-1/` | `$NAME.key` |
| `$NAME.crt`, `approver.pub` | `approver.pem` |
| `device/` (with the private `device.seed`), only to the computer of the session. It is written to the Echo and is deleted from the stick afterwards | passphrases: only on paper |

The controller key, the install and control keys and the SSH host key of the Echo are made on the computer that runs the controller, because they stay in use there: [first enrolment](ota-keys.md#first-enrolment). A new Echo has no SSH host key yet, so it is [made in advance](new-unit-session.md#files-made-in-advance).

Before copying, search the stick for private keys. The command must print only `device.seed` files or nothing:

```sh
grep -rlE 'PRIVATE KEY' STICK; find STICK -name '*.seed' -o -name '*.pem' -o -name '*.key'
```

At the end `rm -rf "$KEYS"` and switch the computer off. `/dev/shm` is memory, so nothing remains.

After the release key has been made, its public fingerprint goes into the table in [FIT signatures](fit-signatures.md#4-keys), in a commit that Jakub reviews against the paper. The paper stays the independent record.

## 9. If a check fails

- **Before step 5:** delete `$KEYS` and start again. Nothing depends on the keys yet.
- **After step 6, before the pair is on an Echo:** nothing on an Echo depends on the FIT key yet. Make a new key and a new package under a new name, approve it and build the loader again. A new approver key also needs a new bundle for the Echo.
- **The FIT key is lost after the flash:** the Echo keeps running, but gets no further update. A USB session with a new key, new FITs and a new pair repairs it. After sealing nothing does.
- **A pair that `check_uboot.py` refuses, or a fingerprint that differs:** stop. Do not flash and do not repair the file by hand.
- **A key, a medium or a passphrase that may have been seen by anyone else:** stop and treat it as [compromised](fit-key-lifecycle.md#6-suspected-compromise).

## Rehearsal

On 25 December 2026 the procedure ran from the signing set to the packed pair on the build machine, with keys named `opendot-THROWAWAY-never-flash`. The scripts came from commit `c61b192d`, the image from `7a612f7e`. No real key was involved and no Echo.

| Step | Result |
|---|---|
| set, hash check, clone from the bundle | as in steps 1 and 2 |
| FIT key with a passphrase, approver key, device key | file modes as in step 3 |
| `make-ota-package.sh` | the passphrase was typed once at its prompt |
| `approve-package.sh` | approved with sequence 1. A wrong fingerprint and a wrong approver key were refused |
| loader without a key | refused by `opendot-uboot pack` |
| pair with the key | made. `check_uboot.py --pair` passed with `anti-rollback-version 2 in every configuration` |
| signed FIT against that loader's device tree | 15 of 15 configurations accepted. An unsigned FIT and one signed with a foreign key were refused |

It found one fault: `make-ota-package.sh` refused the `SHA256SUMS` of the current image build, which lists the device tree of the RAM start as a fifth file. Fixed in `c61b192d`, with tests.

The keys, the signed FIT, the package and both pairs were deleted on the same day. Only the log with public values and hashes is left. If a file with one of these hashes ever turns up, delete it and never flash it:

| Throwaway file | SHA-256 |
|---|---|
| signed FIT | `799cccec89d27d14e65c32fa5b3e00efb5c7d5bdbef0a3e2a8e02dc770a8cd96` |
| `uboot_a.fit` | `392dc3cc86928e27d58d1dba99ae30c7fe5f235469fe7f36ec852964b0427272` |
| `uboot_b.fit` | `231670c3cdb557ae16e77e397b53006b199be86f0e6449157653abafdbbe4abe` |
| `approved` | `4db4a83902a50166a154c02ad6722561b7260dafd41bc4caa978b85fc7ebeb37` |

**Not covered:** an offline computer, `docker load` of the archived image on it, the encrypted media and the test of the copies in step 4, the enrolment of a unit, and a start of the enforcing loader on hardware.
