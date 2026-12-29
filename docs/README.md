# OpenDot documentation

## Hardware

- [Hardware reference](hardware.md) lists every known part, address and pin of `cannoli`, and how each fact is known.

## Boot and recovery

- [Boot chain](boot-chain.md) explains the shared loader and the proposed second stage on echo1.
- [echo1 without USB](echo1-no-usb.md) covers the recovery assumptions and unresolved gates for a slot A trial.
- [Mainline U-Boot](mainline-uboot.md) tracks the separate USB test unit, measured results and dual-slot design.
- [Watchdog during a restart](watchdog-restart.md) describes the QEMU lab for the watchdog registers and the slot request while Linux shuts down.

## Building

- [Buildroot](buildroot.md) describes the current Linux artifacts and checks.
- [Upstream](upstream.md) records sources, licences and patches.

## Historical studies from 2026-12-18

- [Astra study](research/echo1-no-usb-astra.md) reviews an early revision of PR #4 and proposes recovery tests.
- [Neon findings](research/echo1-no-usb-neon.md) summarize the vendor read limit and trial requirements.
- [Original boot plan](research/echo1-boot-plan.md) records the storage observations and why the USB plan was withdrawn.

## Future hardware research

- [Echo Dot Max](research/echo-dot-max/README.md) records the hardware, test pads and USB tests of `macaroon`. OpenDot does not run on it.
