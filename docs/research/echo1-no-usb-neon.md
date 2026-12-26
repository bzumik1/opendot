# No-USB study findings from Neon

Summary of the offline study of 2026-12-18. No image was tried on echo1. The study reviewed the 8349 loader, TECHO5 1.0.107, echo64 and an early revision of OpenDot PR #4.

## Size and loader behavior

The study reported a read of 12,697,600 bytes (`0xc1c000`) for the whole boot image, less than the 13,676,544-byte capacity of `boot_a`. Count all FIT metadata, signatures and padding. Moving stage 1 into the kernel simplifies packaging. A size check gives no evidence that the loader will accept an image.

Neon expected an ordinary boot command error to request a reset. A hang could prevent that reset. The study proposed an alternative image format and considered an attended trial. It did not demonstrate acceptance, a reset or a return to TECHO5 on hardware.

## Recovery requirements

- Keep the shared loader and default B selection unchanged. No safe remote one-shot selection of A was established.
- Protect TECHO5 storage and check read-only UBI behavior. An interrupted update can leave A unusable. The two A volumes cannot be updated atomically together.
- Bound startup, reset on early failures and monitor network and SSH health. A running service alone cannot prove remote access.
- Verify the factory Wi-Fi identity, association before DHCP, SSH host identity and key-only access. Check the actual board revision and audio components separately.

See [the combined study](../echo1-no-usb.md) for what changed in Buildroot and what remains unproven.
