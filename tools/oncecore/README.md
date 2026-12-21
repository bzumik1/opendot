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

The build edits a disposable archive copy. The Rust driver replaces the existing cfg(test) e2e function in demand.rs and includes tap.rs in the period test module. The existing dispatch also requires the assist_e2e test crate, supervised mode, ul9-button and no ul9-improv. Production manifests and sources stay unchanged. The C fixture uses production request, active and grant deadlines in place of its shortened unit test deadlines. It keeps the fake backend, actual fork, exec, credential-checked fd 3 protocol, waitpid and reverse write checks. The extra cue assertion counts the actual supervisor message.

The subscribed controller must remain at run zero with zero frames and no capture open until one synthetic tap. HA also checks two seconds of silence. The real ESPHome enrollment rejects a wrong key before accepting a new random key. The test STT only recognizes the exact first 64000 synthetic bytes delivered through the encrypted API. HA handles the English command with its built-in conversation agent and switches a template light on. The test TTS wrapper records successful WAV generation and compares the message with the intent reply. The sole HA pipeline must reach run-end in order and the satellite must return to idle. The Rust controller requires one open and park, run one, normal completion and supervised delivery before writing its proof. The C fixture requires one cue, child exit zero, 16 ordered mixer writes, four fake kernel events and verified restoration.

This exercises synthetic input and test speech engines. It does not measure microphone behavior, physical mute, speaker playback or real mixer recovery. Frame count can vary with scheduling because HA ends input after collecting complete 320-byte chunks. No plaintext packet trace is needed.

Enroll once with the fixture binary in ordinary serve mode. While that process owns the port, the supervised attempt must fail with status 11, child status 1, no cue and zero mixer writes. Terminate only the owned serve child with SIGTERM and require status zero. Wait for HA to mark uptime unavailable before launching the supervised process. Each launch uses the same loopback endpoint, MAC, name and disposable key. HA must reconnect without reloading or reconfiguring its entry. Subscription and tap times use the event loop monotonic clock from before supervisor launch. The supervisor independently enforces the request deadline.

Require one unchanged entry, device and uptime entity across the three connected phases. Expect one registry row initially, eight during Assist and only the original uptime row after restoring ordinary serve. Require satellite unavailability on disconnect and removal after reconnect. The restore time starts before the second ordinary serve launch. This tests live HA reconnects in one Core process, without an HA restart, persisted service management or physical hardware.

## Optional offline speech

The no-argument run uses the synthetic source and needs no speech dependencies. To try the three speech cases after the same build, install Python 3.12 and Flite with the RMS voice on the host. Set WHEEL to the cached PocketSphinx 5.0.4 CPython 3.12 Linux x86-64 wheel. From the same private build directory run

```sh
cp "$WHEEL" speech.whl
for sample in speech reverse silence; do
    bash src/tools/oncecore/run.sh "$sample"
done
```

Each case starts a fresh HA instance and repeats enrollment, port contention, supervised reconnect and uptime restoration. The host checks the pinned wheel SHA-256 before extraction in an isolated trial. Flite synthesizes “turn on the light” with 250 ms of leading silence and padding to two seconds. The controls reverse the speech samples or replace the entire input with zeros. The agent reads the case from the working directory because the supervisor clears its environment.

The STT provider forwards its entire 64000-byte input to a separate host worker. The worker receives no case or phrase argument. It skips decoding all-zero input and otherwise uses the default English PocketSphinx decoder. HA accepts only the exact decoded command. The harness compares the source with both the STT buffer and the worker request. Additional frames sent while recognition finishes are outside this comparison.

Speech must turn on the template light named Light and complete the same reply and idle checks as the default. Both controls must produce the HA error `stt-stream-failed` while the ESPHome client reports a fully established connection with the enrolled Noise key, before HA forwards the error. They must finish without intent, light change or reply. The C fixture’s `disconnect` argument selects the expected failed delivery statuses (supervisor 11 and child 1). The HA event and client checks establish the rejection independently. The same cue, open, park, mixer and restoration checks apply to both controls.

The trial removes extracted models, audio, HA data and private output on exit. The input wheel remains in the build directory. These tests cover one synthesized phrase and two controls. Silence exercises the zero-input guard, and the transcript allowlist limits what can reach intent handling.

## Optional capture and mute cases

With the same wheel and build, run each case in a fresh trial.

```sh
bash src/tools/oncecore/run.sh tap
bash src/tools/oncecore/run.sh tapfast
bash src/tools/oncecore/run.sh tapmute
bash src/tools/oncecore/run.sh tapstop
```

All four cases run the demand controller with the period test's Core, Tap and voice adapter. The synthetic clock advances by 20 ms per period, paced against monotonic deadlines. It does not model host scheduling jitter in the capture timestamps. The TI layout has six channels at 96 kHz. Before the supervisor prints its cue, the three microphones carry only a one-count floor in 16-bit units. After the cue, mic0 carries the RMS stimulus with each sample held for six frames and zeros replaced by the floor. The production gate, filter, decimator and session skip run with synthetic switch readings. The test samples the drop counter while audio is wanted. Ending a session can discard residual queued samples.

HA must receive a contiguous, sample-aligned slice of the released filtered mic0 signal beyond the initial skip, including samples above the floor. The tap case compares the worker request to that slice, requires two seconds of audio, the exact PocketSphinx transcript, one light change and normal completion. The direct-source cases retain their original byte comparisons.

The tapfast case uses the tap path with no leading padding. It trims the synthetic input to the first sample above 100 in absolute 16-bit units. The same phrase must be recognized. Every released sample above that threshold must fall inside the slice received by Home Assistant. The reported onset measures the first such sample relative to the beginning of the STT buffer. It does not measure microphone or network latency.

The tapmute case injects a muted reading on the 45th period after cue detection (900 ms of input including leading padding). It requires a muted gate closure during speech, controller cancellation, partial STT audio, HA cancellation before the recognition worker runs, and no transcript, intent, reply or light change. The supervisor must report the expected failure and restore the mixer. All four cases require ordinary serve to reconnect and restore the original entity set.

The tapmute and tapstop checks require one start request, one stop request, pipeline end and connection loss in that order. A callback observes the decoded VoiceAssistantRequest on the same encrypted connection as the Home Assistant subscription. Only event names are kept. The tapstop control holds the test process open for up to three seconds for a marker from that callback. The ordinary tapmute run has no such wait. Both runs must report unsuccessful command delivery because the command was cancelled. This result alone says nothing about stop delivery.

These checks cover an isolated loopback connection with the pinned client and Core versions. They do not test a lost stop, a provider that finalizes partial speech or cancellation of an action already performed.

The tap time runs from supervisor launch to HA requesting the synthetic tap. Cue time runs from Rust queuing the tap to observing the supervisor message, with period-level resolution. Tapexit runs from HA requesting the tap to observed supervisor exit. Actionexit uses the same exit timestamp and starts just before supervisor launch. Onset is a sample offset in the audio received by STT, expressed in seconds. Partial is the duration of audio buffered by HA. These timings describe this loopback fixture only.
