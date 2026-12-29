# One Action Assist supervisor

This standalone candidate is for isolated host tests only. There is no approval for device use, installation, recording or deployment. Build `tools/ul9-assist.c` separately. The ordinary `ul9-session check` and `ul9-session trial` paths keep their existing behavior. The [supervised agent](voice-input.md#supervised-command) requires the dedicated TI button build. The image and startup scripts remain unchanged. An agent without the matching opt-in mode must refuse the command.

Run `ul9-assist LISTEN MAC NAME` with exactly three arguments. LISTEN is a numeric IPv4 endpoint or bracketed IPv6 endpoint with a decimal port from 1 through 65535. MAC has six colon-separated hexadecimal octets, excluding all zero and all ones. NAME contains 1 through 31 bytes of lowercase ASCII letters, digits and internal hyphens, matching `agent/src/api.rs`. The child receives this fixed argument vector.

```
./opendot-agent-ul9 serve-ul9 LISTEN MAC ./api.key --button-only tlv320adc5140 0 /dev/input/event0 /sys/bus/i2c/devices/3-0008 --action-once-fd3 --name NAME
```

The same directory ownership, mode and executable checks as ul9-session apply. Trust the private directory, executable and same-user processes. The child gets an empty environment, three standard descriptors on /dev/null and only fd 3 above them. This is a connected blocking AF_UNIX SOCK_SEQPACKET endpoint. The supervisor uses nonblocking operations on its end. Child setup fails closed if closing inherited descriptors fails.

## Agent contract

1. Require the exact opt-in flag and button-only mode together. Validate fd 3 as the connected local packet socket, set close-on-exec and retain it privately until process exit. Never transfer it, fork a worker or fall back to ordinary capture.
2. Finish startup checks without opening PCM. Require a live authorized subscription, valid device and microphone state, and a fresh qualified Action tap. After checking them together send one ASCII `A` packet. Every protocol message is exactly one byte with no newline, terminator or sender-supplied ancillary data.
3. Wait at most two seconds for exactly one `R` packet. Treat truncation, unexpected data, channel loss, signal, deadline or authorization loss as failure. Recheck authorization and tap freshness immediately before opening PCM. Never open it on an error.
4. Send exactly one `S` only when capture is running and Home Assistant has accepted the current request for API audio. Start the tap session only after acceptance. Continue checking capture while awaiting the response. A route grant alone cannot trigger the cue. Monitor the channel and authorization throughout the run. Stop on loss, close PCM, finish worker shutdown and exit once. Return zero only after one successful run. No retries or second tap.

Linux SCM_CREDENTIALS identifies the direct child PID and distinguishes zero-length packets from EOF. The supervisor relies on the trusted agent for tap and subscription evidence. It cannot prevent a compromised executable from opening PCM independently. No key data or audio crosses this channel.

## Supervisor contract

The supervisor locks the control device and inspects the baseline with quiet kernel monitoring before spawn. The monotonic request budget is 60 seconds from entry including startup. Only a credentialed `A` can start the second full baseline and quiet check. Acceptance starts both a two-second route grant deadline and a 150-second active ceiling. Neither is renewed. The ceiling includes route setup, 24 seconds for qualification, two 10-second response windows, 32 seconds of audio, shutdown and reap. If all of these take their full time, about 60 seconds are left for the Home Assistant result. The agent itself waits up to 180 seconds for it, so in such a supervised command the ceiling can end the wait first.

Before each of eight enable writes the supervisor checks for disconnects, extra packets, signals and expiry. It reads each control back, inspects the complete enabled state and checks quiet monitoring before sending `R` once. A detected denial prevents the reply and further enables. The agent starts its own timeout when sending `A`, so it may expire first. Polling, clock checks, kernel monitoring, control operations, sending and process exit cannot be made atomic. A change after the last check can race a write, reply or cue. Blocked kernel calls cannot be interrupted by these deadlines.

Success requires exactly one credentialed `S` after the grant. While the child is live the supervisor attempts the fixed `Speak now.` diagnostic on a clear channel. The cue can be dropped under backpressure. A queued `S` followed by EOF at confirmed reap counts without printing a stale cue. Duplicates, wrong order, malformed packets and premature disconnects fail. After `S`, Linux may release descriptors just before exit becomes observable. After EOF the supervisor polls for exit. Once 10 ms have elapsed, a wait that still reports a running child fails the session. If the supervisor resumes after that interval and finds the child already exited successfully, the exit can still count. The original active deadline remains binding through the final output disconnect check. A deliberate close immediately followed by clean exit is indistinguishable from normal exit.

Failures including output disconnect, stop signals and sticky kernel faults lead to TERM for a running child. Assist allows five seconds before KILL to cover the agent's 3.5-second shutdown and four-second alarm. After another three seconds the supervisor reports unconfirmed restoration and keeps polling every 100 ms until reap. A permanent wait error leaves restoration unknown. No rollback occurs without confirmed reap. After reap the supervisor drains kernel events once more in the granted trial phase before rollback, including a final disable event arriving during wait. Every attempted write including a failing one is restored in reverse order and the full baseline is checked. Rollback continues through errors. A supervisor crash or uncatchable kill cannot guarantee restoration.

Success also requires clean exit, the four ordered kernel events during the granted phase, quiet checks outside it and verified restoration. Exit codes are 0 for success, 2 for usage, 10 for startup refusal, 11 for failed sessions and 12 for failed or unconfirmed restoration. Diagnostics retain the shared ul9-session prefix and omit raw records, audio and agent output.

After sending the route grant, the supervisor warns on any unsuccessful return that Home Assistant may have acted. Check the target state before repeating the command. A failed session can include a completed action followed by a lost response or a failed mixer restore. A verified mixer restore says nothing about the remote action. The supervisor cannot always tell whether audio reached Home Assistant, even if no speech cue was printed. The warning is conservative and may appear after a refusal. A disconnected or blocked diagnostic output can also lose the warning. Treat a missing result as unknown and never retry automatically.

Run `tools/test-ul9-assist.sh` with a private absolute TMPDIR. It uses a fake backend, shortened test deadlines and a synthetic child. CROSS_CC selects an optional static ARM64 compile. With qemu-aarch64-static available the script also runs the credential packet checks under emulation.

## Capture timing test

The demand controller test advances a synthetic capture clock by two seconds while the request waits. It uses the real gate, tap queue and session adapter. It checks that no cue or audio precedes acceptance and that fresh audio follows it. The client then ends listening inside a period before the gate releases samples. The test requires PCM retirement and a normal pipeline end. The clock and switch readings are synthetic and provide no hardware evidence.

## Encrypted loopback test

Run `TMPDIR=/var/tmp bash tools/ul9-loopback.sh` as an ordinary user from a trusted checkout. The runner takes its build inputs from `git archive HEAD`. Uncommitted edits are excluded from the build. Choose an absolute temporary directory outside the repository on a filesystem that supports overlayfs with userxattr and has more than 9728 MiB free.

Use Linux with unprivileged user namespaces, util-linux, iproute2, tini, GNU coreutils, Rust, a C compiler and the ALSA runtime library. Populate the Cargo registry with `cargo fetch --locked` beforehand. The runner builds offline with a private registry overlay, private shared memory and only loopback up. It removes its temporary directory on exit and bounds the namespace lifetime to 15 minutes plus five seconds for shutdown.

The hosted voice workflow runs the session and Assist suites, checks both shell scripts and compiles the loopback harness. Hosted Ubuntu images can restrict unprivileged namespace creation and overlay mounts. Run the encrypted trials locally on a compatible host. The workflow does not change host security settings or run the harness with elevated privileges.

The production binary must refuse unverified mute evidence before opening a network socket. A separate test binary uses a scripted panel, synthetic input and an encrypted client. Ten rounds cover completion, disconnect and explicit refusal. Refusal must close the input without a readiness log or supervisor cue and restore the simulated controls after child exit. A final trial omits the kernel events and requires an unconfirmed restore. These checks use no physical devices or live Home Assistant instance.

## Offline candidate packaging

Use a trusted Linux checkout, Python 3.9 or newer, glibc with renameat2, GNU readelf, unsquashfs with -cat support and an installed ARM64 GCC with static libc. CROSS_CC selects a compiler executable and defaults to aarch64-linux-gnu-gcc. Use the same toolchain and source for reproducible supervisor bytes. Run in an offline environment with a private absolute TMPDIR. Use canonical absolute paths without symlinks and a trusted output parent owned by the caller without group or other write access. Allow room for a temporary image copy.

To reproduce the reviewed stripped supervisor (SHA-256 `c7fe58674381b4cd1cc9ae7376583b767dddf83f6442f13bffe819872faff561`), set `CROSS_CC` to the absolute path of `out/build/host/bin/aarch64-linux-gcc` in the matching Buildroot tree (GCC 14.3.0). The default GNU compiler may produce a different hash.

The builder accepts only the reviewed TI button image and installed agent below. Supply both pins independently of the input file. A new image requires a separate review and an update to both the builder and tests. The exact pins exclude ring, ordinary and test builds. ELF and flag checks alone cannot prove the mode.

```sh
image=/absolute/path/to/system-cannoli-base.sqfs
image_sha=9fea62eded5f366f6bebe09b13c93e36a4840e6d8714597287616cecc5b21582
agent_sha=bf904c06278674e3589ccf86afd83e6263017a337e980eda5e3133f9272788d9
tools/test-build-ul9-assist.sh "$image"
tools/build-ul9-assist.py "$image" "$image_sha" "$agent_sha" "$TMPDIR/candidate"
```

The test uses Bash and GNU coreutils and compares two builds. The builder prints SHA-256 checksums relative to the fresh 0700 directory. Its only entries are the single-link 0700 executables ul9-assist and opendot-agent-ul9. The supervisor is static. The agent requires the matching ARM64 musl runtime with /lib/ld-musl-aarch64.so.1, libasound.so.2, libgcc_s.so.1 and libc.so. Neither executable runs during packaging. The directory includes no runtime libraries or keys. This step generates no keys, changes no image or startup configuration and provides no evidence of deployment readiness.

A bundle that runs the Mute trace and the satellite agent from RAM on an installed system, without a new image, is described in [docs/ul9-ram-bundle.md](ul9-ram-bundle.md).
