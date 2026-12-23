# Security

OpenDot runs a microphone in a home. This page says how to report a problem, what the design promises, and what does not hold yet.

## Reporting a problem

Please do not put details in a public issue. Open the repository's **Security** tab and choose **Report a vulnerability**. If that button is missing, open an issue that says only that you have a security report and want a private channel.

Say which commit and which file it concerns, how to reproduce it, and what an attacker gains. Leave out keys, addresses, serial numbers, recordings and dumps, also your own. This is a small project without a fixed response time or a reward. Please wait for a fix or an answer before you publish.

There is no release, so only the newest state of `main` gets fixes. Send problems in U-Boot, Linux, Buildroot, echo64, ESPHome or Home Assistant to those projects, and tell us when OpenDot is affected. Reading this repository and testing it on your own computer is welcome. Do not install it on an Echo for that: there is no supported installation and no USB recovery ([recovery limits](docs/recovery-limits.md)).

A report matters most when it shows one of these:

- audio that leaves the device, or reaches the wake word, while it is muted or in an unknown state
- a boot or system image that starts without the approval it should need
- a write to the running slot, the boot loader or another protected volume
- access to the agent, the update controller or SSH without the right key
- a key or personal detail in the repository, a build output or a CI log

## What the design promises

| Area | Rule |
|---|---|
| Boot | The production U-Boot starts only an image whose configuration has a valid RSA-4096 signature ([signatures](docs/fit-signatures.md)). Stage 1 inside that image starts only the system file system with the expected SHA-256 ([system binding](docs/buildroot.md#system-binding)) |
| Flash | The default image has no update program. Its UBI device is writable, and a [guard in the kernel](docs/buildroot.md#writes-to-nand) lets even root change only the inactive slot and the slot record, never the running slot, the boot loader, Amazon's volumes or raw partitions. Two build options widen it and are off by default: `userdata` for settings, and the U-Boot volumes for [U-Boot updates](docs/uboot-wifi-ota.md) |
| Updates | A device accepts only builds on a list signed by the approver key. A new system gets one trial start and is kept only after a signed confirmation, otherwise the old one returns ([slot record](docs/bootctl.md)) |
| Mute | The microphones count as muted until evidence says otherwise. Every doubt closes the gate and discards queued audio. The gate runs before the wake word and the network ([microphones](docs/mic.md)) |
| Network | The agent listens on loopback without a key and on the LAN only with Noise encryption and a key of its own ([Home Assistant](docs/home-assistant.md)). SSH takes keys, not passwords |
| Keys | Signing, approving, confirming, observing and SSH use separate keys. No private key belongs in the repository, in CI or in a build output ([key policy](docs/fit-key-lifecycle.md)) |
| Privacy | OpenDot contacts no cloud service. Speech goes only to the Home Assistant that holds the device's key; what that does with it is its owner's choice |

## What does not hold yet

Do not rely on OpenDot for security today.

- **No Echo runs the signed chain.** No production key exists as far as the records show. The development U-Boot has no key and starts any image with correct hashes.
- **Mute has no complete evidence on hardware.** Silence while muted was seen in one short capture. The delay between the button and the cut is unknown, so the agent refuses to use the real microphone.
- **Physical access wins.** The development image gives root on its USB console without a password. An attacker with the flash or the test pads is out of scope.
- **`userdata` is not signed.** Whoever can write it can add an SSH key, change the Wi-Fi settings and replace the pinned approver key.
- **An old signed image stays valid.** There is no list of revoked keys and no lowest accepted version, so a signed image with a known fault can come back if somebody can write it.
- **Amazon's first boot stage and firmware are closed.** OpenDot starts after them and cannot check them.
- **There is no USB recovery** for the development unit ([recovery limits](docs/recovery-limits.md)).

## Rules for the repository

Keys, tokens, dumps, backups, Amazon's software, MAC addresses, serial numbers and LAN addresses never go into Git. [tools/check-repo.py](docs/repo-checks.md) looks for them on every pull request. It is a help and not a proof. If you find something it missed, report it as above, because removing it from the newest commit does not remove it from the history.
