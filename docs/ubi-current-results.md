# Current updater lab, 19 December 2026

The target code is the integrated source at `09126f02fbff231dc7cb77d13148fa48bead8208`. All storage changes occur inside QEMU on synthetic NAND. Physical cuts, Echo deployments and production approvals in this run were all zero.

## Boot records

The record guest combines the integrated bootctl and C boot selector with the lab at `632db5c`. The test support delta in bootctl/tests/common adds the shared step list and accepts a precompiled C oracle via OPENDOT_ORACLE. Neither the bootctl implementation nor the bootloader source changed in that combination.

The kernel was the original network-free Linux 6.12.120 lab Image, SHA-256 `8655eee283f82825bad4488723aa6038b02e7a229447985ea1239606284fdc80`. The guest init hash was `83ef7a37d063c63c801afc4c89c10aa6f7b1d8ba6e6becc2d6b8c31d613ea26a` and the C oracle hash was `406d70f54c3e07335ba0bc204e30f052989c42cfc05ee78ae30de873be0fca47`.

All 15 groups and the reset pass completed. The cuts group exercised 900 simulated cuts, the unreadable group 60 interruptions during repair and the updates group 592 runs with 412 cuts. The rollback group covered six cases. The reset pass completed 180 guest resets. These counters describe separate test groups and do not establish physical reliability.

## System and FIT transfers

The older lab was pinned to `0de2f36`. Replacing the five inputs with the current files failed to compile because conditions, faults and supervision were missing. The guest at `c6610c3` pins eight files. On the original network-free kernel the first supervised trial failed with `Refused-Supervisor-NotAlive--`. The original guest also rejected a kernel exposing a loopback device, as expected.

The test used freshly signed Cannoli FITs, with both sets of 15 configurations verified under the same disposable RSA test key inside a private tmpfs. The guest's package list and simulated approvals are test fixtures. They do not prove that the installed bootloader enforces a production public key.

| Build | FIT SHA-256 | SquashFS SHA-256 |
| --- | --- | --- |
| 9ff6976 | `c251c67c934820450cb10049525071b8b224eee0671a41efda284f1f1de75835` | `aa33de6863ad660306a7b8ed2d0525b8276dbdaf9da24e0e0f0dc9f81052fa91` |
| 04a71a7 | `b25a99099a4eab7a229f086848eaad48576281baec4242fce513444550a94dfe` | `59335bc4b7739413a5f61d0cecb6c01ee82184cd18992878255264d2570efa9b` |

## Supervised trial profile

The pair guest was rebuilt with the loopback check from `3645343` and the shared bootctl test helpers restored at `a33b687`. The updated oracle helper honors OPENDOT_ORACLE again. Tests run with the compiled C oracle inside the guest. The standard record kernel remains separate. The pair profile resolved with NET, INET and UNIX enabled, no NIC drivers or modules and no IPv6. The container used no networking and QEMU used no NIC. The guest required exactly the virtual loopback device. Twelve network fixture tests passed along with the kernel config test.

The Linux 6.12.120 configuration hash was `a731e26b0c2cc9bf1a0509cfe140fb2856bbc921c8de35e9943d0f55cb6d5edb`. The kernel Image hash was `f5cb247b4567c39032437f400c763862bcc0c8e5f8269dfc0c38be8bae1bad96`. The resolved configuration and kernel were built from the two fragments and a private copy of the original lab tree using the pinned kernel container. The initial paired guest init hash was `00f562725e5e16253f2fca07d177379f497fbb57a10d5c9df0def8773bfb089f`. The supervisor hash was `793bb785b306de0587e8d7706891e3764fc4fc4d72567681cd5a918cbadf52bd`.

The watch group passed with four installs. The file comparison matched 30 cases with three refusals before any change. Bounds covered 44 pairs. Error injection saw 14 errors absorbed by UBI and 14 reported. All 14 process kills left the target unmarked. Twelve transfers alternated the signed images into both slot directions with four confirmed trial starts. The harness emulates the board and controls the supervisor's clock, interface responses and watchdog calls. The real system images were transferred as data. They were not booted on a physical board.

The first run of points failed after those transfers. The cuts and reset groups failed at the same old assertion. The lab expected the install to fail until an explicit repair. The current updater calls settle and repair inside Device::booted before returning from power_on.

The host bootctl suite passed 150 tests with umask 022. A first run with 077 failed the mode check because the report file was created with mode 0400 instead of 0444. Stage 1 starts the supervisor before changing the mask to 077 for the credential import. This exercise did not verify the actual mode on an Echo.

## Replay with the recovery assertions at 2be3e80

The replacement check attempts trial authorization for both builds and begin_update before power_on. With divergent or unreadable records it requires refusal and a read-only operation log. The first boot must leave both copies equal to the newest valid record, without moving the layout, FIT or system. The second boot must preserve that result. An unmarked slot must remain unavailable until the installation succeeds.

All nine groups passed in four separate invocations of run-net.sh. All used init SHA-256 `4f760b77ad492ed3459da174d4bb60a815f3955f1826bc6ce76e865b0ec4ad3d`. The two auxiliary executables retained the hashes above. The tested guest, shared bootctl fixtures and updater sources were checked against 89 Git blobs at `2be3e80`.

| Selection | Result |
| --- | --- |
| watch,compare,bounds,errors,kill,real | Same group counts as above, including 12 alternating transfers and 4 trial confirmations |
| cuts | 1130 simulated interruptions, 65 repairs, 4 cases with one unreadable copy |
| points | 56 interruptions of the full-size pairs, 4 repairs |
| reset | 284 guest resets with small fixtures and 12 with full-size images, 18 repairs and 4 cases with one unreadable copy |

These runs used a synthetic flash model, including its simulated torn writes. Counts of specific repair paths may differ between runs. Neither this lab nor a confirmed simulated trial replaces the physical cold boots, power cuts, watchdog fallback and Home Assistant update cycles required by [issue 21](https://github.com/bzumik1/opendot/issues/21).

## Default and HTTPS images after the playback shutdown change

The [current output health build](player-loop.md#output-failure-and-shutdown) at `5ae3b9e` produced two system images. The default profile and HTTPS profile are labelled old and new only for the test. They share the same source revision. To test switching profiles under one key, the packaging step signed both FITs again with one fresh disposable key in tmpfs. The packaging tools verified all 15 configurations of each. The hashes below identify this second signing run.

| Profile | System bytes | System SHA-256 | FIT SHA-256 |
| --- | ---: | --- | --- |
| Default | 6647808 | `c35b1f2d44644b46ef7ba7049aacbed39c97605294005a07d39e6a616d8affd1` | `fe37060c5b190f7287a17a9c4d138b5f9fe50e08f8120a757bbb22bcb1d7b3ee` |
| HTTPS | 7131136 | `0b02bb2ca97681f0e0a765191c30b4a44fd1536f75cc0c5ee5c6d24ac5be5e6a` | `51b9f98e92b1f707b1522b4bfbd57ae5c423517b646be980d105b785c9216f76` |

The previous supervised guest and C oracle were reused. The guest init hash matched the replay at `2be3e80`. The update and boot control sources were unchanged. In QEMU with only loopback, the real group transferred three successive pairs for each target slot and each starting profile, 12 installs in total. All four simulated trials accepted a test confirmation and retained the selected build on a subsequent simulated boot.

The points group tested 56 interruptions and observed four record repairs. All 16 cases with a torn system and all 18 cases with a torn FIT left the target unmarked. It includes a smaller filler package to force changes to the target volumes. The checks reject any marked slot with a torn or mixed pair, a wrong build ID, changed unrelated volumes or different layout copies. The C selector must agree with the record decision. These tests exercise the updater against synthetic NAND. They do not execute either board kernel, verify a physical watchdog reset or demonstrate production bootloader key enforcement.
