# Updating the bench Echo without USB

Status: 22 December 2026, 00:35 CET. This is a desk review of source code, build configuration and existing records. No Echo was contacted for it. It covers the former USB bench unit, which runs kernel and device tree from `a9b18fe` (PR #22 image) and OpenDot U-Boot `v2026.10` from `096deb0`. The comparison target is `d6509d4` plus four parallel branches. Section 2.2 and section 3.6 (Option B) were brought in line with the committed state of those branches later the same night. The tools for the USB session are in [usb-flasher-kit.md](usb-flasher-kit.md). On 22 December the gate before the case is closed was tightened after an internal audit: section 3.6, "Before closing the case".

## Result

| Question | Answer |
|---|---|
| Persistent NAND update of the installed build over Wi-Fi | **NO-GO.** Every documented flash-write and kernel-replacement interface is closed, and the parts that close them are in the same image that would have to be replaced |
| Running new userspace from RAM over SSH | **GO** for the agent with uptime and sensors, which has been done before on this unit. **Not yet** for voice: the software refuses the microphone until the mute evidence exists |
| Playing sound on the Echo's own speaker with the installed kernel | **NO-GO.** The installed kernel has none of the amplifier caps and guards |
| What ends the need for USB | One USB session that writes a kernel with the slot-write guard, its matching root file system, a U-Boot that passes `opendot,fit-sha256`, and all per-device files. After it, kernel and system updates go over Wi-Fi, **but on a unit without USB only once steps 0 to 7 of "Writes to NAND" have passed** (section 3.6, "Before closing the case"). U-Boot and per-device files still would not (section 3.6) |

NO-GO means that there is no documented, supported way. Only standard U-Boot and Linux interfaces were reviewed. `/dev/mem` exists in the installed kernel (`CONFIG_DEVMEM=y` with `CONFIG_STRICT_DEVMEM=y`). It is not a flash update interface, and driving the controller behind the running driver would bypass ECC, bad-block and UBI handling and the deliberate read-only protection. It was not evaluated and is not proposed.

## 1. Update paths of the installed firmware

### 1.1 What is installed

| Part | Content | Record |
|---|---|---|
| `uboot_a`, `uboot_b` | U-Boot `v2026.10`, SHA-256 `0386851f…` | [mainline-uboot.md](mainline-uboot.md) line 964, [recovery-limits.md](recovery-limits.md) |
| `boot_a`, `boot_b` | the same FIT, 5,697,536 bytes, SHA-256 `0279cfc3…` | [mainline-uboot.md](mainline-uboot.md) line 1100 |
| `system_a` / `system_b` | root file systems of PR #14 / PR #20 | [recovery-limits.md](recovery-limits.md) |
| `cache` | slot A committed, sequence 7, both slots bootable, `max_fail=3` | [recovery-limits.md](recovery-limits.md) |

Line numbers below for U-Boot and Buildroot files are those at `a9b18fe`. Kernel line numbers are those of unmodified Linux 6.12.120. The echo64 and OpenDot patches in that build do not add a write path. The kernel options were read from the configuration of the installed build, whose FIT matches the documented hash.

### 1.2 U-Boot

`D` is `bootloader/u-boot/configs/opendot_cannoli_defconfig` and `C` is `bootloader/u-boot/src/board/opendot/cannoli/cannoli.c`.

| Path | Verdict | Evidence |
|---|---|---|
| TFTP, HTTP, any network boot | closed | `D:35` `CONFIG_NO_NET=y`. There is no Wi-Fi driver either |
| Standard boot, EFI | closed | `D:25-26` |
| Boot from another source | closed | `C:47` boots only the FIT already loaded to RAM; `C:345-381` loads it only from `boot_a` or `boot_b` |
| Changing the environment from Linux | closed | `D:34` `CONFIG_ENV_IS_NOWHERE=y`, `D:28` no `saveenv` |
| NAND commands and writes | closed | `D:29-32` no `mtd`, `nand`, `ubi`, `ubifs` commands; `D:42` no write support in the SNFI driver; `C:189` refuses a writeable MTD; `C:226` refuses UBI that is not read-only |
| USB download | not in the installed build | the main configuration has no USB or fastboot. `fastboot boot` exists only in the separate RAM build, which itself needs USB to load |

**Reboot modes.** The device tree defines them in `buildroot/board/cannoli/mt8519-amazon-cannoli-ro.dts:14-25` and U-Boot enables the node (`C:497-520`). The mode name must reach the kernel through the `LINUX_REBOOT_CMD_RESTART2` system call. BusyBox `reboot` ignores it and makes a normal restart ([mainline-uboot.md](mainline-uboot.md) line 896), so a small helper program is needed.

| Mode | Effect | Useful for an update? |
|---|---|---|
| `try-a`, `try-b` | one boot of that slot as a trial | No. Both slots hold the same FIT. Slot B adds only the PR #20 root file system |
| `bootloader` | U-Boot waits 30 s, then boots the committed slot (`C:473-475`) | No. No stop string is configured, so nothing on the console can interrupt it ([mainline-uboot.md](mainline-uboot.md) line 904) |
| `recovery`, `charger` | same as a normal boot | No |

**`opendot,fit-sha256` is not passed.** The installed U-Boot writes `opendot,el`, `cntfrq`, `slot`, `boot-reason`, `trial`, `fail-count`, `record-seq` and `uboot` (`C:532-563`). The FIT hash came with `63a902e`, which is not an ancestor of `a9b18fe`. The OTA code requires it:

- `RunningSystem::read` ends in `NoFitIdentity` ([bootctl.md](bootctl.md), "Identity of the running system"), so `commit_trial`, `adopt_running` and `recreate` cannot run.
- The installer selects the approved running pair by the FIT hash (`bootctl-ubi/src/install.rs:114`), so it cannot even start to install.

This means that a writable kernel alone is not enough for OTA. The new U-Boot is needed too.

### 1.3 Linux: writing to NAND

The installed device tree marks the UBI partition read-only (`mt8519-amazon-cannoli-ro.dts:6-8`). The rest follows from that.

| Interface | Verdict | Evidence (Linux 6.12.120) |
|---|---|---|
| MTD write flag | cleared at probe | `drivers/mtd/parsers/ofpart_core.c:167-168` adds `MTD_WRITEABLE` to the mask, `drivers/mtd/mtdpart.c:68` applies it |
| MTD core | closed | without the flag erase, write, writev, panic write and mark-bad return `-EROFS`: `drivers/mtd/mtdcore.c:1405`, `1573`, `1765`, `2357`, `2426` |
| `/dev/mtdN` (`flashcp`, `nandwrite`, `flash_erase`) | closed | `drivers/mtd/mtdchar.c:56,70` refuses open for writing with `-EACCES`; `:861-872` refuses the write ioctls with `-EPERM` |
| `/dev/mtdNro` | read-only by definition | same file |
| Adding a second, writable partition (`BLKPG`) | closed | `mtdchar.c:556` refuses it on a partition. The whole-chip device has no node because `CONFIG_MTD_PARTITIONED_MASTER` is unset (`mtdcore.c:1079`) |
| MTD sysfs and debugfs | no such switch | the only writable sysfs attribute is `bitflip_threshold` (`mtdcore.c:299`). The debugfs entry is `expert_analysis_mode` (`:2555`) |
| UBI on that MTD | read-only | `drivers/mtd/ubi/build.c:753-756` sets `ro_mode`. The code only ever sets it (`ubi.h:1145-1148`) and its sysfs file is read-only (`build.c:146-147`) |
| `ubiupdatevol`, atomic LEB change, `ubimkvol`, `ubirmvol`, `ubirsvol`, rename | closed | `ro_mode` gives `-EROFS` in `drivers/mtd/ubi/upd.c:273,388`, `vmt.c:172,371,455`, `eba.c:452,1020,1124,1202` and, for every physical write or erase, `io.c:248,327,547,623`. Separately, `cdev.c:405,442,475` and `kapi.c:547,592,629,689,725` refuse a volume that was opened read-only. `cdev.c:265` only concerns static volumes |
| Detach and attach again | gives the same result | the attach request has no write option; the flag comes from the MTD. It would also remove the root file system's device |
| UBI module parameters and debugfs | no such switch | `build.c:1577` (`mtd`, read-only), `:1595` (`fm_autoconvert`); `debug.c:607-652` has nothing that clears `ro_mode` |
| `mtdblock`, `gluebi`, `block2mtd` | not built | `CONFIG_MTD_BLOCK`, `CONFIG_MTD_UBI_GLUEBI` and `CONFIG_MTD_BLOCK2MTD` are unset. They would sit on the same read-only MTD anyway |
| `ubiblock` | read-only by design | used for the SquashFS |
| UBIFS on `userdata` or `cache` read-write | closed | the volume opens on a read-only UBI device |

### 1.4 Linux: changing the device tree or the kernel at run time

| Interface | Verdict | Evidence |
|---|---|---|
| `/proc/device-tree` | read-only | `drivers/of/kobj.c:78` creates properties with mode 0444 or 0400 |
| Device tree overlays | not built | `CONFIG_OF_OVERLAY` unset |
| `CONFIG_OF_DYNAMIC` | set, but no user interface | `drivers/of/dynamic.c` offers functions to kernel code only |
| Unbinding and binding the flash driver | gives the same result | it parses the same unchanged property again |
| Kernel modules | not built | `CONFIG_MODULES` unset, so no driver or overlay loader can be added |
| `kexec` | not built | `CONFIG_KEXEC_FILE` is off. `CONFIG_KEXEC` is not even selectable, because it depends on `ARCH_SUPPORTS_KEXEC` (`kernel/Kconfig.kexec:20-23`), which follows `PM_SLEEP_SMP` (`arch/arm64/Kconfig:1683-1684`), absent here. The system calls return `-ENOSYS` |
| Kernel command line (`mtdparts=`, `ubi.mtd=`) | cannot be changed | `CONFIG_CMDLINE_FORCE=y`, and U-Boot has no stored environment |

### 1.5 Verdict

**NO-GO for a persistent NAND update of the installed build without USB.**

1. Only Linux may write NAND in this design. U-Boot cannot.
2. The installed Linux cannot write, because of a property in the device tree inside the FIT.
3. Both slots hold that same FIT, so a slot change does not help.
4. A different kernel can start only from NAND (needs a write), from `kexec` (not built) or from the network (not built).

Each way out needs its own result first. This is the intended behaviour of a read-only bench build, not a fault. Writing from outside Linux needs the BL2 RAM boot over USB.

## 2. What changes between `a9b18fe` and `d6509d4`

`git diff --shortstat a9b18fe d6509d4` for the three directories: 99 files, +16,836 / −263 lines.

| Directory | Files | Main content |
|---|---|---|
| `buildroot/` | 43, +5,649 / −77 | kernel patches `0002`–`0017`, agent service, Wi-Fi recovery, Improv, stage 1 binding of kernel to SquashFS, watchdog handover |
| `bootloader/` | 16, +1,978 / −83 | `63a902e` FIT hash, `d5ade45` boot eligibility, `627cc16` Volume Up release, `dc3377d` and `39edda2` signed FIT build |
| `docs/` | 40, +9,209 / −103 | the records used here |

The echo64 kernel patches did not change. The microphone converter, LED controller, CPLD and button drivers are therefore already in the installed kernel.

### 2.1 Capability by capability

| Capability | On the running `a9b18fe` kernel, no flashing | Needs a new kernel | Needs a new U-Boot |
|---|---|---|---|
| **TLV320ADC5140 microphones** | **Capture runs.** Four channels gave non-zero samples on 21 December, and all 124 mixer settings were verified before and after ([ul9-energy.md](ul9-energy.md), "First bench trial"). Levels alone do not prove a microphone signal, and no speech has been tested | No. `0002` tightens control limits | No |
| **microWakeWord "Okay Nabu"** | **Userspace only**, so it can run from RAM ([wake-word.md](wake-word.md)). CPU and heat on the MT8519 are not measured. Tested with synthetic speech only | No | No |
| **Action button** | **Works** through `gpio-keys` and evdev | No | No |
| **CPLD Mute** | **Partly.** In the one muted run all channels were digital zero. The mechanism is not established. The switch state arrives through evdev as a cached value, and a lost event cannot be seen | **Yes** for `mute_diag`, `mute_irq_faults` and `mute_gpio_fault` (`0003`–`0005`, `0017`). The present capture gate reads them | No |
| **LP5036 LED ring** | Driver present, but our ring writer refuses: it needs the `opendot_sync` markers | **Yes** (`0013`, `0014`). A brightness ceiling is not approved in either case | No |
| **MAX98396 speaker** | **Must stay silent.** The driver is present with no caps, and the chip resets to high gain ([audio.md](audio.md)) | **Yes** (`0002`, `0006`–`0012`, and the speaker branch). In `d6509d4` playback is still deliberately disabled, and the eight conditions in [audio.md](audio.md) are open | No |
| **UBI slot-write guard for OTA** | Not possible: UBI is read-only | **Yes.** Not in `d6509d4` either, only in the slot-write branch | The guard itself uses `slot`, `trial` and `boot-reason`, which the old U-Boot already passes |
| **`/chosen/opendot,fit-sha256`** | Absent | No | **Yes** (`63a902e`). Install and commit both need it |
| Encrypted API, uptime, sensors | **Works** from RAM | No | No |
| Agent start at boot, Wi-Fi recovery | No, the installed root file system has neither | New root file system, which must be flashed together with its own kernel | No |

### 2.2 The parallel branches

State at 05:45 CET on 22 December. All four start from `d6509d4` and have commits. They were being merged in `t3-hp/integrated-v1-candidate`, whose head was `527056c` then. **All four are now merged** in `t3-hp/integrated-v1-complete`. The table keeps the state that the plan was written against; where a row says that something changed since, that is the present state.

| Branch, head | Adds | Effect on this plan |
|---|---|---|
| `t3-hp/ota-nand-write`, `6fe081e` | kernel guard that opens only the inactive slot and `cache` for writing; UBI writable in the installed device tree; a separate read-only RAM device tree | provides the Wi-Fi write path. **It never opens `uboot_*` or `userdata`.** In `cache` it allows only the atomic change of blocks 0 and 1, so the flasher must empty `cache` before this kernel starts for the first time (step 4) |
| `t3-hp/ota-cannoli-installer`, `5d40870` | on-device installer, control service and Home Assistant controller | reads its keys from `userdata/opendot/ota/`, so they must be provisioned by USB. The kernel patches in `tools/watchdog-restart/` are a lab candidate and **not in the image**: a restart that hangs after the kernel has stopped the watchdog needs a power cut |
| `t3-hp/speaker-output`, `1212ca8` | amplifier fault reporting, stopping order, data monitor settings | does not close all eight speaker conditions by itself. The next commit, `653141b` "Allow speaker playback", was left out here. Changed since: the integrated branch has it, so the installed device tree has `opendot,playback-enabled` and the one for RAM starts does not. An image with it is still **not flashed** without [Jakub's written decision](audio.md#decision-for-jakub) |
| `t3-hp/satellite-service`, `b2609b8` | voice satellite as a boot service | needs a kernel with the Mute diagnostics. Reads `userdata/opendot/name` and `userdata/opendot/satellite.args`. Its own stage 1 does not copy these two files yet; the integrated candidate does |

**Files of a build.** From `6fe081e` on, `SHA256SUMS` lists five files: `cannoli-612-Image`, two device trees, `system-cannoli-base.sqfs` and `system-cannoli-base.manifest`. The names of the device trees mislead:

| File | `ubi0` | Use |
|---|---|---|
| `mt8519-amazon-cannoli-ro.dtb` | **writable** since `6fe081e`, read-only before it, also in `d6509d4` | the installed system, in the FIT of `boot_*`. The name is historical |
| `mt8519-amazon-cannoli-ram.dtb` | read-only | Linux started from RAM for tests that must not write. **Not for the flasher** |
| `mt8519-amazon-cannoli-flasher.dtb` | writable | only the flasher, made by the kit. Not part of a build |

## 3. Two options

Both can be done: A now, B later. Neither blocks the other.

### 3.1 Option A: no soldering, everything in RAM

A process started over SSH from a private tmpfs. Nothing is written to NAND. A power cycle returns the unit to exactly today's state.

| Stage | What Jakub gets | State |
|---|---|---|
| **A0** | Echo in Home Assistant with uptime and temperature/light sensors | Can start after a normal review. An agent ran from RAM on this unit on 19 December with sensors, and an older one on 21 December in the owner's Home Assistant with uptime only ([home-assistant.md](home-assistant.md)) |
| **A1** | Action button starts Assist, the answer plays on another speaker | Needs the software and evidence below |
| **A2** | "Okay Nabu" starts Assist | Needs A1, then CPU, heat and false-wake measurements |

**What blocks A1 and A2**

1. `tools/micprobe/src/hardware/switch.rs:22` sets `VERIFIED` to `Evidence::NONE`, and `prepare` then refuses to open the microphone. This is a privacy gate and must not be patched out to get a demo.
2. Lifting it needs measured Mute polarity and latency on the unit, a review, and a decision by Jakub.
3. The gate reads CPLD files that the installed kernel does not have. A variant for this kernel would use the evdev switch plus the existing "all microphones exactly zero" check. Its known weakness: a lost switch event is not detectable, and the zero check acts only after the fact. Digital zero while muted has been seen once and its cause is not established, so it is not yet a proven hardware cut.
4. The mixer supervisor has passed host tests only ([ul9-assist.md](ul9-assist.md)).

### 3.2 Option A0, step by step

Before the first run: Jakub's approval for this unit in the executing thread, a `reviewer` pass on the exact commands, `Start` on #1 with the way back.

**1. Choose the machine that deploys.** The `t3-dev` container cannot reach the home network by design. Use the HP host itself outside the container, or the Mac. That machine holds the bench SSH identity and the API key, both outside every repository.

**2. Pin the SSH host.** One entry in that user's `~/.ssh/config`, with local values that stay local:

```text
Host opendot-bench
    HostName BENCH_ADDRESS
    User root
    IdentityFile BENCH_IDENTITY
    IdentitiesOnly yes
    HostKeyAlias opendot-bench
    UserKnownHostsFile BENCH_KNOWN_HOSTS
    GlobalKnownHostsFile /dev/null
    StrictHostKeyChecking yes
    UpdateHostKeys no
    HostKeyAlgorithms ssh-ed25519
    ConnectTimeout 10
```

**3. Prepare the files.** Take the static `opendot-agent` from the CI image of the chosen commit and record its SHA-256. Use the API key that the existing Home Assistant entry already has. If it is gone, make a new one with `tools/opendot-api-key.sh new MAC FILE` and reconfigure the entry. Set `OPENDOT_NAME` below to the ESPHome node name of that entry, not to Home Assistant's friendly name such as "Echo Dot 5". It is `opendot-` plus the last six MAC digits, unless the agent was started with another name. It has 1 to 31 lowercase letters, digits and inner hyphens (`agent/src/api.rs:121-129`), and the script refuses anything else.

**4. Check the unit, read-only.** Run `tools/bench-status.py` as in [recovery-limits.md](recovery-limits.md). Expect slot A, trial 0, failures 0, read-only UBI. Then check that nothing listens on TCP port 6053:

```sh
ssh opendot-bench 'grep -E ":17A5 [0-9A-F]+:0000 0A " /proc/net/tcp /proc/net/tcp6; ls -l /proc/[0-9]*/exe 2>/dev/null | grep opendot-agent'
```

The agent of 21 December was left running on purpose ([home-assistant.md](home-assistant.md), "Manual address in the owner's Home Assistant"). It lives outside `/run/opendot-ram`, so the script neither stops nor replaces it, and refuses to deploy while it holds the port. If it still runs, end it under the Echo lock with Jakub's agreement: `kill -TERM` to the PID shown, or a power cycle. Its key goes with its tmpfs.

**5. Save the script** below as `opendot-ram-deploy.sh` on that machine.

```sh
#!/bin/sh
set -eu
export LC_ALL=C

usage() {
	echo "usage: $0 status|deploy|stop" >&2
	exit 2
}

fail() {
	echo "$*" >&2
	exit 1
}

[ $# -eq 1 ] || usage
ACTION=$1
case $ACTION in
status) ;;
stop)
	: "${OPENDOT_REPO:?}"
	;;
deploy)
	: "${OPENDOT_REPO:?}" "${OPENDOT_AGENT:?}" "${OPENDOT_KEY:?}" "${OPENDOT_NAME:?}"
	case $OPENDOT_NAME in
	-* | *- | *[!a-z0-9-]*) fail "OPENDOT_NAME: use lowercase letters, digits and inner hyphens" ;;
	esac
	[ ${#OPENDOT_NAME} -le 31 ] || fail "OPENDOT_NAME: at most 31 characters"
	[ -f "$OPENDOT_AGENT" ] && [ -r "$OPENDOT_AGENT" ] || fail "OPENDOT_AGENT is not a readable file"
	[ -f "$OPENDOT_KEY" ] && [ -r "$OPENDOT_KEY" ] || fail "OPENDOT_KEY is not a readable file"
	;;
*) usage ;;
esac
HOST=${OPENDOT_HOST:-opendot-bench}
OWNER=${OPENDOT_OWNER:-HP · RAM agent deploy}
DIR=/run/opendot-ram
LOCK=${OPENDOT_REPO:-.}/tools/echo-lock.sh
[ "$ACTION" = status ] || [ -f "$LOCK" ] || fail "$LOCK not found"

helpers='
DIR='$DIR'
agents() {
	for p in /proc/[0-9]*; do
		[ "$(readlink "$p/exe" 2>/dev/null)" != "$DIR/opendot-agent" ] || echo "${p#/proc/}"
	done
}
listening() {
	cat /proc/net/tcp /proc/net/tcp6 2>/dev/null | grep -Eq ":17A5 [0-9A-F]+:0000 0A "
}
'

remote() {
	ssh -o BatchMode=yes -o ConnectTimeout=10 "$HOST" "$helpers$1"
}

sha256() {
	if command -v sha256sum > /dev/null 2>&1; then sha256sum; else shasum -a 256; fi
}

running() {
	remote '[ -n "$(agents)" ]'
}

preflight() {
	remote '
		[ "$(uname -r)" = 6.12.120-echo64 ] || { echo "unexpected kernel $(uname -r)" >&2; exit 1; }
		[ "$(cat /sys/class/ubi/ubi0/ro_mode)" = 1 ] || { echo "ubi0 is not read-only" >&2; exit 1; }
		if listening; then
			echo "TCP port 6053 is already in use, perhaps by:" >&2
			ls -l /proc/[0-9]*/exe 2>/dev/null | grep opendot-agent >&2
			exit 1
		fi
	'
}

send() {
	sum=$(sha256 < "$1" | cut -d' ' -f1) &&
	[ ${#sum} -eq 64 ] &&
	remote "
		umask 077
		cat > \$DIR/$2.new &&
		[ \"\$(sha256sum < \$DIR/$2.new | cut -d' ' -f1)\" = $sum ] &&
		chmod $3 \$DIR/$2.new &&
		mv \$DIR/$2.new \$DIR/$2
	" < "$1"
}

stop() {
	remote '
		rm -f $DIR/api.key $DIR/api.key.new
		for p in $(agents); do kill -TERM $p; done
		n=0
		while [ -n "$(agents)" ] && [ $n -lt 10 ]; do sleep 1; n=$((n + 1)); done
		for p in $(agents); do echo "killing $p" >&2; kill -KILL $p; done
		n=0
		while [ -n "$(agents)" ] || grep -q " $DIR tmpfs " /proc/mounts; do
			if [ -z "$(agents)" ] && umount $DIR 2>/dev/null; then continue; fi
			[ $n -lt 5 ] || { echo "$DIR is still in use" >&2; exit 1; }
			sleep 1
			n=$((n + 1))
		done
	'
}

deploy() {
	remote 'mkdir -p $DIR && mount -t tmpfs -o size=24m,mode=0700,nosuid,nodev tmpfs $DIR' &&
	send "$OPENDOT_AGENT" opendot-agent 700 &&
	send "$OPENDOT_KEY" api.key 600 &&
	remote '$DIR/opendot-agent serve --help > /dev/null' &&
	remote "
		cd / || exit 1
		setsid sh -c '$DIR/opendot-agent serve --interface wlan0 --listen 0.0.0.0:6053 --name $OPENDOT_NAME --encryption-key-file $DIR/api.key --mdns wlan0 --sensors /sys 2>&1 | logger -t opendot-ram' < /dev/null > /dev/null 2>&1 &
	" &&
	remote '
		n=0
		until [ -n "$(agents)" ] && listening; do
			[ $n -lt 10 ] || exit 1
			sleep 1
			n=$((n + 1))
		done
		sleep 2
		[ -n "$(agents)" ]
	'
}

remote true
case $ACTION in
status)
	if running; then echo running; else echo "not running"; exit 1; fi
	exit 0
	;;
deploy)
	if running; then echo "already running"; exit 0; fi
	preflight
	;;
esac

trap 'exit 130' INT
trap 'exit 143' TERM HUP
sh "$LOCK" "$HOST" acquire "$OWNER"
trap 'sh "$LOCK" "$HOST" release "$OWNER"' EXIT
if [ "$ACTION" = deploy ]; then
	if running; then echo "already running"; exit 0; fi
	preflight
fi
stop
if [ "$ACTION" = deploy ] && ! deploy; then
	echo "deploy failed, last log lines:" >&2
	remote 'grep opendot-ram /var/log/messages | tail -n 20' >&2 || true
	stop
	exit 1
fi
echo "$ACTION done"
```

How it works:

- **Variables.** `status` needs none, `stop` needs `OPENDOT_REPO`, `deploy` needs all four.
- **SSH.** Every connection option belongs in the `Host` entry of step 2. `tools/echo-lock.sh` calls `ssh` by itself with fixed options, so an SSH command set only for this script would not reach the lock.
- **Before the lock** `deploy` ends if its agent already runs, then checks the kernel release, read-only UBI and port 6053. It repeats these checks after it has the lock, because a timer run and a manual run can meet.
- **Deploy.** It mounts a 24 MB tmpfs with mode 0700, copies agent and key over SSH standard input, compares SHA-256 (`shasum` on a Mac), tries the binary with `--help` and starts it from `/`. It succeeds only when the agent runs and port 6053 listens. The agent logs through `logger`, so a full tmpfs cannot stop it.
- **Finding the agent.** There is no PID file. The agent is every process whose `/proc/PID/exe` is `/run/opendot-ram/opendot-agent`.
- **Stop.** It deletes the key first, sends TERM, waits 10 s, sends KILL, and retries the unmount for 5 s. If the tmpfs is still in use it says so and exits with 1.
- **Failure.** It prints the last 20 log lines of `opendot-ram`, which can include earlier runs, then stops the agent and unmounts.

If the connection drops or the script is killed, the agent, the key and the lock may remain. Once the Echo answers, check `tools/echo-lock.sh opendot-bench status`. If the lock is this script's own, release it with the same owner text, then run `stop`, which takes the lock itself. To change the agent, key or name, run `stop` first: `deploy` leaves a running agent alone.

**6. Run it.**

```sh
export OPENDOT_REPO=/path/to/opendot
export OPENDOT_AGENT=/path/to/opendot-agent
export OPENDOT_KEY=/path/outside/repositories/bench.key
export OPENDOT_NAME=opendot-xxxxxx
sh opendot-ram-deploy.sh deploy
sh opendot-ram-deploy.sh status
```

**7. Check in Home Assistant** that the existing ESPHome entry connects and Uptime gets a new value with the connection. The [next one](home-assistant.md#how-often-uptime-is-sent) can take up to an hour. If only the address changed, update it in the entry.

**Way back:** `sh opendot-ram-deploy.sh stop`, or a power cycle. NAND, boot slot, Wi-Fi and SSH are not touched. Post `Done` on #1.

**What was tested.** On 22 December the script ran on this host against a BusyBox container (Alpine). A stub replaced `ssh`, a dummy agent replaced the real one, and the kernel release and UBI path were changed for the test. `tools/echo-lock.sh` was the real one. All cases behaved as described:

- deploy, repeated deploy, `status`, `stop`, and `status` and `stop` without the deploy variables;
- ten invalid names, none of which reached SSH, and one of 31 characters;
- a crash and redeploy, an agent that exits at once, one that dies after it listens, and a broken binary;
- an agent that ignores TERM, a tmpfs busy for 3 s, and a tmpfs that stays busy (exit 1, key already deleted);
- another agent on port 6053: refused, and left running by `stop`;
- a held lock (exit 75), two deploys at once, and an agent that appears while the script waits for the lock;
- a writable UBI, a host with only `shasum`, and TERM during deployment followed by `stop`.

It has not run against an Echo, over real SSH, on macOS or with the real agent.

### 3.3 Optional: deploy again after a reboot

A timer on the same machine runs `deploy`. It does nothing if the agent already runs, fails harmlessly if the Echo is off and exits with 75 if someone else holds the lock. It is a shell job, as `CLAUDE.md` requires, not an agent.

```text
[Unit]
Description=Deploy the OpenDot agent to RAM

[Service]
Type=oneshot
EnvironmentFile=%h/.config/opendot-ram.env
ExecStart=/bin/sh %h/bin/opendot-ram-deploy.sh deploy
```

```text
[Unit]
Description=Check the OpenDot RAM agent

[Timer]
OnBootSec=2min
OnUnitInactiveSec=2min

[Install]
WantedBy=timers.target
```

These are user units, `opendot-ram.service` and `opendot-ram.timer`. Consequences to accept first:

- An unattended machine keeps a root SSH key for the Echo and its API key.
- Every reboot leaves a gap until the timer has run and Home Assistant has reconnected.
- The lock lives in `/tmp` on the Echo and is lost on reboot. **Stop the timer before any other bench work**, or it can start the agent during someone else's test.
- An agent that crashes at once is started again every two minutes. The script does not count failures.

Leave the timer off until A0 has run by hand for a day.

### 3.4 Spoken replies on another speaker

The Echo must not play sound on this kernel. The answer can go to any Home Assistant media player. From the Home Assistant 2026.12.2 source:

- Home Assistant sends the `TTS_END` event with the audio URL also to a satellite that announces no speaker (`esphome/assist_satellite.py:368-370,445-455`).
- Our agent already reads that URL (`agent/src/voice.rs`) but cannot send anything back to Home Assistant's event bus or services.

**Recommended:** add one message to the agent, `HomeassistantActionRequest` with `is_event`, named `esphome.opendot_reply`, carrying the URL. An automation in Home Assistant plays it. In the code, events pass without the entry option "Allow the device to perform Home Assistant actions" (`esphome/manager.py:353-378`). The option's help text says that events need it too, so check this on the real instance.

```yaml
triggers:
  - trigger: event
    event_type: esphome.opendot_reply
actions:
  - action: media_player.play_media
    target:
      entity_id: media_player.CHOSEN_SPEAKER
    data:
      media_content_id: "{{ trigger.event.data.url }}"
      media_content_type: music
```

The alternative is for the agent to call `media_player.play_media` itself. That does need the option, which gives the Echo access to all actions. The event is the smaller permission.

Neither route has been written or tested. The chosen speaker must be able to reach the URL. The Echo does not know what the other speaker plays, so there is no echo cancellation and the reply could trigger the wake word. Pause wake detection during the reply. With A1 (button only) this does not matter.

### 3.5 Option A: limits and risks

| Limit or risk | Consequence |
|---|---|
| Lost on every reboot or power cut | gone until deployed again |
| 512 MB RAM shared with the system | tmpfs limited to 24 MB for A0. Set a new limit for A1/A2 from the real file sizes |
| Two builds of userspace | the installed root file system is PR #14. Use static binaries, or bring the libraries. The current dedicated UL9 binary is dynamically linked, and whether every library exists there is not verified |
| No LED ring | no visible listening signal in A1/A2. The Mute button's own light still works |
| Agent or driver hangs the kernel | the watchdog resets into slot A. [recovery-limits.md](recovery-limits.md) describes the limits |
| Mixer left open after a crash | the supervisor cannot restore after a hard kill. A power cycle resets it |
| Still no way to fix a broken NAND state | A does not write NAND, so it does not add to this risk, and does not reduce it |

### 3.6 Option B: one USB session

This section assumes the former bench unit, which already runs OpenDot. The differences for a unit that comes from the factory are in [the USB session on a new unit](new-unit-session.md).

**What it buys.** Afterwards kernel, device tree and root file system update over Wi-Fi with automatic fallback, once the gate "Before closing the case" below has passed.

**What it does not buy.** The guard deliberately keeps `uboot_*` and `userdata` closed. With the present design these still need USB:

- a new U-Boot, including a later switch to enforced FIT signatures or a different signing key;
- changing the Wi-Fi network or password, SSH keys, the API key and the OTA keys, all of which stage 1 reads from `userdata`;
- repair when neither slot boots or Wi-Fi no longer starts in either slot.

So "USB never again" holds only if the U-Boot and signing choice is final and the per-device files never change. Two things reduce the remaining need: a small writable store for settings, designed and reviewed before the session, and leaving a USB connector accessible on the case.

#### Before soldering

Do all of this first. The session should only write and check files that are ready.

- [ ] The four branches are merged into one integrated commit. CI is green and the QEMU guard, OTA and fallback tests pass on that commit.
- [ ] **Signing decision made:** which key the loader enforces, a development key or the release key ([the choices](signing-ceremony.md#the-choices)). A development U-Boot that accepts unsigned FITs is no longer an option, because `opendot-uboot pack` refuses a loader without a key. Key handling: [fit-signatures.md](fit-signatures.md) and [fit-key-lifecycle.md](fit-key-lifecycle.md). No release key exists yet.
- [ ] **`anti-rollback-version` is 2 in every configuration** of the new U-Boot container, of its RAM build's container if it has one, and of the archived container for the way back. BL2 refuses a lower value and burns the eFuse up to a higher one, which nothing can undo. Run `tools/usb-flasher/check_uboot.py CONTAINER...`; it prints the SHA-256 of each container that passed. It needs `fdtget`, which the kit's Docker image has. `opendot-flash` checks the same again before every write of `uboot_a` and `uboot_b`, also on the way back, and refuses a missing, lower or higher value.
- [ ] **One stamped pair of U-Boot containers** (audit H-3): `uboot_a.fit` and `uboot_b.fit` from one run of `tools/make-uboot-pair.sh`. The two files differ on purpose. A loader without a stamp, or one build in two different states, would leave the unit without U-Boot updates over Wi-Fi for good. Check them with `tools/usb-flasher/check_uboot.py --pair uboot_a.fit uboot_b.fit` and with `opendot-uboot describe`, which also checks the keys they carry. Note the commit and both SHA-256.
- [ ] Four good builds, A to D: complete, distinguishable FIT + SquashFS pairs of the integrated commit. A and B are flashed over USB, C and D are the first Wi-Fi updates (steps 12 and 13). Each kernel starts only its own SquashFS. SHA-256 and size recorded for every file.
  - Building one commit four times is not enough. The builds are reproducible (`BR2_REPRODUCIBLE=y`), so the FITs come out identical and `tools/approve-package.sh` refuses the package (`two versions have the same FIT`). A different `SOURCE_DATE_EPOCH` when packing changes only the FIT, and all four would share one SquashFS.
  - Give B, C and D one small commit each on top of the integrated commit, which changes a harmless marker file in the root file system. The SquashFS then differs, and so does the kernel that is bound to it.
- [ ] **One failing pair (build F) for step 15.** Make it fail in userspace: a complete build in which `S45opendot-ota` starts nothing. The controller then cannot reach the control service, which alone creates `/run/opendot/reachable` for it. SSH still works, so the unit can be watched, but nobody may create that file by hand. An early kernel hang cannot come through OTA: signing and approval require a real arm64 `Image` (`ARMd` header) that is bound to its SquashFS, with a valid signature. Test such a hang only with a flasher write to the inactive slot, if at all.
- [ ] **All FITs signed with the key that the loader enforces.** A FIT with another signature does not start. Give the key to `tools/make-ota-package.sh`. For build directories (`out/build/images`) it packs each FIT and runs `sign-fit.sh --profile cannoli-612` itself, so do not sign them beforehand.
- [ ] **One approved package.** `tools/make-ota-package.sh` with builds A, B, C, D and F, then `tools/approve-package.sh` with sequence 1. Builds from different commits need an `ORIGIN` file each, with one line `commit` and the full hash, because `OPENDOT_BUILD_COMMIT` holds only one commit for the whole call. `OPENDOT_BUILD_COMMITS` for the approval must list all of these commits, also the one of build F. Every build that the unit runs or keeps for a rollback must stay in each later list too. **From here on only these exact files are flashed.** A rebuilt or newly signed file has another hash, and the Echo then refuses every list.
- [ ] **Home Assistant side ready:** `opendot-ota-controller` installed, this unit enrolled with `opendot-ota-controller enrol`, the package files in `builds/`, the signed list as `approved`. Test it against the QEMU lab first. See [ota-home-assistant.md](ota-home-assistant.md).
- [ ] New U-Boot as the packed container from `opendot-uboot pack` ([how](uboot-wifi-ota.md#using-it)), never a bare `u-boot.bin`, plus its RAM build. The container holds `production/u-boot-signed.bin`. The RAM build never carries the key (`tools/build-bootloader.sh:793-818`).
- [ ] **The flasher.** `out/kit/opendot-usb-flasher.itb`, built and checked by `tools/verify-option-b-kit.sh --build` ([usb-flasher-kit.md](usb-flasher-kit.md)). Use exactly the file whose SHA-256 that run printed. The integrated kernel cannot be the flasher, because its guard blocks `uboot_*`, `userdata` and the active slot. **Its kernel comes from commit `6d320f7`**, which has no guard; [how to build it](usb-flasher-kit.md#build-and-check). The FIT for v1.0 has 5,816,380 bytes and the SHA-256 `59be50812f25fd544dba6285282bda1526e2f37f0161559d820068514caf09dc`; its test results are in [pre-sealing readiness](pre-sealing-readiness.md). It replaces the one of 23 December 2026 (`bba7f7de…`), which cannot install on a new unit. The archived RAM test image cannot either, because all its partitions are read-only. December's flasher on the Mac is not suitable: it has no `nanddump` and resets after 300 s unless `/keepalive` is created in time. The new one has run only in QEMU.
- [ ] **The reboot helper for step 5.** The old system in slot A has only BusyBox `reboot`, which cannot ask for a trial. `out/kit/reboot_arg` is a static arm64 program of 1,200 bytes, built from `tools/usb-flasher/reboot_arg.c`. It accepts only `try-a`, `try-b` and `bootloader`, calls `sync` and then `LINUX_REBOOT_CMD_RESTART2`. It replaces December's helper, which exists only on the Mac. New builds have `/usr/sbin/opendot-ota-restart` instead.
- [ ] **All slot records of the session, made in advance** with `tools/usb-flasher/make_record.py`, which takes the build ids from the SquashFS files. Without build ids the later commit refuses ([bootctl.md](bootctl.md)). `opendot-ota-controller first-record` is not enough: it always writes sequence 1, slot A active, slot B not bootable. The list with the commands is in [usb-flasher-kit.md](usb-flasher-kit.md#slot-records). It includes two records for the way back.
- [ ] **A way to move files over the flasher's serial console.** The flasher has only a USB serial shell, no network. `tools/usb-flasher/transfer.py` sends the files, fetches the raw NAND dump in parts (about 565 MB with OOB, more than the unit's RAM) and compares SHA-256 on both sides ([Transfer](usb-flasher-kit.md#transfer)). It has run only against a simulated Echo and in QEMU: run `transfer.py check` on the computer of the session, with the unit in the flasher, before step 2.
- [ ] Per-device files staged outside the repository: `opendot/api.key`, `opendot/ha-ca.pem` if used, `opendot/name` (1 to 31 lowercase letters, digits and inner hyphens, one line), `opendot/satellite.args` if extra arguments are wanted (one per line, at most 4 KiB, no speaker argument while playback is on hold: `opendot-flash provision` refuses any `--output` and anything with `speaker`), and the five files of `opendot/ota/` from `tools/ota-keys.sh bundle`. The enrolment must use the SSH host key that the unit already has. Wi-Fi and SSH files stay as they are on the unit.
- [ ] **Signatures checked offline.** For all five builds, run `fit_check_sign` on every configuration against `production/u-boot-signed.dtb`, and the real slot loader in the sandbox ([fit-signatures.md](fit-signatures.md) section 6.2).
- [ ] **Stage 1 of the integrated commit copies `name` and `satellite.args`** to `/etc/opendot/`. `289591c` does, `b2609b8` alone does not. Without it the two files have no effect, and later they can be changed only over USB.
- [ ] **Speaker playback is decided.** The installed device tree of the integrated branch has `opendot,playback-enabled` (commit `653141b`). Either Jakub has accepted that in writing ([audio.md](audio.md#decision-for-jakub)), or the builds are made from a commit that removes the property from `mt8519-amazon-cannoli-ro.dts`. In both cases `userdata/opendot/satellite.args` on the unit names no speaker, so the agent does not open it.
- [ ] **Procedures for steps 0 to 7 of "Writes to NAND"** in [buildroot.md](buildroot.md#writes-to-nand) are written and reviewed. They are the condition for closing the case, see "Before closing the case". Steps 0 to 6 are in [usb-session-procedures.md](usb-session-procedures.md#checks-0-to-6). Step 7 needs the most work: each `ubiupdatevol` rewrites both blocks of UBI's volume table, a power cut there can leave two copies of one of them, and what BL2 then does is unknown. The test makes the four states on purpose by writing the raw partition. The kit has [the procedure](usb-flasher-kit.md#check-7-the-volume-table) and the commands `opendot-flash table`; they have run only on a synthetic NAND, and `risk-reviewer` must clear the run on the unit.
- [ ] **The fingerprint of the unit**, the SHA-256 of its whole `idme_nand` volume. Read it from the running unit over SSH, with the pinned host key: `sha256sum` of the `/dev/ubi0_*` node whose `/sys/class/ubi/ubi0_*/name` is `idme_nand`. Keep it with the unit's backup. It identifies the unit, so never commit or post it. `opendot-flash` writes nothing before it has been given this value and has found it on the NAND.
- [ ] Writes only through `opendot-flash` in the flasher. It checks MTD flags, volume names, sizes and SHA-256, the unit, the kind of file, the slot that U-Boot starts and the order, then reads back.
- [ ] Reviews: `risk-reviewer` for the whole sequence. Jakub's written approval for the `uboot_*` writes in the executing thread ([mainline-uboot.md](mainline-uboot.md) section 7.1).

**A shorter variant** is described in the installer branch (`docs/ota-device.md`, "The first image"): flash only slot A, write the `first-record` output and leave slot B not bootable. It needs no record tool and no reboot helper. Until the first OTA succeeds it has no second slot to fall back to, so this plan does not use it.

#### Session checklist

Take the Echo lock and post `Start` on #1 with the way back. Do not press buttons while the service wiring is connected.

**Leaving the flasher** always means the same thing, called "cold start" below: unmount, `ubidetach`, `sync`, `reboot -f` into the RAM U-Boot, cut the power there for 10 s, then power on with no loader armed. The unit then boots from NAND. The lock is in RAM, so take it again after every start of Linux.

**Baseline**

- [ ] 1. Test the RAM recovery path again, **twice from a cold start**: BL2 RAM boot, RAM U-Boot, flasher Linux. The kernel log must say `no deadman`. Stop here if it is not reliable. [The exact commands, file names and hashes](usb-session-procedures.md#step-1-start-the-ram-flasher).
- [ ] 2. [The exact commands](usb-session-procedures.md#step-2-backup). **Before attaching UBI**, take a full raw NAND dump including OOB with `transfer.py dump FOLDER` and store it off the repository. Attaching writable UBI may already move or erase blocks. Then run `opendot-flash attach UNIT_SHA256` with the fingerprint from "Before soldering". If it reports another unit, stop: the wrong Echo is on the bench. Repeat the command after every start of the flasher. Save `boot_*`, `system_*` and `cache` with `transfer.py save` and `uboot_*` with `opendot-flash bench save` as files too, and compare them with the dump and the known hashes. The way back needs these files. The dump alone cannot be written back. Make the slot records with `OLD_A` and `OLD_B` now. `opendot-flash status` must show `upd_marker 0` for every volume.

**Per-device files**

- [ ] 3. `opendot-flash provision STAGE_DIR BACKUP_TAR` changes only `opendot/` in `userdata`. Fetch the backup it writes and keep its SHA-256 for the way back. The rules it checks:
  - **The first backup is the only way back.** `provision` stores it on the NAND as `userdata/opendot.before.tar` before it changes anything, and never makes a second one. A repeated run, also after a power cut or a restart of the flasher, hands out that first backup again. `opendot-flash baseline NEW_BACKUP_TAR` fetches it at any time.
  - **Leave `techo5-linux/` untouched.** It holds the working Wi-Fi configuration, `authorized_keys`, `wlan-mac` and `dropbear/dropbear_ed25519_host_key`. Hash all of it before and after. A lost Wi-Fi file affects both slots. A new host key breaks the SSH pin and the controller's enrolment.
  - **`opendot/ota/`** is a plain directory, root, mode 0700, with exactly five regular files of mode 0600 and nothing else: `device.seed` (32 bytes), `approver.pub` and `controller.pub` (64 lowercase hex digits and a newline), `install.pub` and `control.pub` (one `ssh-ed25519` line without comment, 81 bytes, two different keys). `S45opendot-ota` refuses to start OTA on any deviation, and also if one of the two SSH keys is already in `authorized_keys` without its forced command.
  - **`opendot/name` and `opendot/satellite.args`** are plain files of mode 0600. Do not write a name that differs from the ESPHome entry in Home Assistant by accident: Home Assistant would see another device.
  - It unmounts, mounts read-only and compares every file.

**System, slot B first.** Slot A stays committed and bootable.

- [ ] 4. Write `system_b` and then `boot_b` as one pair (`opendot-flash` empties `boot_b` before it writes `system_b`): the exact files of build B from the approved package. Read back and compare with the package's `SHA256SUMS`.
  - Practise one restore now, before `cache` is prepared: write the saved `system_b` and `boot_b` back, start cold, then write build B again ([procedure](usb-session-procedures.md#practise-one-restore)).
  - Then prepare `cache`, **before the first start of guarded Linux** in step 5. The guard allows only atomic changes of blocks 0 and 1 there, so an unfinished update or old content can no longer be removed later. `opendot-flash write cache` empties the volume with `ubiupdatevol -t`, requires `upd_marker` 0, writes the record `first` (sequence 8, active A, both bootable, both build ids), requires `upd_marker` 0 again and reads back. Slot A stays the committed slot. Between the two writes there is no record, and U-Boot then starts slot A too.
  - **Cold start** into slot A, which still holds the old system.
- [ ] 5. Copy the reboot helper to RAM over SSH, check its SHA-256 and start it with `try-b`. This is also the first time the installed U-Boot starts a signed, uncompressed FIT on hardware: by its source it should, because it checks only hashes and has no key. Check slot B, trial 1, kernel, sound card with microphones, Wi-Fi, SSH, API, the guard's sysfs state and no speaker playback beyond what was approved. Create `/run/opendot/reachable` over SSH before 300 s, or the trial ends then. It cannot commit under the old U-Boot, so it ends at 900 s at the latest and must return to slot A. That return is a test result too. If slot B does not start, slot A comes back by itself. Stop then.
- [ ] 6. Start the flasher over USB again. Write the record `b-only` to `cache`: sequence 9, active B, only B bootable, its build id. `opendot-flash` empties the volume first and requires `upd_marker` 0 before and after the record, as in step 4. Without a record U-Boot starts slot A, which still holds the old system, so a power cut here is safe. **Cold start** into slot B and check it. `upd_marker` of `cache` must be 0 there too.
- [ ] 7. Start the flasher again. Only now write `system_a` and then `boot_a`: the exact files of build A from the approved package. Read back. Write the record `both`: sequence 10, active B, both bootable, both build ids. Slot A is complete by then, so U-Boot has a system to start also if this write is cut. **Cold start** into slot B from NAND. There run `/usr/sbin/opendot-ota-restart try-a`, make the same checks as in step 5 and let it return to B. Slot A is the only fallback when U-Boot is written, so it must have booted before that.

**U-Boot last**

- [ ] 8. Start the RAM build of the new U-Boot source. `oem board:ab-dryrun` must give slot B and `fit=ok`. This checks less than it seems:
  - It loads **only the slot it chose**. It says nothing about slot A.
  - The RAM build has no key, so it checks **no signature**.
  - The USB path runs at EL3, where U-Boot refuses to boot a slot, so `fit-sha256` is first seen on hardware in step 9.

  Therefore read `boot_a` and `boot_b` back in the flasher once more. Cut each to the length of its FIT and compare it with the file that passed the offline signature check. Both must match before step 9. An enforcing U-Boot with one unsigned slot has no fallback.
- [ ] 9. Write `uboot_a` only. `opendot-flash` refuses this until the record names slot B, marks both slots bootable and both systems match its build ids. It cannot see whether steps 5, 7 and 8 passed. `uboot_b` keeps the known loader. Read back, **cold start** and compare `/chosen/opendot,fit-sha256` with the FIT. If the property is absent, BL2 may have started the old `uboot_b`: the new `uboot_a` is then not proven. Stop and do not write `uboot_b`.
  - **With a stamped pair** one command replaces the writes of steps 9 and 10: `opendot-flash write-pair uboot_a.fit SHA256 uboot_b.fit SHA256`. It has the same conditions, writes and reads back `uboot_a` before it touches `uboot_b`, and compares both volumes at the end. **There is no cold start between the two writes**, so the stop rule of this step cannot apply: when BL2 first sees the new loader, both copies are new, and only USB can repair a loader that does not start. Therefore start the RAM flasher over USB once more, from power off, directly before this command, and run it only in that session of the flasher. Then **cold start**: this is check H2 of `docs/uboot-wifi-ota.md`, and the id in `/chosen` must be that of the A image. If the power is cut between the two, either run it again or go back; both work from there.
- [ ] 10. When repeated cold boots pass, write `uboot_b`. `opendot-flash` refuses it while `uboot_a` does not read back as the same file. If the power is cut here, write `uboot_b` again before anything else: `uboot_a` is then the only complete copy, and the tool refuses to change it. Which copy BL2 picks, and whether it falls back, is still open (Q5 in [mainline-uboot.md](mainline-uboot.md)). Do not count the second copy as a proven fallback.

> **Without a stamped pair, optional, not part of the plan: measure Q5 between steps 9 and 10.** With a stamped pair the checks H4 to H7 below answer Q5. An agent suggested this to prepare a later U-Boot update over Wi-Fi. Jakub has not asked for it in this thread. It needs its own procedure, a `risk-reviewer` pass and Jakub's approval, and USB RAM recovery that worked in this session.
>
> - **Which copy starts:** after step 9 the two copies differ. If `/chosen/opendot,fit-sha256` is present, BL2 started `uboot_a`. This needs no extra write.
> - **Does BL2 fall back:** write an image that BL2 must reject to `uboot_a`, keep the known loader in `uboot_b`, start cold and see whether the unit boots. Restore `uboot_a` over USB in either case. If it does not boot, the USB window of BL2 is the only way back.
> - `anti-rollback-version` stays at 2 in every image, and BL2, TEE, `misc` and the slot switch are not written.
> - A good result allows only a design discussion. The guard keeps `uboot_*` closed, and nothing here is ever tried on `echo1`.

**Wi-Fi OTA with USB still connected.** This is the actual goal. Nothing before it proves it.

- [ ] 11. Confirm that a write to the active slot, `uboot_*` and `userdata` is refused in the running system.
- [ ] 12. Install build C into the inactive slot A over Wi-Fi from Home Assistant. Trial, remote confirmation, commit. Cold boot.
- [ ] 13. Install build D into slot B the same way, so that both slots have been written over Wi-Fi.
- [ ] 14. Fallback at the 900 s commit deadline, with a healthy build. Home Assistant has no confirm or commit action, and the controller commits its own trials without asking. So start this trial without it:
  - Check that no controller job is open, then stop the controller.
  - After step 13 slot B is active and slot A holds build C. On the Echo run `/usr/sbin/opendot-ota-restart try-a`.
  - In the trial create an empty `/run/opendot/reachable` over SSH as root before 300 s. Without it the trial already ends at 300 s, which is step 15.
  - Expect the log line `trial not committed by 900 s, not feeding`, a reset soon after, and slot B with the reason `trial-failed`. Start the controller again.
  - A trial started from Home Assistant is the worse choice. The controller would have to be stopped with its job open, after the transfer and before the trial is confirmed. The build then counts as failed and needs `opendot_ota.allow_retry`. If the job stays open, `opendot_ota.abandon` comes first.
- [ ] 15. Fallback: install build F over Wi-Fi. It never becomes reachable, so the watchdog is no longer fed from 300 s and the unit must be back in the old slot soon after. The December runs reset at about 320 s of uptime ([mainline-uboot.md](mainline-uboot.md) line 1108). A hang before Linux feeds the watchdog would end after U-Boot's 15 s instead, which this step does not test. The controller must then keep build F blocked until someone calls `opendot_ota.allow_retry`.
- [ ] 16. Cut Wi-Fi during a transfer. In a second run cut the power, but **only while `opendot-ubi-install` writes `boot_` or `system_` of the inactive slot**, after it has marked that slot not bootable in `cache`. Never cut the power during a write to `uboot_*` or `userdata`. The active slot must boot and a new attempt must succeed.
  - **What the installer does:** it writes both copies of the record in `cache` with the inactive slot marked not bootable, erases every block of `boot_` and `system_` of that slot, writes `system_`, writes `boot_` with its first block last, reads both back, and only then writes `cache` again with the slot marked bootable (`bootctl-ubi/src/install.rs`, [ota-ebch-hardening.md](ota-ebch-hardening.md)). The time between the two `cache` writes is the window for the cut.
  - **How to see it:** not by `upd_marker`. The installer changes single blocks and never starts a volume update, so the marker stays 0 for the whole installation. The record is the sign. Before the update starts, run this from the computer and leave it open: `ssh root@ECHO sh -s < tools/ota-cut-signal.sh`. It only reads `cache`, once a second.
    - `WAIT`: the slot is still bootable. Start the update now, and do not cut.
    - `CUT NOW`: both copies of the record have the next sequence number and mark the slot not bootable. The first `cache` write is over. Cut the power now.
    - `TOO LATE`, any other message or a lost connection: do not cut. Let the installation finish and repeat the test.
  - The script refuses to start if the slot is already marked not bootable, for example after a cut. The installer then does not write the first record again and there is no signal. Finish one installation, then repeat the test.
  - Each read holds `cache` open for a moment. If the installer wants to write the record in just that moment, it stops with `another writer holds the volume` and has changed at most the record. Start the update again.
  - `tools/test-ota-cut-signal.sh` tests the script with an invented record. It has not run on an Echo.
- [ ] 17. Three cold boots of each slot. Compare a final read of all volumes with the records.

#### Before closing the case

This gate is not a step that can be skipped or accepted as a risk. Closing the case removes the only repair for a failed NAND write, and every later Wi-Fi update is one.

- [ ] **Steps 0 to 7 of "Writes to NAND"** in [buildroot.md](buildroot.md#writes-to-nand) have **all passed**, or steps 0 to 6 have passed and the proof below stands in for step 7, on a unit with the same BL2 as this one and with USB recovery that was proven on that unit. While USB is connected, the bench unit itself can be that unit. The steps cover the backup, installation and cold start, `cache` and the inactive slot, a forced move of blocks, power cuts during an update of the inactive slot, the `cache` write and the move, a comparison of raw dumps, and the four states of the volume table. Steps 11 to 17 above do not replace them.
- [ ] **If U-Boot shall be updated over Wi-Fi later, the hardware checks H1 to H8** of [uboot-wifi-ota.md](uboot-wifi-ota.md#hardware-checks-before-the-port-is-closed) have all passed on this unit, and `tools/uboot-presealing.py check` says so. H4, H6 and H7 write raw blocks of `misc` and break one loader on purpose; the flasher has guarded commands for exactly these ([usb-flasher-kit.md](usb-flasher-kit.md#hardware-checks-h1-to-h8)). Each round ends with `opendot-flash bench restore`. They need their own `risk-reviewer` pass and Jakub's written approval. If they were not done or one failed, that feature stays off; the rest of this plan does not depend on them.
- [ ] The results are recorded, with the commit of the installer and the guard that passed. The builds on the unit, and the one for the last OTA in step 18, contain exactly these.

**While any of them has failed or was not done, no update is installed over Wi-Fi on a unit without USB.** This is decision H4b of the audit of 22 December. The installer of this repository changes single blocks (`UBI_IOCEBCH`) and its guard refuses every volume update, so an update should never write the volume table ([ota-ebch-hardening.md](ota-ebch-hardening.md)). That is shown in QEMU and not yet on an Echo. If step 7 fails, or is not done because it could cost the unit, the way out is to prove it there: this installer and guard pass steps 0 to 6, and raw dumps of the two volume-table blocks before, during and after an update show that it never writes them ([check 6](usb-session-procedures.md#check-6-the-comparison) has the tool). Only that proof, checked by `risk-reviewer`, stands in for step 7. The rule also holds for `echo1`, whose case is closed already, and it replaces the sentence in `docs/buildroot.md` that leaves the risk to a decision.

**Finish**

- [ ] 18. **Only if every box of "Before closing the case" is ticked and none of 11 to 17 failed:** remove the wiring with the power off, or keep a connector. Cold boot once more and run one last OTA without USB. Release the lock and post `Done`.

**Do not close the case, and run no OTA without USB, in any other situation.** Closing it then recreates today's situation, with a unit that can also be lost.

#### Way back during the session

While USB is connected, start the flasher from RAM. Read both `cache` copies and hash `uboot_a` and `uboot_b` first. After the OTA tests either slot can be the committed one. `opendot-flash rollback begin` reads it and then accepts only this order, with a readback after every write:

1. **U-Boot first, always.** Give the archived container (`0386851f…`) for `uboot_a`, then for `uboot_b`. `opendot-flash` asks for both even when neither copy was changed; a volume that already holds the file is only read back and not written again. An enforcing U-Boot refuses the old FIT `0279cfc3…`, because it is unsigned and its kernel is gzip-compressed (`fit_boot.c:177`). With the old slots restored first, the unit would not boot. The old U-Boot has no key and accepts both generations, which steps 5 and 7 have shown for the new one. Restore both copies, because it is not known which one BL2 picks. The way back also accepts an earlier stamped pair, each half in its own slot. It begins in any state of the pair: before it, between its two writes, with a torn `uboot_b`, and after it. If `misc` was changed for H4 to H7, run `opendot-flash bench restore` first.
2. The slot that `cache` does **not** name: `boot_` and `system_` as one pair from step 2.
3. `cache`: a record that names this slot and marks only it bootable.
4. The other slot, as one pair.
5. `cache`: the content saved in step 2.
6. `userdata`: the first backup from step 3, whatever happened later. `opendot-flash` refuses any other tar, and removes its own copy from `userdata` only after the restored files have been compared. If `opendot-flash baseline` says `userdata holds no first backup`, nothing was changed there, or an earlier way back has restored it already: leave this step out, the way back is complete after the fifth. A power cut during the very first `provision` can leave an unfinished `opendot.before.tar.new` there. It is readable by root only, holds the files the unit uses anyway, and a later `provision` replaces it. The old system reads these files too.

After a power cut run `rollback begin` again and repeat all steps. If the cut hit `uboot_b`, so that only `uboot_a` is sound, `begin` puts `uboot_b` first. Volumes that already hold their file are checked and not written again, except `cache`, which is always emptied and written. If the cut came after step 3, the two slots change places, so have both records of step 3 ready: one for slot A, one for slot B.

This way the named slot always has a complete pair that the installed U-Boot accepts. If neither pair is known to be good, or a U-Boot write failed, stay in the flasher until it is repaired. After USB is removed only automatic slot fallback remains.

#### Main risks

| Risk | Mitigation |
|---|---|
| A U-Boot container with a higher `anti-rollback-version` burns the eFuse for good | `check_uboot.py` before the session, `opendot-flash` before every write of `uboot_*`: only 2 is accepted |
| A power cut between the two writes of a stamped pair | both loaders are sound then, only different. `write-pair` goes on, `rollback begin` goes back; both are tested on the synthetic NAND |
| A hardware check leaves `misc` or a loader changed | `block write` and `bench break` need a saved state of this unit first, and `bench restore` brings back exactly that |
| The wrong Echo is on the bench | `opendot-flash attach` compares the fingerprint of the unit and writes nothing without it |
| U-Boot write leaves a unit that BL2 cannot start | USB recovery tested in step 1. Without a stamp: one copy at a time, with the stop rule in step 9. With `write-pair`: both copies change before the first cold start, so USB is the only way back, and it is proven again directly before the command. The RAM test in step 8 covers slot selection only |
| An enforcing U-Boot meets an unsigned or gzip FIT and refuses it | both slots hold signed FITs before step 9, checked offline and by readback. The way back restores U-Boot first |
| A flashed file differs from the approved package | the Echo refuses every update and only USB repairs it. Steps 4 and 7 compare with `SHA256SUMS` |
| Amplifier limits fail to apply, the new kernel registers no sound card and the microphones disappear too | step 5 checks the card in a trial, before slot A changes |
| New U-Boot applies stricter slot eligibility (`d5ade45`) and rejects a record that the old one accepted | the record from step 7 marks both slots bootable, and the dry run in step 8 reads it with the new code |
| Wi-Fi settings damaged in `userdata` | both slots read the same file, so fallback does not help. Step 3 leaves `techo5-linux/` untouched, step 5 checks it |
| A power cut during a `ubiupdatevol` hits the volume table and BL2 no longer finds `uboot_*` | during the session USB repairs it. Afterwards nothing repairs it, so the case stays open and no OTA runs without USB until steps 0 to 7 of "Writes to NAND" have passed |
| `cache` still has an update marker when guarded Linux starts | the guard refuses `ubiupdatevol`, so no update could ever be committed. Steps 4, 6 and 7 require `upd_marker` 0 in the flasher |
| Unfinished branch goes in under time pressure | speaker and voice can come later over Wi-Fi. Steps 3 to 17 need only the guard, the installer and U-Boot |

## 4. Decisions for Jakub

| # | Decision | Recommendation |
|---|---|---|
| 1 | Start A0 now? | Yes. It writes nothing and is undone by a power cycle |
| 2 | Continue to voice in RAM (A1), or wait for B? | Wait for B if the session is planned soon. A1 needs a separate Mute variant that B makes unnecessary |
| 3 | Approve the attended Mute polarity and latency measurement? | Yes. Both options need it |
| 4 | If A1: accept Mute detection through evdev and digital silence only? | Only after the measurement, and for the button before any wake word |
| 5 | Which speaker plays replies, by event or by direct action? | Event |
| 6 | Which machine deploys, and may it keep the SSH and API keys unattended? | By hand first, timer later |
| 7 | When to solder? | Only when every item in "Before soldering" is ticked |
| 8 | Development or signed U-Boot? | Decide before the session. Changing it later needs USB again. The FITs are signed in both cases |
| 9 | Writable store for Wi-Fi and keys? | Design it before the session, or accept USB for every such change |
| 10 | Leave a USB connector on the unit? | Yes. It covers everything the guard keeps closed. Without it, steps 0 to 7 of "Writes to NAND" are required before the case is closed |
| 11 | Measure BL2's choice between `uboot_a` and `uboot_b` (Q5) during the session? | Only if a later U-Boot update over Wi-Fi is wanted. It adds risk and time |
| 12 | End the agent of 21 December before A0, if it still runs? | Yes, under the Echo lock. It blocks port 6053, and Home Assistant loses its values until A0 runs |

Speaker playback stays disabled in both options until the conditions in [audio.md](audio.md) are met and accepted.

## 5. What this review did not verify

- The state of the unit tonight. The installed state is taken from the records of 18 to 21 December.
- The contents of the PR #14 root file system beyond its build configuration.
- The code of the four branches and of the integrated candidate. Only the parts named here were read. The candidate was still changing.
- The Home Assistant routing on a running instance.
- December's flasher on the Mac. Another agent checked it there on 22 December and reported the contents given above. This thread has no access to the Mac.
- The new flasher on hardware. It has run only in QEMU ([usb-flasher-kit.md](usb-flasher-kit.md#what-qemu-does-not-show)).
- That the installed U-Boot starts a signed, uncompressed FIT on hardware. This follows from its source only.
- The OTA packaging, approval and controller steps. They describe `t3-hp/ota-cannoli-installer` as it was before the merge; [ota-device.md](ota-device.md) and [ota-home-assistant.md](ota-home-assistant.md) are the current source.
