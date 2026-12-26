# Original echo1 boot plan

Historical summary, 2026-12-18. The initial study assumed that USB was wired. It is unavailable on echo1. The plan was withdrawn and its three risk reviews do not authorize any device operation.

## Inventory recorded from TECHO5

The original study compared the running system with the installation records, echo64, TECHO5 Dot at `2b050a1` and firebreak. These are observations from that study, not a current inventory.

- Fire OS 8349 occupied A. TECHO5 1.0.107 occupied B, including the ramdisk in `boot_b` where TWRP once lived. Its store was on `userdata`.
- The A loader selected B by default. Holding Vol+ at power-on selected A for that start. A damaged shared loader can prevent both systems from starting.
- UBI reported 17 dynamic volumes and no unallocated physical eraseblocks. Each logical eraseblock held 258,048 bytes. The 53 in `boot_a` held 13,676,544 bytes and the 508 in `system_a` held 131,088,384 bytes.
- The observed amplifier and microphone ADC were MAX98396 and TLV320ADC5140. Results from other board revisions need separate confirmation.

## Why the plan stopped

The proposed rehearsal and recovery depended on access to the board over USB. Neither a backup nor a successful readback supplies a way to restore a loader that can no longer start TECHO5. Losing Fire OS also removes the original TECHO5 reinstall path. The earlier proposals to replace the loader, change the default or use B for updates are excluded from the [no-USB study](../echo1-no-usb.md).
