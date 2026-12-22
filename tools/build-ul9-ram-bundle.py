#!/usr/bin/env python3
import argparse
import ctypes
import hashlib
import importlib.util
import io
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile


LOADER = "/lib/ld-musl-aarch64.so.1"
SOURCES = ("ul9-session.c", "ul9-kmsg.h", "ul9-mute-trace.c")
BINARIES = ("ul9-session", "ul9-mute-trace", "opendot-agent-satellite")
TAR = "opendot-ul9-ram.tar"
INNER = "binaries.sha256"
REQUIRED = (b"--voice synthetic|ul9", b"--voice ul9", b"unverified microphone mute switch",
            b"UL9 unavailable", b"--encryption-key-file", b"--mdns", b"--name-file",
            b"microphone: refused, ")
FORBIDDEN = (b"simulated-satellite", b"--voice synthetic|simulated-ul9",
             b"simulated-peripherals", b"--peripherals", b"--ring-history", b"--weekly-lab",
             b"--output simulated")
KEY_FILES = {"api.key", "boot.seed", "observe.key", "authorized_keys"}
KEY_PATTERNS = (re.compile(rb"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----"),
                re.compile(rb"(?m)^[0-9A-Fa-f]{2}(?::[0-9A-Fa-f]{2}){5} [A-Za-z0-9+/]{43}=$"))
PERSONAL = (re.compile(rb"\b\d{1,3}(?:\.\d{1,3}){3}\b"),
            re.compile(rb"\b[0-9A-Fa-f]{2}(?::[0-9A-Fa-f]{2}){5}\b"))
LIBASOUND = "usr/lib/libasound.so.2.0.0"
LIBS = {
    "ul9-session": [],
    "ul9-mute-trace": ["libasound.so.2", "libc.so"],
    "opendot-agent-satellite": ["libasound.so.2", "libc.so", "libgcc_s.so.1"],
}
WORK_IMAGE_FILES = ("lib/ld-musl-aarch64.so.1", LIBASOUND)


def load_assist():
    sys.dont_write_bytecode = True
    path = Path(__file__).resolve().with_name("build-ul9-assist.py")
    spec = importlib.util.spec_from_file_location("build_ul9_assist", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


assist = load_assist()
require, digest, publish = assist.require, assist.digest, assist.publish


def sha_arg(value):
    if not re.fullmatch(r"[0-9a-f]{64}", value):
        raise argparse.ArgumentTypeError("expected 64 lowercase hex digits")
    return value


def run(command, **kwargs):
    return subprocess.run(command, check=True, **kwargs)


def check_path(path, what):
    require(path.is_absolute() and path.resolve(strict=True) == path and path.is_file(),
            f"expected canonical regular {what}")


def refuse_key_like(data, what):
    for pattern in KEY_PATTERNS:
        require(not pattern.search(data), f"key-like content in {what}")


def verify_agent_content(data):
    for token in REQUIRED:
        require(token in data, "not the satellite build of the agent")
    for token in FORBIDDEN:
        require(token not in data, "simulation or lab build of the agent")
    refuse_key_like(data, "agent")


def verify_elf(path, name):
    info = path.lstat()
    require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1
            and info.st_uid == os.geteuid(), f"unsafe {name}")
    elf = run(["readelf", "-W", "-h", "-l", "-d", path], capture_output=True, text=True)
    require(not elf.stderr, f"malformed ELF {name}")
    header = elf.stdout
    dynamic = bool(LIBS[name])
    for field, value in [("Class", "ELF64"), ("Data", "2's complement, little endian"),
                         ("Machine", "AArch64"), ("Type", "DYN" if dynamic else "EXEC")]:
        require(re.search(rf"^ +{field}: +{value}\b", header, re.M), f"unexpected ELF {name}")
    loaders = re.findall(r"Requesting program interpreter: ([^\]]+)", header)
    needed = re.findall(r"\(NEEDED\).*?\[([^\]]+)\]", header)
    require(loaders == ([LOADER] if dynamic else []) and sorted(needed) == LIBS[name]
            and not re.search(r"\((?:RUNPATH|RPATH)\)", header), f"unexpected runtime {name}")
    if not dynamic:
        require("INTERP" not in header and "DYNAMIC" not in header, "expected static ELF")
    path.chmod(0o700)


def image_listing(unsquashfs, image):
    listing = run([unsquashfs, "-processors", "1", "-ll", image],
                  capture_output=True, text=True).stdout
    names = {line.split(" squashfs-root/", 1)[-1].split(" -> ")[0] for line in listing.splitlines()
             if " squashfs-root/" in line}
    require(names, "empty image listing")
    for name in names:
        base = name.rsplit("/", 1)[-1]
        require(base not in KEY_FILES and not re.fullmatch(r"dropbear_\w+_host_key", base),
                "key-like file in the system image")
    for needed in WORK_IMAGE_FILES + ("usr/bin/opendot-agent-ul9",):
        require(needed in names, f"system image lacks {needed}")


def extract(unsquashfs, image, member, target):
    with target.open("xb") as stream:
        run([unsquashfs, "-processors", "1", "-cat", image, member], stdout=stream)


def compile_all(args, work, libdir, tools):
    container = [
        "docker", "run", "--rm", "--network", "none", "--pull", "never", "--cap-drop", "ALL",
        "--security-opt", "no-new-privileges", "--read-only", "--ipc=none",
        "--tmpfs", "/tmp", "-v", f"{args.build_root}:/out:ro", "-v", f"{work}:{work}",
        "-w", str(work), args.container]
    gcc = "/out/build/host/bin/aarch64-linux-gcc"
    common = ["-std=gnu11", "-Wall", "-Wextra", "-Werror", "-O2", "-s",
              "-Wl,--build-id=none", f"-ffile-prefix-map={work}=."]
    run(container + [gcc, *common, "-static", "-DUL9_MUTE_TRACE",
                     "-o", "ul9-session", "ul9-session.c"])
    run(container + [gcc, *common, "-pthread", "-o", "ul9-mute-trace", "ul9-mute-trace.c",
                     f"-L{libdir}", "-l:libasound.so.2"])
    version = run(container + [gcc, "--version"], capture_output=True, text=True)
    image_id = run(["docker", "image", "inspect", "--format", "{{.Id}}", args.container],
                   capture_output=True, text=True).stdout.strip()
    return version.stdout.splitlines()[0], image_id


def tar_bytes(files):
    sums = "".join(f"{digest(path)}  {name}\n" for name, path in files).encode()
    members = [(name, path.read_bytes(), 0o700) for name, path in files]
    members.append((INNER, sums, 0o600))
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w", format=tarfile.USTAR_FORMAT) as archive:
        for name, data, mode in sorted(members):
            info = tarfile.TarInfo(name)
            info.size, info.mode, info.mtime = len(data), mode, 0
            info.uid = info.gid = 0
            info.uname = info.gname = ""
            archive.addfile(info, io.BytesIO(data))
    return buffer.getvalue()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--system-image", type=Path, required=True)
    parser.add_argument("--system-sha256", type=sha_arg, required=True)
    parser.add_argument("--agent", type=Path, required=True)
    parser.add_argument("--agent-sha256", type=sha_arg, required=True)
    parser.add_argument("--build-root", type=Path, required=True)
    parser.add_argument("--compiler-sha256", type=sha_arg, required=True)
    parser.add_argument("--container", default="opendot-buildroot:latest")
    parser.add_argument("--unsquashfs", default="unsquashfs")
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    image, agent, out, root = args.system_image, args.agent, args.output, args.build_root
    check_path(image, "system image")
    check_path(agent, "agent")
    require(root.is_absolute() and root.resolve(strict=True) == root and root.is_dir(),
            "expected canonical build root")
    require(out.is_absolute() and out.name not in ("", "..")
            and out.parent.resolve(strict=True) == out.parent
            and not os.path.lexists(out), "expected fresh canonical output")
    parent = out.parent.stat()
    require(parent.st_uid == os.geteuid() and not parent.st_mode & 0o022,
            "unsafe output parent")
    gcc = root / "build/host/bin/aarch64-linux-gcc"
    require(gcc.is_file() and digest(gcc.resolve(strict=True)) == args.compiler_sha256,
            "compiler digest mismatch")
    tools = Path(__file__).resolve().parent
    os.umask(0o077)
    os.environ["LC_ALL"] = "C"
    os.environ["SOURCE_DATE_EPOCH"] = "0"
    with tempfile.TemporaryDirectory(dir=out.parent) as tmp:
        tmp = Path(tmp)
        os.environ["TMPDIR"] = str(tmp)
        snapshot = tmp / "image.sqfs"
        shutil.copyfile(image, snapshot)
        require(digest(snapshot) == args.system_sha256, "system image digest mismatch")
        agent_copy = tmp / "agent"
        shutil.copyfile(agent, agent_copy)
        require(digest(agent_copy) == args.agent_sha256, "agent digest mismatch")
        verify_agent_content(agent_copy.read_bytes())
        image_listing(args.unsquashfs, snapshot)
        work = tmp / "work"
        libdir = work / "lib"
        libdir.mkdir(parents=True, mode=0o700)
        extract(args.unsquashfs, snapshot, LIBASOUND, libdir / "libasound.so.2")
        libasound = digest(libdir / "libasound.so.2")
        sources = {}
        for name in SOURCES:
            data = (tools / name).read_bytes()
            (work / name).write_bytes(data)
            sources[name] = hashlib.sha256(data).hexdigest()
        compiler, container_id = compile_all(args, work, libdir, tools)
        shutil.copyfile(agent_copy, work / "opendot-agent-satellite")
        files = []
        for name in BINARIES:
            path = work / name
            verify_elf(path, name)
            refuse_key_like(path.read_bytes(), name)
            files.append((name, path))
        require(b"./ul9-mute-trace" in (work / "ul9-session").read_bytes()
                and b"./ul9-energy" not in (work / "ul9-session").read_bytes(),
                "ul9-session is not the mute trace variant")
        bundle = tmp / "bundle"
        bundle.mkdir(mode=0o700)
        for name, path in files:
            shutil.copyfile(path, bundle / name)
            (bundle / name).chmod(0o700)
        archive = bundle / TAR
        archive.write_bytes(tar_bytes([(n, bundle / n) for n in BINARIES]))
        archive.chmod(0o600)
        values = {
            "TAR_SHA": digest(archive),
            "SESSION_SHA": digest(bundle / "ul9-session"),
            "TRACE_SHA": digest(bundle / "ul9-mute-trace"),
            "AGENT_SHA": digest(bundle / "opendot-agent-satellite"),
            "SYSTEM_SHA": args.system_sha256,
            "LIBASOUND_SHA": libasound,
            "COMPILER_SHA": args.compiler_sha256,
            "COMPILER": compiler,
            "CONTAINER_ID": container_id,
            "SRC_SESSION_SHA": sources["ul9-session.c"],
            "SRC_KMSG_SHA": sources["ul9-kmsg.h"],
            "SRC_TRACE_SHA": sources["ul9-mute-trace.c"],
        }
        text = PROCEDURE
        for key, value in values.items():
            text = text.replace("@@" + key + "@@", value)
        require(not re.search(r"@@[A-Z_]+@@", text), "unfilled placeholder")
        data = text.encode()
        for pattern in PERSONAL:
            require(not pattern.search(data.replace(b"0.0.0.0", b"")), "address-like text in the procedure")
        refuse_key_like(data, "procedure")
        (bundle / "PROCEDURE.md").write_bytes(data)
        (bundle / "PROCEDURE.md").chmod(0o600)
        names = sorted(p.name for p in bundle.iterdir())
        sums = "".join(f"{digest(bundle / n)}  {n}\n" for n in names)
        (bundle / "SHA256SUMS").write_text(sums)
        (bundle / "SHA256SUMS").chmod(0o600)
        publish(bundle, out)
    sys.stdout.write(sums)


PROCEDURE = r"""# UL9 RAM bundle: procedure

This bundle runs from RAM on the system that is already installed on the bench unit. It writes nothing to NAND, installs nothing and starts no service. The system on the unit is an older image on the PR #22 kernel, so every step below starts with a check.

## Contents

| File | SHA-256 |
| --- | --- |
| `opendot-ul9-ram.tar` | `@@TAR_SHA@@` |
| `ul9-session` (mute trace variant, static) | `@@SESSION_SHA@@` |
| `ul9-mute-trace` (links the unit's `libasound.so.2`) | `@@TRACE_SHA@@` |
| `opendot-agent-satellite` | `@@AGENT_SHA@@` |

Inputs: system image `@@SYSTEM_SHA@@` (its `usr/lib/libasound.so.2.0.0`, the library `ul9-mute-trace` is linked against, has `@@LIBASOUND_SHA@@`); sources `ul9-session.c` `@@SRC_SESSION_SHA@@`, `ul9-kmsg.h` `@@SRC_KMSG_SHA@@`, `ul9-mute-trace.c` `@@SRC_TRACE_SHA@@`; compiler wrapper `@@COMPILER_SHA@@` (`@@COMPILER@@`); build container `@@CONTAINER_ID@@`. `SHA256SUMS` covers every other file in this directory. The tar holds the three programs and `binaries.sha256`, so the unit can check them with `sha256sum -c`.

## What the stages do

- Stage A (steps 3 and 4): `ul9-session` switches on the eight controls the capture path needs, runs `ul9-mute-trace` and restores the controls. While you press Mute four times it records timings and zero-run facts only. No audio is stored.
- Stage B (step 5): `opendot-agent-satellite` serves the ESPHome native API with an encrypted key that you copy into RAM at run time. It proves discovery, key, name, connection and reconnect against Home Assistant. The key and the name are not in this bundle.

## What stage B cannot do

Stage B cannot run an Assist session, on any kernel. The microphone gate in the agent is closed on purpose: `tools/micprobe/src/hardware/switch.rs` sets `VERIFIED` to `Evidence::NONE`, so `HardwareSwitch::prepare` returns `unverified microphone mute switch` before the input or the mixer is opened. The agent logs `microphone: refused` and tries again with a backoff. Opening the gate needs recorded evidence about the Mute switch, a source change and a new agent build. This bundle does not bypass it. There is also no wake word model in the bundle, so even with an open gate only the Action button could start Assist.

A real microphone test on this unit would also need what the older kernel and system are not known to have:

- the I2C device `3-0008` bound to the `amzn_cpld` driver, with the `mute_diag`, `mute_irq_faults` and `mute_gpio_fault` attributes from the `mute_diag` patches;
- the gpio-keys input device for the Mute switch;
- the sound card at index 0 with id `mtsndcard`, name `mt-snd-card`, and the capture device `hw:0,9,0`;
- the route controls and the `tlv320adc5140` ADC on `3-004c` (`ul9-session check` proves these);
- a wake word model, and a mic-verified `VERIFIED` in the agent.

Stage A shows which of these the unit has. Do not infer the rest.

## 0. Before anything

Nothing here runs without all of these, written in your own thread:

- An independent review by `reviewer` of this procedure and of the hashes below, and Jakub's approval for the bench unit. This unit has no USB and no TECHO5 fallback, so the only way back from a hang is cutting the power.
- Context below about 120 k. The Echo lock is free: `status` shows `free`.
- A `Start` comment on issue #1 that says what runs and the way back (step 7).

The shell on the machine that holds the bundle needs `BENCH_IDENTITY` (the private key file) and `BENCH_KNOWN_HOSTS` (the pinned host key file). `W` is the absolute path of the bundle directory, and every command runs from the root of the repository checkout. ECHO stands for the unit's address and is never written into the repository or on GitHub.

`tools/echo-lock.sh` uses plain `ssh`, not `unit()`. So `ssh -o BatchMode=yes root@ECHO true` must already work from that machine's own ssh configuration, with the same key and the same pinned host key. If it does not, `status` and `acquire` fail and the procedure stops here. Do not turn off host key checking and do not run without the lock.

```sh
unit() { ssh -F /dev/null -T -i "$BENCH_IDENTITY" -o BatchMode=yes -o ConnectTimeout=10 -o ServerAliveInterval=5 -o ServerAliveCountMax=3 -o PreferredAuthentications=publickey -o IdentitiesOnly=yes -o IdentityAgent=none -o ClearAllForwardings=yes -o StrictHostKeyChecking=yes -o UpdateHostKeys=no -o GlobalKnownHostsFile=/dev/null -o UserKnownHostsFile="$BENCH_KNOWN_HOSTS" -o HostKeyAlgorithms=ssh-ed25519 -o HostKeyAlias=opendot-bench root@ECHO "$@"; }
(cd "$W" && sha256sum -c SHA256SUMS)
tools/echo-lock.sh root@ECHO status
tools/echo-lock.sh root@ECHO acquire "<agent> · ul9 ram bundle"
```

Stop if `sha256sum -c` prints anything but `OK`, or if the lock is held. A held lock means wait or ask Jakub, never break it.

## 1. RAM directory and baseline

Everything except the `mkdir` only reads. The directory lives on the RAM file system and disappears at the next power cycle. A failing `mkdir` means a previous run left its directory: stop and look.

```sh
unit 'mkdir -m 0700 /run/ul9-ram && echo created'
unit 'uname -r; grep -E "^(MemTotal|MemAvailable):" /proc/meminfo'
unit 'cat /proc/mounts' > "$W/baseline-mounts.txt"
unit 'grep -E " (/run|/tmp) " /proc/mounts'
unit 'for f in /proc/asound/card0/pcm*/sub*/status; do echo "$f: $(cat "$f")"; done' > "$W/baseline-pcm.txt"
grep -v ': closed$' "$W/baseline-pcm.txt"
unit 'for p in /proc/[0-9]*; do ls -l "$p"/fd 2>/dev/null | grep -q /dev/snd && echo "$p $(cat "$p"/comm)"; done'
unit 'amixer -c 0 contents' > "$W/baseline-amixer.txt"
unit 'grep -iE ":17A[56] " /proc/net/tcp /proc/net/tcp6'
unit 'ps w | grep "opendot-agent" | grep -v grep'
unit 'for f in /sys/class/ubi/ubi0/volumes_count /sys/class/ubi/ubi0/bad_peb_count /sys/class/ubi/ubi0/max_ec; do echo "$f $(cat $f)"; done; for d in /sys/class/ubi/ubi0_*; do echo "$d $(cat $d/name) $(cat $d/corrupted) $(cat $d/upd_marker)"; done' > "$W/baseline-ubi.txt"
```

Expected, in order: `created`; a kernel release and a `MemAvailable` of at least 32768 kB; `/run` (and `/tmp`) listed as `tmpfs` without `noexec`; no line from the `grep -v` on the PCM status file (every substream is `closed`); no process listed as holding a sound device; a non-empty `baseline-amixer.txt`; the agent of the installed system, see below; a non-empty `baseline-ubi.txt`.

The installed system always runs its own agent on port 6053 (0x17A5). Leave it running. `0100007F:17A5` means that it has no API key and listens on loopback only: both stages can run. `00000000:17A5` means that it has a key and announces itself: run stage A only and skip step 5, because a second agent would announce the same hardware address to Home Assistant. Any line with `:17A6` means that port 6054, which stage B needs, is taken: skip step 5 as well.

Stop if any of these differs. Stage A needs a quiet system, because its kernel log monitor treats any other audio, I2C or interrupt message as a fault. If something holds the sound device, stopping that service is a separate change that needs its own review: do not do it here. The sysfs names in the UBI line are the kernel's, not checked against this unit: if one is missing, adapt the line and record that you did.

## 2. Copy and verify

The tar goes over the ssh channel, so nothing depends on scp or sftp on the unit, and is checked on the unit.

```sh
unit 'cat > /run/ul9-ram/opendot-ul9-ram.tar' < "$W/opendot-ul9-ram.tar"
unit 'cd /run/ul9-ram && sha256sum opendot-ul9-ram.tar'
unit 'cd /run/ul9-ram && tar -xf opendot-ul9-ram.tar && sha256sum -c binaries.sha256'
unit 'ls -ln /run/ul9-ram'
```

Expected: `@@TAR_SHA@@  opendot-ul9-ram.tar`; then `OK` for `ul9-session`, `ul9-mute-trace` and `opendot-agent-satellite`; then the four files owned by uid 0 with `-rwx------` on the three programs. Stop on any other hash.

## 3. Stage A check

Read-only. It opens the control device read-only, reads the kernel log and checks the sound card and ADC identity, all 112 route switches and the channel controls. It writes nothing. The second command only proves that the trace program starts with the unit's own sound library: it prints its usage and exits with 2 before it touches any device.

```sh
unit 'cd /run/ul9-ram && ./ul9-session check'
unit 'cd /run/ul9-ram && ./ul9-mute-trace x; echo rc=$?'
unit 'sha256sum /usr/lib/libasound.so.2.0.0'
```

Expected: `ul9-session: result=check-passed writes=0 routes=112`; then `usage: ul9-mute-trace` and `rc=2`; then a library hash. The bundle was linked against a library with hash `@@LIBASOUND_SHA@@`. A different hash is not a failure by itself, but write it into the `Done` comment.

Stop on any `refused` or `failed` result or any other exit code. Exit codes of the session are 0 ok, 2 usage, 10 refused, 11 failed, 12 restore failed or unconfirmed.

## 4. Stage A trial

The trial writes eight mixer controls to 1 (`CH1_ASI_EN Switch` to `CH4_ASI_EN Switch`, then `O26 I42 Switch` to `O29 I45 Switch`), starts the trace program, and puts them back in reverse order. Nobody speaks and nothing plays.

```sh
unit 'cd /run/ul9-ram && ( ./ul9-session trial 2>&1 >trace.out; echo "rc=$?" >trace.rc ) | tee trace.err'
```

The unit must be unmuted when you start. When `ul9-mute-trace: capture running, press Mute now` appears, press the Mute button four times with about 6 seconds between presses: mute, unmute, mute, unmute. Leave the unit unmuted. The capture ends after 45 seconds with `ul9-mute-trace: capture finished`. Keep the ssh session open until the prompt returns. If the connection drops, the run goes on without you: it ends by itself within about 70 seconds and restores the controls, so wait that long before you look.

```sh
unit 'cat /run/ul9-ram/trace.rc; cat /run/ul9-ram/trace.out' | tee "$W/trace.out"
unit 'amixer -c 0 contents' > "$W/after-amixer.txt"
diff "$W/baseline-amixer.txt" "$W/after-amixer.txt"
```

Expected: the last line of the live output is `ul9-session: result=ok restore=verified writes=16 signal=0`; `rc=0`; the report ends with a line beginning `complete presses=`; no difference between the two mixer files.

Stop and go to step 7 if the result is anything else, if `restore=` is not `verified`, if the exit code is 10, 11 or 12, if the output names a kernel message fault or `kmsg events incomplete`, or if the mixer files differ. Do not repeat the trial before the cause is understood.

## 5. Stage B agent

Stage B shows that the satellite agent finds the network, takes its key, announces its name and connects to and reconnects with Home Assistant. It cannot run Assist: see "What stage B cannot do". Do not run it at the same time as stage A.

On the machine that holds the bundle, make a key for the unit's wlan0 address (read it on the unit with `cat /sys/class/net/wlan0/address`, in capital letters) and keep it outside every git tree. Show it only to enter it in Home Assistant. Never paste it or the address into a comment, an issue or a PR.

```sh
tools/opendot-api-key.sh new "$MAC" "$KEYFILE"
tools/opendot-api-key.sh show "$KEYFILE"
unit 'umask 077; cat > /run/ul9-ram/api.key' < "$KEYFILE"
unit 'ls -ln /run/ul9-ram/api.key'
unit 'cd /run/ul9-ram && umask 077 && ( ./opendot-agent-satellite serve --interface wlan0 --listen 0.0.0.0:6054 --encryption-key-file /run/ul9-ram/api.key --mdns wlan0 --name ul9-ram-test --voice ul9 </dev/null >agent.log 2>&1 & echo $! >agent.pid )'
unit 'sleep 10; cat /run/ul9-ram/agent.log'
```

Expected in the log: `advertising ul9-ram-test over mDNS on wlan0`; `serving the ESPHome native API as ul9-ram-test on 0.0.0.0:6054`; and one line `microphone: refused, …; trying again`. The agent keeps trying with a backoff but logs the same reason only once an hour. The reason is either the closed mute gate, with `unverified microphone mute switch`, or an earlier one if the unit has no usable Mute input device, for example `no gpio-keys input found`. Both are expected and correct, not a fault. The key file must be mode 0600 and one line, or the agent refuses to start.

Now Jakub adds the device in Home Assistant with the shown key: the discovered `ul9-ram-test`, or by the unit's address with port 6054, not the default 6053. Expected log lines: `connected`. Then he removes the entry or reloads the integration; expected: `closed (` and a later `connected` again. Look at the log after each step:

```sh
unit 'tail -n 20 /run/ul9-ram/agent.log'
```

Stop the agent when the test is over, and check that it is gone:

```sh
unit 'kill -TERM "$(cat /run/ul9-ram/agent.pid)"; sleep 4; tail -n 5 /run/ul9-ram/agent.log'
unit 'kill -0 "$(cat /run/ul9-ram/agent.pid)"'
```

Expected: the second command prints `No such process`. Stop and go to step 7 if the agent does not exit, if it serves without the key, or if the unit becomes unreachable.

## 6. Verify nothing was written and clean up

The bundle writes only to the RAM directory and to the eight controls, which the session restores. Compare the mounts and the UBI state with the baseline: any difference is a stop.

```sh
unit 'cat /proc/mounts' > "$W/after-mounts.txt"
diff "$W/baseline-mounts.txt" "$W/after-mounts.txt"
unit 'for f in /sys/class/ubi/ubi0/volumes_count /sys/class/ubi/ubi0/bad_peb_count /sys/class/ubi/ubi0/max_ec; do echo "$f $(cat $f)"; done; for d in /sys/class/ubi/ubi0_*; do echo "$d $(cat $d/name) $(cat $d/corrupted) $(cat $d/upd_marker)"; done' > "$W/after-ubi.txt"
diff "$W/baseline-ubi.txt" "$W/after-ubi.txt"
unit 'cat /run/ul9-ram/agent.log' > "$W/agent.log"
unit 'rm -rf /run/ul9-ram'
unit 'ls /run/ul9-ram'
```

Expected: no output from either `diff` (`max_ec` may rise only if the unit erased a block on its own, which a RAM-only run cannot cause: treat a rise as a stop), and `No such file or directory` from the last command. Keep `trace.out`, `agent.log` and the baseline files on the bundle machine, outside git. Remove the key file when the test is done.

## 7. If something goes wrong

Use this when a step stops or the output is unexpected. Everything runs from RAM, so a power cycle undoes all of it.

Look first, read-only:

```sh
unit 'ps w | grep -E "ul9-(session|mute-trace)|opendot-agent-satellite" | grep -v grep'
unit 'amixer -c 0 contents' > "$W/now-amixer.txt"
diff "$W/baseline-amixer.txt" "$W/now-amixer.txt"
```

- The connection dropped during the trial: wait 70 seconds, because the session ends the trace program after 60 seconds at the latest and restores the controls on its own. If the session itself was killed with SIGKILL, nothing restores the controls: go to the next point. If the processes are gone and the diff is empty, nothing is left to do.
- The controls differ from the baseline: set the eight controls back to 0 in reverse order, then compare again. Run this only with the lock held and with the same review that covers the trial.

```sh
unit 'amixer -c 0 cset name="O29 I45 Switch" 0; amixer -c 0 cset name="O28 I44 Switch" 0; amixer -c 0 cset name="O27 I43 Switch" 0; amixer -c 0 cset name="O26 I42 Switch" 0'
unit 'amixer -c 0 cset name="CH4_ASI_EN Switch" 0; amixer -c 0 cset name="CH3_ASI_EN Switch" 0; amixer -c 0 cset name="CH2_ASI_EN Switch" 0; amixer -c 0 cset name="CH1_ASI_EN Switch" 0'
unit 'amixer -c 0 contents' > "$W/now-amixer.txt"
diff "$W/baseline-amixer.txt" "$W/now-amixer.txt"
```

- The agent still runs: `unit 'kill -TERM "$(cat /run/ul9-ram/agent.pid)"'`, wait 4 seconds and look at the process list again. A `kill -KILL` on the PID read from `agent.pid` is the last resort.
- The unit does not answer: ask Jakub to cut the power. A power cycle clears the RAM directory and every mixer setting; no file on NAND was written. The unit starts the system that is installed. There is no USB path for this unit.
- Mounts or UBI state differ from the baseline in step 6: do not continue and do not try to repair them. Write down both files and give them to Jakub.

When nothing of the bundle runs any more and the unit answers, keep the logs and remove the RAM directory, which also holds a copy of the API key:

```sh
unit 'cat /run/ul9-ram/trace.err /run/ul9-ram/trace.out /run/ul9-ram/trace.rc' > "$W/stopped-trace.txt"
unit 'cat /run/ul9-ram/agent.log' > "$W/stopped-agent.log"
unit 'rm -rf /run/ul9-ram'
```

A file that a stage did not create gives `No such file or directory`, which is fine. After a power cycle the directory is already gone. Remove the key file on the bundle machine too if the test is not repeated.

After any stop, still do step 8, and say in the `Done` comment what stopped and what state the unit is in.

## 8. Release the lock

```sh
tools/echo-lock.sh root@ECHO release "<agent> · ul9 ram bundle"
```

Then post `Done` on issue #1: the bundle hashes, which stages ran, the results, and the way back (power cycle; nothing was written to NAND). No address, MAC address, serial number or key goes into the comment.
"""


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        raise SystemExit(str(error))
