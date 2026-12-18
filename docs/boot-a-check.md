# Offline check of the OpenDot boot FIT

Run from the repository root with Python 3 and `pylibfdt` (tested with 1.7.2.post2). With [uv](https://docs.astral.sh/uv/), for example, use

```sh
fit=out/build/images/cannoli-612-boot-a.itb
uv run --no-project --with pylibfdt==1.7.2.post2 python tools/check_boot_a.py "$fit"
uv run --no-project --with pylibfdt==1.7.2.post2 python -B tools/test_check_boot_a.py "$fit"
```

The checker reads a **plain unsigned OpenDot FIT** from [Buildroot](buildroot.md). It checks the complete file length, inline data and SHA-256 hash for each image, the default configuration, and the names and references of all 15 configurations. It expects one kernel and one DTB with an optional separate ramdisk. Pass `--image PATH` and `--dtb PATH` to compare either payload byte for byte with a build output. The tests take the original three-image artifact and modify copies in memory.

These checks detect packaging errors. They cannot authenticate the file, establish the presence of a built-in initramfs, compare signed streams, or establish that a vendor loader will boot it. A pass gives no clearance to write an Echo. The checker rejects other layouts, including stock firmware. It needs no device backup.

## Offline evidence for the limit and reset path

On 2026-12-18 the local stock boot backup matched TECHO5 Dot's [8349 reference digest](https://github.com/HuskerMinion/techo5-dot/blob/2b050a1/tools/linux/build-cannoli-image.py#L45-L51) over the FIT rounded up to 4096 bytes. All seven stock image hashes checked out separately. The following observations are from the backed-up 8349 U-Boot 2019.04 build `g71f44a240c`. They concern the normal A boot path. The current live loader and its environment were not read.

- In the loader payload at `0x44e25ff0–0x44e26004`, the value assigned to `bootimage_size` is `0xc1c000`. The helper at `0x44e24888` formats it with `%lx`. The compiled `boot_rd_img` passes that variable to `ubi read`. This limits a whole FIT to **12,697,600 bytes**, even though 53 logical eraseblocks of 258,048 bytes hold 13,676,544 bytes.
- The compiled `bootcmd` runs `mtk_boot`. Its command list ends in `bootm` followed unconditionally by `reset`. The parser at `0x44e2a934–0x44e2a9c4` splits on unquoted semicolons, remembers command failure and continues to the next command unless interrupted. Compare [upstream U-Boot 2019.04](https://github.com/u-boot/u-boot/blob/v2019.04/common/cli_simple.c#L201-L265).
- **If `bootm` returns an ordinary error, the script requests a reset.** A hang or fault may never return. This does not prove a successful reset, a working watchdog, or selection of TECHO5 after a reset or power cycle.

The [PR #4](https://github.com/bzumik1/opendot/pull/4) CI artifact at `b6b1f89` measured 11,296,968 bytes, leaving 1,400,632 bytes. It has a separate ramdisk. Measure each new artifact in full, including its metadata and padding.
