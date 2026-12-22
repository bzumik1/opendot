# UL9 RAM bundle

A bundle that runs from RAM on the system that is already installed on the bench unit, for two tests that need no new image: the Mute trace (stage A) and the satellite agent against Home Assistant without a microphone (stage B). Nothing is written to NAND and nothing is installed. The unit has no USB and no TECHO5 fallback, so the worst case of every step below is a power cycle, which clears everything the bundle did.

The builder `tools/build-ul9-ram-bundle.py` produces the bundle and `tools/test-build-ul9-ram-bundle.sh` tests the builder. This page and the generated `PROCEDURE.md` in the bundle carry the same steps. The test fails if their headings or commands differ.

## Building the bundle

Inputs are named by path and by hash, and the builder refuses anything that does not match:

- the system image whose `libasound.so.2` the trace program links against (the reviewed TI button image listed in [docs/ul9-assist.md](ul9-assist.md)), with its SHA-256;
- the satellite build of `opendot-agent`, with its SHA-256. It must be the `--features satellite` build with `opendot_ul9`: the builder looks for the `--voice ul9` mode, the `unverified microphone mute switch` refusal and the encryption key options, and refuses any simulation or lab build;
- a Buildroot output directory `OUT` with the cross compiler (`OUT/build/host/bin/aarch64-linux-gcc`), with the SHA-256 of the compiler wrapper it resolves to, and `unsquashfs`;
- the container image `opendot-buildroot:latest` (or `--container`), which must exist locally. The compiler runs in it with `--network none`, a read-only root and no capabilities, and the Buildroot output mounted read-only at `/out`.

```sh
tools/build-ul9-ram-bundle.py --system-image /abs/system-cannoli-base.sqfs --system-sha256 <system-sha256> --agent /abs/opendot-agent-satellite --agent-sha256 <agent-sha256> --build-root /abs/OUT --compiler-sha256 <compiler-sha256> --unsquashfs /abs/OUT/build/host/bin/unsquashfs /abs/fresh/output
QEMU_AARCH64=/abs/qemu-aarch64 tools/test-build-ul9-ram-bundle.sh /abs/system-cannoli-base.sqfs /abs/opendot-agent-satellite /abs/OUT
```

`QEMU_AARCH64` is optional; with it the test also starts the three programs up to their usage text. `TMPDIR` must be an absolute path.

The output directory must not exist. The parent must be owned by the caller and not writable by group or other. The result is a 0700 directory with `ul9-session`, `ul9-mute-trace`, `opendot-agent-satellite` (0700), `opendot-ul9-ram.tar`, `SHA256SUMS` and `PROCEDURE.md` (0600). The tar is deterministic: sorted names, modification time 0, owner 0, and `binaries.sha256` inside. The same inputs give the same bytes. The builder refuses private key headers, API key lines, key files in the system image and address-like text in the procedure. The bundle holds no key, name, address, MAC address or Amazon binary; the API key is made at run time and copied to RAM (step 5). Output under `out/` stays ignored by git.

`ul9-session` is built with `-DUL9_MUTE_TRACE` (child `./ul9-mute-trace`, limit 60 s) and statically. `ul9-mute-trace` is linked dynamically against the `libasound.so.2` of the pinned image, because the build tree has no static library; step 3 compares it with the library on the unit. The agent is copied unchanged.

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

Expected: `<tar-sha256>  opendot-ul9-ram.tar`; then `OK` for `ul9-session`, `ul9-mute-trace` and `opendot-agent-satellite`; then the four files owned by uid 0 with `-rwx------` on the three programs. Stop on any other hash.

## 3. Stage A check

Read-only. It opens the control device read-only, reads the kernel log and checks the sound card and ADC identity, all 112 route switches and the channel controls. It writes nothing. The second command only proves that the trace program starts with the unit's own sound library: it prints its usage and exits with 2 before it touches any device.

```sh
unit 'cd /run/ul9-ram && ./ul9-session check'
unit 'cd /run/ul9-ram && ./ul9-mute-trace x; echo rc=$?'
unit 'sha256sum /usr/lib/libasound.so.2.0.0'
```

Expected: `ul9-session: result=check-passed writes=0 routes=112`; then `usage: ul9-mute-trace` and `rc=2`; then a library hash. The bundle was linked against a library with hash `<libasound-sha256>`. A different hash is not a failure by itself, but write it into the `Done` comment.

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
