# Updates from Home Assistant

Home Assistant starts an update or a rollback and shows its state. A separate controller process decides, using the `Controller` of `bootctl` ([bootctl.md](bootctl.md)). Part of roadmap issue #21.

**Scope of this stage.** By default the controller streams a FIT and SquashFS to a file-backed simulator over a Unix socket. The optional [ARM64 SSH lab](ota-rounds.md#home-assistant-recovery-over-ssh-in-the-lab) sends synthetic images through OpenSSH and Dropbear to a receiver using Linux UBI on synthetic NAND. Trial boots and confirmations still use the simulator. With `--simulation` the OTA service serves only such devices. Without it the registry holds only real devices, `ssh:A.B.C.D:PORT`, and the controller reaches them over SSH with a pinned host key. That path is in [ota-device.md](ota-device.md). It was tested on an emulated board only, never on an Echo. Everything below describes the simulated devices unless it says otherwise.

For the separate read-only [boot sensor](bootctl.md#home-assistant-boot-sensor), use OpenDot Boot. It does not expose OTA operations. The controller also has a standalone [read-only slot check over SSH](bootctl.md#read-only-slot-verification-over-ssh) for comparing the stored pair with a signed approval list. This diagnostic leaves the update journal, boot records and rollback offer unchanged.

## Parts

| Part | What it does |
|---|---|
| `custom_components/opendot_ota/` | Home Assistant integration: per registered device one update entity and the diagnostic sensor "Last request", and three services. It holds no update state of its own, only the reports of requests that did not arrive or whose result is unknown |
| `update.py`, second entity | "U-Boot": offers a new boot loader when the controller holds a bundle for it. Separate from the system update, with its own journal; see [Updating U-Boot over Wi-Fi](uboot-wifi-ota.md) |
| `ota/` (`opendot-ota-controller`) | The controller process: registry, journal of requests, local socket. Attempts, confirmations and blocked builds stay in `bootctl`'s `Controller` and `Ledger` |
| `ota-sim/` (`opendot-ota-sim`) | Test devices, one process each: they receive a build into files that stand for the inactive slot, read it back and record it with `bootctl`'s transactions, `Confirmer` and model of U-Boot over `FileStore`, with faults. In a trial each runs the real `opendot-watchdogd` ([below](#health-in-the-simulator)) |
| `tools/build-ota-sim-supervisor.sh` | Compiles `opendot-watchdogd.c` unchanged with the shim of `bootctl/tests/supervisor` for the simulator |
| `tools/approve-package.sh` | Verifies the signatures and the FIT to SquashFS binding of a package, and only then signs the list of approved builds and makes the store of their files |
| `tools/handover-tools.sh` | The commit, image ID and hashes of the tools that the two scripts around it use |
| `tools/make-ota-test-package.sh`, `tools/test-approve-package.sh` | A test package signed with throwaway keys, and the packages that approval must refuse |
| `tools/make-ota-test-approvals.sh` | Five signed lists of the test package for the test with Home Assistant, made by `approve-package.sh` with throwaway keys |
| `tools/ha-ota-check.sh`, `.py` | The test with real Home Assistant Core |

## Setting up the integration

**What it is for.** An administrator installs an approved build on an OpenDot device, returns to the previous one, and sees in Home Assistant whether the trial was confirmed. It supports the devices in the registry of one controller: simulated ones and, over SSH, an enrolled Echo Dot 5th gen ([ota-device.md](ota-device.md)).

**Install.** The controller must already run on the same machine, as the same user ([Place](#remaining-limitations)). Home Assistant 2026.12.2 is the tested version.

1. Copy `custom_components/opendot_ota` into `custom_components/` of the configuration directory and restart Home Assistant. HACS does not install this integration from this repository ([why](ha-integrations-quality.md#hacs)).
2. Start the controller so that its socket is `opendot_ota/control.sock` in the configuration directory.
3. In Settings, Devices & services, add **OpenDot OTA**. There is nothing to enter and there are no options. The form ends with `cannot_connect` while the controller does not answer, with `invalid_answer` for an answer that cannot be read and with `refused` when the controller refuses the status request. It can be sent again.

**Data.** Home Assistant asks the controller every 10 s, and every second while a job is open. A device that is added to the registry of the controller appears by itself. A device that is no longer in it is removed from Home Assistant with its entities at the next answer. An outage or an unreadable answer removes nothing. Reports in Repairs about a removed device stay.

**Entities.** Per device an update entity, which shows the running build and the offered one, and the diagnostic sensor "Last request" with the states `ok`, `request_not_sent` and `outcome_unknown`.

**Actions.** Besides `update.install`, with an optional `version`:

| Action | Field | What it does |
|---|---|---|
| `opendot_ota.rollback` | | Tries the build shown as `rollback_version` |
| `opendot_ota.allow_retry` | `version`, required | Unblocks a build that failed a trial, on all devices |
| `opendot_ota.abandon` | | Ends an open trial as failed |

For example, in the developer tools, as an administrator:

```yaml
action: opendot_ota.allow_retry
target:
  entity_id: update.kitchen
data:
  version: "1.2.0"
```

Name the update entity itself, a group of update entities, a label or `all`. Home Assistant leaves configuration entities out of a device or area target. An entity named directly or through a group must be an enabled update entity of this integration; otherwise the call is refused as `unknown_target` before anything is sent to any device. So is a target that contains no such entity at all. Other entities behind a label are ignored.

**Reconfigure.** The menu of the entry offers it. It has no fields: it checks the controller again and reloads the devices.

**Diagnostics.** The download holds the status of each device under a number instead of its name, the versions, the slot, the hashes, known error codes, and the number of open reports. Request ids and the free part of an error text that could hold an address are replaced by `**REDACTED**`. Home Assistant adds the open Repairs reports of the integration on its own, and those contain the device name, the requested version and the request id. The request id gives no access: only the owner of the socket can use it. Never use a serial number, a MAC address or an IP address as the name of a device in the registry of the controller.

**Remove.** Delete the entry in Settings, Devices & services. This also deletes its open reports in Repairs, so read them first. Then delete `custom_components/opendot_ota` and restart. The controller, its journal and the devices are not changed.

**If something does not work:** the entity is `unavailable` or the form reports an error when the controller does not run, listens elsewhere, runs as another user, or sends an answer that is not a complete status. Its log says which. A request with an error: see [below](#when-the-controller-does-not-answer). For more detail, turn on debug logging in the menu of the integration.

## Decision: update entity plus services

- **Install** is the standard `update.install` on an `UpdateEntity`, with progress and the optional `version`. The normal update dialog works, and no new concept has to be learnt.
- **Rollback** is a separate service, `opendot_ota.rollback`. Home Assistant has no rollback for update entities. Installing an older version would hide the intent, and a button entity could be pressed by assistants and automations that know nothing of updates.
- **`opendot_ota.allow_retry`** (with `version`) and **`opendot_ota.abandon`** are the operator's decisions that `bootctl` requires after a failed build and for a trial that stays open. The device may stay silent, or it may be reachable with an undecided boot record. `abandon` records the failure and blocks the build until `allow_retry`. It cannot undo writes or recall a confirmation.
- There is no auto-update and no confirm or commit action.

The entity offers the registry's version whenever it differs from the running one, so it also shows an update after a rollback. `skip` in the dialog hides it.

## What Home Assistant can choose

A registered device (the entity) and a version listed for it in the controller's registry. Hashes, keys, addresses and paths come from the registry file, which Home Assistant cannot change. The socket path is fixed, `opendot_ota/control.sock` in the configuration directory; the config flow has no fields.

```
opendot-ota-registry 2
build VERSION FIT_BYTES FIT_SHA256 SYSTEM_BYTES SYSTEM_SHA256
device ID PUBLIC_KEY simulation:/SOCKET OFFER VERSION[,VERSION...]
```

The socket has mode 0600. A request is one line and the answer one line of JSON: `status`, `result R`, `install R DEVICE VERSION`, `rollback R DEVICE EXPECTED`, `abandon R DEVICE JOB`, `allow-retry R DEVICE VERSION`. `R` is a request id of 32 lowercase hexadecimal digits. Repeating a request with the same id never starts it twice while its job is open or among the last 64 results of that device. These results include failed jobs and completed `abandon` and `allow-retry` requests. The integration connects again with the same id only when connecting to the socket failed before it wrote anything. When a request was written and no usable answer came back, it does not write it again and asks `result R` a few times instead. The controller keeps the last 64 results of a device, so `result R` can answer `unknown` for a request that never arrived and for one that was forgotten. Once 64 later results of the device exist the id is forgotten and a repeat is evaluated as a new request.

`EXPECTED`, the fourth field of `rollback`, is the name of the build that the caller expects the rollback to start. At admission the controller compares it with the name of the build it offers for rollback at that moment. If the names differ it answers `rollback_target_changed` and starts nothing. It never substitutes the offered build for the named one, so a rollback never turns into an upgrade or a downgrade that nobody named. A request id that is repeated with another `EXPECTED` is refused as `request_reused`. A repeat of a known id is answered as the first request and is not compared again.

The line without `EXPECTED` is still accepted and starts the build that is offered when it is evaluated. A replayed old line of that form can therefore aim at another build. A controller that predates `EXPECTED` answers `malformed` to the four-field line.

**Changes to the registry.** The journal binds each open `install` and `rollback` to a few registry values. At admission it records the device name and the public key that the registry lists for the device. It also records the target version name and the identity of the build that the registry names for that version. That identity is the SHA-256 of the FIT, the length of the system and the SHA-256 of the system. The `FIT_BYTES` field of the build line is not part of it. The record is written in the same atomic step as the job itself.

When the controller departs, in the same atomic step that marks the transfer as sent, it also records a source. The source is the name and the identity of the build that the device was verified to run. It is recorded only when the registry knows that build by a name. Without such a name nothing is recorded for the source and a successful job leaves no offer to roll back, as before.

When the controller opens its state, before it starts any worker, it compares each open job with the registry. It refuses to start and writes nothing in five cases. The registry lacks the device or the target version. It lists another public key for the device. It names another build for the target version. It lacks the recorded source name. It names another build for that name. The message names the device and the version and never prints a key.

The binding freezes nothing else. Other build lines, other devices, the offered version and the transport of the device may change while a job is open. The controller still compares the files with the registry before it contacts the device. The SSH lab also verifies its approval list in a separate check, which the binding does not replace. Finishing the job before a change avoids the refusal. Restoring the original registry only lets the controller handle the job in the usual way. A job whose transfer was sent and that has no attempt in the ledger still ends with `transfer_unknown`, see "No repetition". Renaming a version, moving its name to another build or giving a device another key is safe only while that device has no open job. Even then a name that was used must not be recycled, see below.

Only open jobs are bound. The last 64 results of each device (`done`) and the rollback offer (`previous`) keep version names alone. A registry that gives such a name to another build changes what the name means for them, and the controller does not detect that. A new `rollback` aims at whatever build the registry names for the offered version at the time of the request. The device still refuses it when the retained slot holds another build. `EXPECTED` is compared as a name, only at admission, with the name that Core cached. Never give a device name or a version name that was used to another key or another build. Add a new name instead.

**Ledger check.** In the same step the controller compares each open job with the trial ledger of its device, before it starts any worker. The job records `n`, the number of attempts of the device that the ledger held when the job was accepted. The ledger must hold either `n` attempts of that device or `n + 1`. With `n + 1` the extra attempt must be for the target build of the job, and an install must have sent its transfer. The attempt before the job, if there is one, must not be open. A rollback never sends a build, so a journal that says it did is refused. Attempts of other devices are not counted. Any other state stops the start. The controller modifies neither the journal nor the ledger and the message names the device and the reason.

The check finds only some stale or mixed copies of the two files. A stale journal with no open job has nothing to compare and is accepted. A later request for the same device, build and attempt index looks like the recorded job and is also accepted. The controller does not promise to recover from stale state and it repairs nothing. Never mix a journal and a ledger from different snapshots. Restore both from the same moment or leave both as they are.

## Transfer of a build

**Approved builds.** A `build` line binds one version to the length and SHA-256 of one FIT and of one SquashFS. The controller has these lines in its registry. The device has its own signed list in `approved`, see "A new build for a device that is set up". A build is accepted only when all four values match one line of the device's own list. A FIT may have at most 12,697,600 B and a system at most 131,088,384 B.

**Files.** The controller reads only `builds/SYSTEM_SHA256.sqfs` and `builds/FIT_SHA256.itb` in its state directory. The names come from the registry. Links and files that are not regular are refused. Both files are read and compared with the registry in full before the device is contacted.

| Step | Controller | Device |
|---|---|---|
| 1 | Checks both files. On a mismatch the job ends with `build_not_available` and the device is not touched | |
| 2 | Sends the signed list, if it has one, and waits for `ok`. Then writes to the journal that the transfer starts | Verifies the list and stores it, or keeps the one it has |
| 3 | `install BOOT_ID SLOT FIT_BYTES FIT_SHA256 SYSTEM_BYTES SYSTEM_SHA256` | Checks the boot ID and approval of the incoming build. Reads back the running pair and verifies it against the boot identity and signed list. Runs `begin_verified_update` before answering `ready` |
| 4 | Sends the system | Empties the target's FIT, then its system. Writes the system and syncs it. A wrong length or hash ends here, before any byte of the FIT is written |
| 5 | Sends the FIT and closes its side | Writes the FIT and syncs it. Data after the last byte are refused |
| 6 | | Opens both files again and reads them in full. Takes the system that belongs to this FIT from `approved`, by the hash it has just read |
| 7 | | `mark_installed`, then `ok SEQ` |
| 8 | Orders the trial | Immediately before an install trial, checks the boot, target and sequence, hashes both pairs again, checks them against the running and ordered identities and one signed list, then rechecks both complete records and the list. A refusal starts no trial. |

A running image may have changed on storage since the device booted. The device reads both running volumes before disabling the other slot, even if the target is already disabled. An unreadable volume, a changed pair or a pair missing from the signed list yields `device_refused:running-pair-unverified`. A different approved pair also fails. The record check requires the running system's nonzero build ID. A refusal at either check leaves the target intact. When the controller receives that refusal before `ready`, it restores the previous rollback offer. A signed list already accepted in step 2 stays installed. A rollback checks the retained pair independently, so it remains possible to leave a damaged system.

The simulator uses `try` for installs and `try-retained` for explicit rollbacks. The controller takes that distinction from the journal even when retrying after a lost request. The latter repeats the retained target check before setting trial state, with the same boot ID, sequence, active build ID, unchanged records and signed list. It can leave damaged running files behind. Neither operation repairs the files. A definite refusal can close an order only after a fresh signed check of the original boot. Silence, a busy device, another boot, uncertain restart errors or inconclusive evidence leave the order open. Both endpoints must be upgraded together. The simulator socket is trusted and the operation itself is not a signed instruction to a physical device.

In the file simulator the two operations share the final record and approval checks. For `try-retained`, a stale sequence now reports `another-seq`, a target rejected by the boot record reports `trial-record-refused` and an absent approval file reports `missing-approval`. The [ARM64 exercise](ota-rounds.md#final-check-before-setting-trial-state) routes rollback through the UBI guard. The two storage backends can return different failure details.

After the target is disabled, an interrupted transfer can leave it disabled until an explicit retry. Both sides work in pieces of 64 KiB. During a transfer the device answers every other connection with `refused busy`.

**A failure on another device.** A request may be queued while the same build is still working elsewhere. The controller checks the block list after observing the device and again under the journal lock before starting an install or requesting the retained pair. A blocked request ends with `build_failed` and keeps the previous slot available. If another device fails after the transfer has started, the transfer can still finish. The controller checks eligibility again at step 8 before ordering a trial. An already ordered trial runs under its existing supervision.

**No repetition.** Once step 2 is written, the job never sends again. If the answer is lost, or the controller or the device dies, the job ends with `transfer_unknown`, also after a restart of the controller. No trial is ordered, even if the device did finish the install. The operator starts a new install, which begins from the start. Only messages without data (`statement`, `try`, `try-retained`, `confirm`, `reboot`, `retained`) are still repeated; each is bound to a boot, a record or a nonce.

**Files for volumes.** Each device directory has `volumes/` with four regular files named after the volumes measured in #22:

| File | Volume | Capacity |
|---|---|---|
| `7-boot_a`, `8-boot_b` | UBI0 IDs 7 and 8 | 53 LEB of 258,048 B, of which a FIT may use 12,697,600 B |
| `9-system_a`, `10-system_b` | UBI0 IDs 9 and 10 | 508 LEB = 131,088,384 B |

The device refuses a `volumes` directory that is a link or lies in `/dev`, `/sys` or `/proc`.

### A new build for a device that is set up

A list of approved builds is one file, so the builds and their signature can only be replaced together:

```
opendot-ota-approved 2
sequence N
build VERSION FIT_BYTES FIT_SHA256 SYSTEM_BYTES SYSTEM_SHA256
...
signature ED25519_SIGNATURE
```

The signature is plain Ed25519 over the bytes `opendot approved builds 1`, a zero byte, and everything in the file before the `signature` line. OpenSSL makes it, `ed25519-dalek` (`verify_strict`) checks it. A list has at most 16 KiB. It is always complete: it replaces the earlier one and adds nothing to it. `N` starts at 1 and grows with every list.

**Keys.** There are three, and none stands in for another:

| Key | Who holds the private part | What it is for |
|---|---|---|
| Approver (Ed25519) | Only the person who runs `approve-package.sh` | Which builds a device may accept. The device has the public key in `approver.pub`, pinned when it is set up; no message can change it |
| Controller (Ed25519) | The controller | The confirmation of a trial. Set-up refuses a device whose approver is its controller |
| FIT (RSA-4096) | Whoever builds the images | The signature of the kernel configurations |

In the Unix socket simulator the controller forwards `approved` from its state directory unchanged for the device to verify. In the [SSH lab](ota-rounds.md#home-assistant-recovery-over-ssh-in-the-lab) the controller also verifies its own copy against the pinned approver, sequence and registry version names. The SSH receiver has its own installed list. Neither controller mode has a key to sign the list. Home Assistant never sees it.

**Delivery.** It is part of every install, before the journal records a transfer and before `begin_update`: `approve BYTES`, then exactly that many bytes. The device takes the list only if all of this holds, otherwise it answers `refused` and keeps the one it has:

| Check | Refusal |
|---|---|
| The whole message arrived | `approval-interrupted`, `approval-too-long` |
| The pinned approver signed it | `approval-not-signed`, `approval-bad-signature` |
| It has the right form | `approval-malformed` |
| Its sequence is not lower than that of the stored list | `approval-older` |
| With the same sequence it is the same file | `approval-conflicts` |
| It still has the running build | `approval-drops-the-running-build` |
| Before dropping any previously approved package, both record copies agree and any bootable alternate pair is readable and recognized | `approval-retained-unknown` |
| It still has the build in the other slot, if a rollback could start it | `approval-drops-the-retained-build` |
| It could be written | `approval-not-stored` |

A new list is written beside the old one, synced and renamed over it, and the directory is synced. A power cut leaves one whole list or the other. Storing a list changes no slot and no boot record.

**Lost answers.** Sending the same list again is harmless: the device answers `ok` without writing. So the controller repeats the message until it has an answer or the preparation limit ends the job with `device_silent`. The device may then already have the new list. That starts nothing, and the next install goes on from there. A controller that is killed here resumes the job after its start, because no transfer had begun.

A refusal ends the job with `device_refused:approval-…` before any transfer, so the build in the other slot stays available for a rollback. A rollback sends no list and works whatever the controller carries. Without a file `approved` the controller sends none, and the device decides by the list it has. A file that is unreadable, a link or too long ends the job with `approval_not_available`.

**What the operator does** for a new build: runs `approve-package.sh` over a package with all the builds still in use and the new one, with the next sequence; copies the new files into the controller's `builds/`; replaces its `approved`, by a rename; adds the build to the registry; restarts the controller. Adding a build line does not touch an open job. Changing or removing the line of the target or of the recorded source of an open job is refused at the restart, see "What Home Assistant can choose".

### Before a build is approved

`tools/approve-package.sh` is the only place where the signature of a FIT is checked. It runs where the list of approved builds is made, not in the controller and not on the device.

**Trusted input.** Everything else, all of `PACKAGE_DIR` included, is untrusted.

| Input | Where it comes from |
|---|---|
| The certificate `KEY_NAME.crt` with the public key | An argument. Refused if it lies in the package |
| The expected SHA-256 of its modulus | A separate argument. The operator must know it from somewhere other than the package or the place of the certificate; the script cannot check that |
| The approver's private key | An argument: an unencrypted PEM file with the mode 400 or 600, not from the package |
| The approver's expected public key and the sequence | Two arguments. The key must be the one that the devices have pinned |
| `fit-key.sh`, `check-cannoli-fit.sh`, `check-system-binding.py` and what they need | Read with `git archive` from the commit pinned in `tools/handover-tools.sh` (`f7c1206`), or from the commit in `OPENDOT_TOOLS_COMMIT` (40 lower-case hex digits) that the operator gives for a real build, so a changed working tree has no effect on these. `check-system-binding.py` of the present tree runs in addition, before them, because the one pinned at `f7c1206` knows neither the slot write guard nor the kernel of the installer system. A change to that file in the working tree does have an effect, so run the script from a clean checkout of a reviewed commit |
| The commits of the builds | `OPENDOT_BUILD_COMMITS`, full commits separated by spaces; without it, the tools commit. The operator states what he expects; nothing is read from the package for this |
| `fit_check_sign`, `fdt_add_pubkey` (U-Boot) | A directory; their SHA-256 is pinned in the same file |
| The container image with `dtc`, OpenSSL and `dumpimage` | Its local ID, pinned in the same file, without a network |

**What it checks**, on its own copy of the package:

1. The certificate has the expected fingerprint and holds an RSA-4096 key with the exponent 65537 (the fingerprint covers only the modulus). `fdt_add_pubkey` puts it into an empty device tree as the only key, with `required = "conf"`.
2. The package holds exactly the six files of each version, no links, and `SHA256SUMS` lists exactly these. The sums find damage; they are no proof of origin.
3. The kernel of each version is one for a slot and belongs to its system, by `check-system-binding.py` of the present tree: it has the slot write guard and is not the [kernel of the installer system](buildroot.md#the-kernel-of-the-installer-system). A version from before the guard is refused too, also as a signed version that `make-ota-package.sh` would copy.
4. U-Boot's `fit_check_sign` verifies every configuration, not only the default one. The exit code is not enough: the output must name that configuration, `sha256,rsa4096` and the key, and report both content hashes (kernel and DTB).
5. `check-cannoli-fit.sh --signed` compares the FIT with the profile of 15 configurations and their default, which the signature does not cover, and the kernel and DTB with the files of the package. It calls `check-system-binding.py`, which reads the length and SHA-256 of the system from the initramfs inside the signed kernel and compares them with the SquashFS.
6. The manifest, the lengths, that `ORIGIN` holds exactly one line `commit `, naming one of the commits in `OPENDOT_BUILD_COMMITS`, and that no two versions have the same FIT. The report states the commit of each version.

**A package from builds.** `tools/make-ota-package.sh` makes the package from the outputs of `tools/build-image.sh` and signs the FITs with the release key, which is mounted read-only into a container without a network and never copied. A version is either a build directory (`out/build/images`) or a signed version directory of an earlier package, copied unchanged, so that builds in use stay in the list. Before the copy, `check-cannoli-fit.sh` checks that its FIT holds the kernel and the device tree next to it and signature nodes of this key name, and the manifest must describe the system next to it; the signature itself is checked only at the approval. A build directory without `ORIGIN` needs `OPENDOT_BUILD_COMMIT`. For an encrypted key without `PASS_FILE` the script asks for the passphrase on the terminal, once, without showing it. The passphrase then goes through pipes into the container and to OpenSSL, never to a file, an argument, the environment or a log. That is the way for a release key ([key lifecycle proposal](fit-key-lifecycle.md)); `PASS_FILE` is for tests. Without a terminal and without `PASS_FILE` the script refuses. The key and the output must lie outside any git work tree.

```
OPENDOT_TOOLS_COMMIT=$(git rev-parse HEAD) OPENDOT_BUILD_COMMIT=<40 hex of build B> \
  tools/make-ota-package.sh . UBOOT_TOOLS_DIR FIT_INPUT_CACHE KEY_DIR KEY_NAME NEW_PACKAGE \
  1.0=OLD_PACKAGE/1.0 1.1=BUILD_B/out/build/images
OPENDOT_TOOLS_COMMIT=$(git rev-parse HEAD) OPENDOT_BUILD_COMMITS="<commit A> <commit B>" \
  tools/approve-package.sh NEW_PACKAGE KEY_NAME.crt MODULUS_SHA256 APPROVER.pem APPROVER_PUBLIC 2 . UBOOT_TOOLS_DIR NEW_LIST
```

The script prints the fingerprint of the certificate; compare it with the one you know. `tools/test-make-ota-package.sh` runs both steps with throwaway keys.

**Signing.** Only then does a second container start, without a network. It sees the private key and the finished list, nothing of the package; the container that reads the untrusted package never has the key. OpenSSL compares the public part with the expected one, signs, and verifies the signature with the expected key. The script never copies or prints the private key.

The list and the store appear together under the new name, by one rename, after that. A refusal leaves nothing behind. The script does not know the earlier lists: that the sequence is the next one, and that no build still in use is missing, is up to the operator, and each device checks it again.

**What the device does.** Before `begin_update` it compares the lengths and hashes of the offered build with its own list, whose signature it verifies at every use. It verifies no RSA signature and does not unpack the FIT. So it relies on the approver signing only what this script has checked. Two things are trusted at set-up, and simulated here by writing the files when the device is created: the approver's public key and the first list.

### What is modelled

| Real here | Modelled |
|---|---|
| Two kernels and two different SquashFS files, byte for byte, in FITs signed with a throwaway test key by the handover tools of commit `f7c1206`. That commit is the source of the tools, not of the two builds | UBI and NAND: no volume update, erase blocks, bad blocks or wear. A file keeps its length; a UBI volume does not, so a real backend must use the approved length |
| Separate controller and device processes, the socket, both streams, `SIGKILL` at exact bytes | The link to an Echo: no Wi-Fi, no authentication or encryption of the transfer. The list of approved builds is signed, and the files are compared with it |
| SHA-256 and length on sending, receiving and in the readback | The readback comes from the page cache of the host, so it finds wrong writes, not a bad flash |
| `begin_update`, `mark_installed`, signed statements and confirmations from `bootctl` | U-Boot: a slot loads if its two files match a line of `approved`. The RSA signature is checked before approval, with U-Boot's host tool, and **not** by the controller, the device or a U-Boot on a board |
| The supervisor's decisions, its report and its live consent: `opendot-watchdogd.c` itself, read by `SupervisorReport` and asked through `SupervisorSocket` | What the supervisor sees: its clock, watchdog, interface, processes and `R` come from the file `conditions` |
| | stage1, the kernel and the booted system. The images never run; `good`, `unhealthy` (the agent does not come up) or `crashing` is set per build in `behaviours` |
| | The binding of a FIT to its system on the device. It comes from `approved`, where it was checked against the initramfs; the device does not unpack the FIT to read it. On an Echo stage1 checks it at boot, which does not run here |

### Health in the simulator

No health value is fixed in the code. In a trial boot the device starts the supervisor in a directory of its own, hands it `/chosen` and `boot_id` of that boot, gives `commit_trial` the report that the supervisor wrote, and asks it for consent as a real updater would. The file `conditions` in the device's directory sets the inputs and can be replaced (by rename) while the device runs:

| Line | Values, default first | Where it goes |
|---|---|---|
| `link` | `up`, `down`, `absent` | the interface flags of `wlan0` |
| `address` | `yes`, `no` | IPv4 address and default route |
| `wpa_supplicant`, `udhcpc`, `sshd` | `yes`, `no` | `/proc/*/comm`, the listener on port 22 |
| `keepalive-errno` | `0`, an errno | the answer of the watchdog driver |
| `supervisor` | `running`, `stalled` | a stalled one gets no more rounds, so its report ages |
| `reachable` | `20`, seconds of uptime, `never` | when `R` (`/run/opendot/reachable`) is created; only while link, address and `sshd` are there |
| `boot-completed` | `yes`, `no` | required at entry and again after live consent |
| `agent` | `yes`, `no`, or the second of uptime from which it is up | checked at both points against the current simulated uptime |
| `speed` | `100`, 1 to 1000 | simulated seconds per real second |

Immediately after the live reply the simulator rereads `conditions` and looks up the running FIT in `behaviours`. The boot must still be complete, the agent must be up and the build must still be marked good. Missing or unreadable evidence prevents the first record write. The controller can retry with a fresh confirmation during the same trial.

The simulated clock stops at every supervisor round (5 s), so a busy host slows a trial down and does not skip a check. In a trial boot the device's statement and confirmation, the supervisor's report, the live question and the commit use the same simulated time as the C code, so the device's limits (60 s, 8 s, 840 s) are measured on one clock. A statement is valid for 60 s from the moment it is issued, and it has expired at exactly 60 s. Accepting the confirmation does not extend it. The controller's deadline for the answer to its query is separate. It is also 60 s and also exclusive, but it runs on the controller's own real clock, which the simulated one does not move. Two things are simplified. Reading and writing the record takes no simulated time, and an answer arrives in the simulated second of its round. A trial ends only when the supervisor calls `reboot` or when the last accepted keepalive is 30 s old.

**The limits are the supervisor's own.** The simulator adds none. `R` must be there before 300 s. `commit_trial` refuses with `TooLittleTime` when its last reading of the clocks, made after the live reply and the local probe, lies beyond 840 s of uptime. A reading at exactly 840 s passes. That reading is not a bound on the writes that follow it (see [bootctl.md](bootctl.md#transactions)). The times below hold only in the simulator. Suppose the board is otherwise healthy, a keepalive is accepted at every check through 895 s, there is no earlier reset and the supervisor has taken no `committed` message by its check at 900 s. It then feeds the watchdog last at 895 s, first does not at 900 s, and the simulated hardware timeout resets the board at 925 s. A loss of liveness (port 22 not listening for 60 s, for example) or a failed keepalive can end the feeding earlier. These three times follow from the simulator's 5 s round and its 30 s model of the timeout, and they are not guaranteed on hardware.

**The socket.** The supervisor listens on an abstract datagram socket. On a device its name is fixed; in the simulator each boot of each simulated device gets a random one, so parallel runs on one host cannot reach each other or a real supervisor.

**After the commit** the supervisor must take `committed`. `commit_trial` sends it once, after both copies are written and read back equal. The supervisor takes the message at its next check and handles it before it tests the 900 s limit, so a message taken by the check that first finds 900 s passed still counts. If it has taken none by then, it stops feeding and the board resets into the slot that was just committed. When the reply does not show `committed`, the device repairs the record and then calls `settle_trial`, in the order that [bootctl.md](bootctl.md) asks for, and only then does anything else. `settle_trial` writes nothing and sends the message again. The device repeats this until a reply from this boot's supervisor shows `committed`. Once it has, the simulator stops the supervisor, so a settled boot runs without one, like every committed and fallback boot here. Its behaviour there is covered by `bootctl/tests`.

Two more files in the device's directory belong to this. `supervisor-fault` holds `lose-request|lose-reply check|committed N` and loses the next `N` messages of that kind. The simulator counts `N` down in the file, also in `fault` and `record-faults`. To change one of these files while the device runs, take an exclusive `flock` on the device's directory and replace or remove the file; otherwise the simulator can put the old count back. `trials` is written by the simulator, one line per finished trial: `boot 2 uptime 925.00 fed 895.00 committed no`.

## Statement compatibility

The simulator and controller use [version 2 statements](bootctl.md#remote-confirmation). A signed statement is 320 bytes. The local socket response occupies 644 bytes including the prefix, hexadecimal encoding and newline. Both peers must use the same version. Finish any open attempt before changing versions. A version 1 response has the wrong length and appears as a silent link. There is no downgrade path.

## When the result of a commit is unclear

A commit writes two copies of the record. The device can lose its power between them, a write or a read can fail, and the answer can get lost. [bootctl.md](bootctl.md) lists what the copies then hold. The rules across the three parts:

- **`Committed` needs two copies that were read, are valid and identical, and name the running slot.** The signed statement includes the agreed record and a fresh nonce. The controller checks the current sequence and ordered build before closing the attempt. A missing answer, the newest copy alone or an earlier statement is never enough.
- **`Failed` needs a decided record too.** While the copies differ or one cannot be read, the job stays open with `commit_undecided` in `note`, and `record_undecided` is true in the entity.
- **Nothing is repeated blindly.** A device writes the commit at most once per boot, whatever confirmations arrive. The controller orders one trial per attempt and after an unclear answer only asks for a statement.
- **The device repairs first.** Before any statement, and after an uncertain error before any other operation, the device repairs the record. In a boot whose reason is `trial` it uses `repair_trial`, which also checks the running build, and in every other boot it uses `repair`. A repair that failed with an uncertain outcome is not repeated in that boot. In a trial boot `settle_trial` follows once both copies are equal and name the running slot. It writes nothing and only sends `committed` again, so a commit that turns out to be complete also lifts the supervisor's 900 s limit if the supervisor takes the message no later than the check that first finds 900 s passed.
- **A lost `committed` is not a failed commit.** `commit_trial` sends `committed` once, after both copies are on the flash. Settlement is a reply from this boot's supervisor that shows `committed`. A lost reply means the supervisor may already have the message. A lost message means it has not. The device cannot tell which, so it calls `settle_trial`, which sends `committed` again and writes nothing. If the supervisor takes no message by the check that first finds 900 s passed, it stops feeding. The board resets, starts the committed slot and stays there, with no second trial and no second commit. The status shows the build as committed all the time.
- **One extra restart is possible.** When both copies name the new slot but the old one runs, because U-Boot could not read the newer copy, the controller orders an orderly reboot into the committed slot (`committed_slot_not_running` in `note`). This is not a trial, and it is done only for the boot reasons `normal`, `trial-failed` and `trial-load-failed`.
- **An unclear record before a trial** (`begin_update` or `mark_installed`) ends in `transfer_unknown`. Nothing is sent again and no trial is ordered. The active pair is never written.

**A failed lease check after readiness.** The device compares both copies with the complete disabled record before each volume update. An error at `clear-fit` preserves both inactive images. An error at `write-system` leaves the old system and an empty FIT. An error at `write-fit` leaves the newly transferred system and an empty FIT. In each case the target stays disabled, the active pair stays intact and no trial is ordered. The controller can see a refusal or lose the reply during transfer. It does not retry the install on its own. The simulator test `a_bad_lease_read_stops_before_touching_the_next_volume` injects a failed read of copy 0 and a corrupt read of copy 1 at each boundary, then checks a fresh request.

**An install that was cut off.** Power lost in `begin_update` (W1) or in `mark_installed` can leave two valid copies that differ. Every later change would be refused until `repair` has run, so the device runs it in the next boot, before it answers anything:

- The device process holds the lock of the volume for its whole life, so the repair, the statement and the next install are one writer.
- `repair` writes only if the newest copy is not older than the record that U-Boot booted from and, after a normal boot from that record, names the running slot. It reads both copies back. Either of the two records names the same active slot, so the repair cannot change which slot is active. That is the difference to an unclear commit, where the copies name different slots.
- Nothing goes on by itself. The request has ended with `transfer_unknown`, and the target slot keeps the bytes that it had. After a cut behind the first copy of `mark_installed` the target becomes `BOOTABLE` with the complete, verified build, but it gets no trial without a request.
- A new request starts from the beginning: it names the present boot (`same_boot`), needs a statement that is not `record_undecided`, and transfers the whole build again.
- If the repair fails too, the request ends with `device_undecided` and nothing is sent. The next boot tries the repair once more.

A temporary read error can clear at the next observation. If the record stays undecided, review the copies and the available [recovery path](recovery-limits.md) before considering a restart. A restart cannot guarantee repair. The controller does not restart the device for this reason alone. A job waits, and the operator may `abandon` it, also while the device is reachable. The build then counts as failed and is blocked on all devices until `allow_retry`, even if the repair later finds the new build committed. Abandoning cannot undo writes or recall a confirmation that is already on its way, so a device that repairs its record may run the new build or confirm it afterwards. Check the reported version and whether it is committed before deciding what to do next. The summary that the update entity shows for an abandoned job describes only the last verified observation of the device and can be out of date after a refused statement. It makes no claim about the build while the device does not answer or a new job is open. It never promises that a rollback is available. An intact old pair does not mean that a rollback is available, because `abandon` does not restore the offer that the install removed. A new request ends with `device_undecided`.

To reproduce the cases, `record-faults` in the device's directory holds lines `STAGE TIMES OPERATION FAULT`. The stages are `boot` (U-Boot's reading), `repair`, `commit`, `settle` (`settle_trial`, which only reads), `statement`, `begin`, `clear-fit`, `write-system`, `write-fit` and `mark`; the operation counts the reads and writes of copies from the start of the stage; the faults are `cut-before`, `cut-torn`, `cut-after`, `write-fails`, `write-fails-landed`, `write-lands-corrupt`, `read-fails` and `read-corrupt`. After a cut the process ends, and starting it again is the power coming back. `TIMES` goes down only when the operation was reached, so the rest shows how often a commit was really tried.

## Approval is not evidence

| Question | Who answers |
|---|---|
| May this start? | The operator's call in Home Assistant. It only opens a request |
| Is the device healthy? | The device (`LocalHealth`), in its own boot |
| Does it answer? | `reachable` in the state. Shown, used for nothing else |
| Did the ordered build boot in the ordered trial? | The device's signed statement, checked by `bootctl`'s `Controller`, which then signs the confirmation |
| Commit | The device's `commit_trial`, only with health and that confirmation |

No request on the socket can confirm or commit. A healthy and reachable trial whose confirmation does not arrive falls back. The status always says `evidence: simulated`.

## No voice

An install, rollback, retry or abandon is refused unless all of this holds:
- the call carries a user, and Home Assistant finds that user to be an administrator;
- it does not run in a conversation session;
- it does not run inside a script, an automation or a template or intent script. The developer tools run an action as a script with an id `websocket_api.…`, which is allowed;
- the entity is not exposed to Assist, Alexa or Google Assistant. This is a second barrier: an exposed entity refuses everything until it is hidden.

The price is that an automation cannot update a device, even one written by an administrator. A call to the HTTP or WebSocket API with an administrator's long-lived token looks the same as a click and is accepted, so a voice bridge outside Home Assistant that holds such a token is not stopped.

## When the controller does not answer

The update entity is then `unavailable`, as Home Assistant expects of an entity that cannot be reached. After one to one and a half minutes without a usable answer Repairs shows one notice about the controller. It goes away by itself with the next good answer and when the entry is unloaded or removed. A shorter restart of the controller brings no notice, and there is none while polling is switched off for the entry. A request ends in one of two errors.

| Error | Meaning | What the operator does |
|---|---|---|
| `request_not_sent` | The request was not written to the controller, because connecting to it failed on every attempt or because Home Assistant skipped the call. It was not sent | Repeats it when the device is available, if it is still wanted. Nothing is repeated by itself |
| `outcome_unknown` | The request was written and no usable answer came back, or the controller was silent for 30 s after it accepted the request, or it later had no record of it. The request may have been carried out, may still be running or may not have arrived | Does not repeat it and checks the reported version and the state of the device first. The integration only asks for the result of the same request id |

Both are raised to the caller and shown as a warning in Repairs. The sensor `Last request` shows `ok`, `request_not_sent` or `outcome_unknown`. It stays available while the controller is down, unless the controller has not answered since Home Assistant started or the integration was reloaded: then the sensor is `unavailable` like the update entities, until the first answer. The reports survive a restart of Home Assistant.

A `request_not_sent` report is closed in Repairs or by the next request for the device that the controller answers. There is one per device, for the latest request that was not sent. The late answer to an older request does not close it.

An `outcome_unknown` report stays until the controller knows the request in any state, including `open`, or until the operator closes it in Repairs. The controller keeps only the last 64 results of a device, so the request may never have arrived or may have been forgotten. The report cannot tell which. Closing the report only removes the message. It does not start, repeat, stop or undo anything. After a request was written, the integration sends nothing new for it and only asks for the result of the same request id. A request that was written never becomes `request_not_sent`.

A report from an earlier version can differ. An `outcome_unknown` report that was stored as not closable becomes closable when the integration is set up. A `request_not_sent` notice from that version may be ambiguous, because it replaced an unknown request 10 s after the report when the controller did not know the request, and the controller may only have forgotten it.

**`update.install` on an unavailable entity still reports success.** Home Assistant Core drops unavailable entities from a service call before any code of the integration runs (`homeassistant/helpers/service.py`), writes a line in its log and returns success. The integration does not patch this. It listens for the call and reports the skipped install in Repairs and in the sensor. The services of the integration itself do raise `request_not_sent`, because it resolves their targets first.

A call that is cancelled while its request is being sent, for example because the client disconnected, is reported as `outcome_unknown`. So is every request that still waits for its answer when Home Assistant stops, because Home Assistant saves its reports before it cancels such calls. The report is cautious: the request may never have left. If the connection then fails, `request_not_sent` replaces the report. If the answer still comes, the report is removed, and with it a `request_not_sent` report that was open when the request started. A request made while Home Assistant is stopping is not sent and is reported as `request_not_sent`.

A name with a character the protocol cannot carry is refused in Home Assistant as `malformed`. Nothing is sent, and an earlier `request_not_sent` report stays.

The report is made only for a direct call of an administrator. An install from an automation, a script or an assistant is refused anyway ("No voice"), so when Home Assistant skips it, only its log says so.

## States and errors

Idle polling and update preparation use one signed statement to check the running slot and record a late fallback under the controller lock. A storage error stops the service before it publishes that observation. The final observation while finishing a job stays passive so a restart between the commit and the journal update can still finish that job. The next monitoring pass checks for a late failure. `reverted` describes the last successful update when it is still the latest update request. A newer job that is still open and owns the latest failed attempt does not make it `reverted`. This happens for example after an `abandon` that is not yet finished. A newer job that has not started an attempt does not hide a late fallback. A later unsuccessful request has its own error and the failed version remains in `blocked_versions` until the operator allows a retry.

The `recovery_required` attribute describes the device itself. It is true when the device reports an uncommitted `fallback`, `both-failing` or `no-record` boot. It is unknown when the controller has no observation or cannot reach the device. A normal trial or a read error alone does not set it. Check `record_undecided` separately. The warning remains visible after an operator allows a retry, even if a later request replaces the last error. `blocked_versions` applies across devices. Clearing a block neither repairs a boot record nor starts an update.

The attributes show `job`, `job_version`, `job_phase` (`preparing`, `trial`), `rollback_version`, `blocked_versions`, `last_operation`, `last_version`, `last_error`, `reachable`, `reverted`, the slot, the boot reason, whether the running system is committed, `record_undecided` and `note`.

| Situation | Result |
|---|---|
| Second request while one is open, also from another client | `busy`; nothing starts |
| Rollback names a build that is no longer offered | `rollback_target_changed` and nothing starts |
| Controller does not know the rollback line with a target | `rollback_guard_unsupported` and nothing starts |
| No build to roll back to | `nothing_to_roll_back_to` and nothing is sent |
| The running version is requested again | `already_running` |
| Refusal before restart with signed evidence of the original boot | `trial_not_started` closes the job without blocking the build. Check the device before choosing a retained boot. |
| Trial failed (unhealthy, crash, no confirmation) | `trial_failed`; the device falls back and the build is blocked on all devices (`build_failed`) until `allow_retry` |
| Commit without a clear result | The job stays open, `record_undecided` while the copies do not agree; see [above](#when-the-result-of-a-commit-is-unclear) |
| Boot record undecided when an update is requested | `device_undecided` after the preparation limit; nothing is sent and the build is not blocked |
| Device silent before the trial | `device_silent` after the preparation limit; the build is not blocked |
| Device silent in the trial, or reachable with an undecided record | The job stays open without a limit. The device ends it when it returns and settles its record, or the operator with `abandon`, which counts as a failure and blocks the build until `allow_retry`. A confirmation already sent is not recalled, so the device may still run or confirm the new build after a repair |
| Approved files missing, changed or swapped in the controller | `build_not_available`; the device is not contacted and the earlier build stays available for a rollback |
| Transfer interrupted, or its answer lost | `transfer_unknown`; nothing is sent again, no trial |
| The installer on a real device refuses before it asks for the image, or does not start | `device_refused:WHY` with the installer's own reason, or `device_silent`. Nothing was written, and the build in the other slot stays available for a rollback |
| The controller cannot verify its approval list before a transfer | `approval_not_available`. Check the signed list, registry and configured sequence. |
| The list changes during an SSH upload | The target may already contain the new build. The controller checks again before ordering the trial. A failed check ends the job with `approval_not_available`. |
| The list is missing or changed while an SSH trial is pending | The entity shows that confirmation is withheld. Review the signed list and trial status. Restoring the original file can resume the open job without a new request. The device deadlines still apply. |
| The controller cannot verify reachability for the current SSH trial | `commit_unreachable`. The controller withholds confirmation and retries after a new signed observation. Check connectivity before the trial expires. The device may answer status requests even when this separate check fails. |
| Device refuses the list of approved builds | `job_failed`, `device_refused:approval-…` in `last_error`; the device keeps its list, both builds and the rollback |
| Device refuses the list again just before the trial, for example because its stored list has a higher sequence | The refusal is recorded as `other` and `last_error` names it. The job ends without a trial. If the device's record copies also disagree, the refusal cannot be recorded and the job stays open until the record settles or the operator uses `abandon` |
| Answer to the list lost, or the device restarts there | The list is sent again; `device_silent` after the preparation limit |
| Device refuses the build or its readback differs | `job_failed` in Home Assistant, `device_refused:WHY` in `last_error`; no trial |
| Any other answer lost between two parts | The same question is asked again; one trial only |
| Controller does not answer | `request_not_sent` or `outcome_unknown`, see above |
| Controller killed or restarted | The entity is unavailable, the journal and ledger resume the same job. A sent install with no attempt in the ledger ends with `transfer_unknown`. A waiting call goes on if the controller is back within 30 s |
| The registry no longer matches the device, key, target or recorded source of an open job | The controller refuses to start and writes nothing. Restore the original registry to have the job handled as usual |
| Home Assistant restarted | The job goes on in the controller and is shown again. The waiting call is lost, its result is in `last_error` |
| Request longer than 15 minutes | The call ends with `still_open`, the job goes on |
| Committed build falls back later | `reverted`, and the build is blocked |
| Controller cannot write its state | It stops; after a restart it resumes from the last durable state |

**Busy** is answered per device. It covers a second request for the device. It also covers `abandon` while the controller is sending a command to that device, such as the trial request, the confirmation or the restart. On an SSH link the confirmation first runs a reach check, so a held confirmation can last two link timeouts, which is 60 s with the default setting. Signed statements and other queries do not hold the device, and other devices are not affected. `abandon` waits up to 2 s for the command to end. If the command is still running, the call answers `busy` and changes nothing. A long command can make a repeated call answer `busy` again. The controller keeps no intent to abandon and does not repeat the abandon after `busy`. The existing trial can continue and complete. Check the trial and the reported version before you repeat the call. When `abandon` succeeds, no new command is sent for that trial. It cannot recall a command that was already sent, and a command that the network delivers late can still reach the device.

**Rollback** explicitly tries the build retained in the opposite slot. Normally this is the version that ran before the last successful update. An install removes that offer before writing the target. Only an installer that stopped before it asked for the image restores it. An interrupted transfer does not restore it, and neither does `abandon`. An intact old pair therefore does not mean that a rollback is offered. The offer is also withheld while the last signed observation shows the offered build running. This happens for example after a late fallback or after an abandoned rollback that landed. `rollback` then answers `nothing_to_roll_back_to`, also when that build is blocked. The journal keeps its entry. The offer returns when a later observation shows another build running. The controller keeps the last observation unchanged while the device is silent. The offer therefore stays as that observation decides until the device answers again. Before the first observation after a controller start, the offer comes from the journal alone. It may briefly appear for the build that is running.

The service `opendot_ota.rollback` sends the name that the entity shows as `rollback_version`, read from the status that Home Assistant Core holds when the service runs. Without a name it refuses at once with `nothing_to_roll_back_to`, or with `busy` while a job is open, and sends nothing. If the controller offers another build by then, for example after a second client installed another version, it answers `rollback_target_changed` and nothing starts. Home Assistant shows the version it expected. It does not roll back to the new target on its own. The operator checks the entity and asks again if the rollback is still wanted.

When the controller does not know the four-field line, Home Assistant shows `rollback_guard_unsupported`. It sends no second line without a name, so an old controller starts nothing. Update the controller before rolling back from Home Assistant.

The guard has a narrow scope. The name comes from the status cached in Core when the service runs, so it does not show that the operator saw a fresh entity in the interface. The controller compares names only, and only at admission. If an administrator changes the registry so that the name points to other files, the names still match and the guard does not notice. The job is then bound to the build that the registry names at admission. It protects against another client changing the offered build between that status and the request. It does not prove which files the operator meant.

If transfer and registration succeeded but the device refused to start the trial, the controller can finish with `trial_not_started`. It offers the newly installed version as the retained candidate. This gives the operator a way out if the running files went bad after the transfer started. The offer is not evidence that the files are intact. The device checks the retained pair against the signed list before ordering and again before restart. A damaged target cannot be tried. There is no automatic transition to a retained boot.

A rollback can itself be refused after the first check. Home Assistant reports `rollback_not_started` for that service call. The job still ends with `trial_not_started`, the retained version stays available for a new explicit request, and the refusal does not block the build. If the running pair is intact and the other slot is damaged, use `update.install` with the approved version to rewrite the inactive slot. If neither pair can be verified, keep the current boot running and arrange local recovery. The rollback offer and the boot-based `recovery_required` flag do not establish that either pair can be read from storage.

The controller saves the refusal in the ledger before finishing the job in the journal. If it restarts between those writes, it reconstructs the same result and offer without sending another trial request. Upgrade the controller, simulator and integration together. Older controllers cannot open an extended `not-started` line.

The status API and update entity expose `last_trial_refusal` from the latest ledger attempt on that device. A normal refresh or controller restart preserves the value. Starting another attempt clears it. Requests that end before an attempt opens leave it unchanged. It can be null for older records. The simulator reports `trial-pair-unverified` when it cannot verify both pairs for install and `the-slot-holds-another-build` when it cannot verify the retained target for rollback. Unrecognized reports appear as `other`. The reason is diagnostic. The signed statement proves the original boot and record state only.

The ARM64 pair guest group `refusal` runs the controller against the simulator with Linux UBI on synthetic NAND. It interrupts the controller before each trial, injects an uncorrectable read on the running FIT and then on the rollback target system, and checks the MTD error counter, signed boot identity, unchanged records and empty flash mutation log. Removing only the target fault allows a fresh explicit rollback while the original FIT remains unreadable. After clearing the remaining injected fault and reattaching, the guest checks both pairs and the committed slot. The separate Home Assistant `real` scenario exercises service errors and repair by reinstalling against the file simulator.

On 20 December 2026 the isolated Home Assistant Core run in `real` mode passed 373 checks with the full-size synthetic CI payloads. These included controller restart with a pending rollback, both refusal diagnostics, no writes to the files or records during refusal, a successful explicit retry after removing one fault and a reinstall over a damaged retained FIT. The guest group ran separately.

## Reproduction

See [50 full-size installs and 25 rollbacks](ota-rounds.md) for the shared inputs, separate Home Assistant and ARM64 runs, and checks after each round.

Rust checks, no device and no network once the crates are cached:

```
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

Test with Home Assistant Core 2026.12.2. The three binaries must be static, because they run inside the Home Assistant image. Fetch the pinned image once. The test runner then uses only the local store, with networking disabled, no capabilities and a read-only root.

```
docker pull "$(tools/ha-ota-check.sh --print-image)"
RUSTFLAGS=-Ctarget-feature=+crt-static cargo build --locked --release \
  --target x86_64-unknown-linux-gnu -p opendot-ota-controller -p opendot-ota-sim
bin=$PWD/target/x86_64-unknown-linux-gnu/release
tools/build-ota-sim-supervisor.sh $bin/ota-sim-supervisor -static
tools/ha-ota-check.sh $bin/opendot-ota-controller $bin/opendot-ota-sim $bin/ota-sim-supervisor all
```

The host CI runs `tools/test-approval-inputs.sh` with empty files. It checks sequence and fingerprint syntax, key permissions and rejection of package-supplied trust files including symlinks. Valid inputs must reach the missing handover repository check. These tests stop before Docker or signing and leave the output directory empty.

The full package tests, `tools/test-make-ota-package.sh` and `tools/test-approve-package.sh`, run separately and by hand. No workflow runs them or `tools/make-ota-test-package.sh`, which makes their input. They need:

- two different pairs of kernel and system (`PAIR_1.0`, `PAIR_1.1`) whose kernels have the slot write guard (`873bac40`, 22 December 2026). `make-ota-package.sh` and `approve-package.sh` refuse a kernel from before it;
- in each pair directory an `ORIGIN` with one line `commit `, a `SHA256SUMS`, and every file that `SHA256SUMS` lists. `make-ota-test-package.sh` requires the commit in `OPENDOT_TOOLS_COMMIT` there, or `f7c1206` without that variable. It compares text and does not prove which source a pair was built from;
- a clone that holds that commit, the three U-Boot tools, the local image and the cache of FIT inputs.

The two pairs of `bdc99fb0` in the [results of 1 January 2027](#package-tests-of-1-january-2027) are enough for the tests. They are not enough for a release. For a release commit, build two variants with different options, each from an empty output folder. `OPENDOT_CPU` selects the one CPU to use:

```
export OPENDOT_TOOLS_COMMIT=COMMIT_OF_BOTH_PAIRS
tools/make-ota-test-package.sh HANDOVER_REPO UBOOT_TOOLS_DIR FIT_INPUT_CACHE PAIR_1.0 PAIR_1.1 local/two-systems
tools/test-approve-package.sh local/two-systems HANDOVER_REPO UBOOT_TOOLS_DIR
tools/make-ota-test-approvals.sh local/two-systems HANDOVER_REPO UBOOT_TOOLS_DIR local/approvals
tools/ha-ota-check.sh $bin/opendot-ota-controller $bin/opendot-ota-sim $bin/ota-sim-supervisor real local/approvals local/two-systems
```

A lab unit that runs a pair from before the guard can get no new approval. Its running build must stay in the list, and a package with that build is refused. This tool gives such a unit no way to an update.

One package is approved with:

```
tools/approve-package.sh PACKAGE_DIR KEY_NAME.crt MODULUS_SHA256 APPROVER_KEY.pem APPROVER_PUBLIC_KEY SEQUENCE HANDOVER_REPO UBOOT_TOOLS_DIR NEW_OUTPUT_DIR
```

`make-ota-test-approvals.sh` keeps its private keys in `/dev/shm`, removes them when it ends, and fails if one is in the output. Its lists are `first` (sequence 1, only 1.0), `second` (2, both builds), `conflict` (2, only 1.1), `dropped` (3, only 1.1) and `foreign` (3, both, by another approver).

`make-ota-test-package.sh` creates its keys in a tmpfs of a container without a network. They disappear with it and are never printed; the output keeps only the certificate and its fingerprint, in `trust/` beside `package/`. The script fails if it finds a private key in the output. `refused/` holds three FITs that must never be approved: signed with a foreign key of the same name, unsigned, and validly signed but meant for the other system.

The fourth argument is otherwise `fallback` (late failure on one of two simulated devices), `checks` (states and errors), `unclear` (only health and unclear commits), `outages` (only the part about a controller that does not answer), `rounds` (the 50 updates) or `all`. The `all` mode runs `fallback` in a separate process with its own temporary state before the remaining checks. Keys and state are created for each run in the container's tmpfs and disappear with it.

By hand, with the binaries above on the `PATH` (a new empty `lab`; `HA` is the configuration directory of a test Home Assistant with the integration copied to `HA/custom_components/`):

```
mkdir -m 700 state lab /dev/shm/opendot-boards
mkdir -p "$HA/opendot_ota"
key=$(opendot-ota-controller init state)
opendot-ota-sim create lab "$key" 1.1 one 1.0:good 1.1:good 1.2:unhealthy > state/registry
mv lab/builds state/builds
cp lab/approved state/approved
opendot-ota-sim run lab one "$bin/ota-sim-supervisor" /dev/shm/opendot-boards &
opendot-ota-controller serve state "$HA/opendot_ota/control.sock" --simulation
```

For a containerized test, share a dedicated directory containing only `control.sock` with Home Assistant at `$HA/opendot_ota`. Mount the directory read-only and use a UID that can connect to the socket (mode 0600). A bind mount of the socket file alone keeps pointing at the old socket after a controller restart. Keep controller state, builds and private keys outside that directory. The [ARM64 SSH lab](ota-rounds.md#home-assistant-recovery-over-ssh-in-the-lab) checks reconnection during both install and rollback.

Then add the integration "OpenDot OTA" in Home Assistant. Keep the path of `lab` short: the absolute path of a device's socket must stay under 108 bytes, or the device is reported as silent.

## Results

The `fallback` scenario installs 1.1 on the first simulator, queues it on the second and changes one byte of the first simulator’s committed FIT while it is stopped. On restart the simulator selects 1.0. Home Assistant must show a shared block and a local recovery warning. Both implicit and explicit requests for 1.1 must fail. The block must survive a controller restart. Only an administrator can lift it. A fresh request then succeeds on the second device while the first still needs recovery. The test compares hashes and modification times of the four volume files and all 20 record blocks to detect unintended writes. Finally, a temporary read fault on the second device must clear without another boot or trial. These checks use small synthetic files and the simulator’s boot selection model.

One full run (`all`) on 2026-12-19, on one core at nice 19, with real Home Assistant Core 2026.12.2 (image ID in the script), with the merged supervisor and its live consent in every trial:

Results on the supervisor branch before catalog integration (3ddb06b)

- 317 checks passed before the restart of Home Assistant and 19 after it, in 6 min 56 s. Among them are four trials refused for `R`, `sshd`, the agent and the boot (one each), and the unclear commits: power lost in the first copy, after it, and after both copies before the answer, the last also with the controller killed; a failed second write while the device runs on; and a copy that cannot be read. Each is one attempt with one commit, and after the cuts the old pair has the same hashes and modification times.
- The supervisor's limits: a confirmed trial without an agent, and one whose agent comes up at 841 s (`TooLittleTime`), are both fed last at 895 s, end at 925 s without a commit and fall back. A trial with an undecided record ends the same way, and the repair in the next boot decides it.
- With two lost replies to `committed` the supervisor already has the message, so the device sends it again with `settle_trial` in the same boot and no restart follows. With every message lost the supervisor never takes one. In the simulator, with the board otherwise healthy, it is then fed last at 895 s and not fed from 900 s, and the board starts again in the committed slot. Both cases are one attempt and one commit.
- The others cover the refusals above (a user without administrator rights, no user, a conversation session, a script, an automation, an exposed entity), the install button over the WebSocket API, concurrent and repeated requests, lost requests and answers on both links, an unhealthy and a crashing build, a missing confirmation, a silent device, `abandon`, a killed controller, and a restart of Home Assistant with an open job.
- Also covered is a controller that does not answer: down before the call, with and without Home Assistant having noticed; gone and back during the call; a request whose answer is lost and one that never arrives; silence after acceptance; a start of Home Assistant without the controller. Each time the error, Repairs and the sensor are compared, and the ledger shows one attempt or none. Nothing starts by itself after a recovery, and a rollback works afterwards.
- The reports of unknown results are checked as well. A request whose answer was lost is asked for again by its own id and sent once. A result that stays unknown is still reported after the former 10 s limit and nothing is started. Closing the report in Repairs starts or repeats no request. The check counts every request that reaches its proxy, also those the proxy drops, and sees only reads of the same request id afterwards. Reports that an earlier version stored as not closable become closable after a restart without the controller.
- The same check fails on the integration as it was in `f51b5de`: `update.install` reports success and nothing is shown, and the integration's own service `abandon` ends without an error.
- 50 updates and 25 rollbacks, all called in Home Assistant, a rollback after every second update: 75 trials, all confirmed and committed, the slots alternating.

`test-approve-package.sh` on the same day: the good package accepted, an existing output not replaced, the list signed by the approver including its sequence, and 37 packages or inputs refused, none of them leaving an output. Refused were a foreign key, an unsigned FIT, a FIT with the system of the other build in both directions, another kernel beside the FIT, one FIT twice, a changed byte with and without matching sums, a damaged signature of the last configuration only, a changed `default`, five of the six files missing one at a time (not the DTB), a short FIT and system, missing or incomplete sums, a link, an empty package, another commit, a wrong certificate or fingerprint, a certificate from the package, another `fit_check_sign`, a version name that is too long, an approver's key that is not the expected one, of another kind, behind a passphrase, open to others or from the package, and five wrong sequences.

The systems of that day have the sizes of two [recorded builds](fit-signatures.md) from before the slot write guard. If they are those builds, the package scripts refuse their kernels now, and these results cannot be repeated with the same pairs.

The following package tests ran separately on the signed catalog branch (1751d25).

The run `real` on the same day, with that package (two FITs of 11,361,354 B, systems of 6,520,832 B for 1.0 and 6,606,848 B for 1.1): 336 checks passed.

- The device is set up with 1.0 only. The files and the registry line of 1.1 reach the controller later. Without the new list, and with the old one, the device answers `not-approved`.
- Refused while 1.0 runs: a list by another approver, one signed with the controller's own key, a changed sequence, no signature, a cut signature, and a list without 1.0. Refused while 1.1 runs: the earlier list, another list with the same sequence, and one without the 1.0 kept for the rollback. Each time the stored list, the boot records, the ledger and the contents and modification times of both slots stay the same.
- A list that never arrives ends in `device_silent`, with nothing changed. Then one install with the device killed between writing the new list and renaming it: the old list is still there, the restarted device gets the list again, the first answer to it is lost, and 1.1 is installed in one trial. Meanwhile a second install and a rollback are refused.
- With a list in the controller that the device refuses, the rollback to the untouched 1.0 works. A controller killed while it waits for the answer to the list finishes the same install after its start.
- The foreign, the unsigned and the mispaired FIT, put into the controller's registry and store as if it had been taken over, requested from Home Assistant while 1.0 and while 1.1 runs. The device answers `not-approved` each time; its boot records, both slots and the ledger stay unchanged, so `begin_update` did not run. The device refuses them because they are not on its list, not because it saw the signature.
- Installs and rollbacks into both slots, 1.0 to 1.1 and back, each with the other SquashFS. After each, the target holds the approved bytes, and the files of the active slot have the same hashes and modification times as before.
- For each direction, the device and the controller killed with `SIGKILL` at five points: before the system, 3,000,000 B into it, before the FIT, 5,000,000 B into it, and before the readback. Each ends in `transfer_unknown`, with the active pair unchanged, nothing sent again and no trial.
- A lost request and a lost answer, one byte changed while writing either part, a trial without its confirmation, and two FITs swapped in the controller.
- Peak resident memory at the end of the run: 1,676 kB for the controller and 1,552 kB for the device.

The Rust tests repeat the interruptions with small files and add a client that sends wrong data itself: changed, short, long, swapped, of another approved build, or of a build that is not approved. Two deliberate defects, sending again after a restart and recording without the readback, each made a test fail. So did seven in the delivery of the list: no check of the signature, an older list accepted, a conflicting one accepted, the running or the retained build dropped, the controller's key accepted as the approver's, and an install that goes on without an answer to the list.

The Rust tests of the simulator (`ota-sim/tests/control/`, 39 tests, 4 minutes) go through the same controller and device processes without Home Assistant. `unclear.rs` cuts the power at nine points of the commit, with a restart of the controller each time, and adds failed, damaged and unreadable copies in the commit, the repair, U-Boot's reading, the statement and around the transfer. It also cuts the power at nine points each of `begin_update` and `mark_installed`, restarts controller and device, and checks that the copies agree, that neither slot changed, that nothing was sent or tried, and that a new request succeeds. `health.rs` changes each input of the supervisor and checks both sides of its limits: a consent at 840 s commits, at 841 s it is refused. `settle.rs` loses requests and answers of both messages, lets unclear commits be repaired and settled in the same boot, cuts the power before the supervisor was told, and checks that two devices use two sockets. They also repeat the interruptions with small files and add a client that sends wrong data itself: changed, short, long, swapped, of another approved build, or of a build that is not approved. Two deliberate defects, sending again after a restart and recording without the readback, each made a test fail.

A later full run (`all`) on 20 December 2026 used `tools/ha-ota-check.py` and `tools/ha-ota-check.sh` at `f2e31cb` (the files matched that commit) with the pinned Core image, simulated devices over files and no network besides loopback. By its run markers it took 9 min 16 s, exited with status 0 and logged no failure. In this version `all` runs `boot` and `fallback` as two separate processes before the main scenario, and the restart of Home Assistant in the main scenario starts a further process. Each process counts its own checks:

| Process | Checks |
| --- | --- |
| `boot` | 66 |
| `fallback` | 56 |
| Main scenario | 321 |
| After the restart of Home Assistant | 20 |

The 20 checks after the restart include 50 updates and 25 rollbacks called in Home Assistant, which gave 75 trials, all committed, with the slots alternating. They are not part of the 321. This run is separate from the run on 2026-12-19, whose counts (317 before the restart and 19 after it) came from an earlier commit and stay as recorded. It is not a `real` run and moves only small synthetic files, so it is not a hardware test of #21.

The 50 rounds move small files between simulated slots, and `real` moves real ones between regular files. They say nothing about NAND, U-Boot, Wi-Fi or power cuts, and **do not count towards the hardware tests of #21**.

Home Assistant takes back a new HTTP configuration and restarts after 5 minutes unless an administrator confirms it. The script confirms its own (`http/config/promote`), because a run now takes longer than that.

Home Assistant's own `analytics` and `marketplace` log errors in this container because it has no network.

On 21 December 2026 `all`, `real` and `real-rounds` ran once each on `aaea78c`, followed by a serial guest run of the same 75 steps. The [results](ota-rounds.md#ledger-checks-with-static-binaries-on-21-december-2026) are separate from the runs above, use simulated devices and **do not count towards the hardware tests of #21**.

**Blocking calls.** Earlier runs logged warnings about blocking calls in the event loop. All of them named the test script, none the integration, which only uses asyncio sockets. The last one, `scandir` after `PASS`, was the removal of the test's own directory. The test now does its file and process work in threads, prints `PASS` after the directory and the loop are gone, and fails when Home Assistant reports a blocking call. Every scenario reaches the lab through one wrapper that runs its file and process work in a thread and passes its coroutines on, so each call is awaited, and `until` takes a plain or an async condition. The `unclear` scenario had kept the old direct calls, so its first `len(lab.attempts())` failed on an unawaited coroutine. Neither run had one; a `listdir` put into the test's event loop on purpose made it fail.

### Package tests of 1 January 2027

Run by hand on the project's build computer, with the scripts of `38e48214`, throwaway keys in a tmpfs and containers without a network. `OPENDOT_TOOLS_COMMIT` was set to `bdc99fb0b4a435b1b7eb7233796c70132d77b0ec`. `test-make-ota-package.sh` overwrites it with the HEAD of its own checkout, so its tools came from `38e48214`.

| Script | Exit status | Time | Result |
| --- | ---: | ---: | --- |
| `make-ota-test-package.sh` | 0 | 20 s | The test package |
| `test-make-ota-package.sh` | 0 | 40 s | 4 packages made and approved, 37 refusals |
| `test-approve-package.sh` | 0 | 56 s | 3 accepted states, 37 refusals |

`/dev/shm` was empty before and after each script. `make-ota-package.sh` has since gained the manifest check of a signed version.

A second run on the same day used a clean checkout of `4cd588e7`, which has this check, and a new test package from the same two pairs. `OPENDOT_TOOLS_COMMIT` was set to the same value. The tools of `test-make-ota-package.sh` came from `4cd588e7`.

| Script | Exit status | Time | Result |
| --- | ---: | ---: | --- |
| `make-ota-test-package.sh` | 0 | 20 s | A new test package |
| `test-make-ota-package.sh` | 0 | 45 s | 4 packages made and approved, 38 refusals |
| `test-approve-package.sh` | 0 | 49 s | 3 accepted states, 37 refusals |

`/dev/shm` was again empty before and after each script. In a temporary copy of `4cd588e7` without the manifest check, `test-make-ota-package.sh` failed with exit status 1: `a signed version with the manifest of another build: it was accepted`.

Both pairs are builds of `bdc99fb0`. Each `ORIGIN` was written by hand for the first run.

| File | 1.0, SHA-256 | 1.1, SHA-256 |
| --- | --- | --- |
| `cannoli-612-Image` | `97ef5a95510ec0da6efd3317c4a5a289d3403db8e40b271a3d32a2a1dc4ab7e3` (11,382,792 B) | `468271bd0382a31b8f2bac229adfaf41b1e4b144ce8c8603b8bf1bd02fa67ed9` (11,317,256 B) |
| `system-cannoli-base.sqfs` | `ab2b8876cf80308531831216f37c9a530db1889eb620a5854a79e577075b4955` (8,073,216 B) | `83c8bbfe817b70fb3783c4ee0c79f328f2a83a20e5fe02295ee65020bbb52dde` (8,073,216 B) |
| `system-cannoli-base.manifest` | `9ed0c086c7e4a31bef32fba2ae45c689d69d17d576c3ac78ebc316ef52c51011` | `d9fbc7b35ce6c059f493a78d8ae6b5d1d8f88077e44ff3cb84cca5dc1dda55dc` |
| `mt8519-amazon-cannoli-ro.dtb` | `1737f7d832d74c4ae5b36549cf95d61a985962a1de8b81c4e3a7ce161d3ac117` | the same |
| `mt8519-amazon-cannoli-ram.dtb` | `839225848c06c6525a0b6f6b3c170fd2870a6469a363aba00057056d9aa16e5a` | the same |

**The two pairs differ by accident.** The second was built again in an output folder that had been used before. They are enough for these tests, which need two different pairs with the slot write guard. They are no evidence for a release: for a release commit, build two variants with different options, each from an empty output folder, and repeat the three scripts with them.

An earlier run on 26 December 2026, on `bdc99fb0`, had the same counts as the run on `38e48214`. One of its two pairs was a build of 19 December, from before the slot write guard. `check-system-binding.py` refuses that kernel now, so the run cannot be repeated with it.

## Remaining limitations

- **No test on a real device.** The path for real devices ([ota-device.md](ota-device.md)) ran only in QEMU. `opendot,fit-sha256` from U-Boot is implemented in commit `63a902e`, which is merged here but not deployed on any device. Without it no real trial can be confirmed, by design.
- **End of a confirmed trial.** The limit of 840 s is in `bootctl`, where it limits the last reading of the clocks before the first write and does not bound the writes. The limit of 900 s is in the real supervisor source, here built for the host with a simulated clock and watchdog (see [Health in the simulator](#health-in-the-simulator)). The times 895 s, 900 s and 925 s hold only in the simulator, for an otherwise healthy board with keepalives accepted through 895 s and no earlier reset. They come from its 5 s round and its 30 s model of the timeout. That the MT8519 resets 30 s after the last keepalive, and how long the two copies take on NAND, was not measured here, so these times are not guaranteed on hardware.
- **Supervisor after the commit.** The simulator stops it once `committed` is answered. What it does later in that boot is tested only in `bootctl/tests`.
- **Both readers miss the only new copy.** If the commit stopped after its first copy and then neither U-Boot nor Linux can read that copy, `repair` restores the old record. The trial counts as failed although it was confirmed. The old build runs, and the operator must allow a retry.
- **Signature of the FIT.** The device trusts its approver. Whoever has the approver's private key can approve anything, also without `approve-package.sh`. The test signatures come from a throwaway key and say nothing about a production key, its storage or its replacement, and `fit_check_sign` is U-Boot's host tool, not the U-Boot of a board.
- **One system for two builds.** The boot record names a build by its system only, so it cannot tell apart two builds that share a SquashFS; the FIT's hash in the signed statement and in the full readback does. The approval does not refuse such a pair of builds. The `real` run now uses two systems, so it no longer covers this case with real files.
- **Time limit of the answer.** The default Unix socket transfer uses a 30 s link timeout. The lab SSH client has a separate ten-minute deadline and gives up after about 300 s in which the device answers nothing, not even a keepalive. Reading 18 MB back from NAND was not measured; if it takes longer, the result is `transfer_unknown`.
- **Old state.** The formats of the registry and the journal changed to version 2. Version 1 is refused and not converted; no device uses it.
- **Journal formats.** While no job is open the journal is written as `opendot-ota-journal 2`, exactly as before this change, including right after the last open job finished. While at least one job is open it is written as `opendot-ota-journal 3`. In version 3 an open job records the public key of its device, the full identity of its target build and, when the build that the device ran was known by a name, that name and its full identity. A version 2 journal that contains a job line is refused as unbound before any line is parsed, and the file is left untouched. That job must be finished under the controller that wrote it with the original registry. Version 1 is refused. A controller from before this change reads a version 2 journal and refuses an active version 3 journal as damaged.
- **Going back to an earlier controller.** Go back only to the controller that came immediately before this change, and only if it reads the same ledger and the same signed statement wire format. Wait until every job is finished so that the journal is version 2 again. Then stop the service and start that controller on the same state directory. Never put an older copy of the journal beside a newer ledger. An open job counts the ledger attempts before it. A job read against a ledger that already holds later attempts follows the wrong attempt. Requests answered since the copy would be forgotten and could run again. Never give a used device name or version name to another key or build, because the earlier controller, the retained results and the rollback offer keep names alone.
- **Enrolment and keys.** The registry is written by hand or by the simulator; `enrol` prints the line for a real device. There is no pairing. No message can replace or revoke the approver's key on a device ([ota-keys.md](ota-keys.md#revocation-and-rotation)), and where a production key would be kept is not decided; `approve-package.sh` takes neither a key behind a passphrase nor one in a hardware token.
- **An older list written directly.** The sequence is kept only in the list itself. Whoever can write the files of a device can put back an older signed list, or another `approver.pub`. Nothing in hardware prevents that.
- **A damaged list.** The device does not use a list that does not verify. The model of U-Boot also reads the list, so in the simulator such a device does not boot. On an Echo U-Boot does not read it.
- **Content of a list.** It is not bound to one device, and it must hold every build that some device still runs or keeps for a rollback, so the packages of those builds must be kept. A build can be left out only when no slot holds it any more. Leaving it out is not an urgent revocation.
- **A controller with an older list** than the device has cannot install anything, only roll back, until it gets the current one.
- **Recovery.** `confirm_recovery` and `adopt_running` are not reachable from Home Assistant. A device that runs its fallback refuses updates with `device_not_committed`.
- **Place.** The controller must run on the same machine as Home Assistant, as the same user and with a shared configuration directory. It is not packaged as an add-on. A container beside Home Assistant is [proposed](ota-controller-placement.md) and not decided.
- **Unavailable entity.** `update.install` while the controller is down reports success to its caller, and only Repairs, the sensor and Home Assistant's log say that nothing was sent (see "When the controller does not answer"). A client that looks only at the answer of the call is misled.
- **Unknown results.** The controller keeps only the last 64 results of a device, so Home Assistant may be unable to tell a request that never arrived from one that was forgotten. A report of `outcome_unknown` stays until the controller knows the request or the operator closes it in Repairs, and closing it says nothing about what happened. A `request_not_sent` notice from an earlier version may be ambiguous.
- **Controller down when Home Assistant starts.** The integration loads and asks every 10 seconds. Until the first answer the entities that Home Assistant already knows are `unavailable`, the sensor too, and a device it does not know yet is not shown. The integration page shows no error; the log has one line that the controller does not answer. If "Enable polling for changes" is switched off for the integration, nothing asks again, so there Home Assistant retries the setup instead, with a pause of up to about 10 minutes. Repairs and the errors of the services work.
- **Home Assistant killed while it sends.** A normal stop leaves a report, but a request cut off by a crash or a power cut leaves none. The controller still has it if it arrived, and the entity shows the job.
- **Targets.** Home Assistant leaves update entities out of a device or area target, available or not, so such an install does nothing and is not reported. The actions of this integration refuse such a target with `unknown_target`. An entity, a label or `all` works.
- **Language.** All texts, including the release summary, are translatable, but only the English ones exist. Codes of the controller inside a text stay as they are.
- **CI** runs the Rust tests. The separate [OTA lab workflow](ota-rounds.md#automated-coverage) uses isolated Home Assistant Core with simulated data. Production enrollment, physical slot writes and rollback on a board remain untested by these jobs.
