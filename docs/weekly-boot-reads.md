# Weekly reads of the two boot volumes

The ARM64 lab at `fcbce3c` exercises both FIT volumes on Linux UBI. The shipped read-only image cannot relocate weak blocks. No service is enabled on an Echo. This leaves the weekly maintenance requirement in [issue 21](https://github.com/bzumik1/opendot/issues/21) open.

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

The caller provides a private, stable directory and time on a common scale across restarts. Each checkpoint is 44 bytes with a version, timestamps and CRC-32. The scheduler writes a temporary file, syncs it, replaces the previous file and syncs the directory. It saves the attempt before opening FITs. An interrupted or failed pass leaves an hour before retry. A successful pass leaves seven days. A failed final directory sync can return an error after the new file is visible. Invalid state or time earlier than the last saved event stops the scan. A missing file starts a new schedule.

The schedule does not authenticate approvals. The caller must enforce trust and exclude directory replacement. The checksum detects accidental damage. Production still needs reliable time, a persistent state location, service coordination, reporting and approval of writable storage. The guest uses tmpfs. The tests demonstrate recovery from process death within one boot, without establishing persistence across power loss.

### Additional checks

Three ARM64 guest runs used the original kernel and payloads and guest init SHA-256 `82f8a03149c4298724b46a93c5ea8c75cbfe5c102548f93108954dff3c73fdc1`. Each ran both slot selections and retained all 176 relocation checks. One also ran `watch` before `scrub`.

- With each slot active, the updater blocked a scan and the scan blocked a competing cache writer. A trial identity, stale sequence and mismatched inactive build ID all refused before opening either FIT or writing a checkpoint.
- A separate guest process read the first 4096 bytes of the active FIT and died by SIGKILL while holding the reservation. The parent recovered the reservation and observed the saved attempt. It skipped the scan at 3599 seconds and completed it at 3600 seconds.
- A changed expected digest for the inactive FIT failed even though both lengths and system IDs were correct. The hourly retry then succeeded with the correct digest.
- The library and schedule suites passed 19 tests on x86-64 and 19 under ARM64 user emulation. The latter uses `OPENDOT_SCRUB_TEST_RUNNER=qemu-aarch64` to launch the child on hosts without transparent binary format support. The pair guest also passed twelve host network fixture tests. Clippy passed with warnings denied for the library, schedule tests and ARM64 pair guest.

The replay below uses the version in the checkout. The original guest init hash at the end of this page belongs to `fcbce3c`.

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
