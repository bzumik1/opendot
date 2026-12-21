# Reconnect an enrolled uptime-only device for one Action

Run from the repository root on x86-64 Linux. Set TMPDIR to an absolute, physical path outside the repository on a local filesystem with at least 10 GiB free. Use a path without commas or colons. The commands use the committed version and a separate build directory.

```sh
set -eu
umask 077
repo=$(pwd -P)
work=$(mktemp -d "${TMPDIR:?}/oncecore.XXXXXXXX")
cd "$work"
mkdir src
git -C "$repo" archive HEAD > source.tar
tar -xf source.tar -C src
bash src/tools/oncecore/build.sh >build.log 2>&1
bash src/tools/oncecore/run.sh
```

The build needs the cached Rust 1.90.0 x86_64 GNU toolchain and registry, GCC with static libc, libasound.so.2, tini and user namespaces with overlayfs. The run needs rootless Docker with the exact cached image in run.sh. A fresh trial directory holds each run. Only the aggregate summary is intended for sharing.

The build edits a disposable archive copy. The new Rust driver replaces only the existing cfg(test) e2e function in demand.rs. The existing dispatch also requires the assist_e2e test crate, supervised mode, ul9-button and no ul9-improv. Production manifests and sources stay unchanged. The C fixture uses production request, active and grant deadlines in place of its shortened unit test deadlines. It keeps the fake backend, actual fork, exec, credential-checked fd 3 protocol, waitpid and reverse write checks. The extra cue assertion counts the actual supervisor message.

The subscribed controller must remain at run zero with zero frames and no capture open until one synthetic tap. HA also checks two seconds of silence. The real ESPHome enrollment rejects a wrong key before accepting a new random key. The test STT only recognizes the exact first 64000 synthetic bytes delivered through the encrypted API. HA handles the English command with its built-in conversation agent and switches a template light on. The test TTS wrapper records successful WAV generation and compares the message with the intent reply. The sole HA pipeline must reach run-end in order and the satellite must return to idle. The Rust controller requires one open and park, run one, normal completion and supervised delivery before writing its proof. The C fixture requires one cue, child exit zero, 16 ordered mixer writes, four fake kernel events and verified restoration.

This exercises synthetic input and test speech engines. It does not measure microphone behavior, physical mute, speaker playback or real mixer recovery. Frame count can vary with scheduling because HA ends input after collecting complete 320-byte chunks. No plaintext packet trace is needed.

Enroll once with the fixture binary in ordinary serve mode. While that process owns the port, the supervised attempt must fail with status 11, child status 1, no cue and zero mixer writes. Terminate only the owned serve child with SIGTERM and require status zero. Wait for HA to mark uptime unavailable before launching the supervised process. Each launch uses the same loopback endpoint, MAC, name and disposable key. HA must reconnect without reloading or reconfiguring its entry. Subscription and tap times use the event loop monotonic clock from before supervisor launch. The supervisor independently enforces the request deadline.

Require one unchanged entry, device and uptime entity across the three connected phases. Expect one registry row initially, eight during Assist and only the original uptime row after restoring ordinary serve. Require satellite unavailability on disconnect and removal after reconnect. The restore time starts before the second ordinary serve launch. This tests live HA reconnects in one Core process, without an HA restart, persisted service management or physical hardware.
