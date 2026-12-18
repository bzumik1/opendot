# Upstream register

Every change OpenDot carries against an upstream project, every piece of code taken from one, and every upstream bug found without a patch. A PR that adds, changes or drops one of these updates this file.

| Upstream | What we take or change | Licence | Where | Sent upstream |
|---|---|---|---|---|
| [WallView](https://github.com/bzumik1/wallview) | Agent rules (`CLAUDE.md`, `AGENTS.md`, `.claude/`), `tools/echo-lock.sh` and `tools/coord-digest.sh` adapted from `tools/panel-lock.sh` and `tools/issue7-digest.sh` | MIT | repository root, `tools/` | not needed |
| [echo64](https://github.com/b0bs0n/echo64) at `c5a3c40e50f50790cf8690796d0ffc564b021ea9` | Linux 6.12.120 MT8519 drop-in drivers and patches `0001`–`0021` (`patches/mt8519-612/`, unchanged), device tree (`mt8519.dtsi`, `mt8519-amazon-common.dtsi`, `mt8519-amazon-cannoli.dts`, unchanged), kernel config `mt8519-612-base.config` (unchanged), stage-1 initramfs `stage1-init.sh` and `reboot-bootloader-arm64.S` (unchanged), with its `LICENSE`, `NOTICE` and `LICENSES/MIT` | GPL-2.0-only; some files GPL-2.0, GPL-2.0-or-later, GPL-2.0 OR MIT or ISC per their SPDX headers | `buildroot/board/cannoli/echo64/` | not needed |
