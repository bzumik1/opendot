# Supervising a bench run of the agent

`tools/bench-supervise.rs` is a static helper for a temporary smoke test that runs the agent from RAM, for example on an Echo whose BusyBox has no `timeout` and no `nc`. It starts `./opendot-agent` and makes sure that no agent outlives the test. It is not part of the image and not a service.

It starts exactly this, in its working directory, and takes no arguments:

```
./opendot-agent serve --mac 02:00:00:00:00:01 --listen 127.0.0.1:26053 --voice synthetic --encryption-key-file ./key
```

`./key` is a key file made by `tools/opendot-api-key.sh new 02:00:00:00:00:01 FILE` outside the repository. The agent writes its log to the inherited stderr and its console reads the inherited stdin, so `start`, `stop`, `mute` and `status` ([voice-satellite.md](voice-satellite.md)) work as without the helper.

## Build

```
source /workspace/opendot-toolchain/env.sh
rustc --edition 2024 -C opt-level=2 -C panic=abort -C strip=symbols -C target-feature=+crt-static -C linker=rust-lld --target aarch64-unknown-linux-musl -o bench-supervise tools/bench-supervise.rs
sha256sum bench-supervise
```

Only the standard library is used. The same source gives the same file from any directory; with rustc 1.100.0 the SHA-256 is `9dd65a52c2c8cae03e7012eda58bda0436d907602a837e9ed5d2d099d7a70e92` (458592 bytes, static, stripped).

## Usage

Use a private directory in RAM that holds `opendot-agent`, `key` and `bench-supervise`, on a unit that the Echo lock and the reviews of `CLAUDE.md` allow:

```
cd "$DIR" && ./bench-supervise
```

The first line on stderr names the child:

```
bench-supervise: child 1234 of supervisor 1230, lifetime 300 s, then TERM, KILL after 5 s
```

To stop the agent by hand, check the pid and send TERM to it, not to the helper, while the helper still runs and has not printed `reaped`:

```
readlink /proc/1234/exe        # is $DIR/opendot-agent
cut -d' ' -f4 /proc/1234/stat  # is the supervisor pid, 1230
kill -TERM 1234
```

While the helper has not reaped the child, the pid cannot belong to another process. After the `reaped` line it can, so do not send anything then.

## What it does

| Case | Result |
|---|---|
| 300 s after the start | TERM to the child, then KILL after 5 s if the child is still not reaped; status 124 |
| the child ends | its status is passed on (128 + n if a signal ended it), after the line `child N reaped` |
| TERM, INT or HUP to the helper | TERM to the child, then as above; the status is the child's |
| the helper is killed or crashes | the kernel kills the child with KILL (`PR_SET_PDEATHSIG`) |
| the program cannot start | status 125 |

- A signal is sent only to a child that the helper has not reaped yet. A child that has ended but is not reaped keeps its pid, so no other process can receive the signal.
- The helper sets the death signal in the child before the exec and then checks that its parent is still the helper. If the helper died in between, the child ends before it runs the agent.
- Stdin, stdout and stderr are the helper's own, not `/dev/null`. The helper never reads stdin.
- The signal mask of the helper is restored in the child.

## Limits

- A lost SSH session with a terminal sends HUP to the helper, which sends TERM to the agent; the agent gets the HUP too if it is in the same process group, and ends. Without a terminal (`ssh host cmd`) nothing is sent: stdin gets end of input, which closes the agent's console only, and the agent and the helper go on until the 300 s are over. Use `ssh -tt` to have the hangup, or stop the helper from another session.
- The death signal is KILL, so after the helper's death the agent does not stop in order and sends no stop to Home Assistant.
- Only one helper per directory and port; a second one fails to bind and ends.

## Tests

`tools/test-bench-supervise.sh [AGENT]` builds two host variants of the helper, one with the fixed command and one with `--cfg bench_test`, which takes the program, its arguments and the times from the environment (`BENCH_PROGRAM`, `BENCH_LIFETIME_MS`, `BENCH_GRACE_MS`, `BENCH_RACE_MS`). The shipped build has none of this. With an agent built for the host as `AGENT` the script also runs the actual agent.

It checks: the lifetime and TERM; a child that ignores TERM, killed only after the grace time; status pass-through; a start failure; no arguments; the death of the helper with a polite and a stubborn child; the helper killed in the window before the exec; stdin passing and end of input; TERM, HUP and INT to the helper; and with the agent the fixed arguments, `/proc/PID/exe`, the console, TERM sent to the verified pid, end of input, the death of the helper, HUP and the lifetime, each with the listening port freed afterwards.

The aarch64 build was also run under `qemu-aarch64` with the aarch64 agent behind a wrapper script: the agent listened, TERM to it ended it with status 0, and killing the helper ended the agent.
