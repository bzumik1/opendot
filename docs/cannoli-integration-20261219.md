# Cannoli integration checks, 19 December 2026

Source `04a71a7b073c949212fd6da7327a5f160356a569` combines the voice agent, OTA and Wi-Fi heartbeat. The image was built offline with Buildroot 2026.02.3, a clean Linux 6.12.120 and stage 1 rebuild, and a reused Buildroot output tree. No image was installed.

## Boot and service

The Image matched the new SquashFS and rejected the previous system. The watchdog open timeout is 120 seconds. GPIO mute diagnostics are disabled. The 15 FIT configurations passed signing and verification in a disposable tmpfs with a temporary RSA test key. This does not establish a production root of trust or prove rollback on hardware.

| Artifact | SHA-256 |
| --- | --- |
| Image | `1d6babb49f4c50a5fa78b79dd5502690e782d352ff522617ff40da34e452da50` |
| Read-only DTB | `5a002bbf92e34a160133742876f8a14d1cfd68d793c63ad0e77f6d76b914a3d1` |
| SquashFS, 6647808 bytes | `59335bc4b7739413a5f61d0cecb6c01ee82184cd18992878255264d2570efa9b` |
| Agent | `37f2a8b08f1b2cf0acd4be837ab2e0bb264eec06cf40324163b7abf5f02e1150` |
| Wi-Fi recovery | `4390aca23706069723e2b6a6de814ec7a6691d7a77b7c7337e173d899f615e46` |

An independent ARM64 build matched the extracted agent. Its status command ran under QEMU. The three startup scripts, supervisor and recovery script matched the sources. The image contained no per-device API key, SSH authorized keys, Dropbear Ed25519 host key, local marker or Wi-Fi profile at the configured paths. The separate /etc/wpa_supplicant.conf matches the Buildroot template with ctrl_interface enabled.

The stage 1 tests at `8f6fa16` passed 196 checks using simulated mounts. Removing the API key import caused four expected failures. A read-only /run prevented the init test from creating its lock in the first container. With a private writable /run, 51 init checks and 53 service checks passed.

All 586 workspace tests passed with all features and ignored tests included. Clippy passed with warnings denied.

## Voice

The default service offers encrypted ESPHome with mDNS when provisioned, or loopback only without a key. It does not start voice capture. [The USB bench run](https://github.com/bzumik1/opendot/issues/1#issuecomment-7864773563) used a separate synthetic agent. The stock and patched HA sensor scenarios each passed 375 checks with generated audio. Both logged four exceptions during deliberate disconnects. Other speech engine timings can still permit a clipped command.

The [hardware inventory](https://github.com/bzumik1/opendot/issues/1#issuecomment-7864813638) and the [TECHO5 route comparison](mic.md) give candidate settings. Echo64 provides the eight switches for ADC slots, playback references and output. Verify the actual channels, gain, mute polarity and cut latency before enabling capture. Keep amplifier Safe Mode in place. No physical button tests with USB wires attached.

## Separate Wi-Fi console branch

At `3f4f38f` the bench console refreshes SSH evidence before each removal. Two regressions failed on the previous version. Seven scenarios passed on each of dash and BusyBox ash, plus 11 macOS pseudo-terminal tests. This branch is separate from the image. No access point or device was interrupted.
