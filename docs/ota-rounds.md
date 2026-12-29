# Full-size update and rollback series

The [linked run](#home-assistant-controlling-the-ubi-guest) uses Home Assistant Core to drive the ARM64 controller and updater against Linux UBI on synthetic NAND. The comparison introduced at `bee1e71` still runs two independent series. One uses Core with regular files and the other drives the guest directly. All three use simulated boots. None boots a transferred kernel or counts toward physical updates, power cuts or cold boots.

## Automated coverage

[OTA lab](../.github/workflows/ota.yml) defines four jobs on GitHub-hosted Linux runners for relevant pushes and pull requests. It also supports manual dispatch. The jobs fetch public dependencies before starting the isolated tests. No runner needs an Echo, access to a household network or a production signing key.

| Mode | Checks |
| --- | --- |
| `all` | Home Assistant Core with two simulated devices, late fallback, shared blocking, trial failures, outages, service restarts and repeated updates |
| `real` | Full-size transfers through Home Assistant, damaged running files, signed approval changes, process kills, damaged transfers and lost confirmations |
| `real-rounds` | The 50 installs and 25 rollbacks through Home Assistant and ARM64 Linux UBI, with a comparison of both logs. Separate guest runs cover transfer boundaries, errors and 56 simulated interruptions. |
| `real-lab` | The same series with Core controlling the guest. Separate guest runs cover agent health, [16 resets during signed commits](#resets-during-signed-commits), manual recovery and [weekly FIT reads](weekly-boot-reads.md#automated-maintenance-checks). |

The mode names predate CI. **The three full-size CI jobs use generated data.** The `ci_pairs` example fills files to the byte lengths below and signs approval lists with disposable keys held in memory. The guest uses its own test trust fixtures. The data are neither bootable images nor evidence of FIT validation. The separate replay below uses actual Buildroot outputs. It requires the packaging inputs and is outside this workflow.

`real-rounds` and `real-lab` are two halves of one ARM64 series that run at the same time, so that each stays well inside its time limit. Each verifies the Linux archive against the Buildroot hash and adds the lab NAND driver to a fresh source tree. It builds the loopback kernel with the network disabled and runs QEMU with no external interfaces. The health guest uses a static ARM64 BusyBox from a digest-pinned container instead of the Buildroot userspace. The test scripts, supervisor, default agent and U-Boot selection code come from the checkout. The lab container takes its packages from `azure.archive.ubuntu.com`, and from the archive named in the base image when that fails or takes more than 240 s. The workflow never publishes an image or deploys to a device.

## Home Assistant controlling the UBI guest

After building the pair guest and the host binaries as in the OTA lab workflow, run this from the repository root with both container images cached.

```sh
LAB_QEMU_IMAGE=$(cat target/ci-ota-tools.id) sh bootctl-ubi/lab/run-ha-boot.sh target/x86_64-unknown-linux-gnu/release ubi-update
```

Core loads `opendot_ota` in an isolated container. Its Unix socket forwards status, result, install and rollback requests through a private QEMU serial socket. The ARM64 guest calls the controller API and runs the service workers and simulator listener. The updater uses the paired UBI store and a lab supervisor. Neither container has external networking. The guest supplies fixture identities, test keys, a signed approval list and the expected volume lengths. The update entity must report simulated evidence throughout.

1. Begin on A at sequence 2. B originally had no bootable flag, so seeding it with a small filler advanced the record only once.
2. Install 50 times and roll back after every even install. Each successful install advances the record three times and rollback advances it once. Core checks the committed version, slot, retained version, request history and errors. Retransmitting the same request ID counts once.
3. At each checkpoint the guest compares both raw records, checks the C boot selection, reads back both FIT and system hashes for each slot and checks the erased tails. Every target eraseblock must have a fresh UBI sequence number on install. Outside the two records, only the target volumes and the UBI layout table may move on install. On rollback the entire mapping outside the records must stay unchanged.
4. Stop the workers and listener. Reopen the ledger and journal in the guest filesystem. Require 75 committed trials, the last 64 completed jobs in order and no open jobs. Detach and reattach UBI, verify both pairs again and require a fresh simulated boot of 1.1 on B at sequence 177. Detach before powering down.

The guest kernel stays up through these operations. The serial relay is lab infrastructure. This does not test a network updater on an Echo, real NAND endurance, or a hardware rollback after power loss.

On 20 December 2026 the linked series with the rollback guard from `e6771a3` passed twice on a local runner. Core 2026.12.2 passed 843 checks with each set of inputs. The guest reported 166 seconds with the Buildroot fixtures and 167 seconds with the generated CI payloads. Both logs matched the expected operation, slot and sequence at every one of the 75 steps. Both recorded 49 identical rewrites and ended on B at sequence 177. These local runs do not establish the hosted runner time.

The ARM64 guest init SHA-256 was `c1b91c03a1bbe414eea9bb6fbbd259d714ac9f726f4f39fb6e79315976ef24fe`. For the Buildroot run the system hashes match the table below. The lab FIT hashes were `e76f0862a8fba755ff1a143691f3b3b36f237e8bf17b2fdfba074bb25c58fbdb` and `0ad775e1556b3894c9d2ea8e9be25d183f1a29a7cecc786e1a4c07b7a6884ee1`.

## Inputs

The two incremental Buildroot outputs came from `0f82422`. Version numbers are lab labels. Version 1.0 uses the default agent, 1.1 uses HTTPS. The first run signed both FITs with one temporary RSA key. Each FIT was 11295818 bytes. All 15 configurations of each verified during approval. A separate disposable Ed25519 key signed the lists for the file-backed device. The guest uses its own test trust fixtures with the same four payloads. Its input list contains lengths and hashes only.

| Build | System bytes | System SHA-256 | FIT SHA-256 |
| --- | ---: | --- | --- |
| 1.0 | 6774784 | `41c77df8311ba968201b99bb3894ac159f0e04dc396055b85875ff7f2763b966` | `538691161a4beb00762649a9faee9219d9e6c4bd9f4bb2aeaec19e28d4b733b7` |
| 1.1 | 7266304 | `9e305e2eccb9f449597a33652b288a1eb92686cb49d1e671a24648a212879e58` | `43dabfbda0e008efaa3db77aae8e7d4fac8b80bde43bb8de5430aaa73ce690a7` |

## What to check

Start with 1.0 in A. Install the other version 50 times. After each even-numbered install, request the previous version by rolling back to its retained slot. Each step changes slots. This keeps 1.0 on A and 1.1 on B, with 25 installs per slot. After the first install all 49 subsequent installs rewrite identical payloads. Matching hashes alone would also pass if the transfer were skipped.

- Home Assistant checks both file timestamps and sizes, hashes both pairs, checks the approval, and requires one new attempt and commit per operation. Both target file stamps must change on install and neither may change on rollback. At the end it checks the supervisor trial log independently. It stops the controller, waits for the entity to become unavailable, then stops the simulated device. After restart it requires both processes to recover the same selection, slots, records, approvals and ledger on one fresh simulated boot.
- The guest formats once and seeds B with a small filler before counting installs. Each target eraseblock must have a newer UBI sequence number after the install. The guest checks the bootable markers, both record copies, build identities, payload hashes and unmapped tails. It checks which blocks change during a trial, requires one successful supervisor report and reopens the device after UBI reattachment. The original C selection oracle checks record ordering. No new bad block or read-only transition is allowed.

## Checking the order across reboots

The current guest uses the [version 2 statement](bootctl.md#remote-confirmation) and a controller ledger in the guest filesystem. The rig saves the device public key returned at creation. For each trial it records an order from the running boot ID, the target package identity, slot and sequence. A query before the restart must return `NotYet`. The rig reopens the ledger after the simulated trial boot and the device receives a confirmation only through the controller. Signing leaves the order open. A fresh signed statement after the commit must close it.

After an orderly simulated reboot the boot ID must change, the boot reason must be normal and the record must have advanced once. The guest reopens the ledger again, checks for one new committed order and asks the running device for another statement. The controller and simulator exchange messages in process. The ledger survives these simulated restarts within the same kernel boot. The test makes no claim about persistence across loss of guest power.

The comparison requires the controller result for every trial in order, including the install immediately before each rollback. Each line identifies the slot, the sequence ordered before the trial and the previous number of ledger entries. Earlier guest logs containing only round endpoints cannot pass this comparison.

## Streaming a signed pair to the inactive slot

The separate `install` group exercises `UbiStore::install` on synthetic NAND. The API requires a trusted local caller with exclusive control of writes. It checks the current boot ID, both identical boot records, the requested sequence, the signed approval list and the running pair before disabling the inactive slot. The writer remains restricted to the QEMU lab. Home Assistant and the read-only SSH observer have no access to this API.

The input contains the system followed by the FIT, each at its signed length. The writer clears the old FIT first. It checks the digest before submitting each final chunk to UBI and requires EOF before finishing the FIT. It rechecks the records and approval bytes during the transfer and verifies both volumes by reading them back before marking the slot bootable. The signed list supplies the FIT-to-system binding. The writer does not parse the FIT or start a trial.

This section describes the receiver built with `volume-update-writer`, which is how `lab/build-pair-guest.sh` builds it; the default writer sets no update marker and refuses a volume that has one ([slot writes without volume-table writes](ota-ebch-hardening.md)). After an interrupted volume update, a fresh request must use the current record sequence. Only an inactive slot already marked unbootable in both records can accept an outstanding UBI update marker. A retry rewrites the pair from the beginning. An inconsistent record pair requires separate recovery.

### Controller stream and lost replies

The same group connects `otactl::install_stream::send` to `UbiStore::receive_install` over a Unix socket pair. The caller must supply a trusted, authenticated channel, enforce deadlines and check the transport exit status. This library exchange does not authenticate the sender. The lab uses a local socket with timeouts. Neither a network listener nor a physical writer is installed.

The controller measures both files before sending a single LF-terminated line of at most 256 bytes.

```text
ODINSTALL1 BOOT_ID SLOT RECORD_SEQUENCE APPROVAL_SEQUENCE FIT_BYTES FIT_SHA256 SYSTEM_BYTES SYSTEM_SHA256
```

The boot ID and digests use lowercase hex. The slot is `a` or `b`, and the four decimal numbers have no sign or leading zeros. The receiver checks the header against its local signed approval list and running state. It sends `ready` with LF to request data. This only permits streaming. It reads the first 4096 system bytes and rechecks the records and approval before attempting to disable the slot. The controller sends the exact system and FIT and closes its write side.

After marking the slot bootable the receiver sends `installed NEW_SEQUENCE ` followed by the original header including LF, then closes the reply stream. The controller checks every byte through EOF. The sequence advances twice for a bootable target and once for an already disabled target, with boot record wraparound. Only a fresh observation can establish the actual slot state after a missing or invalid receipt. Never infer that a failed exchange left the old contents intact.

For each slot, the ARM64 test closes the socket after zero bytes, 4095 bytes and 65537 bytes of payload. It checks zero flash changes for the first two, reattaches UBI after the third and retries using the updated record. It also fails the receipt write after an installation, reattaches, verifies both records and both target files, and checks that replaying a completed request causes no writes.

### ARM64 resets during installation

With the pair guest and the two release fixtures built, run the group on its own with a fresh log name.

```sh
LAB_LOG=install-reset.log LAB_TIMEOUT=600 sh bootctl-ubi/lab/run-net.sh installreset
```

The runner checks each cut and recovery in order, followed by the totals, zero physical power cuts, the guest pass marker and kernel power-down. To check a saved serial log independently, run `sh bootctl-ubi/lab/check-install-reset.sh out/ubi-lab-net/install-reset.log`.

The guest runs `opendot-ubi-install --receive` as a child with pipes. The controller stream sends the new release while the old release is active. The inactive slot initially holds a third, synthetic pair. The NAND driver calls `emergency_restart()` during a selected page program. QEMU boots the lab kernel again with the synthetic flash and a small test progress record preserved in reserved memory. Each case starts with a fresh layout. Both slots take each role.

| Interrupted write | Expected target after UBI reattach | Action after recovery |
| --- | --- | --- |
| First copy disabling the target, partial page | Original pair remains bootable | Disable and install |
| Second copy disabling the target, unreadable page | Original pair disabled | Repair records and install |
| Second system data page, partial page | System update incomplete, FIT empty | Retry installation |
| Second FIT data page, partial page | New system, FIT update incomplete | Retry installation |
| First copy marking the target bootable, unreadable page | Complete new pair disabled | Repair records and install |
| Second copy marking the target bootable, partial page | Complete new pair bootable | Repair records without another install |

After every reset the guest checks the C boot selector, the original active pair and the protected block map. The simulator reconciles the boot records before the receiver starts again. A request using the previous kernel boot ID and the current sequence must be refused without any NAND change. Ten cases require an explicit retry. All twelve must finish with matching records and the original slot active.

On 20 December 2026 the local run completed 12 resets on Linux 6.12.120. All 12 requests with a prior boot ID were refused. Ten explicit retries succeeded. In both remaining cases the first complete copy already marked the new pair bootable and recovery repaired the other copy. The C selector kept the original slot active in all 12 cases.

These are kernel resets inside one VM. The lab supplies the chosen properties and stage-1 identity, runs the selector separately and uses the real kernel boot ID. It does not execute the downloaded kernel, interrupt an SSH session or cut physical power.

### SSH installation in the lab

The controller has a single-transfer command for an isolated test endpoint.

```sh
opendot-ota-controller install-ssh PRIVATE_DIR USER IPV4 PORT SLOT APPROVER_HEX SEQUENCE VERSION APPROVED_FILE BUILDS_DIR BOOT_ID_HEX RECORD_SEQUENCE
```

Use a dedicated 0700 SSH directory with just a 0600 client `identity` and 0600 `known_hosts` containing one independently verified `opendot ssh-ed25519 BASE64` line. Protect the entire directory path against changes during the command. Use a separate key restricted on the server to `/usr/bin/opendot-ubi-install --receive`. Disable terminal access and forwarding. Never give the observation key this permission.

Supply the current boot ID as 32 lowercase hex digits and the current record sequence as canonical decimal. The controller checks the signed list against the supplied approver, approval sequence and version, measures both digest-named files in BUILDS_DIR and keeps them open before starting OpenSSH. The transfer uses the fixed remote command and a ten-minute SSH deadline. SSH gives up earlier, after about 300 seconds, when the device is silent and does not answer keepalives. Success requires the full matching receipt, EOF and SSH exit status zero. On error, observe the device again before deciding whether to retry. This command neither starts a trial nor manages the Home Assistant job journal.

The `lab-install` feature builds the receiver only when explicitly selected. It requires the synthetic NAND guest, reads the running identity from the kernel and stage 1, and uses the local approval key at `/etc/opendot/approver.pub` (64 lowercase hex characters and LF) and signed list at `/run/opendot/approved`. Provision both independently in the guest. The stream cannot change either. The receiver accepts only a pipe or socket and limits input waits to 30 seconds per read and ten minutes overall. These deadlines do not bound kernel flash operations. The receiver is absent from both Echo image profiles.

Two tests cover different boundaries. `tools/test-boot-ssh.py CONTROLLER --install` uses real loopback OpenSSH and a synthetic peer, including missing and malformed replies, wrong host keys and nonzero exit after a valid receipt. The ARM64 `install` group runs the actual receiver as a child process with pipes, synthetic chosen properties and stage-1 identity, the guest kernel boot ID and Linux UBI. It checks refusal with a different local approver and a stale boot ID before installing each slot. With slot A as the target it also holds the input pipe open after readiness, checks a timeout with zero flash changes and starts another receiver. The following test joins the SSH and UBI paths.

### OpenSSH to the ARM64 receiver

The Image workflow runs `sshinstall` after the packaged Dropbear observer test. With the same `LAB_NET_OUT`, `LAB_QEMU_IMAGE`, kernel and prepared `root-dropbear` directory, run the following from the repository root. This needs the OpenSSH client, ssh-keygen, Python 3, Docker and the paired guest toolchain.

```sh
cargo fetch --locked --manifest-path bootctl-ubi/pair/Cargo.toml
cargo build --locked --release -p opendot-ota-controller
sh bootctl-ubi/lab/extract-transfer.sh . --head
sh bootctl-ubi/lab/build-pair-guest.sh --ssh-install
sh bootctl-ubi/lab/run-ssh-install.sh target/release/opendot-ota-controller
```

The test root includes the packaged Dropbear, its libraries and account files, a static BusyBox shell and the separately built lab receiver. No installer is added to the SquashFS. The guest has only loopback and QEMU has no NIC. The host gives OpenSSH a fresh local port for each session. The test passes SSH bytes over the QEMU serial console to a loopback socket connected to Dropbear in inetd mode. OpenSSH and Dropbear terminate the encrypted session. The lab trusts the console for exchanging fresh public keys and test fixtures. It cannot establish trust in a physical host key.

For each target the guest starts from a known good pair and signs a list including a 131072-byte synthetic system and a 70001-byte synthetic FIT. It supplies the current boot ID and record sequence over the console. The controller checks the signed list and both local files before connecting.

1. Interrupt the connection after at least 96 KiB of client traffic while the system volume has its update marker set. Reattach UBI. Both records must exclude the target, and the C boot selector must still select the active slot.
2. Retry with the updated sequence through a test wrapper on the guest. The wrapper forwards the complete stream but keeps the receiver's input pipe open after SSH EOF. Check the captured header, lengths and both payload hashes. A second receiver given the same header during the wait must exit with the cache volume busy and no readiness reply. The first must time out at least 29 and less than 45 seconds after the last input. The controller must report failure with empty stdout. Require a verified system, a FIT with its UBI update marker still set, and both records byte-for-byte unchanged with the target disabled.
3. Without reattaching UBI or restarting the guest, retry directly with the same sequence. Require SSH success and the exact installation receipt. Check both record copies, the write order, payload hashes, unused tails and unrelated volumes.
4. Resend the successful request with its stale sequence. Require controller failure, empty stdout, unchanged records and zero NAND changes. Reattach and verify the installed pair again.
5. Start the simulated trial without a link, an address or an automatic reachability marker. Through simulated second 285 the supervisor must keep feeding the watchdog on the same boot, reject reachability and leave the marker absent. Restore the link and address. At 290 seconds verify the signed statement, reject the previous boot ID and mark the current boot reachable. Require the supervisor to record confirmation at 295 seconds, one check before expiry. Both record copies must still match their pre-trial bytes before the controller sends the commit proof. Check the normal boot of the new build and roll back through the retained-slot path. Both directions require signed confirmation and a normal simulated boot. Neither switch may change the block mapping outside the records.
6. Start a further trial with the automatic reachability marker disabled and no controller connection. Withhold the marker until the supervisor expires the trial at 300 seconds of simulated uptime. A late request for that same boot must fail. After the simulated watchdog reset, require `trial-failed`, the original active build and unchanged record copies.
7. Start another trial. Give the guest two parseable supervisor reports with the current boot ID, one naming the other slot and one reporting a previous keepalive failure. Each must prevent marker creation and preserve both records. Restore the original report, mark the trial reachable and reopen the controller ledger. Drop the simulated link and address at 20 seconds and restore them at 885 seconds. At 895 seconds reject the expired confirmation and a fresh one inside the 60-second reserve. The existing marker must still allow a reachability reply at that point. Remove it and require a second request to fail without recreating it. Require feeding to stop at 900 seconds and the simulated watchdog to reset at 925 seconds. Reject replay after fallback. Reopen the ledger again and require the build to be blocked. A further normal restart must keep the original build and sequence with both records unchanged.

Both slots passed the late reconnection and both deadline cases in the ARM64 lab. The host checks the two reconnection reports in slot order and separately checks all four deadline reports in order. The 295-second result is the supervisor observing the marker. It does not mean that the boot records were written at that time.

The installation uses real SSH and Linux UBI. Trial and rollback use the in-guest simulator after the SSH sessions end. No transferred kernel boots, physical power is never cut, and Home Assistant does not drive this test.

### Home Assistant recovery over SSH in the lab

Use the same guest and controller as above. The additional run uses the pinned Home Assistant Core container with networking disabled. Core sees a read-only mount of a dedicated directory containing only the Unix socket. Mounting the directory lets Core reconnect when a restarted controller replaces the socket. Both SSH key directories stay outside this mount.

```sh
docker pull "$(sh tools/ha-ota-check.sh --print-image)"
sh bootctl-ubi/lab/run-ssh-install.sh target/release/opendot-ota-controller --core
```

The runner supplies `serve --simulation` with `--lab-install-ssh PRIVATE_DIR USER 127.0.0.1 PORT APPROVER_HEX SEQUENCE`. This mode supports exactly one simulated device. Before opening the control socket the controller verifies the list signature and pinned sequence. Every version available to this device in the registry must have the same name, lengths and digests as one signed build. A signed list may cover additional builds, including the original inactive 0.9. The SSH guest signs 1.0 and each offered 1.x version under the name shown in Home Assistant. The runner no longer renames signed entries. On restart an open job with a recorded trial order must still resolve to the ordered identity.

The controller keeps the verified list in memory for the process lifetime. It checks the running identity against that list and compares the on-disk list byte for byte before proceeding with an install or rollback. It checks again after measuring the upload, before recording a trial order, before sending a trial request and on both sides of the reachability exchange before confirmation. If the file disappears or changes, a new transfer fails with `approval_not_available`. An existing trial order stays observable and the controller withholds further trial requests and confirmation while the mismatch persists. These checks cannot recall a message already sent or prevent a change after the last read. A new approved set requires a restart with matching registry and sequence. The receiver independently checks its local approval and running identity.

The Core runner also supplies `--lab-control-ssh PRIVATE_DIR PORT`. This option requires the SSH installer and connects only to root on loopback. The runner generates a second client key for control and pins the same guest host key in both directories. Startup rejects the same port, directory, byte-identical identity files or different host pins. The registry still labels the device simulated. There is no listener at its simulation socket and the controller cannot fall back to it.

Each control request gets a fresh SSH session with the fixed command `/usr/bin/opendot-lab-control --stdio`. The client sends one line followed by EOF and requires a single bounded reply with the expected format, EOF and successful SSH exit within the link timeout. The controller checks signed statements against the device key and its fresh nonce as before. The guest admits only the control key during a control session and restores the installer key afterwards. A temporary forced command checks the requested command and passes the line to the simulator inside the VM. The console carries encrypted SSH traffic and test synchronization messages, including the point at which to kill the controller. No control program is installed in either Echo image.

Both Core scenarios disable the simulator's timed reachability marker. When the controller accepts a signed statement for a trial and decides to confirm it, it first opens a separate control SSH session. It sends `reach BOOT_ID` with the 32 lowercase hex digits of the observed trial boot. It requires `ok BOOT_ID` with exactly that ID before sending the signed confirmation. Each line ends with LF. A missing or mismatched answer requires another signed observation.

The guest reads the running system from the simulated handoff and matches the request and supervisor report to that trial boot. `SupervisorReport::allows_reach` requires the same boot ID, slot and trial flag, a live system with network connectivity, an accepted watchdog keepalive and no previous keepalive failure. The report must use the 300 and 900 second deadlines and be at most 15 seconds old. Both uptime and the monotonic clock count toward its age. A backwards clock, expiry or a completed commit prevents acknowledgement.

Before 300 seconds the guest can create the empty marker in the simulated board's temporary directory. Once the supervisor has latched a timely marker, a retry can acknowledge the existing file until 900 seconds. It must still be a regular empty file with one link. A retry cannot recreate a missing file after the latch. A reachability reply inside the final 60 seconds leaves the separate commit reserve in force. The supervisor must still latch reachability before 300 seconds. A marker alone cannot commit the trial. The guest compares the record copies before and after each exchange.

The host supervisor tests check all ten boot reasons against a matching trial report. Only an ordinary trial qualifies. A key boot also carries the trial flag. It must still be refused. The deadline tests advance uptime and the monotonic clock independently and include the report age at the time of reading. In a separate local copy, the six reachability tests caught all 15 deliberate changes to identity, health, time and commit checks. These tests exercise the decision before the guest touches the marker.

For the first trial the guest refuses one request, replies with the previous boot ID after creating the marker, then withholds the next reply. Each fault must prevent confirmation until a fresh exchange succeeds. Every trial also checks local rejection of the previous ID and a truncated request. These checks cover authenticated access to the forced lab command on loopback. They cannot establish that the physical Echo has Wi-Fi, that its recovery shell works, or that Home Assistant can reach its voice service.

After the first signed observation the runner temporarily replaces the control host pin. The controller must mark the device unreachable without opening another connection and recover after the runner restores the original file.

Before serving a device the runner checks 23 invalid configurations. Nine cover signed approvals. The controller must refuse relabeling either the running or offered version, exchanging their packages, an incorrect approval sequence, a missing list, a truncated list, a bad signature, a different approver and a symlink. Neither SSH listener may receive a connection. With the service running, the runner truncates the signed list and verifies that the install fails before an upload. Restoring the list permits a new request.

The test starts on A at version 1.0 and record sequence 2. It exercises two transfer failures and two further controller crashes during the same Core session.

1. Before starting Core, the runner requests 1.1. A temporary forced command forwards the receiver’s readiness line and holds its final receipt inside the guest. The guest verifies the exact receipt and both records at sequence 4 with B bootable and A still active. The runner kills the controller with SIGKILL before the receipt reaches it. The guest restores the original forced command, reattaches UBI and checks both images. The restarted controller must report `transfer_unknown` even when the runner repeats the same request ID. It must leave the transfer and trial stopped. Core must show the failed install and keep offering 1.1.
2. Core requests 1.1 again. The guest cuts the SSH connection during the system write and reattaches UBI. Both records must exclude B. Core must report `transfer_unknown` again. The explicit retry uses sequence 5 from a fresh signed observation within the same boot. A complete upload marks B bootable at sequence 6. Core waits for confirmation on B, then requests rollback to A. Both records must agree at sequence 8 after another UBI reattach. The guest checks both trial confirmations and measures both slots. The original request must still report its lost result.

During the successful retry the runner kills the controller after the simulator starts the trial on B and before it returns the reply to the controller. During rollback the runner kills the controller again after the simulator accepts the confirmation on A and before the reply reaches the controller. Both Home Assistant calls must finish successfully without restarting Core. The runner requires exactly one accepted trial and confirmation per switch and rejects additional uploads.

During the install trial the guest pauses the first correct reachability reply after preparing it and before sending it over SSH. The host replaces the signed approval list with a copy carrying an invalid signature. The controller must report `approval_not_available` on the same open request before its next control session. Core must replace the reachability warning with the approval warning. Only then does the host restore the original list. Before accepting a commit proof, the guest requires a fresh signed observation and another successful reachability check on the same boot. Both copies of the boot record must still match their bytes from the paused exchange.

At each of those two crashes the runner first tries four restarts. Two use a job journal that names the other signed version. Both journals come from one function that also runs on synthetic journal and registry text without the VM. The first keeps the recorded build identity and the controller must reject it as another build for that version. The second carries the build identity of the other version and the controller must reject it because the trial ledger does not match the open job. The other two restarts keep the original journal. One gives a wrong approval sequence and the other gives the device key in place of the approver key. The controller must refuse both for lacking a matching signed approval. Every refusal must exit with status 1 and create no control socket. The runner restores the original journal after each restart and then starts the controller. After the guest accepts the rollback trial, the runner removes the signed list from the controller. It waits until Core displays the warning about withheld confirmation and verifies the rollback job is still open. Restoring the original list lets the trial finish. Core must clear the warning.

Both uploads and control requests use SSH. The guest runs the simulator for observations, trial selection, restarts and confirmation. It supplies matching synthetic chosen properties, stage-1 identity and boot ID to the receiver in the disposable VM. The simulator closes its UBI writer during each transfer. The controller reports simulated evidence throughout. This exercises an interrupted connection on synthetic NAND without booting the uploaded kernel or cutting power.

With the stricter stage 1 marker checks, the ARM64 lab passed all 55 Core checks. The guest recorded 36 SSH control sessions, two trials, two stale requests, one refusal, one wrong boot ID and one lost reachability reply. It finished at sequence 8 after losing an installation receipt, interrupting a transfer, completing two installations and rolling back once. The guest compiled the watchdog source with the simulated clock and watchdog interface. There were zero physical power cuts.

With signed version names, the local recovery run passed 58 Core checks, including the displayed warning and its removal. Both mismatched journals were refused. There were 40 control sessions, four accepted trial or confirmation events and no physical resets. The synthetic packages test the Ed25519 approval contract. The guest does not boot these FIT files or verify their RSA signatures.

The recovery run with the trial reachability warning passed 61 Core checks. After the first refused reachability request the runner holds the next SSH session for up to 25 seconds while Core displays the warning. The current trial takes precedence over the earlier transfer error. Core must clear the warning after confirmation. The final run used 40 control sessions and finished at sequence 8 with four accepted switch events.

The approval change during the reachability exchange passed 64 Core checks on ARM64 with simulated NAND. Core displayed both warnings in order and cleared them after confirmation. The guest verified the same boot and unchanged records at the renewed reachability check. A separate local test build omitting the controller’s second approval check failed before the next SSH session. This tests the interval during the reachability request. It gives no guarantee about changes after the last approval check.

The runs above in this section are historical. They predate the binding of jobs to the device key, the target build and the source build. At each crash their runner tried only one mismatched journal.

The amended runner passed `--core` once in the isolated ARM64 QEMU guest with Dropbear. The tree was `1390780` with the single worker start and the Home Assistant changes, which together are equivalent to `00de384`, and with this change on top. Core passed 64 checks. At both crashes the controller refused both mismatched journals before serving requests. The first was refused as another build for the version. The second was refused by the SSH approval check. The run also covered the guarded rollback. It did not rerun `--core-rounds`. The control tests of `opendot-ota-sim` cover the refusals of the binding. This runner covers the refusal by the SSH approval check. It tried two restarts at each crash. The runner with four restarts first ran in [Ledger checks on 21 December 2026](#ledger-checks-on-21-december-2026).

### Ledger checks on 21 December 2026

Both SSH lab modes ran once, each separately, in the ARM64 QEMU guest with Dropbear on synthetic NAND. The tree was `413d56d` with the [ledger check](ota-home-assistant.md) of `Service::open`, its control tests and the four restart cases of the runner on top. Core ran in the pinned container with networking disabled. The deadline test of the runner passed 54 tests before the lab started. Each lab exited with status 0, printed `LAB PASSED` once and showed no failed check.

| Mode | Core checks | Other results |
| --- | --- | --- |
| `--core` | 64 | 78 `ok` lines, 23 invalid lab configurations refused, two blocks of four restart refusals, 41 SSH control sessions and 4 ordered events. The guest ended at sequence 8 after 2 installs and 1 rollback, with one lost receipt and one interrupted transfer. The lab took 38 s. |
| `--core-rounds` | 764 | 816 `ok` lines, 23 invalid lab configurations refused, 712 SSH control sessions and 200 ordered events. The guest ended at sequence 177 after 50 installs, 25 rollbacks and 75 confirmations, with 75 reach trials. The lab took 416 s. |

The two blocks of four refusals are the restarts at the two controller crashes of `--core`. `--core-rounds` has no restart refusal check. Both logs report zero physical power cuts. Core logged only setup errors for its analytics and marketplace integrations, because the container had no multicast.

The saved summary has SHA-256 `3a7147587e82051937cb54efab84cafdb54dce9ced2092d39d4ce9afb10e83ea`. The filtered logs of `--core` and `--core-rounds` have SHA-256 `f0de9bf3aa6dd859c919e317876c79aac72b5947e11478835ddc7b7447430f30` and `a69fe16ac1ac0ba47273f892dd580d9c6f5259deed885b630dbd48f4e5254283`. These files are private and are not part of the repository. The counts above match the summary and both logs.

These runs are separate from the 843-check [guarded rollback run](#guarded-rollback-run-on-21-december-2026), where Core reached the service inside the guest over a serial line. Here the controller ran on the host and the guest was the SSH receiver. The counts of 64 and 764 checks also appear in earlier runs above. Those runs predate the ledger check and are not added to these.

Limits. The trial, the health reports and the device are simulated and the signatures use temporary lab keys. No uploaded FIT was booted and no Echo took part. These runs do not count toward the hardware tests. The runner covers the four restart refusals at two crashes, and the control tests of `opendot-ota-sim` cover the refusals of the ledger check.

## Fifty changing uploads from Home Assistant

Run this separately with the same controller, SSH guest and Core image.

```sh
sh bootctl-ubi/lab/run-ssh-install.sh target/release/opendot-ota-controller --core-rounds
```

Starting on A at 1.0, Core explicitly installs 1.1, 1.2, 1.3 and 1.2 in that order, repeating until install 50. It requests rollback after each even install. Repeating 1.2 in the fourth position matters. After the first rollback and the third install the inactive slot still holds 1.1. A simple rotation back to 1.1 would rewrite identical bytes.

Each of the three approved fixtures has a distinct 8192-byte system image and 4097-byte FIT. The runner requires 50 distinct install requests and checks each result before the next upload or at the end, while the result is still in the journal. Across both SSH connections it expects two uploads with their trials and confirmations followed by a retained trial and confirmation, repeated 25 times. The expected final state is committed 1.1 on B with record sequence 177, starting at 2 and advancing by three per installation and one per rollback.

The guest checks that the two incoming digests differ from both slots before each upload. It checks write order, reads the installed bytes back, measures the active pair and compares both metadata copies. An early confirmation refused with `Supervisor::NotConfirmed` stays pending. Only accepted confirmations count. The guest checks 25 installs per slot and 75 committed trials, reattaches UBI and checks both slots again.

The ARM64 run using signed version names and the SSH reachability exchange passed 764 Core checks and 200 ordered events with 712 control sessions. The guest reported the following results.

```text
LAB SSH reach trials=75 stale=75 refused=1 wrong_boot=1 lost=1
LAB hasshrounds ok installs=50 rollbacks=25 confirmations=75 seq=177 seconds=376
LAB physical power cuts: 0
LAB PASSED
```

This run exercises the controller, Core integration, SSH receiver and UBI writes on synthetic NAND. The fixtures are small test patterns. Trial boots and device health are simulated. The separate full-size rounds and physical boot checks cover different risks.

## Final check before setting trial state

In the independent comparison the guest gives the full controller order to the device after the ledger has recorded it. The device checks its key and current boot ID and obtains a trial request through `UbiStore::authorize_trial`. Both 4096-byte copies must agree, the target must be bootable, the sequence must match the order, and the recorded system IDs must match the running and ordered builds. The boot sequence can precede the order after an install in the same boot.

For an install the library opens all four volumes read-only and measures both FIT and system pairs against one signed approval list. It keeps the handles through the final record comparison. A same-sequence change to both copies still invalidates the request. The caller needs exclusive cooperation from all writers until restart. This is a local check and does not authenticate a network request.

The `active` group injects uncorrectable reads before an update and immediately before setting trial state. For each target it faults each of the four volumes separately. An install trial must refuse all eight cases without a write or restart. The group also calls `authorize_rollback` directly. This checks both records and the approved target but can leave unreadable running files behind. It must refuse all four target faults and return the correct request for all four running faults. This check issues no reboot.

The same group also exercises `Device::try_retained` with the UBI guard. It tests both slots and each part of the pair. With an uncorrectable read on the target, the request must fail and the boot ID must stay unchanged. With the running pair unreadable, a fresh simulated trial must start on the approved target. The test verifies the original fault before and after the switch. All four trials stop before confirmation. The NAND log must contain only reads and the raw records must be unchanged.

The independent guest series uses the stricter four-volume check for every healthy transition in the 75-trial comparison, including retained images. The linked series instead uses `UbiStore::authorize_rollback` through the simulator for explicit rollback. This verifies the retained pair and its signed approval without demanding a readable running pair. The file-backed Home Assistant path distinguishes explicit rollback using [the journal operation](ota-home-assistant.md). Its `real` test drops install trial requests after transfer, damages the running FIT and resumes delivery. The controller must report `trial_not_started` without restarting the device. The test then loses the first explicit rollback request and verifies one successful move to the retained image. Neither path tests an authenticated physical reboot.

On 20 December 2026 the isolated Home Assistant replay with generated inputs passed 357 checks in `real` and 177 in `real-rounds`. The latter agreed with the ARM64 run on all 75 trial slots and 50 round endpoints, ending on B at sequence 177. The ARM64 series preceded the controller change that closes refused trials. The separate ARM64 fault run with the updated simulator sources confirmed four refusals before transfer, eight before install trial, four rollback refusals and four permitted rollback requests, with no writes during those checks.

## Resets during signed commits

After building the pair guest with both releases, run `LAB_LOG=commit-reset.log LAB_TIMEOUT=600 sh bootctl-ubi/lab/run-net.sh commitreset` with a fresh log name. The guest orders a trial before booting the candidate. Once the controller signs the confirmation, the synthetic NAND driver resets the ARM64 guest during the first or second record write. Each target slot exercises four page states per write (`none`, `part`, `parity`, `full`). State outside NAND preserves the open order and reference data across guest resets to model a separate controller.

After each reset the guest checks the kernel boot ID, both raw copies, both pairs of payloads and the C boot selector before repair. An incomplete first write leaves the old slot selected. A complete first write or any interruption of the second write selects the new slot. After repair both copies must agree. The controller checks a signed statement twice, once after recovery and again after UBI reattachment and another simulated boot. The host checks all 16 cases in order, including ten committed orders and six failed orders with the old slot running.

The guest also calls `UbiStore::verify_slot` on both slots before repair. With the cache writer held, the library verifies the installed approval list and requires one entry matching the entire expected package. It opens the corresponding dynamic boot and system volumes read-only, checks the node identities, geometry and update and corruption markers, and hashes precisely the signed lengths. Both handles stay open for both reads. It rechecks the storage and the approval bytes before returning success. The separate guest reader must agree. On the first restart the guest also tries the other approved package, a mixed pair and a different approval key on each slot. All must fail.

Verification covers the signed payloads only. It does not check unused volume tails, establish the freshness of the approval list, or authorize a write. The caller still needs to establish the running slot and the boot record state. The cache writer serializes cooperating clients only. The synthetic NAND guard on `UbiStore::open` remains in effect.

This exercises Linux UBI and the selection code. The guest never executes the selected FIT. The saved order does not test the durability of a controller filesystem. Guest resets do not count towards physical power cuts.

## Record rechecks on 20 December 2026

The controller and simulated device used `92546c7`. The two systems matched the table above. This fixture used different signatures, with FIT hashes `e76f0862a8fba755ff1a143691f3b3b36f237e8bf17b2fdfba074bb25c58fbdb` for 1.0 and `0ad775e1556b3894c9d2ea8e9be25d183f1a29a7cecc786e1a4c07b7a6884ee1` for 1.1.

Home Assistant passed the 177 series checks in 59 seconds and all 338 separate fault checks. The active pair survived 20 interrupted transfers. The ARM64 guest used the same updater sources with Linux 6.12.120 and synthetic NAND. Its series took 394 seconds. All 75 trial slots and 50 round endpoints matched the Home Assistant run. Both finished on 1.1 in B. The guest reported record sequence 177, 49 identical rewrites and zero bad blocks. The 56 emulated interruptions left all 16 torn systems and 18 torn FITs unbootable. Four cases required record repair.

The separate [lease group](bootctl-ubi-lab.md#unreadable-records-during-a-transfer) refused 16 transfers and completed 16 explicit retries. It uses generated payloads and injects read errors without cutting power. The guest at `bf73ef7` also checked that a second record writer received `Busy` during the transfer and after refusal until the device handle closed. In three separate scratch builds, omitting a recheck allowed one extra change. The guest detected the unexpected empty FIT, rewritten system and rewritten FIT respectively.

The [agent health guest](bootctl.md#device-health-before-a-write) ran separately with the default ARM64 agent. Ten trial scenarios and five recovery scenarios passed. The recovery cases covered fallback and both-failing on each slot, plus recreation on A from two invalid records. These runs used a simulated watchdog and synthetic boot handoffs.

| ARM64 run | SHA-256 of the test executable |
| --- | --- |
| Full series and interruptions, `/init` | `f2cb734eea8398bc7f9ca06afc321130435d53840af129b88c1db87239e38623` |
| Lease checks, `/init` | `99621153093af0a7c4436126b12d0bfb80178d0c9a0d98ef1c2b15fbaa0fcf49` |
| Agent health, `/test-device` | `53d584d53e56d7af53b576bf05f27da8cbe2da1e64f08022aea7fbf9388c21c7` |

## Version 2 replay on 19 December 2026

The two paths used the four payloads listed above. Home Assistant Core passed 177 checks in the series and 338 in the separate fault suite. The series took 58 seconds including process restarts. The fault suite preserved the active pair across 20 interrupted transfers, detected four changed bytes in separate transfers and fell back in both trials without confirmation.

The ARM64 guest completed the series in 382 seconds. All 75 trial slots and all 50 round endpoints agreed across the two paths. The final state was 1.1 in B with record sequence 177, 49 identical rewrites and no bad blocks. The comparison rejected a wrong intermediate slot, trial sequence, ledger index or restart result, a reversed pair of trials, a missing trial, a duplicate, a log without controller events and a reported bad block. These were isolated tests with simulated devices. No physical power cuts were performed.

## Original results

Home Assistant Core 2026.12.2 passed 177 checks in each of two runs with independently generated test keys. Both loops including process restart took 59 seconds each. Peak resident memory across the two runs was 1916 KiB for the controller and 1812 KiB for the device. Both ended on 1.1 in B. The separate `real` suite passed 338 checks. It killed the device or controller at five transfer points in both directions, 20 interruptions in total. The active pair survived every case. The four single-byte write faults were detected and both trials without confirmation fell back.

The ARM64 series took 379 seconds. All 75 supervised trials committed. The record sequence advanced from 2 to 177 with zero bad blocks. Both paths used identical payload bytes. Comparing all 50 round endpoints gave the same slot and build each time, ending on 1.1 in B. The guest reattached UBI and reopened the device within a single kernel boot.

I edited the host runner while two earlier invocations were reading it. Both shells failed after the guest reported success. The results here use successful reruns of both groups with the runner held fixed.

A separate guest group injected 56 interruptions, including 16 torn systems and 18 torn FITs. No torn payload was marked bootable. Four cases repaired the record. These are emulated interruptions, independent of the uninterrupted series.

## Replay

Use a disposable checkout containing this guide and the pinned commits, both original image directories, the pinned U-Boot utilities, the four packaging inputs under their paths from `tools/linux-fit-inputs.txt`, and the cached containers. Build the three static executables as in [the Home Assistant lab](ota-home-assistant.md#reproduction). Use a new absolute directory path outside the checkout for `LAB`.

```sh
set -eu
tools/make-ota-rounds-lab.sh "$UBOOT_TOOLS" "$PACKAGING" "$DEFAULT_PAIR" "$HTTPS_PAIR" "$LAB"
tools/ha-ota-check.sh "$bin/opendot-ota-controller" "$bin/opendot-ota-sim" "$bin/ota-sim-supervisor" real-rounds "$LAB/approvals" "$LAB/package" >"$LAB/ha.log" 2>&1
```

The fixture builder checks all eight image file hashes and the packaging inputs. Swapping the two profiles failed before signing. It uses a private copy of the test packaging scripts pinned to the image revision. The normal handover and approval scripts retain their original revision. New keys change FIT hashes on each run. Keep each run's inputs together. Use `real` in place of `real-rounds` for the interruption suite.

For the [pair guest](bootctl-ubi-lab.md), prepare its pinned transfer sources and supervised kernel. In the fresh checkout use the generated pairs instead of `prepare-pairs.sh`.

```sh
set -eu
sh bootctl-ubi/lab/extract-transfer.sh "$PWD"
test ! -e out/ubi-lab/pairs
test ! -L out/ubi-lab/pairs
cp -R "$LAB/pairs" out/ubi-lab/pairs
sh bootctl-ubi/lab/build-pair-guest.sh
LAB_LOG=series.log sh bootctl-ubi/lab/run-net.sh rounds
LAB_LOG=points.log sh bootctl-ubi/lab/run-net.sh points
LAB_LOG=lease.log sh bootctl-ubi/lab/run-net.sh lease
sh bootctl-ubi/lab/test-run-net.sh
work=${LAB_NET_OUT:-out/ubi-lab-net}
python3 -I tools/compare-ota-rounds.py "$LAB/approvals/second" "$work/root-pair/inputs" "$LAB/ha.log" "$work/series.log"
```

Specify `rounds` explicitly. The default group set includes the small lease cases and skips the full series. An older guest printed success for an unknown group without running it. The guest now rejects unknown, empty and duplicate names. The runner requires one success line per requested group and a successful container exit. Tests cover a stale guest, missing or repeated results, panic and timeout after a printed success.

The comparison needs Python 3.11 or later. It checks both input directories and the two logs separately. It cannot authenticate logs or tie a log to a particular signing key. Keep the directories unchanged from preparation through comparison and check both runner exit codes first. The comparison rejected nine altered inputs, including a different slot, version or sequence, repeated logs, a missing success line, a panic, a different check count and a bad block.

### Alternative profile with the UL9 ring

`tools/make-ota-rounds-lab.sh --ul9-ring` builds the same fixtures from a different pair of images. It is an alternative to the plain and HTTPS profile above, not a replacement. Without the option the script behaves as before. The option must be the first argument. The five positional arguments keep their order, but the fourth is the observer pair instead of the HTTPS pair. Any other argument starting with `-` is rejected.

| Profile | Option | Tools commit | First pair | Second pair |
| --- | --- | --- | --- | --- |
| Original | none | `0f82422fe550b085abc379635358465ea6e943f6` | `plain` | `https` |
| UL9 ring | `--ul9-ring` | `f2e31cbee0d14df70f3123d77e9f0cf068609aeb` | `default` | `observer-improv-ul9-ring` |

The images for the UL9 ring profile come from `f2e31cb`. Both were built with `OPENDOT_AGENT_HTTPS=0` and `OPENDOT_STOCK_LOADER=0`, so they use OpenDot U-Boot, and both manifests show `slot-policy uboot`. The default pair used `OPENDOT_BOOT_OBSERVER=0 OPENDOT_IMPROV=0 OPENDOT_UL9_RING=0`. The observer pair used all three set to `1`, which requires OpenDot U-Boot.

| File | `default` SHA-256 | `observer-improv-ul9-ring` SHA-256 |
| --- | --- | --- |
| `cannoli-612-Image` | `fef6c48254cadda0e285ce75a864dbb7eeffd1edfc72a56213448455f96e154c` | `e2098b38f2b58af0430b234bb992d0470a54ea829e40a248975f84e72dadea97` |
| `mt8519-amazon-cannoli-ro.dtb` | `11389e9f9f9ebd496c572e90aa8c67f860d453bd2d2d0c36ffe555bceb9a83c0` | `11389e9f9f9ebd496c572e90aa8c67f860d453bd2d2d0c36ffe555bceb9a83c0` |
| `system-cannoli-base.manifest` | `113d95c367cfcc01aeac4d3ac44fe669f6e65d8639d04754c4d4f37caf32d365` | `6867afa43c17a72dc3ca35ad848627c796407aa1e908cc2ca57dfa65c5ddf633` |
| `system-cannoli-base.sqfs` | `165a54e4e397b9bdc30e7ab1a4654c5da5fd495be6cae7b17c5e0e2a64cb17c6` | `22faff85c1da4564c7804cdcaf379c009b15b86e3eb00d75ce302526dc0bfafe` |

The original profile keeps its commit and eight image hashes unchanged. Both profiles pin complete archived image sets, so a change of the device tree in the repository changes none of these hashes. Each profile carries its own commit and its hashes. The script extracts a private copy of the packaging scripts from the selected commit with `git archive` and sets `TOOLS_COMMIT` in the copy to it. Each pair directory must match its four hashes before anything is signed, and a mismatch stops the script. The commit and the profile name are then written to the pair's `ORIGIN` file. Only the selected profile's commit must be present in the checkout.

```sh
set -eu
tools/make-ota-rounds-lab.sh --ul9-ring "$UBOOT_TOOLS" "$PACKAGING" "$DEFAULT_PAIR" "$OBSERVER_PAIR" "$LAB"
```

`DEFAULT_PAIR` and `OBSERVER_PAIR` are the image directories of the two builds. Only the four files in the table are read from them. Use a fresh checkout and a new `LAB` path that is separate from any lab made with the other profile. New keys change the FIT hashes on every run, and the pair guest refuses an existing `out/ubi-lab/pairs`. Do not mix approvals, pairs or logs between the two profiles. The remaining replay steps above apply to this `LAB` alone.

Both pairs were rebuilt from a `git archive` of `f2e31cb` (805 files, matching its tree listing) with Buildroot 2026.02.3, offline downloads and no network in the build container. After `linux-dirclean` and `opendot-stage1-dirclean`, the default build ran first. The observer build then ran incrementally on top of it. For each variant, all four SHA-256 sums matched those of the earlier incremental run. The image checks and the UL9 startup comparison of the two system images passed. Both images contain an identical agent binary, `8ec30beb15e8aec9aa997f6642c94fab0242b13322e4d84409848534a1ea7d06`. The earlier run used a working-tree copy that differed from the archive only in a workflow file, three documents, one test file and the improv probe tools. The agent sources were identical.

A packaging run with this profile used temporary lab keys. The log shows 15 configurations that verify in each of the two signed FITs, which are 11,361,646 B each. The `ORIGIN` files of `1.0` and `1.1` name `f2e31cb` with the profiles `default` and `observer-improv-ul9-ring`, and the approval file records both system hashes from the table above. All series results above belong to the original profile.

On 20 December 2026 two independent paths ran this profile on the `f2e31cb` images and the approvals above. Home Assistant Core 2026.12.2 in the pinned container, with only loopback, controlled the controller and a simulated device over files. `real-rounds` passed 177 checks in 64 s: 50 installs, 25 rollbacks and 75 supervised trials, all committed, ending on `1.1` in B. The controller and the simulated device were then restarted. Both restarts preserved the approval, records, slots and ledger without another trial, and one fresh boot kept slot B. Peak resident memory was 2024 kB for the controller and 1740 kB for the device. The separate `real` suite passed 374 checks. It covered 20 interrupted transfers that left the active pair unchanged, four changed bytes caught by readback and two unconfirmed trials that fell back. Core logged setup errors for its analytics and marketplace integrations and one coordinator error while the controller was stopped, and reported no blocking call in its event loop.

The ARM64 [pair guest](bootctl-ubi-lab.md) used Linux 6.12.120 (`-ubilab-net`) on synthetic NAND in QEMU with loopback only and the same approved system and FIT files. `rounds` took 448 s: 50 installs, 25 rollbacks, 75 confirmed trials, 49 identical rewrites, no bad blocks and record sequence 177. `points` made 56 emulated cuts. All 16 torn systems and 18 torn FITs stayed unbootable and four cases needed record repair. Both guest runs reported zero physical power cuts. Core did not drive either of them.

`python3 -I tools/compare-ota-rounds.py` with the second approval, the guest inputs, `real-rounds.log` and `series.log` agreed on 50/50 round endpoints and 75/75 trial slots, ending in slot B at sequence 177. It does not read `real.log` or `points.log`. The tool also requires the guest log to end with the ordered final summary, zero physical power cuts, `LAB PASSED` and the power-down line. Neither the Core inputs nor the guest inputs changed during their runs.

A third run linked the two. `bootctl-ubi/lab/run-ha-boot.sh` in `ubi-update` mode ran the [linked series](#home-assistant-controlling-the-ubi-guest) with this pair. Home Assistant Core in the pinned container image of `tools/ha-ota-check.sh` sent its requests through the private QEMU serial relay to the controller in the ARM64 guest, which ran only its `haupdate` group. Both containers had only loopback. The scratch copy of the repository had the same `run-ha-boot.sh`, `ha-ota-check.sh`, `ha_ubi_update.py` and `ha_update.rs` as this tree, byte for byte. The approval file and the four build files in the guest root were byte for byte those of the `pairs` directory of the lab, and the runner recorded exit status 0.

The log has SHA-256 `3a926054c6905bf1390575f555a2a24cefde251850bab149d29b9e3ce0eeb5f2`. It contains `PASS: 843 checks`, followed by one QEMU cleanup line. The log prints no Core version. `docker image inspect` of the exact digest in `tools/ha-ota-check.sh` shows the label `org.opencontainers.image.version` as `2026.12.2`.

Core checked 76 states of the update entity: the initial state on `1.0` in A and one after each of the 75 operations. Every state reported the expected committed version and slot, simulated evidence, no fallback, undecided record or block, and the expected last operation without an error. The ordered request history grew from 0 to 75 operations, 50 installs and 25 rollbacks, and all of them reached the guest. After each operation the expected retained version was reported and the guest answered a checkpoint request. All 75 `LAB HA` lines gave the expected operation, slot and record sequence. Install advanced the sequence by 3, rollback by 1 and the slot alternated, from A at sequence 2 to B at sequence 177 after the last rollback. The entity stayed available after a refresh at each checkpoint.

The guest reported 170 s, 49 identical rewrites, `detached=yes` and zero physical power cuts. It reopened the ledger and journal, required 75 committed attempts, reattached UBI, verified both pairs again and confirmed slot B at sequence 177 with a fresh simulated boot of `1.1`. It then detached UBI and powered down. Core unloaded the integration cleanly and saw no blocking call in its event loop. At startup it logged setup errors for the analytics and marketplace integrations, both because zeroconf could not join a multicast group without a network device, and three warnings: an untested custom integration, no IPv4 address and skipped pip installation. No check failed.

The run used a cached Linux kernel instead of building one: `Image` `f3b58a08ecf96d71766f87edc96026edf217566c41cb23d5e59c43727ca1e93f` and `.config` `aba03147d297e25a43ea2cd0e7e1aaab5470b779f22682bc873a6e2daf72c822`. After the run, both files were checked independently against the `SHA256SUMS` list stored with the kernel build output, and `check-net-config.sh` accepted the configuration. This identifies the files only. It makes no claim about the kernel source revision.

Two further guest groups ran separately with the same cached `Image` and `.config`. Each run passed `check-net-config.sh` first, and `diff -qr` found its `root-pair` identical to that of the linked run. See [ARM64 resets during installation](#arm64-resets-during-installation) and [Resets during signed commits](#resets-during-signed-commits).

| Group | Result |
| --- | --- |
| `installreset` | 12 resets, 12 install requests carrying the previous boot ID refused without writes, 10 retries (the last stage of each target had none) |
| `commitreset` | 16 resets, 10 committed and 6 failed orders, 32 signed replies |

Both logs reported zero physical power cuts and `LAB PASSED`, and the guest powered down. The resets are simulated on synthetic NAND in QEMU, and Core did not drive either group.

Limits: the first Core attempt, from a read-only source copy, had 176 and 373 `ok` lines but exited 1 because Core's copy of the integration could not be deleted at cleanup. It is not counted. The counted runs used a writable copy with identical content. All signatures use temporary lab keys. The versions `1.0` and `1.1` are lab labels for two images of one commit, not releases. The Core run with files used regular files for its simulated device. The guest, linked and reset runs used Linux UBI on synthetic NAND in QEMU, and only the linked run had Core drive that UBI. The devices and their identities in all runs are simulated, and the linked entity reported simulated evidence in every state. None of them executes a FIT, boots an Echo, cuts physical power or tests a real network. The linked guest kernel started once and stayed up until its final power-off. Its only outage was the UBI reattach, and neither Core, the controller nor the device was restarted, so the restart result above comes from the run with files alone. The linked run used only the `haupdate` group, and its log was not an input to `compare-ota-rounds.py`. It makes no statement about other guest groups or the other profile.

#### Guarded rollback run on 21 December 2026

One separate run used the [linked series](#home-assistant-controlling-the-ubi-guest) with the four-field rollback request of `00de384`. The last field is the build that the caller expects to start. Home Assistant Core 2026.12.2 in the pinned container reached the ARM64 guest over the private QEMU serial relay, with `run-ha-boot.sh` in `ubi-update` mode. The guest ran the service workers and a simulated device on Linux UBI over synthetic NAND, and its test accepted a rollback only with the expected version.

The inputs were the two signed FITs and system images of the UL9 ring profile, with the system hashes in the table above. The built tree was `59a60f9` with patches. A comparison with a `git archive` of `00de384` found that its tracked files matched except for 61 test lines in `ota-sim/tests/control/dispatch.rs`, which the build lacked.

Core passed 843 checks. All 75 `LAB HA` lines gave the expected operation, slot and record sequence. The 50 installs and 25 guarded rollbacks ended on B at sequence 177. The guest reported 49 identical rewrites, 181 seconds and `detached=yes`. The saved serial log has SHA-256 `9e6f26531daf595e224f76cb0533904c3966603372c0c54d9e3cea65eed38410` and the guest `/init` has `30a58c52344946f4ee90e814edf066675e636d0f0643f74afa78508e8cfcd2e8`.

This run predates `opendot-ota-journal 3`. The guest ran the service, and the service wrote `opendot-ota-journal 2` even while jobs were open. Its job lines held version names and no device key or build identity. The fourth field of each rollback request was a version name. The service and the simulated device both ran inside the guest. It booted no uploaded FIT and made no physical trial. It is separate from the earlier runs and results.

#### Ledger checks with static binaries on 21 December 2026

Core 2026.12.2 ran each of three modes once on `aaea78c`, the commit with the ledger check of `Service::open`. A serial guest run followed once on `4e166f9`. These runs are separate from the [SSH ledger checks](#ledger-checks-on-21-december-2026) and from the [guarded rollback run](#guarded-rollback-run-on-21-december-2026), and their counts are not added to either.

The Core runs used the pinned container with no network and a `git archive` of `aaea78c` without history. `opendot-ota-controller`, `opendot-ota-sim` and `ota-sim-supervisor` were static host binaries that matched their recorded SHA-256 sums, and `ci_pairs` generated synthetic payloads at the image sizes. Each mode exited with status 0 and showed no failed check.

| Mode | Core checks | Other results |
| --- | --- | --- |
| `all` | 66 in `boot`, 56 in `fallback`, 49 in `guard`, 445 in the main scenario and 31 after the restart of Home Assistant | 647 `ok` lines in 587 s |
| `real` | 374 | 231 s |
| `real-rounds` | 177 | 75 steps with 50 installs and 25 rollbacks, slots strictly alternating, ending on 1.1 in slot B, in 74 s |

These modes printed no final record sequence from the simulator, so they give none. Core logged zeroconf setup errors (`OSError: [Errno 19] No such device`) in all three modes because the containers had no network. The raw logs are not part of the repository.

The serial run used the [linked series](#home-assistant-controlling-the-ubi-guest) with a fresh service inside the guest and the UL9 ring fixtures. The tracked files of `4e166f9` differ from `aaea78c` only in the Wi-Fi recovery script, its test and two docs. The three host binaries were only mounted and not rebuilt. The guest `/init` has SHA-256 `06517782fb348d46e3db7170723eeccab7f70f3e2a48f553430ac1abc0ee0f13` before and after the run.

Core passed 843 checks. The guest reported 164 seconds, 49 identical rewrites and `detached=yes`, and it ended on B at record sequence 177 after 50 installs and 25 rollbacks. The sequence rose from 2, by three per install and one per rollback. All 75 checkpoint rows matched the derived sequence, the observed committed version and the committed slot. The 75 observed steps are identical to the step list of `real-rounds` above (SHA-256 `441340209f1647013ec845da6a2b2c19675caa2a52b560c1ffe5c0f2424b2671`), so operation, counts, version and slot agree across two different fixtures.

The count of 843 checks equals that of the guarded rollback run, but this is a different run on a different build and took 164 seconds instead of 181. It neither repeats nor extends that run and has no connection to the SSH runs.

The saved manifest of the Core runs has SHA-256 `6b2d6d6f024cfa78ae6c7ec9a2654c7952165a85f7b85c0598cef4274829ba6f` and the evidence list of the serial run has `df71b5e09bd07685ed464a1114f61940ee9f79dfd7df55cb40b1d09d05fd9e95`. Every file listed in both matched. These files are private and are not part of the repository.

Limits. The trials, health reports and devices are simulated on synthetic NAND or regular files. No uploaded FIT was booted, no physical trial was made and there were zero power cuts. These runs do not count toward the hardware tests, and item 18 of the [release checklist](release-readiness.md#18-50-alternating-updates-with-home-assistant-rollback) still lacks 50 alternating updates on hardware.
