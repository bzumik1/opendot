# The wake word

The crate `wake-word/` recognises one fixed phrase in 16 kHz mono PCM on the device, without a network. The agent can feed it with the microphone stream that the mute gate has released ([voice-input.md](voice-input.md)) and start one Assist run when it hears the phrase ([voice-satellite.md](voice-satellite.md)).

**All results below use simulated UL9 input and synthesized speech. No number below was measured on an Echo.**

Wake detection is off by default. The simulation needs the feature `simulated-voice-input` and an explicit model. The [dedicated UL9 agent](voice-input.md#dedicated-ul9-agent) uses the same listener and refuses startup pending physical mute evidence.

```sh
tools/wake-word-models.sh local/wake-word
cargo build -p opendot-agent --features simulated-voice-input
target/debug/opendot-agent serve --encryption-key-file KEY --voice simulated-ul9 \
  --wake-word local/wake-word/okay_nabu.tflite --simulated-speech word.pcm
```

| Option (feature build only) | Meaning |
|---|---|
| `--wake-word PATH` | listen, with one of the pinned models. Any other file, or one that is not a regular file, is refused at the start |
| `--wake-audio MS` | keep up to this much audio (100–5000 ms) from before the decision for a Home Assistant that asks to check the word again. Off without it; see [wake-word-ha-nextgen.md](wake-word-ha-nextgen.md) |
| `--simulated-speech PATH` | a recording (raw 16-bit little-endian mono, 16 kHz, at most 60 s) that the console command `say N` adds to the simulated microphones; repeat it for more |

All need `--voice simulated-ul9`, or for the first two a satellite's voice. The agent prints `wake: on, "Okay Nabu"` or `wake: off`, and one line for every phrase it hears. It never logs, stores or sends audio or scores of what it did not recognise.

## Engine and models

The models are microWakeWord's streaming TFLite models (int8, 52–60 KB), which ESPHome devices use. The crate runs them with its own code in safe Rust, without a C or C++ library: the fixed-point microfrontend (30 ms windows, 10 ms step, 40 bands), and an interpreter for exactly the operators these models contain. Its only dependency is `sha2`, so it builds for `aarch64-unknown-linux-musl` like the rest of the agent.

| Model | Phrase | SHA-256 | Cutoff |
|---|---|---|---|
| `okay_nabu`, recommended | Okay Nabu | `0689abe1912a95a3318a0d8cb2e67bad0cbcfe3e24dd6e050c75debddfb6f891` | 247 of 255 |
| `hey_jarvis` | Hey Jarvis | `21a7976add39ee24ec96c63d96b7aaa18e24d1d9824b963e451da8feb4b78b77` | 247 |
| `hey_mycroft` | Hey Mycroft | `c2a9b6ed51182db72e014781d5a4ece1929dc232a40b5b4be384f0295f0e1571` | 242 |

`tools/wake-word-models.sh` downloads them and their licence from [esphome/micro-wake-word-models](https://github.com/esphome/micro-wake-word-models) at commit `40ff33f57f8fc6ad71a75ef085abbf742495b225` and checks each hash. They are never committed; `tools/check-model-files.py` fails in CI when a file in Git looks like a model or a recording. The script also writes `PROVENANCE.json`: for each model the name, address, licence and SHA-256, and what is known of the training data.

The agent checks the hash again. It has no option, setting or file that adds a model, so the parser only ever sees these three files, or one more that was compiled in: a build can pin the SHA-256, name, phrase and cutoff of [a model you trained yourself](wake-word-training.md#putting-the-model-into-an-image). A phrase counts when the mean of the last five results exceeds the cutoff, as in the models' own manifests.

### Models that see a whole window

The three models above keep their own state between calls. The interpreter also runs a second kind, meant for the [next model](wake-word-v2.md): one int8 network over a window of features (`[1, rows, 1, 40]`), a chain of convolutions without padding in time that ends in one logistic output. The agent does not compute the window again for each result. `wake-word/src/window.rs` keeps the last rows of each layer and computes only the new ones, and the tests show the same result as the whole window, byte for byte, for synthetic networks. A network that this cannot reproduce exactly is refused when it is loaded, and so is one whose sums could overflow 32 bits for any input, one with another version of an operator than the known one, and one whose bias has another scale than its layer.

Such a model gives a result every four features (40 ms) with the strides planned for it. The first second after a reset does not count. A phrase counts when the sum of the last three results exceeds three times the cutoff.

Only a compiled-in pin can bring such a model, and **no image contains one yet**. The pin may add a second, lower cutoff (`OPENDOT_WAKE_WORD_PIN_PAIRED`, from 64 up to the cutoff). The agent uses it only while Home Assistant [checks the word again](wake-word-ha-nextgen.md#a-lower-cutoff-while-the-word-is-checked). The three published models never get one: they are not of this kind.

### Licences

- **Models:** Apache-2.0, © 2024-2026 Open Home Foundation. The repository's `NOTICE` covers the `.tflite` and `.json` files and grants no trademark rights. An image that ships a model has to ship `LICENSE` and `NOTICE` with it, so the script fetches both unmodified, by SHA-256, and the image build installs them next to `PROVENANCE.json`.
- **Training data:** the publisher releases the weights under Apache-2.0. The training data it documents includes WHAM!, which is **CC BY-NC 4.0** (non-commercial); its precomputed negative features are marked CC BY-NC 4.0 as a whole. FSD50K and FMA have a licence per clip or track, some of them non-commercial. The rest is CHiME-6 (CC BY-SA 4.0), DiPCo (CDLA-Permissive-1.0), LibriSpeech and VOiCES (CC BY 4.0) and speech made with Piper. The [public training notebook](https://github.com/OHF-Voice/micro-wake-word/blob/4665173cd35f1cff9a61e06fc427f124766c488e/notebooks/basic_training_notebook.ipynb) also uses AudioSet, and it says that models trained with its data "should be considered as appropriate for **non-commercial** personal use only"; that is about its data and does not mention the released weights. The model repository does not say which corpora went into which model. Whether a non-commercial term reaches the weights is not settled law, and OpenDot takes no position on it. Jakub should know this before a model goes into a published image.
- **A model without that question:** [wake-word-training.md](wake-word-training.md) trains one from corpora under CC0, CC BY 4.0, MIT and Apache-2.0 only, and compares the sources of both. With the shipped recipe the model still misses too many phrases and the pipeline refuses to bundle it.
- **Code:** `wake-word/src/frontend.rs` is a rewrite of TensorFlow's microfrontend (Apache-2.0) and KISS FFT (BSD-3-Clause); see `wake-word/NOTICE` and `LICENSES/`.

### What was not chosen

Judged from their licences, sources and documentation; none of them was tried.

| | Why not |
|---|---|
| openWakeWord | its pretrained models are CC BY-NC-SA 4.0 |
| crate `micro-wakeword` 0.1.3 | brings a prebuilt 3.6 MB `libtensorflowlite_c.so` and C++, and its own live listener |
| TensorFlow Lite Micro, built from source | a C++ toolchain for musl for a dozen operators |
| Porcupine | a closed engine with access keys |

## When a word starts a run

`Listener` (`agent/src/wake.rs`) gets samples only from `Input::period_with` (`block_with` for planar blocks), which calls it for a period that the gate released and that the input accepted as open. A heard phrase starts a run only if **all** of this holds, from the first sample the detector saw until the start:

- the mute state is verified as off;
- a client is subscribed and it is the same one, with no second one waiting;
- no run is active and no answer is being spoken;
- the input stayed open: no xrun, gap, clock fault, lost events, unplugged switch, stall or rearming.

The listening token combines the voice counter (mute, client and run changes) with the playback generation. A new job changes the generation even if the entire sound fits between two microphone blocks. The listener clears its filter history, network state and results when the token changes. Under the voice lock, `wake()` checks the token again and rejects a stale detection. Playback and any workers still releasing the output block listening. If a new worker appears just after the final check, an accepted start can briefly wait for its release before opening the input. See [playback and wake verification](voice-quiet.md).

A listener can spend the remaining switch reading lifetime inside a callback. If the input reports expiry on return, the agent clears the listening history even though the listener received that period. It publishes unknown mute and requires a fresh hold before listening again. The regression test `a_stalled_wake_listener_closes_the_input_before_delivery_returns` advances the simulated clock by 100 ms as the listener begins a history with a pinned model loaded. It checks refusal of a new run and recovery after the hold. It does not time inference on an Echo.

**No start from old audio.** A listening history begins when `Voice::listening()` first succeeds for the current token; only then does the listener read the sample clock, so the boundary is never earlier than the moment the conditions held (before, the clock was read for every block ahead of that check, so a history could begin with a boundary from before the conditions held). The block timestamps are the conservative ones the ring uses, the capture time minus its uncertainty. Blocks that end at or before the boundary are dropped whole. The first block that ends after it is dropped too, and then the listener skips the held-back audio exactly as the ring does for a run: the policy's retention (350 ms in the simulated profile) plus the taps of the decimation filter, plus the clock error the policy allows (5 ms), less the time that has already passed since the boundary at the slowest rate the policy allows (500 ppm). The listener never skips less than the retention and the filter alone, so a crossing later than the clock error skips exactly that, and an earlier one up to the clock error more. The numbers come from `Tap::skipped_samples()` and `Tap::skipped_samples_since()`, the same code as the ring's. After a detection everything is cleared, and the run that follows clears it again, so one word starts one run. The run itself sends only audio captured after the start, as every run does. It carries the phrase in `VoiceAssistantRequest.wake_word_phrase` and starts at speech recognition; Home Assistant is not asked to check the word again, because that would need the audio from before the start. The option `--wake-audio` changes this for a client that asks ([wake-word-ha-nextgen.md](wake-word-ha-nextgen.md)).

## Results

2026-12-19, Debian 12 container, release builds, one CPU of a busy host at nice 19. Speech from espeak-ng (18 voice and speed combinations) and flite (5 voices), 23 in all. `okay_nabu` was tried in two spellings, so it has 46 recordings.

### Recognition

`tools/wake-word-speech.py`, recordings at a peak of −6 dBFS:

| | `okay_nabu` | `hey_jarvis` | `hey_mycroft` |
|---|---|---|---|
| The wake word, detected | **40 of 46** (espeak-ng 30 of 36, flite 10 of 10) | 6 of 23 | 15 of 23 |
| Detected twice | 0 | 0 | 0 |
| Near misses, falsely accepted | **50 of 368** | 12 of 322 | 151 of 322 |
| Ordinary sentences | 0 in 20.6 min | 0 | 0 |
| A long text read by 23 voices | 0 in 13.6 h | 0 in 13.6 h | 0 in 13.6 h |
| Noise and tones | 0 in 2.3 min | 0 | 0 |
| The other wake words | 0 in 2.8 min | 0 | 0 |

`okay_nabu` is the only one of the three that hears most of these voices and is fairly selective. Its near misses are phrases that sound alike: "okay bamboo" 19 of 23, "okay now" 8, "okay new boots" 7, "okay no" 6, "okay taboo" 3, "okay boo", "hey nabu" and "a K nap" 2 each, "okay nobody" 1. "Okay bamboo" will wake it.

The long text is the same one for every voice, so the 13.6 h are not 13.6 h of different speech.

**Level and noise.** In the simulated input's noise (about −31 dBFS at 16 kHz), and with one flite voice:

| Peak of the speech | Missed |
|---|---|
| −6 dBFS | 0 of 360, lowest score 252.6 |
| −12 dBFS | 5 of 360, lowest score 243.4 |

At −18 dBFS in similar white noise, several voices were missed in most of 40 attempts. The score depends on the exact noise: the same word at the same level passes at one moment and fails at another. `tools/ha-wake-word-check.py` therefore speaks at −6 dBFS; at −12 dBFS it failed now and then for this reason alone.

### Against the reference

`tools/wake-word-reference.py` compares the crate with `pymicro-features` 2.0.2 and the reference kernels of `ai-edge-litert` 2.5.0, on a generated signal and four recordings, for all three models: every probability is equal. One value in 25 280 differs by 1 and one in 23 920 by 2 between the feature extractors, because a filter weight rounds differently; builds of the reference differ from each other in the same way. aarch64 under QEMU gives the same digests as x86-64. `wake-word/tests/reference.rs` pins the generated signal's digests.

### The whole chain

`tools/ha-wake-word-check.py` runs the agent with synthesised speech and the real aioesphomeapi 46.35.1. It checks that:

- nothing starts by default, with an unverified switch, or for a word spoken before a client came;
- the word starts exactly one run that names the phrase, and every sample of it was captured after the start;
- sentences, another wake word and a modulated tone start nothing;
- nothing starts when the word is spoken while muted or is interrupted by a press, xrun, gap, clock fault, lost events, unplugged switch, stall or lost client, also not afterwards, and the next whole word works;
- a second word during a run, or one during an explicit run, starts nothing, then or later;
- closing the console ends it.

It passed 4 times on x86-64 and 3 times with the aarch64 build under QEMU, 74 checks each, with recordings at −6 dBFS. The run started 453–529 ms after the end of the word.

### From the word to the first audio

`tools/ha-wake-latency-check.py` speaks the word and a command behind it, either without a pause (*joined*) or after 0.5 s (*paused*), lets the client accept the run after 0, 0.3 or 0.8 s, and finds the first audio the client gets to the exact capture frame. Debug builds on one CPU of a busy x86-64 host, nice 19, the host's clock, median (least–most) in ms:

| | Before, 29 runs, joined | Now, 30 runs, half of them joined |
|---|---|---|
| End of the word → decision | 478 (461–531) | 490 (448–525) |
| Decision → request at the client | 0 | 0 |
| Decision → accepted by the client | its own delay | its own delay |
| Decision → ready to speak | no signal | 4 (0–17) |
| Decision → first PCM at the client, accepted at once or after 0.3 s | 387–412 | 392–405 |
| the same, accepted after 0.8 s | 801–807 | 804–806 |
| Captured after the decision and lost | 10.1 (1.1–16.2) | 6.0 (5.4–7.0) |
| **Lost after the end of the word, in all** | **489 (468–546)** | **496 (454–531)** |

**The loss as a whole has not become shorter.** Only the part after the decision has, from up to 16 ms to about 6 ms: 5 ms of deliberate margin for the error of the timestamps, and the time the detector computes. The rest differs between the columns only by chance. What has changed is that the audio after the decision is now kept to the frame whatever the client's delay, up to about 1.35 s, and that the ring says when it begins.

Almost all of the loss comes before the decision: 350 ms of retention, which the detector waits for like everyone else, and 100–180 ms of the detector's own window and its mean over five results. At the decision the last 350 ms are still held back by the gate and would be released a moment later. Sending them would give back most of the loss, but they were captured before the decision, and so before any sign that OpenDot listens. So they are dropped, unless `--wake-audio` is set and the client asked for them ([wake-word-ha-nextgen.md](wake-word-ha-nextgen.md)): then a confirmed command arrives from its first sample, and one that Home Assistant could not check loses about 120 ms.

In practice a command that follows without a pause loses its first half second. After a pause of 0.5 s at most about 30 ms are lost, often nothing.

**The detector can also miss the word itself.** Without a pause it missed 16 of 45 words in the series before and 0 of 15 in the one after, although the detector is the same; with a pause 0 of 15. The scores of the words it heard were 247–253 with a cutoff of 247, so small differences of the noise decide, and none of these numbers is a rate to rely on. This loss is not in the table, which only has runs that started.

The second part of the check uses the input's stepped clock and both simulated LED chips, with the word and a command, and compares every sample:

- no run holds anything from before the blue of the ring; the 5 ms of margin are missing after it, for both recordings and all three delays. Before the rules for a faulty ring the capture began at the start of the run instead, 0–15 ms earlier on this host, and the table above is from that time;
- `stop`, a press, a pulse, an xrun, a gap, a clock fault, lost events, an unplugged switch or a lost client 0, 0.15 and 0.6 s after the decision, while the client has not answered. The client gets no audio, then or with its late answer, and the ring is not left lit. The LP5036 ring runs all three moments for every cause and the IS31FL3246 ring runs one moment per cause. A stall is checked the same way on the host's clock, with no panel, so it checks no ring.
- the same if the client answers only after 2 s and the queue overflows.
- a ring that cannot show that it is ready, because a write fails or an LED module is in use, on each of the 12 modules. A failure line alone does not show a dark ring, because the failure may have left it partly lit. The check accepts only a release to the exact baseline between the failure and the first verified signalling, with no scene lit in between. The baseline is brightness 0 on every module of the LP5036 and 255 on the IS31FL3246, and 255 on a module the check has taken over, also after it is given back. The Rust host test `a_ring_that_cannot_show_ready_ends_the_run` covers all 48 cases, a failed write and a taken module on each of the 12 modules in both simulated profiles. The Python check of the agent log covers a failed write and a taken module on module 5 only. Its 107 unit tests in `tools/ring_release_test.py` run in CI on synthetic log lines and not on a real agent log.
- after each of these, the next run holds nothing older than its own start;
- **the word during an abort:** while an aborted run waits for the client, the word starts nothing, also three times in a row, nothing is captured, and nothing starts once the run has ended. If the client never answered the run, the agent closes the connection after 2 s. The word starts nothing on the new connection either. The ring stays dark through all of it and is not lit even for a moment.

The stepped boundary run on the simulated rings checks cancellation, not detection. On the LP5036 ring the detector missed the joined word 3 times at zero delay before the first start, so 3 of the 6 joined plays started. On the IS31FL3246 ring 3 of 3 joined plays started. No paused play missed. The harness repeats a missed word on its own, so these counts are not a rate. The logs hold 265 and 140 passing check lines, which are not detections. Both rings are simulated and no real hardware was used.

With Home Assistant Core 2026.12.2 in a network without a route out, `tools/ha-core-wake-check.py` lets the word start Home Assistant's own pipeline and locates the audio **in what the test STT received**:

| | Runs | Decision → first PCM at the STT | Lost after the word |
|---|---|---|---|
| `simulated-ul9`, joined / paused | 6 / 6 | 396 (392–409) / 394 (392–397) | 489 (463–500) / 477 (463–496) |
| `simulated-ul9:stepped`, joined / paused | 3 / 3 | 395 (395–400) / 400 (397–403) | 469 (450–489) / 490 (475–495) |

A press right after the word gives the STT no audio, and the next run is whole. There is no such measurement of the old version with Home Assistant. The wake checks with Home Assistant Core are not part of CI. Only some of the other modes of `tools/ha-core-check.sh` run in CI, for example `simulated-ul9:stepped` and `simulated-lp5036`.

`tools/ha-core-wake-media-check.py` (`wake-media` and `wake-media:stepped` in `tools/ha-core-check.sh`, the same arguments as `wake`; the agent needs `--features announce,simulated-voice-input`) runs the same Home Assistant with the approved proxy and `--output simulated-dl2`, in one agent:

- the word without music starts one run, and the STT audio is located in the synthetic UL9 capture;
- the word while a 30 s MP3 plays is checked for any wake decision, input, request, STT call or pipeline run, and the word is not heard after `media_stop` either;
- the next whole word starts a run again with located PCM;
- a manual start while plain media plays silences it before `voice: run N requested`, and it continues after the run. If logged, the wait must refer to the same run and precede the request. Then the STT audio matches the capture with no frame before `input: started at frame` (the tap can start later than that command instant, so the check searches the following seconds), and media sent during the run starts only after it.

Both modes passed on the merged build at 2be3d5e. See [measurements and limitations](voice-quiet.md). These checks run outside CI.

### Memory and speed

| x86-64 host | |
|---|---|
| Speed of the detector | 470–580 times real time, about 0.2 % of one CPU |
| Slowest 10 ms step, with the host's scheduling | 3–5 ms |
| The detector's own memory | 54–65 KB, the model included |
| Process with only the detector | 2.1 MB resident before loading, 2.6 MB after, 3.0 MB peak |
| Agent with the simulated input, real clock, a client connected, 60 s, twice | 2.1 and 2.4 % CPU and 3.8–3.9 MB without `--wake-word`; 2.4 and 2.5 % and 4.0 MB with it |
| Agent binary, aarch64 musl | 514 KB by default; 633 KB with the whole feature, so with the simulated input too |

The simulated microphones and the filter chain dominate the agent's CPU time; the difference made by the wake word is within the noise of the measurement. The same detector under `qemu-aarch64` ran about 100 times faster than real time.

These are numbers of the host. **QEMU says that the AArch64 code computes the same, not how fast or how well it does on the Echo.**

## Limits

- **Synthetic speech only.** No person, room, distance, echo or Echo microphone was involved. The rates above compare models and catch regressions; they do not predict how well it works in a kitchen.
- **Words right after the wake word are lost**, about half a second of them, see [above](#from-the-word-to-the-first-audio). Say the phrase, wait for the ring, then speak.
- **Deaf for about 1.5 s** after every reset, at first after opening, after a run and after an interruption: the retention is skipped, then the detector needs one second.
- While an answer is spoken it does not listen, and there is no echo cancellation. Barge-in is not possible.
- The gate's drop of the retention applies to the listener as well. The policy is the simulated 250 ms profile, not a measured one.
- Home Assistant cannot see or choose the wake word: message 122 is still answered without wake words. There is no sensitivity setting.
- One microphone, no gain. What the Echo's level is, and so whether −12 dBFS or −40 dBFS is typical, is unknown.
- CPU load, memory and thermal behaviour on the MT8519 are unknown. So is whether a continuous capture is acceptable there at all.

## Repeating it

```sh
tools/wake-word-models.sh local/wake-word
cargo build --release -p wake-word --examples
cargo build --release -p opendot-agent --features simulated-voice-input
OPENDOT_WAKE_WORD_MODELS=$PWD/local/wake-word cargo test -p wake-word -- --include-ignored
python -I tools/wake-word-reference.py target/release/examples/trace local/wake-word
python -I tools/wake-word-speech.py target/release/examples/score local/wake-word --model okay_nabu --require 0.8
python -I tools/ha-wake-word-check.py target/release/opendot-agent local/wake-word/okay_nabu.tflite
cargo build --release -p opendot-agent --all-features
python -I tools/ha-wake-latency-check.py target/release/opendot-agent local/wake-word/okay_nabu.tflite --repeat 10
python -I tools/wake-word-recordings.py local/wake-word/speech
RUSTFLAGS="-C target-feature=+crt-static" cargo build --locked -p opendot-agent --features simulated-voice-input --target x86_64-unknown-linux-gnu
tools/ha-core-check.sh target/x86_64-unknown-linux-gnu/debug/opendot-agent wake local/wake-word/okay_nabu.tflite local/wake-word/speech
```

The speech tools need espeak-ng, flite and sox. The comparison with the reference needs `pymicro-features`, `ai-edge-litert` and numpy; the two `ha-wake-*` checks need `aioesphomeapi`, the last line Docker and the Home Assistant image. Add `--runner qemu-aarch64` for an aarch64 build.

## Rehearsing the bench console on ARM64

The HP build host can exercise the console and the Home Assistant side together before a board is available. The lab runs the static ARM64 agent under `qemu-aarch64-static` in the same disposable, network-disabled container as Home Assistant Core. ESPHome speaks Noise through loopback and a Unix socket. The operator waits for an idle agent and the previous clip's final frame before sending the next command. It accepts only `say 1` through `say 4` in order. The container uses its own temporary key, virtual lights and the test speech engines.

Use the three [light recordings](voice-satellite.md#spoken-commands-and-a-virtual-light), the pinned model and the agent built with only `simulated-voice-input`. The two clip directories should contain only the synthetic test inputs. The pinned HA image must already be present. Run from the repository root on Linux with Docker and static user-mode QEMU.

```sh
set -eu
cargo build --frozen --target aarch64-unknown-linux-musl --release -p opendot-agent --features simulated-voice-input
python3 -IB - <<'PY'
from pathlib import Path
src = Path("local/light-clips")
out = Path("local/bench-clips")
out.mkdir(parents=True, exist_ok=True)
word, on, off = [(src / f"{name}.pcm").read_bytes() for name in ("word", "on", "off")]
assert all(clip and len(clip) % 2 == 0 for clip in (word, on, off))
unknown = b"".join(on[i:i+2] for i in range(len(on)-2, -1, -2))
prefix = word + bytes(24000)
for name, data in zip(("one", "two", "three", "four"), (on, prefix + unknown, prefix + on, prefix + off)):
    (out / f"{name}.pcm").write_bytes(data)
PY
tools/ha-core-bench-rehearse.sh target/aarch64-unknown-linux-musl/release/opendot-agent local/wake-word/okay_nabu.tflite local/bench-clips local/light-clips
```

For a separately authorized [supervised board trial](bench-supervise.md#temporary-wake-detector-check), the lab operator uses `tools/ha-core-live-sensors.sh local/light-clips` with the same private relay as the [live sensor check](home-assistant.md#live-readings-on-the-former-usb-bench). The first stdin line is the disposable Noise key. Subsequent lines are the agent's startup, input, voice and wake events. The operator handles the four `BENCH say N` lines and checks idle status and frame progress separately. The lab side neither launches nor stops the physical agent. Without the directory argument the script still runs the sensor check.

On 20 December 2026 the HP rehearsal passed 88 checks using the ARM64 agent from 783b5fd. The direct light scenario passed 79 checks. All three Assist streams matched 32,000 samples each from the independently reconstructed microphone channel. The reversed command produced no intent. The exposed light in the satellite's room switched on and off once. Replacing the first clip with the third triggered an unwanted activation and failed the test. Replacing the wake phrase in the second clip with equal-length silence failed the detection check. No board, physical sound, production Home Assistant or SSH forwarding was involved in the HP rehearsal. Its timings describe emulation only.

On 21 December 2026, the same rehearsal was repeated from `44becdc` with the static ARM64 agent under QEMU user mode and passed 90 checks. The first clip is the light-on recording alone. Each of the other three is the wake phrase followed by 12,000 zero samples at 16 kHz (750 ms) and then the reversed on recording, the on recording or the off recording. All three Assist streams again matched 32,000 samples each from the reconstructed microphone channel. The light switched on and off and the reversed command produced no intent. The two checks beyond the 88 above are the Voice notice checks: the entity is a diagnostic and reads `none` after the first subscription. Comparing `c06252b` with `44becdc` shows that the Home Assistant check script gained these assertions, and the passing log contains exactly two such checks. No board, hardware or real acoustics were involved. This run does not show any change in recognition or timing performance.

### Recorded speech on the former USB bench

On 20 December 2026 the [supervised board run](https://github.com/bzumik1/opendot/issues/1#issuecomment-7876511174) used the agent from 783b5fd and the supervisor from 268bba6 with the [pinned hashes](bench-supervise.md#temporary-wake-detector-check). Detection and simulated UL9 capture ran on the Echo. Isolated Home Assistant Core 2026.12.2 on the HP host used a test speech recognizer and virtual lights. A relay connection logged a broken pipe during setup. The subsequent subscription and all 88 checks passed.

| Recorded input | Detector score out of 255 | Capture start after phrase | Result |
|---|---:|---:|---|
| Lights on alone | No trigger | — | No run |
| Okay Nabu and reversed command | 250 | 495 ms | No intent |
| Okay Nabu and lights on | 248 | 526 ms | Local lamp on |
| Okay Nabu and lights off | 249 | 476 ms | Local lamp off |

Subtract the first clip frame and the 70,200 source frames of the phrase from the logged capture start, then divide by 96 frames per millisecond. These times describe the input timeline. They exclude transport and intent processing. The 750 ms pause left at least 224 ms before the command began. Do not extrapolate to joined speech. All three streams matched the independently reconstructed channel zero for 32,000 samples each. Neither the other room nor the private light changed.

The last status reported 5,643 blocks and at most 8 ms lateness. Peak sampled SoC temperature was 33.934 °C. The agent exited cleanly on TERM. The temporary files, device lock and test integration entry were removed. The boot ID and service PIDs checked before and after matched. This run exercised neither the physical microphones and switch nor playback, acoustic echo or room noise.

### Shorter switch reading lifetime

On 20 December 2026 the HP host ran the same static x86-64 agent and Home Assistant Core 2026.12.2 with the default and [age50](voice-input.md) profiles. Use the three [light recordings](voice-satellite.md) and a separate temporary directory. The speech test uses the first 1.5 s of the concatenated commands.

```sh
mkdir -p local/wake-age
cp local/light-clips/word.pcm local/wake-age/
cat local/light-clips/on.pcm local/light-clips/off.pcm local/light-clips/on.pcm >local/wake-age/sentences.pcm
for mode in wake:stepped wake:age50:stepped; do
    tools/ha-core-check.sh target/x86_64-unknown-linux-gnu/release/opendot-agent "$mode" local/wake-word/okay_nabu.tflite local/wake-age
done
```

Times are medians in milliseconds for five successful starts per row. The first two intervals are on the simulated input timeline. The last is elapsed host time and includes delivery to the speech engine.

| Reading limit | Pause after word | Misses / attempts | Word end to decision | Word end to first retained audio | Decision to first audio at STT |
|---|---:|---:|---:|---:|---:|
| 100 ms | 0 | 3 / 8 | 482 | 487 | 396 |
| 50 ms | 0 | 4 / 9 | 452 | 457 | 354 |
| 100 ms | 500 ms | 0 / 5 | 497 | 502 | 398 |
| 50 ms | 500 ms | 0 / 5 | 435 | 440 | 346 |

The shorter policy removes exactly 50 ms from the retention buffer. Detector alignment, retries and scheduling vary between runs. This small sample does not establish a change in recognition accuracy. Joined commands still lose their beginning. Both profiles passed the press immediately after detection and the fresh run after release. With the host clock and the longer 750 ms pause, `wake-light:age50` passed 79 checks on x86-64 and 79 with the ARM64 agent under QEMU. No physical input or on-board timing was tested here.

### The command clip and the speech in it

`tools/ha-core-wake-check.py` plays the word clip and then a 1.5 s command clip, either at once (*joined*) or after exactly 0.5 s of zero samples (*paused*: 8,000 samples, 48,000 input frames). The clip offsets in the table below, *lost after the word* and *word end to decision* are differences of input frame indices at 96 frames per millisecond; *word end to decision* takes the input start marker as the decision. The rows that start with *decision to* are host monotonic times between the observed `wake: heard` log line and the observed later log line or the arrival of the first PCM at the STT, so they include the timing of that observation and are not sample indices. The tool checks that the PCM at the STT contains no sample captured before the input start marker; it says nothing about what the agent holds internally.

| Printed row | From | To | Meaning |
|---|---|---|---|
| lost after the word | end of the word clip | first input frame of the first sample at the STT | Unchanged. In a paused run it can include part or all of the 0.5 s pause, so a value near 500 ms does not mean 500 ms of the command was lost. |
| command clip skipped | start of the command clip | first input frame of the first sample at the STT, 0 if that is earlier | Where the PCM at the STT begins inside the command clip. It does not show that the rest of the clip reaches the STT: only its first 6,144 samples are compared with the input. |
| leading silence kept | first input frame of the first sample at the STT | start of the command clip, inside the pause only | The part of the pause that still comes before the command. Always 0 when joined. |

When joined, lost equals skipped; when paused, lost = 500 ms − kept + skipped, and at most one of kept and skipped is not zero. The tool measures offsets in the clips, not speech: it does not find where speech begins in either clip, so these figures do not show how much speech was skipped or kept.

The run also prints, for joined and paused separately, the attempts the detector missed out of all attempts, and the final press case (it replays the paused clip) on its own line. The line with the total number of missed words is unchanged.

These numbers are not the concatenated-command table in the previous section. That run joins three light commands and uses the first 1.5 s of them; this one uses the synthetic sentence render.

The same check was run before these rows existed on the static x86-64 agent from f2e31cb, stepped input clock, Home Assistant Core 2026.12.2 without a network, synthetic speech, five runs per condition. The earlier output printed one total for missed words, but its log lines name the condition of each miss: with the 100 ms limit 1 of 6 joined attempts, 0 of 5 paused attempts and 0 of 1 final press attempts; with 50 ms 2 of 7 joined attempts, 0 of 5 and 0 of 1. The last column is derived from the printed range of lost after the word.

| Reading limit | Condition | Word end → decision | Decision → first PCM at the STT | Lost after the word | Skipped clip / silence kept |
|---|---|---:|---:|---:|---|
| 100 ms | joined | 481 (472–490) | 392 (391–411) | 486 (478–496) | 478–496 / 0 |
| 100 ms | paused | 485 (459–524) | 397 (392–404) | 491 (464–529) | 0–29 / 0–36 |
| 50 ms | joined | 425 (410–438) | 352 (343–360) | 430 (415–443) | 415–443 / 0 |
| 50 ms | paused | 430 (420–440) | 346 (341–358) | 435 (425–445) | 0 / 55–75 |

Median (least–most) in milliseconds. In the joined runs the first 0.41–0.50 s of the command clip was skipped. After the 0.5 s pause the STT PCM began at or before the start of the command clip, or skipped at most 29 ms of it with the 100 ms limit. These are synthetic runs on the simulated input timeline; they do not describe an Echo, real room speech or a rate for the detector.

A later run of the check with the printed offsets, with the same Core version, stepped input clock, synthetic speech and five runs per condition, passed 187 checks with each limit. It missed 0 of 5 joined, 0 of 5 paused and 0 of 1 final press attempts with each limit. Values are rounded to whole milliseconds as printed. This sample does not show a difference from the earlier run or between the limits.

| Reading limit | Condition | Word end → decision | Decision → first PCM at the STT | Lost after the word | Command clip skipped | Leading silence kept |
|---|---|---:|---:|---:|---:|---:|
| 100 ms | joined | 472 (461–494) | 394 (392–402) | 478 (466–499) | 478 (466–499) | 0 |
| 100 ms | paused | 480 (465–495) | 395 (392–401) | 485 (470–500) | 0 | 15 (0–30) |
| 50 ms | joined | 438 (409–451) | 349 (341–357) | 443 (414–456) | 443 (414–456) | 0 |
| 50 ms | paused | 418 (415–482) | 348 (341–349) | 423 (420–487) | 0 | 77 (13–80) |
