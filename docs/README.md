# Documentation index

Every document under `docs/`, grouped by topic. A note in brackets gives a document's status where it is a design, a study or history.

## Boot and install

- [Boot chain](boot-chain.md): the cannoli boot chain, why the vendor U-Boot stays, how TECHO5 catches failures, and OpenDot's own U-Boot as a second stage (decisions and design of 2026-12-18).
- [echo1 install without USB](echo1-no-usb.md): getting OpenDot into slot A of a closed echo1 with TECHO5 as the way back; what both studies agree on, where they differ, what PR #4 needs (study of 2026-12-18, nothing written).

## Studies

- [echo1 install without USB, Astra](research/echo1-no-usb-astra.md): offline study, recommends proving the loader path on a second unit first (2026-12-18).
- [echo1 install without USB, Neon](research/echo1-no-usb-neon.md): study with a boot image the unchanged loader may accept, a loader read limit and a step-by-step plan (2026-12-18, not run on hardware).
- [echo1 boot plan](research/echo1-boot-plan.md): echo1's state read over SSH and a USB-based plan with three `risk-reviewer` rounds (historical: echo1 has no USB).
