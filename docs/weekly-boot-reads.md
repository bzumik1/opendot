# Weekly reads of the two boot volumes

The ARM64 lab at `fcbce3c` exercises both FIT volumes on Linux UBI. The images up to 21 December 2026 kept the NAND read-only and cannot relocate weak blocks. Under the [write guard](buildroot.md#writes-to-nand) UBI can, which is untested on a real NAND. No service is enabled on an Echo. This leaves the weekly maintenance requirement in [issue 21](https://github.com/bzumik1/opendot/issues/21) open.

## Standalone service in the ARM64 lab

The optional `weekly-lab` feature builds a separate agent binary with `serve --weekly-lab DIR`. The [guest builder](../bootctl-ubi/lab/build-clock-guest.sh) installs it as `/weekly` in the synthetic guest. The usual default and HTTPS builds omit the option and the UBI dependency. Startup requires an encrypted loopback listener without an announcement player. It opens and immediately releases the synthetic UBI reservation to check the machine and target before reading the fixture. The lab directory supplies `chosen/`, `uuid`, `stage1`, the hexadecimal public key `approver`, a copy of the signed `approved` list and a writable UBIFS mount at `service/`.

On the first state subscription of each encrypted session the worker requests time. A single worker checks again every 15 minutes after each poll. Each poll takes a snapshot of the live subscriptions, newest first, with at most four because the agent serves four clients. Concurrent subscriptions coalesce. A closed session is left out of the snapshot. The timer can resume an older live subscription. In the `weekly-lab` build the worker asks the next client of the snapshot only when the one before it stayed silent for its 5 seconds or closed before its answer was used. A poll over four silent clients can therefore last about 20 seconds. A cancellation, an invalid answer, an unusable uptime and a storage error each end the poll, and none of them is retried on another client. An invalid answer that arrived in time survives the close of its session and ends the poll in the same way. UTC comes from the client and elapsed seconds from guest uptime. The fallback adds no trust in the time. A plausible wrong first UTC on a new boot can still move a deadline, as described in [first eligible poll after a boot change](#first-eligible-poll-after-a-boot-change). The ordinary weekly and retry deadlines still govern FIT reads. Stopping wakes the worker and cancels outstanding time requests. A scan already in progress shares the agent’s shutdown deadline.

On each slot the guest launches this executable, subscribes with a Rust Noise client and requires a successful scan. A fresh connection with a much later UTC must skip the scan and leave the checkpoint unchanged. During the first launch of a slot a newer client that never answers must make the worker fall back to the older client. That client answers with a time 60 seconds after its first answer, and the service must report `weekly: not due` with the checkpoint unchanged. This shows the fallback after a silent newest client. It does not show a due scan through the fallback. With a final time request unanswered the guest sends TERM, requires a clean exit and checks the checkpoint again. Host tests use a short interval to exercise the timer and a subscription arriving during a poll. They also cover a silent or closing newest client, an invalid answer published with the close, cancellation, an unusable uptime, a storage failure and the newest client keeping its priority after a late answer is discarded. With `weekly-lab`, 404 host tests passed. The ARM64 guest then passed `clock,scrub` in QEMU with synthetic NAND, and `check-weekly.sh --ul9-ring` accepted its log, using binaries built from these sources. The earlier runs below used the sources of their time and are kept as written.

For the standalone service only, the [storage fixture](../bootctl-ubi/pair/tests/guest/weekly_store.rs) creates a disposable synthetic layout without volume 12 (`userdata`). It creates a separate dynamic volume 17 named `lab_weekly` with 64 logical eraseblocks. This keeps 17 volumes and the usual boot, system and cache geometry. It is not a proposed partition change for an Echo. The ordinary pair tests still use their original layout.

The worker opens the directory without following a final symlink. It matches the descriptor’s mount ID to the writable UBIFS mount for `ubi0:lab_weekly` and requires the root inode. It holds that descriptor throughout its lifetime and opens the schedule relative to it through procfs. The guest controls the mount namespace and fixture paths. A missing mount must fail startup even though the underlying tmpfs directory exists.

After the first successful scan and clean termination the guest unmounts UBIFS, detaches and reattaches UBI, then mounts the same volume read-only. The service must refuse startup. After a writable remount the guest checks the inode and bytes, injects uncorrectable errors on the first data pages of both FITs and restarts the service with the same simulated boot identity. A fast client clock must still give a skip. The guest checks the saved file again, clears the injected faults, unmounts and compares both raw boot record copies, volume tables and mappings outside volume 17. This covers an orderly remount within one guest kernel. It does not exercise journal recovery after a power cut.

The lab uses disposable credentials and simulated boot identity. The other schedule tests use tmpfs. The guest has only loopback. A production service still needs a trusted time source, durable schedule storage, a provisioned approver, board-specific access controls and verification of real UBI relocation. The lab binary must stay out of device images.

## Emergency restarts with UBIFS mounted

The separate `weeklyreset` group runs four emergency kernel restarts in ARM64 QEMU. Run it alone with the same guest and inputs as `clock,scrub`. The runner enables kernel log level 7 and [checks the recovery messages](../bootctl-ubi/lab/check-weekly-reset.sh) for volume 17 in order.

```sh
LAB_LOG=weekly-reset.log sh bootctl-ubi/lab/run-net.sh weeklyreset
```

For each active slot the standalone agent first completes a scan and shuts down. The guest resets the kernel without unmounting UBIFS. On the next boot the guest recovers the checkpoint, asks the agent to accept a new time reference about a minute after the success and then advances simulated uptime to the weekly deadline. The second restart occurs inside the maintenance library after the attempt file and directory have been synced and both FITs opened, before reading their payloads. The next boot must recover the attempt and retain the prior success. This time the retry is due after one hour.

Each boot checks that the Linux boot UUID changed and gives the simulated device a new boot ID. The driver’s separate test state holds the step, previous kernel UUID, digest of both volume tables, mappings outside the schedule volume and the matching raw cache records, plus the expected checkpoint inode and bytes. The harness compares this evidence without restoring the file. The guest regenerates the signed fixture list and test credentials. After UBIFS recovery it checks the actual slot and running build, the saved state and the new boot reference. A second client clock far ahead must leave the new reference intact. The library then skips a poll one nanosecond before the deadline. The final hourly retry must verify the payloads and clear the pending attempt.

QEMU retains the synthetic flash across kernel resets. Both resets follow completed checkpoint writes. These runs exercise unclean filesystem recovery and do not simulate torn writes inside UBIFS, a physical power cut during a boot record commit or the behaviour of the Echo’s NAND.

## Interrupting UBIFS page writes

The [weeklywrite group](../bootctl-ubi/pair/tests/guest/weekly_write.rs) calls the maintenance library with simulated time, a signed list, both FIT volumes and a dedicated UBIFS schedule volume. It runs separately from the service restart test. After building the pair or clock guest, run it with the loopback kernel.

```sh
LAB_LOG=weekly-write.log LAB_TIMEOUT=600 sh bootctl-ubi/lab/run-net.sh weeklywrite
```

With a fresh filesystem and one previous successful scan, the next scan programs six 4 KiB data pages on volume 17. Three writes publish the attempt and three publish the result. The driver resets the guest kernel inside each of those six writes in four modes. The modes leave the page unwritten, program alternating bytes with an ECC error, program every byte with an ECC error, or program the complete page. The 24 combinations alternate the active slot within each group of four. Each combination starts from a newly prepared layout.

The guest performs an uninterrupted reference scan on tmpfs with the same boot ID and simulated time. It keeps the three expected checkpoint byte strings outside the simulated NAND. On the next boot the test matches the recovered file byte for byte and confirms that the active slot and build, both cache records, both volume tables and the mappings outside the schedule volume survived. No reference file is copied back. A previous success from one week ago requires an immediate scan. A recovered attempt defers the next scan for an hour. A recovered new success defers it for a week. For both deferrals a forward jump in client time one nanosecond before the deadline must leave the checkpoint unchanged. All cases must finish a scan at the deadline, clear the staged file and retain the result across a further UBI detach and reattach.

The [serial checker](../bootctl-ubi/lab/check-weekly-write.sh) requires ordered reset and recovery messages, the injected ECC errors during replay and a clean shutdown. With this kernel and fixture, ten cases retain the previous success, twelve retain the attempt and two retain the new success. A changed write sequence or recovery outcome requires a review of the test assumptions. This is a fixed synthetic page fault model. These cases do not count toward the physical power cuts during boot record commits in issue 21.

## Automated maintenance checks

The [OTA lab workflow](../.github/workflows/ota.yml) includes `clock,scrub` in the ARM64 job. It uses the two generated full-size pairs. The clock test uses a Rust Noise client inside the guest to simulate the Home Assistant time response. The separate API workflow tests the Python client. No week of wall time passes.

The guest checks damage to the schedule after the reader process dies and again after the first early poll of a new boot. The first file is the 72-byte attempt record. The second is the 80-byte time reference. For each file on each slot, the guest changes one checksum bit and then truncates the file. At the deadline the scheduler must return invalid data, open neither FIT and leave the inode and damaged bytes intact without staging a replacement. Only the test harness restores the saved bytes. The retry and weekly checks must then finish on schedule.

The [serial log check](../bootctl-ubi/lab/check-weekly.sh) expects 88 relocated blocks per slot selection for these fixture sizes, all eight damage refusals, 24 approval refusals, two list changes, all equal-payload controls, six successful agent scans including two retries, six agent list refusals, two agent read errors, two early retry skips, two standalone service scans, four skips and four clean stops, two UBIFS reattachments, two missing mount refusals and two read-only refusals, both summaries and a clean shutdown. Other payload lengths can change the number of blocks. Use the guest assertions directly for different sizes.

Run the check as `sh bootctl-ubi/lab/check-weekly.sh [--ul9-ring] LOG`. Without the option the log must match the full-size fixtures above: each FIT is 11295818 bytes, which is 44 blocks of 258048 bytes, so a slot selection moves 88 blocks and the run 176. With `--ul9-ring` each FIT is 11361646 bytes, which is 45 blocks, so a slot selection moves 90 blocks and the run 180. The option must come first. The checker takes no counts and does not infer the profile from the log, so a log from the other profile fails. Wrong arguments and an unreadable log end with status 2. The check ignores a trailing ` in N ms` only on the `LAB scrub:` slot lines and a trailing ` seconds=N` only on the `LAB scrub ok` and `LAB clock ok` summaries. The line `LAB physical power cuts: 0` must appear exactly once between the clock summary and `LAB PASSED`, as the guest prints it, so a missing line or a count such as 200 fails. `LAB PASSED` and `reboot: Power down` must match exactly. A mismatched, malformed or incomplete report and any `LAB FAILED`, `Kernel panic`, `panicked`, `BUG:`, `Oops:` or `WARNING:` line end with status 1. `sh bootctl-ubi/lab/test-check-weekly.sh` runs both profiles with the cross profile logs, altered counts and fields, missing, repeated, reordered and nonzero power cut lines, missing, repeated and reordered summaries, error lines and wrong arguments. It needs no guest.

On the HP host both the generated pairs and the [Buildroot pairs used at 92546c7](ota-rounds.md) passed in separate ARM64 QEMU boots. Each run verified 176 block relocations, two uncorrectable reads, two interrupted scans and four time-triggered pair verifications. The checker rejected eight altered reports, the earlier report without damage tests and a failed run. These results cover simulated ECC and temporary schedule storage only.

On 20 December 2026 the `clock,scrub`, `weeklyreset` and `weeklywrite` groups ran in ARM64 QEMU on the HP host with the `--ul9-ring` pair built from `f2e31cb` (see [OTA rounds](ota-rounds.md)). The guest passed `clock,scrub`, but the default checker rejected its log because each slot selection moved 90 blocks and the run 180, not 88 and 176. `check-weekly.sh --ul9-ring` accepted the saved log, including the single `LAB physical power cuts: 0` line. `weeklyreset` made four resets and `weeklywrite` 24 interrupted writes, which recovered to 10 previous, 12 attempt and 2 success states. Their checkers accepted both logs. Copies of the `clock,scrub` log with 200 power cuts, without that line and with an altered counter were rejected. The runs used temporary lab keys, simulated time and synthetic NAND. No physical power was cut.

## Binding the scan to both boot volumes

The maintenance library opens its own read-only descriptors for `boot_a` and `boot_b` on UBI volumes 7 and 8. The callback runs after both opens for observation and fault injection. It cannot supply the data sources. Before this change, an ARM64 control with identical approved payloads passed when the caller supplied two readers of A even though B had an uncorrectable first page. Reading A and B in that same condition returned `EBADMSG`.

The library requires the UBI major number of the reserved cache device and distinct minors 8 and 9. It checks the slot names, dynamic type, geometry, byte capacity, alignment, update marker and corruption flag in sysfs. It checks both paths before checkpointing, opens without following links and verifies each descriptor’s device number. Both descriptors stay open during the read and final checks. The library rechecks the attributes and paths after opening the pair and after reading it. This relies on a trusted device namespace and the existing synthetic-machine guard.

With identical FITs the guest removes each node in turn, substitutes the other slot, substitutes a symbolic link to the right device and substitutes a regular file. All eight cases must leave the schedule unchanged. Replacing either node after opening the pair must prevent a success checkpoint. Marking either first page uncorrectable must fail even with a healthy peer. In each case after opening, the next poll one second before the retry must skip the scan and the hourly retry with healthy nodes must succeed. The guest checks that the flash mappings and volume table stay unchanged throughout these controls.

## Signed approval of both slots

The explicit lab plan takes the expected package for each slot, the configured approver public key and the path to the device’s installed list. The [approval parser](../bootctl/src/approved.rs) is shared with the OTA controller and simulator. The list format and signature context are unchanged. While holding the updater reservation, the scheduler verifies the signed list before saving an attempt or a new boot time reference. Both FIT lengths and digests and both system lengths and full digests must match approved packages. The short system IDs in the boot record alone cannot establish that match.

A skipped poll with no checkpoint to save does no approval work. A due scan rereads the list after hashing both FITs and requires identical bytes before recording success. A changed list leaves a failed attempt with the hourly retry interval. A missing or invalid list before the attempt leaves the previous schedule untouched.

The ARM64 guest uses the device’s signed list and the lab approver key. Each slot selection exercises three altered package fields, the wrong key, a missing file, a symbolic link, damaged and empty lists, an oversized file, two signed lists omitting one package each and an unapproved first early poll after a boot change. All twelve must fail before either FIT opens. The guest also replaces the list by rename with a valid higher sequence during a scan, checks that the scan fails and retries at the one-hour deadline. A separate signed but incorrect digest must fail at payload verification.

Production callers must protect the directory and key, enforce list freshness across restarts and serialize changes with the maintenance reservation. Two matching reads cannot detect a temporary replacement between them. The lab tests do not establish persistent anti-rollback protection or enable the service on hardware.

## Original reader at `fcbce3c`

The lab opens the two dynamic volumes named `boot_a` and `boot_b` for reading. The existing opener verifies the synthetic machine, volume identity, geometry and device node. It never opens a U-Boot volume for this scan. The shared reader validates both lengths before reading either payload. Each must fit in 53 logical eraseblocks of 258048 bytes. It reads from freshly opened handles through a 16 KiB buffer and stops at the supplied FIT sizes. The caller supplies sizes from the approved pairs. The reader does not authenticate bytes or inspect mapping.

The scheduler runs on the first eligible poll without history. A saved success delays the next scan for seven days from the start of the successful pass. Late polls run once. A failed operation retains the previous success and delays another attempt by an hour within this process. A clock value earlier than the saved attempt or success returns an error. The caller supplies the clock and any saved success. The test passes simulated times, including a resume with the previous timestamp.

A successful read means the kernel returned the requested bytes. UBI can move blocks asynchronously. The guest waits separately for relocation and verifies it by reading physical mappings. A production service would need stable time and durable scheduling across restarts, exclusion with installation and trial activity, verified slot identities and lengths, checks for degraded storage, and a way to report unsuccessful maintenance. The read-only boot policy remains in place. Enabling writable UBI or moving `uboot_a` or `uboot_b` needs separate review.

## Initial results

Three runs passed on Linux 6.12.120 in ARM64 QEMU. One ran after the existing `watch` group in the same guest. Each took 12 seconds for `scrub`. Both [full-size FITs](ota-rounds.md#inputs) were 11295818 bytes, occupying 44 blocks each. The lab selected A and then confirmed a supervised trial into B. It repeated these checks with each selection.

- Clean reads and a simulated 17 corrected bits on the last payload page of the selected FIT caused no writes. The synthetic MTD threshold is 18 and its strength is 24.
- The driver reported an uncorrectable last page at the weekly deadline. The scan returned `EBADMSG` and left the successful timestamp unchanged. The guest cleared the simulated fault explicitly. No retry ran one second before the hour.
- The guest marked one page in every FIT block with 20 corrected bits. The retry read both payloads. UBI moved all 88 blocks, each with a newer sequence, copy flag, one header write and one erase. This gave 176 relocations per run. Other mappings, the volume table and both boot records stayed unchanged.
- Both FIT and system hashes matched after reattachment. The selected build remained active, UBI stayed writable and the bad block count stayed constant. A resumed scan at the next weekly deadline and a simulated boot caused no further writes.

A separate negative control skipped the final 4096 bytes of A and advanced the file offset to the expected position. The guest rejected it when the uncorrectable read went undetected. Eight host tests also passed under ARM64 user emulation, and twelve network fixture tests passed on the host.

The synthetic driver reports ECC counts against intact data. It does not model physical wear or measure the interval at which real cells need refreshing. The reattachment and simulated boot take place inside one running guest kernel. No physical outage, cold boot or NAND operation on an Echo occurred.

## Saved maintenance and update exclusion

At `2e370fc`, the guest uses `maintenance::poll`. The same exclusive writer reservation on the UBI cache volume serializes the simulated updater and maintenance. The reservation spans the schedule check, the two FIT reads and the final checkpoint. The scanner makes no changes to boot records. A busy updater returns `WouldBlock` before maintenance opens the state directory. A long-lived updater must explicitly yield ownership for any maintenance to run.

When a pass is due, both record copies must be valid and byte-identical. Both slots must be bootable with fallback enabled. A normal boot with a zero failure count must agree with the active slot, sequence and full running identity. Both system build IDs must match. These checks precede any attempt checkpoint. The guest supplies the expected pair from its fixtures. It opens both FITs read-only after checking their update and corruption markers. The scanner hashes both payloads during the same bounded read, verifies both SHA-256 digests, then checks the records and cache target again. The saved success records verified reads. UBI completion is checked separately in the guest.

### Restart behaviour

The caller provides a private, stable directory and time on a common scale across restarts. The original checkpoint is 44 bytes with a version, timestamps and CRC-32. The scheduler writes a temporary file, syncs it, replaces the previous file and syncs the directory. It saves the attempt before opening FITs. An interrupted or failed pass leaves an hour before retry. A successful pass leaves seven days. A failed final directory sync can return an error after the new file is visible. Invalid state or time earlier than the last saved event stops the scan. A missing file starts a new schedule.

The original scheduler relied on the caller for approvals. The current maintenance entry point verifies the signed list as described above. The caller still supplies the intended directory on every poll. The checksum detects accidental damage. Production still needs reliable time, a persistent state location, service coordination, reporting and approval of writable storage. The original schedule tests use tmpfs. They demonstrate recovery from process death within one boot, without establishing persistence across power loss.

### Additional checks

Three ARM64 guest runs used the original kernel and payloads and guest init SHA-256 `82f8a03149c4298724b46a93c5ea8c75cbfe5c102548f93108954dff3c73fdc1`. Each ran both slot selections and retained all 176 relocation checks. One also ran `watch` before `scrub`.

- With each slot active, the updater blocked a scan and the scan blocked a competing cache writer. A trial identity, stale sequence and mismatched inactive build ID all refused before opening either FIT or writing a checkpoint.
- A separate guest process read the first 4096 bytes of the active FIT and died by SIGKILL while holding the reservation. The parent recovered the reservation and observed the saved attempt. It skipped the scan at 3599 seconds and completed it at 3600 seconds.
- A changed expected digest for the inactive FIT failed even though both lengths and system IDs were correct. The hourly retry then succeeded with the correct digest.
- The library and schedule suites passed 19 tests on x86-64 and 19 under ARM64 user emulation. The latter uses `OPENDOT_SCRUB_TEST_RUNNER=qemu-aarch64` to launch the child on hosts without transparent binary format support. The pair guest also passed twelve host network fixture tests. Clippy passed with warnings denied for the library, schedule tests and ARM64 pair guest.

The replay below uses the version in the checkout. The original guest init hash at the end of this page belongs to `fcbce3c`.

## Boot time and checkpoint ownership

The current `maintenance::poll` takes a time sample and current uptime. The caller supplies the running system's boot ID, UTC seconds from a trusted source and the uptime when that sample arrived. The current and sample uptimes must use the same boot clock. The scheduler adds elapsed uptime to the UTC sample. It never sets the system clock. It rejects missing time, a different boot ID, pre-December 2026 time, uptime before the sample and overflow of the unsigned 32-bit epoch. The lower bound follows the [agent time policy](announcements.md). These checks precede any UBI reservation. After that, a saved checkpoint still rejects a clock that moved backwards.

The guest **simulates** this input. The boot ID identifies the sample's lifetime. It cannot authenticate the time source or detect a plausible but incorrect forward jump. The installed agent has no connection from Home Assistant to this scheduler. A production caller must obtain a fresh trusted sample for the current boot and report unavailable time. Bare uptime and the board's unsynchronised wall clock are unsuitable.

The directory lock introduced at `303c2bf` covers loading the schedule, scanning and saving. A second cooperating poll returns `WouldBlock` even if it would otherwise skip the scan. All file operations use the locked directory descriptor. Renaming that directory cannot redirect a pending save to its replacement. A later poll opens its path anew, so the owner must still protect the parent directory. The kernel releases the lock on process exit. Older binaries ignore advisory locks.

### Verification with the boot clock

- The library and schedule passed 25 tests on the host and 25 under ARM64 user emulation. The tests include directory replacement, lock contention across processes, clock bounds and recovery after process death.
- In the ARM64 NAND guest, both slot selections rejected missing time, an epoch of zero and a sample from another boot while the updater held the reservation. The guest also checked that a simultaneous schedule poll and a second UBI writer were refused during a scan.
- With a simulated new boot ID and uptime reset to zero, a sample one second behind the saved success failed. A poll one second before the weekly deadline skipped the read. The exact deadline ran it once. A duplicate poll skipped it. Both slots then exercised the digest failure and hourly retry with the new time sample.
- The guest init SHA-256 was `a6e60883352b780f4cf34837800cbf637f3315138e208e82a642dd2fa11e1dbe`. The two groups `watch,scrub` and the separate `scrub` run each verified 176 relocations. The kernel stayed up during the simulated boot changes.

CI compiles the guest for host checks and runs 12 network fixture tests. It uses `extract-transfer.sh REPOSITORY --head` so a shallow checkout can supply the nine transfer sources. Each Git blob must match the pinned list. Updating those files requires reviewing the corresponding pins. The default extraction uses the transfer sources at `e6771a3` and checks the shared approval parser in both trees, including trial-specific record repair and the inactive slot lease checks. The [OTA lab workflow](ota-rounds.md#automated-coverage) runs the NAND guest for install and recovery tests. The same job runs the weekly reads and clock scenarios in a separate guest boot.

## Time from an encrypted client in the lab

The agent test build can request UTC from an ESPHome API client without configuring voice or playback. The client must complete the Noise handshake and subscribe to state updates. Only the first subscription on a connection exposes its clock to the test. The request runs on a separate thread. A disconnect ends a pending request, and the next connection supplies its own clock.

The ARM64 test executable ran under QEMU user emulation with only loopback available. In three runs, aioesphomeapi 46.30.0 from the Home Assistant 2026.12.2 container answered the request. The test paired UTC with the Linux boot ID and uptime visible to the process, used the same time projection as the UBI scheduler and saved a checkpoint in a private temporary directory. The first poll ran an empty scan and an immediate repeat skipped it. The client checked UTC within one second of the exchange, disconnected cleanly and checked that the temporary key never appeared in the output.

Separate host and ARM64 tests rejected plaintext, a zero epoch, a closed connection and a sample from another boot. A fresh encrypted response after a simulated restart placed the next poll one second before the weekly deadline. The scheduler ran the scan after exactly one more second.

The client library answered automatically. This does not establish that the client clock is trustworthy. That test did not run Home Assistant Core (see [below](#time-through-home-assistant-core)), reboot the kernel, read either FIT or access NAND. The agent depends on the UBI library only for tests. Neither ARM64 release profile includes that library or enables maintenance. Selecting a trusted source across boots and enabling a service remain open.

### Replay on a Linux host

Use the Python environment for the Home Assistant API checks with aioesphomeapi 46.30.0 and the default Cargo target directory. The separate configuration flag enables the external test only.

```sh
set -eu
mkdir -p target
cargo rustc --locked -p opendot-agent --profile test --bin opendot-agent --features announce-https --message-format=json-render-diagnostics -- --cfg opendot_maintenance > target/time-test.json
time_test=$(python -c 'import json, sys; [exe] = [j["executable"] for j in map(json.loads, sys.stdin) if j.get("executable")]; print(exe)' < target/time-test.json)
python -I tools/ha-maintenance-time-check.py "$time_test"
```

For ARM64 add `--target aarch64-unknown-linux-musl` to the Cargo command with the image cross compiler configured and pass `--runner qemu-aarch64` to the Python script.

### Time through Home Assistant Core

`tools/ha-core-maintenance-time-check.sh` runs the same agent test against Home Assistant Core 2026.12.2 instead of a standalone client. Core adds the device through the normal ESPHome config flow: it asks for the encryption key, refuses a wrong key, accepts the right one, loads the entry and answers the agent's time request over its state subscription. The check then unloads the entry. No voice or playback test runs.

The wrapper runs a static x86-64 test executable. The host build above is a dynamically linked ELF by default, so build the static one as the CI step does, with the JSON in a local file, and pass it to the wrapper:

```sh
set -eu
mkdir -p target
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C target-feature=+crt-static"
export CARGO_PROFILE_TEST_DEBUG=0
cargo rustc --locked -p opendot-agent --profile test --bin opendot-agent --features announce-https --target x86_64-unknown-linux-gnu --message-format=json-render-diagnostics -- --cfg opendot_maintenance > target/time-test.json
time_test=$(python3 -I -c 'import json, sys; [exe] = [j["executable"] for j in map(json.loads, sys.stdin) if j.get("executable")]; print(exe)' < target/time-test.json)
sh tools/ha-core-maintenance-time-check.sh "$time_test"
```

The wrapper compiles nothing. The pinned image `ghcr.io/home-assistant/home-assistant:2026.12.2@sha256:03c0f60f78b6957be16883a996aca11ba3b8bb9cdde4110e6f926a85cdcb2c6d` must already be in the local Docker store because the container runs with `--pull never`. `HA_IMAGE` replaces the image, `HA_TIME_CHECK_SECONDS` replaces the 210 s limit on the whole container run and `HA_TIME_CHECK_CLEANUP_SECONDS` replaces the 20 s limit on the image lookup and on the container removal.

The container runs with `--network none`, a read-only root file system, all capabilities dropped, `no-new-privileges`, a private 256 MiB tmpfs on `/tmp` and no devices. The executable and the `tools` directory are mounted read-only. The `docker run` command is started under `nice -n 19` and the Python process inside the container runs under `nice -n 19` through the entrypoint. The shell of the wrapper and the Docker daemon are not niced. The check fails unless the container has no route out and resolves no name. The wrapper needs `timeout`, `nice` and `realpath` from coreutils.

The key and a wrong key are random for each run. Neither may appear in the output of the agent test or in any Home Assistant log record that reaches the root logger during the scenario, including formatted tracebacks. A record that cannot be formatted fails the run instead of passing unseen. A failed run prints the last 40 lines of the agent test, and an unexpected exception is reported by type and message, with both keys replaced by `<KEY>`.

Three limits bound a run. The exchange must finish within 90 s. A hard timer ends the Python process after 150 s, which covers the Core start and stop, after it kills the process group of the agent test. The run of the container is limited to 210 s by default by `timeout -k 10` around `docker run`. When that limit passes, `timeout` itself sends `SIGTERM` and, 10 s later, `SIGKILL` if Docker ignored the first signal, and the wrapper exits with status 124 or 137. Only when the wrapper receives an interrupt, `SIGTERM` or `SIGHUP` while it waits for the run does it send `SIGTERM` to the `timeout` process and wait for it, so `timeout -k 10` escalates to `SIGKILL` there too, and the wrapper exits with status 130 or 143. In both cases the wrapper then reads the container ID from the `--cidfile` and runs `docker rm -f` on it. The image lookup and the removal are each bounded by `HA_TIME_CHECK_CLEANUP_SECONDS`, 20 s by default.

The agent reports whole UTC seconds. The check requires the value to lie between the whole second of the flow's start minus 1 s and the end of the flow plus 1 s. The printed offset is the reported second minus the exact start time. Truncation alone puts a correct value up to 1 s before the start, and the tolerance adds one more second on each side.

The executable came from `1a278a8` as a static x86-64 test build (test profile, no debug information, `announce-https`, `--cfg opendot_maintenance`) with SHA-256 `e49eb4b0e8787df8a59943866cb0903670f9415f6726042fe2ae2d6d78acb24a`. The original candidate of the two scripts passed three consecutive runs of 18 checks. Offsets were between -0.4 s and 0.0 s and each flow took 0.1 s to 0.2 s. The same unchanged test alone, with the same container flags and no client, failed as intended after 15 s with exit 101 and a `Timeout` on the client clock wait. It reported its port and no epoch, so the control fails because the client is missing and not because of its setup.

The earlier reviewed scripts, whose wrapper removed the container by `--name`, ran from an archive of `1a278a8` with only these two files added, against the same executable and image under rootless Docker. Three consecutive runs passed 19 checks, the additional check being that every log record could be inspected. Each run took 10 s to 12 s and the offsets were -0.7 s, -0.7 s and +0.1 s. Separate one-off checks covered a 4 s limit (exit 124, no container left), `SIGTERM` to the wrapper (exit 143, no container left), a hard timer set to 3 s (exit 1, no agent process left) and twelve unit checks of the log watch and the redaction. They are not stored in the repository.

The final wrapper, which removes the container by the ID in `--cidfile`, was verified separately against the same executable and image under rootless Docker. Stub tests ran in a rootless user, mount, PID and network namespace with a private tmpfs for `/tmp` and a fake `docker`. Each of 98 checks passed under `sh` (dash) and under `bash`. They cover a failed container creation (exit 125, nothing removed), a successful and a failing run (exactly the created ID removed), eight invalid cidfile contents (nothing removed), a 2 s limit (exit 124), a 1 s limit with `SIGTERM` ignored (exit 137), `SIGTERM`, `SIGHUP` and `SIGINT` to the wrapper, `SIGTERM` and `SIGINT` to the wrapper while Docker ignores `SIGTERM`, and a `docker rm` that hangs. After each case no scratch directory and no process was left, checked in the namespace's own `/proc`. The previous version, which killed the `timeout` process directly, left the ignoring Docker process running after `SIGTERM` to the wrapper. The stub's image lookup returns at once, so its bound was not exercised.

Against real Core the final wrapper passed all 19 checks in 11 s with an offset of -0.1 s and a flow of 0.1 s. A 4 s limit exited 124 after 4 s with the failure message, and `SIGTERM` to the wrapper during a run exited 143 within a second. After each run the list of containers was the same as before it. While a run was in progress the container reported network `none`, a read-only root file system, `ALL` capabilities dropped, `no-new-privileges`, no devices, no privileged mode and two mounts, the executable and the tools directory.

The `run` block of the CI step was also run unchanged outside GitHub Actions, in a clean copy of the parent commit `07324c6` with only the four files of this change added. It built the static test executable offline (`--locked`, `CARGO_NET_OFFLINE=true`, one job, nice 19, 239 MB of scratch space), ran the wrapper against the pinned image under rootless Docker and printed `PASS: 19 checks` with exit status 0. The offset was -0.4 s and the flow took 0.2 s. The executable was a statically linked x86-64 ELF. The list of containers was the same before and after the run and no scratch directory or process remained. This is a local result. The step has not run on a GitHub Actions runner.

Limits of this check:

- The clock is not authenticated. Core's client answers with the clock of the machine that runs the container, the container shares that clock with the host and the check compares the answer with the same clock. It shows the exchange and the projection. It does not show that the host clock is synchronised or correct, and a wrong host clock passes.
- Only the x86-64 test build runs. The ARM64 build, an Echo, flash, either FIT and every real scan are not involved. The only scan is the empty one inside the agent test. The shipped agent still has no weekly service.
- The log check covers only records that reach the root logger while the scenario runs. It does not rewrite the console output of Core and sees nothing from the shutdown that follows, from output that bypasses `logging`, from a logger that does not propagate to the root logger or from a record that a level filter drops. The keys exist only in a container without network access.
- The isolation check runs inside the container. It requires every route in `/proc/net/route` to have a non-default destination and no gateway, and the lookup of `home-assistant.io` to fail. It reads no IPv6 routes and opens no connection. The other flags are those of the wrapper command and are not tested from inside.
- Removal is best effort and goes through the ID in the `--cidfile`. If Docker is killed after the daemon creates the container and before the client writes the file, or the file holds anything other than a 64-character lowercase hex ID, nothing is removed and the container stays until removed by hand. A removal that fails or exceeds its limit is ignored.

## Encrypted time and FIT verification in one guest

The `clock` group runs an agent worker inside the synthetic NAND guest for each running slot. The worker obtains UTC over its own encrypted subscription and calls `Approvals::poll` in the same process. The guest supplies simulated chosen properties, boot UUID, stage-one identity, the lab public key and the installed list path. The worker receives no expected packages. It matches the running build by full identity and requires exactly one approved candidate for the other slot’s short system ID. Both FITs still have to pass the full digest check. This scan does not hash the inactive system volume.

The worker loses its first connection, reconnects and rejects epoch zero. A missing fallback, two fallback candidates and a changed running FIT digest must each fail before any checkpoint. A valid list permits a scan at uptime 10 seconds. A jump of 100 weeks in the client response one second before the deadline leaves the checkpoint unchanged. At exactly seven elapsed days the second scan succeeds. At the following weekly deadline the parent marks a page of the fallback FIT uncorrectable. A new agent process must report `EBADMSG` and leave an attempt checkpoint. With the fault still present another process polls at 3,599 elapsed seconds with the client clock 100 weeks ahead. It must skip the scan and preserve both inode and bytes. The parent then clears the injected fault. A fourth process must scan successfully at 3,600 seconds and skip the poll one second before the next weekly deadline. Each process establishes a fresh encrypted session. They share the simulated boot ID and the schedule on tmpfs. This checks process restarts within a boot. It does not show durability across power loss.

The parent checks flash mappings and the volume table after each slot. This path requires the agent test build with `opendot_maintenance`. The shipped agent still has no weekly service.

For separate sample and reboot checks the same group runs a separate ARM64 agent test process for each time exchange. Linux exposes only virtual loopback. The guest brings that interface up after checking the synthetic machine and network. A Rust Noise client subscribes to states and answers the agent's request with a simulated UTC value. The guest checks the child result, boot ID, uptime and UTC before passing the sample to `maintenance::poll`. Both the boot IDs and the passage of time are simulated. The Python client check above exercises the same agent executable separately.

At `fea0b04` the UBI scheduler wrote a 72-byte `ODSCRUB2` checkpoint. It adds the current boot ID and uptime to the last attempt or success. The CRC covers the added fields. The generic `poll_saved` API still writes the 44-byte format and refuses to replace a boot-aware checkpoint. At that revision the UBI path upgraded older files only on a due attempt. Older binaries reject the new length.

When the saved boot ID matches, the deadline uses elapsed uptime since the saved event. A fast client clock cannot advance the scan or put the next checkpoint far in the future. A missing or invalid sample, a projected UTC before the saved event, or a decrease in uptime stops the poll. The hourly retry uses the same rule. At that revision a skipped poll left the file untouched, so the scheduler relied on UTC until it saved an attempt on the new boot. A plausible wrong first sample, a forward jump across boots and drift of the boot clock still require a trusted time policy.

Three runs passed, including one after `scrub` in the same VM. Each ran with A selected and then with B selected following a confirmed trial. Four due polls verified both full FIT hashes. The guest rejected two missing answers after disconnect, two zero epochs and one stale boot sample. On each slot a jump of 100 weeks after one second did not trigger a scan. The same fast sample was still early one second before the deadline. The exact deadline ran once and a correct subsequent sample was accepted. The clean reads left the simulated flash unchanged. With the previous scheduler at `35ab740` the guest detected an unexpected FIT open and failed.

The host and emulated ARM64 each passed 28 scheduler and library tests, including migration on a failed scan, damage to the extended record and retry timing. The guest init SHA-256 was `3c56d93c495f38f3bd67faaf5d8e174dae00b6ec76362b97cc3fa6c5d28fe2c5`. The stripped agent test SHA-256 was `689ecc32a1bbab4357f6f30403fb86263d5ee77c6a96bd4a60ae4d55ea937060`.

### First eligible poll after a boot change

At `fea0b04` the first early poll discarded its UTC sample. A second client could advance the deadline before the first scan on that boot. In the ARM64 guest the previous implementation opened both FITs at uptime 9 s instead of 10 s in `clock` and at 31.5 s instead of 32 s in `scrub`.

The first eligible early poll with existing history now saves a time reference under the schedule lock and UBI reservation. It checks the boot records, running identity, fallback policy and offered pair before saving. It leaves the last success and attempt intact and opens neither FIT. Subsequent early polls in that boot do not rewrite the file. The same rule applies while waiting to retry a failed operation. If the first poll is already due, the saved attempt itself supplies the reference.

The scheduler reads the 44-byte and 72-byte formats. For a nonzero interval between the previous event and the new reference it writes an 80-byte `ODSCRUB3` file. The extra eight bytes hold that interval in nanoseconds under the same CRC. A zero interval uses the 72-byte format. The next actual attempt and success also use 72 bytes. Older readers reject the extended file. The first early poll after a boot change may therefore add one synced file replacement even when no FIT is read.

The original deadline stays fixed. The scheduler adds the saved interval and subsequent uptime to the previous event. A later boot cannot supply UTC earlier than the saved reference. A plausible wrong first sample on a new boot can still move a deadline. The bench [starts without an RTC or an NTP client](announcements.md). No independent time authority or physical reboot was tested here.

Both groups passed separately and together in QEMU. The new Noise client jumped ahead by 100 weeks at 9 s. The guest verified that neither FIT opened and that the checkpoint retained its inode and bytes. The scan ran at 10 s. The storage test also checked the instant one nanosecond before the deadline, rejected an early trial and verified 176 block relocations. Host and ARM64 user emulation each passed 30 library and schedule tests. The guest init SHA-256 was `b21a7a40c0f699973ffad420b0687ae9656bc245ea4a24f6bf6ed20cc44b1023` and the agent test SHA-256 was `8af77e4f323f982b4a095df6c94584e51810dd989a5af45d782b2e7dbd00981e`.

For replay prepare the pair inputs as below. Configure the AArch64 musl C compiler, archiver and sysroot for ring as in the HTTPS image build. For the isolated test executable the Ubuntu CI job uses aarch64-linux-gnu-gcc and aarch64-linux-gnu-ar for ring with the Rust musl target and linker. The clock build includes the pair guest build. The default groups remain unchanged.

```sh
set -eu
sh bootctl-ubi/lab/build-clock-guest.sh
LAB_LOG=clock.log sh bootctl-ubi/lab/run-net.sh clock
LAB_LOG=clock-scrub.log sh bootctl-ubi/lab/run-net.sh clock,scrub
```

## Replay

Use the [pair guest preparation](ota-rounds.md#replay) through the guest build. The group is opt-in. Use fresh log names.

```sh
set -eu
cargo test --locked --manifest-path bootctl-ubi/Cargo.toml --lib --test scrub
LAB_LOG=scrub.log sh bootctl-ubi/lab/run-net.sh scrub
LAB_LOG=combined.log sh bootctl-ubi/lab/run-net.sh watch,scrub
```

| Input | SHA-256 |
| --- | --- |
| Kernel | `f5cb247b4567c39032437f400c763862bcc0c8e5f8269dfc0c38be8bae1bad96` |
| Guest init | `38e2e710a7454d3a35118dc66c6b0b9e7b28ec08ddf886fd238feefe05d70e77` |
| C boot selector oracle | `406d70f54c3e07335ba0bc204e30f052989c42cfc05ee78ae30de873be0fca47` |
| Supervisor | `793bb785b306de0587e8d7706891e3764fc4fc4d72567681cd5a918cbadf52bd` |
