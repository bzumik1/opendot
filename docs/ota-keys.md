# OTA keys: roles, first enrolment, revocation

This page covers the keys behind signed OTA updates of an OpenDot Echo. No key is ever stored in git, in CI, in an image or in an Echo backup. Every agent writes on GitHub as the same account, so a key that reaches GitHub is a key every agent could use. `tools/ota-keys.sh` refuses to write inside a git work tree.

The exact commands for the first real keys, their copies and their checks are in the [signing ceremony](signing-ceremony.md).

## Roles

| Role | Held by | A leak allows |
| --- | --- | --- |
| Approver key | Jakub, offline, an unencrypted Ed25519 PEM with mode 400 or 600 (`tools/approve-package.sh`) | Approving any package for every unit that pins it. The package still has to pass a trial that the controller confirms. No command over the network can replace or revoke it ([limits](ota-home-assistant.md#remaining-limitations)). |
| Controller key | The OTA controller (Home Assistant side) | Confirming or refusing a trial boot, and rolling back. It cannot approve a package. It must differ from the approver. |
| Device trial key | The Echo only (`device.seed`); the public half goes to the controller | Forging the device's trial statements for that one unit. |
| SSH install key | The controller | Writing an approved package into the inactive slot through the forced command `opendot-ubi-install --receive`. Nothing else. |
| SSH control key | The controller | The forced command `opendot-ota-control --stdio`: slot choice and restart. Nothing else. |
| SSH host key | The Echo's Dropbear | Impersonating that Echo to the controller, which pins it at enrolment. |
| FIT signing key | Not decided, see the last section | Booting any image on units whose loader pins it. No production key exists. |

## Where the files live

On the Echo, `opendot/ota/` on the userdata volume (root 0700, files 0600) holds `device.seed`, `approver.pub`, `controller.pub`, `install.pub` and `control.pub`. At boot `/etc/init.d/S45opendot-ota` checks them, copies them to `/etc/opendot/`, adds the two SSH keys to `authorized_keys` as `restrict,command="…"` lines and starts the control service. A bad or unexpected file makes it refuse and start nothing. A unit without that directory is simply not enrolled.

## First enrolment

Use a private directory outside every repository. Placeholders are in capitals.

1. `tools/ota-keys.sh approver APPROVER_DIR` writes the approver key and prints the public key.
2. `tools/ota-keys.sh device DEVICE_DIR` writes `device.seed` and `device.pub`.
3. Read the Echo's SSH host key (public part) and save it as `HOSTKEY_FILE`. For a new unit it is [made in advance](new-unit-session.md#files-made-in-advance).
4. `mkdir -m 700 STATE_DIR OUT_DIR`, then `opendot-ota-controller init STATE_DIR`. It makes the controller key, once for all units, and prints its public half. Neither `init` nor `enrol` creates a directory.
5. `opendot-ota-controller enrol STATE_DIR ID IPV4 PORT HOSTKEY_FILE DEVICE_PUB_HEX OUT_DIR` creates the keys of this unit in `STATE_DIR` and writes `install.pub`, `control.pub` and `controller.pub` to `OUT_DIR`. It prints a `device` line. Complete it and add it to `STATE_DIR/registry` ([registry format](ota-controller-placement.md)).
6. `tools/ota-keys.sh bundle DEVICE_DIR APPROVER_PUB OUT_DIR OUT_TAR` checks everything and writes a deterministic tar with `opendot/`, `opendot/ota/` (both 0700, root) and the five files.
7. Unpack the tar into the userdata volume (see below) and reboot the Echo.
8. Approve packages with `tools/approve-package.sh` and the approver key.

Never paste a seed or a private key into a chat, an issue or a log. The scripts print public values only.

## Writing userdata

The kernel guard of a default image refuses writes to `userdata`. There the tar can be written only under TECHO5 or at the USB flash. An image built with [`OPENDOT_WRITABLE_DATA=1`](writable-userdata.md) can write it itself:

1. Check that `/run/opendot/data-state` says `persistent`. In any other state `/data` is not the volume, and what is written there is lost at the next restart.
2. Over SSH, unpack the tar in `/data`, which makes `/data/opendot/ota/` (root, folder 0700, files 0600), and run `sync`. The tar also sets `/data/opendot` to root and 0700: [`opendot-data-save --prepare`](writable-userdata.md) keeps `/data` read-only when that folder has another owner or mode.
3. Check the listing and restart the Echo. `S45opendot-ota` reads the keys from the mounted `/data`.

This is also the way to enrol a unit again after its `userdata` was wiped. It has been tested on no Echo.

Without that option, no unit has USB, so on a unit that still has TECHO5 only the TECHO5 path exists, and it needs Jakub's approval in the thread and the Echo lock. A mistake here must leave a booting system, so write the tar to the volume first and reboot only after checking the listing.

## Revocation and rotation

- **Install or control key:** stop the controller and move `devices/ID` out of the state directory, because `enrol` refuses an existing one. Run `enrol` for the unit with an empty OUT_DIR, build a new bundle and write it to userdata. Until the Echo has the new bundle and has restarted, it accepts only the old keys and the controller cannot reach it.
- **Controller key:** all units share it. Make a new state directory with `init`, enrol every unit into it and write a new bundle to each. The new ledger is empty, so the controller no longer knows which builds failed: leave those out of the new registry and approval list.
- **After either change:** once the new bundle is in userdata, restart the Echo. `S45opendot-ota` writes the `restrict,command` lines only to `authorized_keys` in the RAM root, so they are rebuilt from the new files and the old ones are gone. Leave the login keys in userdata as they are.
- **Device trial key:** make a new one with `device`, give the controller the new public half and write a new bundle.
- **Approver key:** no command over the network replaces it, on purpose. The device reads `approver.pub` from the userdata bundle at every boot, so a rotation is a new bundle with the new public half, written the same way as the first one. After it, sign the approval list again with the new key.
- **Suspected leak of the approver key:** stop approving, keep the old packages unapproved and tell Jakub. There is no remote revocation.
- **Lost unit state:** an Echo without `opendot/ota/` is not enrolled and accepts nothing.

## Nothing goes into git

Keys, seeds, bundles, controller state, host keys, addresses and device identifiers stay out of the repository, out of `docs/`, out of PR text and out of #1. `tools/check-observer-image.sh` refuses an image that contains `ota.seed`, `approver.pub`, `controller.pub` or the approval list.

## Production FIT key: a decision for Jakub

No production FIT key exists and this page does not create one. The development loader has no key and boots any FIT whose hashes match, but no tool packs it for an Echo any more: `opendot-uboot pack` refuses a loader without a key. What the repository already says: [FIT signatures](fit-signatures.md) §4 forbids a key on GitHub, in CI or in Echo backups. The proposal in [FIT key lifecycle](fit-key-lifecycle.md) has no authority yet. It wants an RSA-4096 key made with `tools/fit-key.sh new` (aes-256-cbc), no `PASS_FILE` for release keys, two rehearsed encrypted copies and a recorded public fingerprint. A production loader trusts one key and cannot revoke it, and replacing a deployed loader is blocked without USB.

Options:

1. **A development key, with a loader that enforces it.** Enough for the first flash, the test builds and their updates over Wi-Fi. The loader depends on the key, so losing it, or replacing it with the release key before sealing, costs a USB session that writes both slots and the pair. Recommended for the first flash, with the reasons in the [signing ceremony](signing-ceremony.md#the-choices).
2. **Production software key on an offline machine.** Cheap, and it fits `fit-key.sh` and the lifecycle proposal. The cost is that one disk or passphrase loss ends the signing ability, and a malware on that machine can sign. Needs two tested encrypted copies.
3. **Hardware token or smartcard.** The private key never leaves the device, which is the best protection against theft. The cost is that `approve-package.sh` and `fit-key.sh` do not support it today, so tooling work is needed, and a lost token with no copy is the same as a lost key.
4. **CI secret.** Automatic signing, but every agent writes as the same account and could use or leak the secret. Not recommended.

The choice between these stays open and does not block the first flash. It does need option 1's development key, because the image flashed first must be signed and be the first entry of the approval list ([first image](ota-device.md#the-first-image)). A production key must exist and be tested on a unit that has a way back before any loader that pins it is deployed.
