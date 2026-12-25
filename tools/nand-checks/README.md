# NAND checks

Tools for the checks of guarded NAND writes and for comparing two USB dumps. When and how they run on an Echo is described in [usb-session-procedures.md](../../docs/usb-session-procedures.md#checks-0-to-6).

| File | What it is |
| --- | --- |
| `nand-check.c` | Static ARM64 program for the installed, guarded system: `list`, `move`, `stay`, `refused`, `cut-cache`, `cut-move`. Every command except `list` needs the write guard. |
| `build.sh` | Builds `nand-check` twice in the tools image, checks that both are the same static ARM64 file and prints its SHA-256. |
| `nand-dump-compare.py` | Host tool for `dump` folders of `tools/usb-flasher/transfer.py`: `fingerprint`, `volumes`, `compare`. Needs only Python 3.9. |
| `test_nand_dump_compare.py` | Unit tests of `nand-dump-compare.py` on synthetic dumps. |
| `lab/guest.c` | Init of the lab guest: runs the steps of one boot, sends signals and arms faults of the synthetic NAND. |
| `lab/lab.py` | Runs `nand-check` in QEMU on the guarded and unguarded lab kernels and checks the flash afterwards. |

## Build and test

```sh
docker build -t opendot-usb-flasher-tools tools/usb-flasher
tools/nand-checks/build.sh out/nand-checks
python3 -I tools/nand-checks/test_nand_dump_compare.py
docker run --rm --network=none -v "$PWD:/repo:ro" -w /repo opendot-usb-flasher-tools shellcheck -S warning tools/nand-checks/build.sh
```

## Lab

The lab needs the two kernels of `tools/ubi-guard-qemu/build-kernel.sh` (`guarded` and `unguarded`, `GUARD_OUT` as usual) and the tools image.

```sh
python3 -I tools/nand-checks/lab/lab.py
```

| Variable | Default |
| --- | --- |
| `NAND_LAB_OUT` | `out/nand-lab` |
| `NAND_LAB_IMAGE` | `opendot-usb-flasher-tools:latest` |
| `NAND_LAB_GUARDED` | `out/ubi-guard/kernel-guarded/out/arch/arm64/boot/Image` |
| `NAND_LAB_UNGUARDED` | `out/ubi-guard/kernel-unguarded/out/arch/arm64/boot/Image` |

`--only GROUP` (repeatable) runs a part: `healthy`, `refusals`, `guards`, `signals`, `unguarded`, `cut-cache`, `cut-move`. `--lock FILE` holds that file lock while QEMU runs and releases it for the host checks. One QEMU runs at a time. The serial log of every boot and the output of every comparison are in `NAND_LAB_OUT/run/logs`.

| Group | What it shows |
| --- | --- |
| `healthy` | Every command passes with slot a and with slot b running; `stay` writes nothing. |
| `refusals` | Wrong arguments, a missing or different guard, a different UBI layout, a busy volume, a running installer and bad record copies are refused. |
| `guards` | A trial boot and a boot without a slot. |
| `signals` | SIGINT, SIGHUP and SIGTERM; a move that does not happen; contents that differ after a move. |
| `unguarded` | Without the guard every command except `list` refuses before any write; with a faked guard `stay` and `refused` report the failure, and `userdata` that changes meanwhile is not a pass. |
| `cut-cache`, `cut-move` | The power is cut at chosen writes of the EC header, VID header, data and erase; after a new attach the record copies, the running system volume and the pinned blocks are unchanged. |
