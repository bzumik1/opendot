# Wake word v2: design and targets

This is the plan for a better wake word on the Echo Dot 5: a stronger detector on the device, and a second opinion from Home Assistant when it offers one. It was written before any training. The phrase stays "Okay Nabu".

**Nothing here has run on an Echo.** Accuracy figures quoted from elsewhere are named with their source. Shapes, sizes and operation counts were measured on models with random weights. How the finished system compares with a real Echo running Alexa can only be shown by the side-by-side test that Jakub runs at the end.

| Part | Document | State |
|---|---|---|
| Design, targets, licences | this page | fixed on 26 December 2026 |
| Second opinion from Home Assistant | [wake-word-ha-nextgen.md](wake-word-ha-nextgen.md) | in the agent, off by default |
| Offline bench | [wake-word-bench.md](wake-word-bench.md) | locked on 26 December 2026; calibration and test are sealed |
| Training and results | [wake-word-model-v2.md](wake-word-model-v2.md) | two runs, **no model met the limits**; stopped on 28 December 2026; [earlier speech and noise both cost words](wake-word-model-v2.md#earlier-speech-and-noise-apart). [Two short fits](wake-word-model-v2.md#two-short-fits-old-and-new-training-sound) of 29 December: louder training sound helps after earlier speech, but not enough for a full run. The verifier of Home Assistant [is no better teacher](wake-word-model-v2.md#the-verifier-of-home-assistant-as-a-teacher-no) |
| The agent's side of the new detector | [wake-word.md](wake-word.md#models-that-see-a-whole-window) | in the agent and the image build, off: no image contains such a model |
| First run on an Echo and the comparison with Alexa | [wake-word-first-run.md](wake-word-first-run.md) | planned; waits for a unit and for Jakub |

Two models designed this together and criticised each other's drafts: Claude Opus 5.6 (protocol, Rust, accelerator limits) and GPT-6.3 Astra (speech model, data, statistics).

## Why the last attempt was not enough

Round 2 (branch `t3-hp/wake-word-round2`, after the [first training](wake-word-training.md)) trained a 59 KB microWakeWord model on synthetic speech. On voices it had never heard it missed 23.4 % (95 % interval 13.4–35.5 %) with 0.58 false accepts an hour; the limits were 15 % and 0.5. What went wrong, and what changes:

| Finding | Change |
|---|---|
| All positives came from one family of speech synthesis. One voice was missed 78 % of the time, another 43 % | real recordings of people, given to the public domain for this purpose, lead the training. Synthetic speech is a minority |
| The check of the pronunciation did not test the first vowel, and nobody had listened to the clips | the check covers the vowel, including the Czech "okej" and "oukej". Unclear clips count as weak evidence and never as negatives |
| The model had the size limit of an ESP32 | up to 256 KiB and ten million multiplications a second |
| Test voices, threshold and rule were spent on one look | the test set is sealed, its reads are logged, and the old test voices never serve as a test again |
| The stock model accepted 50 of 368 similar phrases, "okay bamboo" in 19 of 23 | similar phrases get their own share of every training batch and their own limit |

## Targets

There is no public miss rate of an Echo Dot 5, and none of the figures below names both the misses and the false accepts of a product. So there is no number to beat, only a range in which a good system lies.

| Source | Figure | What it is worth |
|---|---|---|
| [Dubois et al., PoPETs 2020](https://doi.org/10.2478/popets-2020-0072), 134 h of television | 15 distinct false activations by "Alexa" on an Echo Dot 2 and 7 on a Dot 3, repeats counted once. 0.95 an hour was the worst device of the whole comparison | measured by others, old devices; distinct events are not a rate per hour |
| [Presentation at an ETSI workshop, 2022](https://docbox.etsi.org/Workshop/2022/11STQWORKSHOP/SESSION01/SURFACEINK_BEROL.pdf), slide 11 | at most 3 false accepts in a 24 h recording (0.125 an hour) for devices with Alexa built in | told by a test house, not published by Amazon; no limit for misses |
| [Amazon, arXiv 2008.03790](https://arxiv.org/abs/2008.03790) | 9.3 % missed | the false accept rate is not given |
| [Amazon, two-stage detection](https://cdn.amazon.science/c0/cb/31eaaf3b4fb68b1064d9d43398da/monophone-based-background-modeling-for-two-stage-on-device-wake-word-detection.pdf) | 4.2–5.1 % missed | the same |
| ESPHome's own `okay_nabu`, version 20241226.3 | 0, 0.376 and 0.751 false accepts an hour at the cutoffs 217, 176 and 143, on DiPCo | published by its authors, without misses |

| Measure, offline bench | Limit | Goal | Stretch |
|---|---|---|---|
| Missed, clear recordings | 15 % | 5 % | |
| Missed, noise 5–15 dB below the voice and a normal room, Czech accent included | reported | 10 % | |
| False accepts an hour, speech | 0.5 | 0.10 | 0.05 |
| False accepts an hour, noise | 1 | | |
| Similar phrases accepted | 5 % | 2 % | |
| Recordings of a wake word with a further, wrong hit | 1 % | | |
| End of the word to the decision, 95th percentile, without the gate's 350 ms | 500 ms | 200 ms, 300 ms with the verifier | |

The limits are those of Round 2 and did not move. The bench has to support them: 100 hours without the phrase and at most four false accepts bound the rate below 0.10 an hour with 95 % confidence; with fewer hours the claim shrinks accordingly.

**What a comparison with Alexa can show.** Both devices in one room, the same people, random order, swapped places, matched hours of background, and equal loudness if both speak. The upper 95 % bound of the difference in missed light-ups must lie below zero, and that of the difference in false light-ups below +0.02 an hour. The sentence this allows is "fewer missed light-ups than this Echo, with false light-ups within +0.02 an hour". It is about the light and not about answers, and "better than Alexa" is not a result of [that test](wake-word-first-run.md#part-4-comparison-with-alexa). The phrases differ and Alexa also checks in the cloud, so it describes the two systems and not the two models. No offline number can replace it.

## Design

```
 microphones → mute gate → frontend (40 bands, 10 ms)
                              │
                    trigger, always on, CPU          about 1–4 million multiplications/s
                              │ enough confidence
              ┌───────────────┴────────────────┐
   Home Assistant checks               no such help: a higher cutoff,
   (wake word audio agreed)            optionally the local verifier
              │                                │
              └────────── Assist run ──────────┘
```

### Second opinion from Home Assistant

ESPHome 2026.12 lets a satellite send the sound of the wake word itself with the command. Home Assistant's Voice Support then listens to the word again with a larger speech model, may reject it, may choose between several satellites, and looks for the point where the command begins. That gives a second opinion from a model far larger than the detector. When the command follows without a pause, its start is sent too, which is otherwise lost, as far as the audio that was kept reaches back. With only 100 ms of it and a decision 480 ms after the word, the first 380 ms cannot be sent. How much of it is recognised depends on where Home Assistant ends the word. The check can also be wrong or give no verdict in time.

It costs privacy: 1.5 seconds from before the decision leave the device in the usual setting, and up to 5 if it is set so. So it is an option, off by default, and even with it nothing is kept unless this connection of Home Assistant has asked. [wake-word-ha-nextgen.md](wake-word-ha-nextgen.md) has the rules and the proof about Mute.

### The detector

Everything is int8, without state inside the graph, so the same file runs in the Rust interpreter and compiles for the AZ2 accelerator.

| | Trigger T | Trigger T-L | Verifier V |
|---|---|---|---|
| Kind | causal convolutions over time, depthwise separable | the same, wider | residual convolutions over time and frequency |
| Input | 1.95 s × 40 bands | the same | 2.10 s × 40 bands |
| Parameters | 41,937 | 162,545 | 96,921 |
| File | 70,128 bytes | 214,928 bytes | 117,256 bytes |
| Work | 1.19 M multiplications a second | 4.34 M | 5.71 M per call |
| State between steps, outside the graph: least possible | 3,480 bytes | 7,544 bytes | none |
| The same in the agent, plus a copy of that size for a fresh start | 4,392 bytes | 9,384 bytes | not run there |
| Limits | 150 KB, 10 M/s, 256 KiB of working memory, 3 ms a step | 256 KiB, otherwise the same | 1.5 MB, 60 M, 2 MB, 80 ms |

The stock model has 60 KB and does 0.8 M multiplications a second.

- **T and T-L get the same training.** T-L is taken only if it is better by the rule written below. It alone may use 256 KiB, which is the size the runtime accepts today.
- **V is optional.** It is trained only if the trigger proposes nearly all real wake words (98 % clear, 95 % in noise), at most 30 candidates an hour, and at least half of the false ones are similar phrases. It stays only if it lowers the misses of the worst language by at least one percentage point, and misses no more of the Czech wake words and of those followed by the command at once.
- **Every 40 ms** the trigger gives a score from 0 to 255. Alone, it accepts when the mean of three scores exceeds a cutoff. With Home Assistant's check agreed it may use a lower one, so that fewer people are missed and Home Assistant removes the extra false accepts. That needs at least 1.4 s (22,400 samples) of unbroken sound that this client may have, before the piece of sound being heard; with less, for example right after an unmute, the ordinary cutoff applies. The lower cutoff may light the ring for nothing at most twice an hour. If it does not find more wake words than the ordinary cutoff, it is not used.
- **Another phrase** needs its own data and training. The detector and the agent take its name, phrase and cutoffs from the model's entry; the build, the bench and the test tools need changes ([list](#other-wake-words)). Home Assistant's check also knows `hey_jarvis` and `hey_mycroft`.

**Alternatives considered.** BC-ResNet and MatchboxNet do well on short commands. BC-ResNet's normalisation per frequency band has no counterpart among the operators here, and its two-dimensional maps make the state between steps much larger. T takes from MatchboxNet what fits: separable convolutions over time with growing width. Transformers and recurrent layers cannot be compiled. A single large network that is always on would spend the processor time that the echo canceller needs.

### What the accelerator can take

The compiler for the [AZ2](az2-neural-edge-nna.md) (branch `t3-hp/az2-nna-driver`, commit `933d12b5`) accepts the operators below. Only two of them run on the accelerator; the CPU does the rest.

| Operator | Accepted | Runs on | T, T-L | V |
|---|---|---|---|---|
| `CONV_2D`, with a bias, version ≤ 3 | yes | accelerator | yes | yes |
| `FULLY_CONNECTED`, version ≤ 4 | yes | accelerator | yes | yes |
| `DEPTHWISE_CONV_2D`, version ≤ 3 | yes | CPU | yes | no |
| `ADD`, `RESHAPE`, `LOGISTIC` | yes | CPU | `LOGISTIC` | all three |
| `RELU6` after a convolution | yes, folded into it | CPU | yes | yes |
| `SUB`, `MUL`, `RELU`, `PAD`, `MEAN`, `CONCATENATION`, `QUANTIZE`, `SOFTMAX`, `TANH`, pooling | yes | CPU | no | no |
| State (`VAR_HANDLE`, `READ_VARIABLE`), `STRIDED_SLICE`, `SPLIT`, LSTM | **no** | | not used | not used |

No operator has to be added to the compiler. The stock model needs state and `STRIDED_SLICE`, so it cannot be compiled for the accelerator.

All three models, with random weights, compile for the three memory profiles, and the compiled plan, executed in simulation on the host, gives the reference score in 18 of 18 sampled windows. This has to be repeated with the trained models. For the trigger the comparison then also covers sound that arrives in blocks of 80, 160 and 320 samples, starting at different places in the recording: the measurements feed 160 samples at a time, the agent feeds whatever the microphone delivered.

| Model, profile | Jobs | Instructions | Multiplications left to the CPU | Internal memory needed |
|---|---|---|---|---|
| T `m64` / `m256` / `m1024` | 13 / 9 / 8 | 8,268 / 4,669 / 3,457 | 4.3 % | 385 / 513 / 513 KiB |
| T-L | 22 / 14 / 9 | 16,402 / 8,694 / 4,996 | 2.7 % | 385 / 513 / 513 KiB |
| V | 47 / 38 / 37 | 44,714 / 33,004 / 29,966 | 0 % | 385 / 513 / 512 KiB |

These plans compute a whole window. That suits V, which runs rarely. The trigger does about 30 times less work on the CPU by keeping its state between steps, so it stays there. The accelerator has never run a model on the device, so its speed is unknown and the design does not depend on it.

### Together with echo cancellation

The detector and the audio kept for Home Assistant both read one stream of 16 kHz after the mute gate. The [echo canceller](audio-dsp-aec.md) planned for v1.1 sits before that point and replaces the stream; if it gives the wake word its own second stream, the audio for Home Assistant still comes from the main one. A part of the training mixes in what a canceller typically leaves behind. A veto based on the played sound can lie between the detector and the start of a run without a change to either.

## Data and licences

Data, voices and models are only CC0, CC BY 4.0, MIT or Apache-2.0. No recording and no model is committed. The rule does not cover the programs on the training host: Piper 1.9.2, which makes the synthetic speech, is GPL-3.0-or-later. It is installed there separately. Nothing of it is in the repository, linked into the agent or part of an image. Two of our Python files, `tools/wake-word-train/wwt/speech.py` and `tools/wake-word-bench/preflight.py`, import it into their own process on that host; they contain no code of Piper and stay `MIT OR Apache-2.0`. See [the tools](wake-word-training.md#tools). Nothing of Amazon's was opened, neither audio libraries nor models.

| Source | Licence | Amount | Use |
|---|---|---|---|
| [Wake word recordings of the Open Home Foundation's Wake Word Collective, "Okay Nabu"](https://huggingface.co/datasets/rhasspy/okay-nabu) | CC0 1.0 | 11,886 of 59,526 files chosen, 21.9 h; Czech 1,169, Slovak 645, English 6,000 | training, development, calibration, test, split by upload session |
| [Home voice commands](https://huggingface.co/datasets/domdomegg/home-voice-commands) v1.0, test part | CC BY 4.0 | 916 phrases of one speaker | sealed, a case study |
| Synthetic speech of Rounds 1 and 2 (Piper, approved voices only) | voices CC0, CC BY 4.0; the program Piper GPL-3.0-or-later | 17,989 wake words, 8,949 similar phrases | training |
| LibriSpeech, Speech Commands, DEMAND, the CC0 part of FSD50K, SLR26 rooms | CC BY 4.0, CC0, Apache-2.0 | 464 h training speech before reservation, 11 h noise, 4,000 rooms | reserve 30.171 h from 79 LibriSpeech readers for development, excluded from fitting, mixing and mining. Add both spent reading and noise banks to development |
| [FLEURS](https://huggingface.co/datasets/google/fleurs), training part, revision `70bb2e84` | CC BY 4.0 | 56.0 h in 25 languages: Czech 6 h, Slovak 4 h, the others 2 h | speech without the phrase for the second run; not used in the first |
| [ICSI meetings](https://groups.inf.ed.ac.uk/ami/icsi/) | CC BY 4.0 | 50.888 h | calibration of false accepts |
| [AMI meetings](https://groups.inf.ed.ac.uk/ami/corpus/) | CC BY 4.0 | 70.164 h | final false accepts |
| [VoxPopuli](https://github.com/facebookresearch/voxpopuli), Czech recordings of the European Parliament | CC0; its code and models are non-commercial and not used | 4.373 h development, 5.824 h calibration, 30.012 h test | false accepts and test overlap. Days are disjoint, speakers recur |
| [SONYC backgrounds](https://zenodo.org/records/5129078) | CC BY 4.0 | 1.222 h test, 110 other clips for calibration mixes | split by sensor. Too short for a noise claim |

Not used because of their terms: WHAM!, microWakeWord's ready-made features, UrbanSound8K, ESC-50, L2-ARCTIC, FMA, CHiME-5 and 6, DiPCo, MUSAN, AudioSet and voices derived from Piper's `lessac`.

What the recordings cannot show:

- **They carry no speaker names.** Uploads close in time are kept together, so no session is in two parts, but one person can have uploaded twice. No text may call the split speaker-disjoint.
- **Nobody has listened to them.** A speech recogniser confirms a part; the rest are weakly labelled.
- **The stock model may have been trained on some of them**, which would help it and not us.
- **Speech without the phrase is English and Czech only**, and in the first training run English only. The second adds 25 languages to training, none to the tests. [Every language](#every-language) says what follows from that.
- **No licence-clean Czech television or conversation was found.** Parliament speech is not the same.

## Rules fixed before training

1. Czech and Slovak sessions are cut 55/10/10/25 % into training, development, calibration and test, other languages 70/10/10/10 %. Finnish, Greek and Ukrainian uploads go to test only. People can recur across sessions. Keep all variants together. Exclude the reserved LibriSpeech readers from training and mining. Split Czech parliamentary negatives by day.
2. T and T-L are trained once each with the same recipe: 60,000 steps, seed 26001226, a second and third look for hard negatives at 15,000 and 35,000. Candidates are the smoothed weights at 30,000 and 60,000 steps.
3. Require at most 0.10 false accepts per armed hour on pooled development speech and apply the other limits above. Select only deployable cutoffs, standalone 128–254 and paired 64 through the standalone cutoff. Rank eligible candidates by the highest group-average file no-hit rate among Czech and Slovak together, English, and all other languages together. Average original and moderate results equally within file. Report Czech separately. Tie candidates within one paired bootstrap standard error of the best worst-group result. Break ties by lower pooled file no-hit rate, fewer multiplications, earlier checkpoint, then higher cutoff. See the [bench rule](wake-word-bench.md#selection-before-training).
4. Set cutoffs once on calibration with the same ranking and a pooled cap over English ICSI and Czech VoxPopuli. Show both language rates beside the pooled rate. Count every local paired ring start against its own 2 per armed hour cap, including downstream rejections. Use the lower cutoff only with at least 22,400 samples of history before a 10 ms block since start or reset. If no standalone point meets the limits, the test stays sealed.
5. The test is read once. The stock model at 247 and Round 2's at 179 are scored on the same audio, at their own cutoffs and at cutoffs that the calibration part gives them under the same limit of false accepts. The rates they then really reach on the test are printed next to the misses, because they will differ.
6. Misses get intervals from resampling whole sessions, false accepts exact Poisson bounds. Any part that is missing or too small is called incomplete. Recordings whose word nobody confirmed only give a rate of files with a hit, and it is not mixed with the misses of those where the place of the word is known.

Added on 29 December 2026 at Jakub's request, relayed by the coordinating agent: **a model qualifies only if it meets every limit alone, at its standalone cutoff.** A result with the check of Home Assistant never makes up for a failure there. [Which cutoff applies when the check is missing](wake-word-ha-nextgen.md#a-lower-cutoff-while-the-word-is-checked) is listed separately.

### Added for the second training run

The first run ended at rule 3: [no model qualified](wake-word-model-v2.md). Calibration and test are still closed. Fixed on 27 December 2026, before the second run's full training:

1. Every limit, both models, both export steps, the ranking by three groups, calibration and the test stay as they are. If development fails again, the run stops again.
2. T and T-L are trained once each more, with the [corrected recipe](wake-word-model-v2.md#second-run-recipe-fixed-before-the-short-fits) and a new seed. The verifier V is dropped, and its reserved training sessions go to T and T-L.
3. Training gains two sources: the training part of the [free wake word recordings](#a-separate-multilingual-test), 3,843 files with 6.95 h in German, French, Dutch, English and Slavic sessions, and 56 h of FLEURS speech in 25 languages. Some FLEURS languages were recorded about 20 dB quieter than others, Czech among them, so speech without the phrase is brought to the same range of loudness as the phrase. Otherwise a model could learn that quiet means no. Finnish, Greek and Ukrainian recordings of the phrase stay out of training, also inside a mixed upload.
4. All looks at development are counted: 508 operating points of the first run, 8 of the short diagnostic fits, 508 planned, and the paired ones separately. After that many looks its intervals only describe.
5. Identical audio in training and development is removed and counted. When the test is opened, a rule fixed beforehand removes what also occurs in training, without looking at a model's answer.
6. The new development groups are shown separately and do not rank. A later ranking by the worst of all groups needs minimum group sizes and a matching calibration part, both fixed first.

## Every language

Added on 27 December 2026, after T and T-L were trained and before their evaluation had finished. Neither the models nor the sealed test change because of it.

The wake word has to work for people of any mother tongue, and stay quiet while any language is spoken around it. An average hides a weak group, so every result names the total, each group and the worst group.

### Targets per group

| Measure | Counted per | Limit | Goal |
|---|---|---|---|
| Missed, clear recordings | accent group | 15 % | 5 % |
| Missed, noise 5–15 dB below the voice and a normal room | accent group | reported | 10 % |
| False accepts an hour, speech | spoken language | 0.5 | 0.10 |
| Local ring starts an hour when Home Assistant checks too | spoken language | 2 | |
| Similar phrases of that language accepted | spoken language | 5 % | 2 % |

They equal the limits for the total, so no group gets a softer one. For each group and limit there are three possible results, with one-sided 95 % bounds:

- **met**: the upper bound is at or below the limit;
- **failed**: the measured value is above the limit in a group large enough for a verdict;
- **open**: the measured value is within the limit and the bound is not. A group that is too small is open whatever was measured, and a measured value above the limit is flagged there.

The bounds hold for one group at a time. A statement about several groups needs every group named beforehand to pass, and gives their number. An accent group is only the language an uploader chose. It is not a spoken language, and the two are never exchanged.

"Works in every language" may be written only about groups that have met both limits, misses and false accepts, and with their names. A group without real speakers is marked "synthetic only" and never counts as met.

### What the present data can show

| Speech without the phrase | English | Czech | Any other |
|---|---|---|---|
| Training | 434 h, 1,093 readers | none | none |
| Development | 51.4 h, 225 readers | 4.4 h, 50 days | none |
| Calibration | 50.9 h | 5.8 h, 75 days | none |
| Test | 70.2 h | 30.0 h, 403 days | none |

| Usable recordings of the phrase, files / upload sessions | Training | Development | Calibration | Test |
|---|---|---|---|---|
| English | 4,012 / 1,240 | 564 / 175 | 581 / 179 | 642 / 179 |
| Czech | 561 / 70 | 115 / 13 | 153 / 13 | 300 / 32 |
| Slovak | 302 / 39 | 59 / 7 | 89 / 8 | 174 / 18 |
| German | 347 / 260 | 48 / 40 | 47 / 39 | 43 / 35 |
| French | 350 / 231 | 50 / 34 | 48 / 34 | 49 / 32 |
| Dutch | 342 / 224 | 53 / 33 | 60 / 33 | 49 / 32 |
| Spanish | 347 / 184 | 55 / 27 | 46 / 26 | 60 / 27 |
| Italian | 339 / 130 | 60 / 19 | 40 / 19 | 52 / 18 |
| Polish | 357 / 117 | 56 / 17 | 40 / 17 | 48 / 17 |
| Danish, Hungarian, Norwegian, Portuguese, Romanian, Russian, Swedish, each | 64–73 / 28–48 | 7–11 / 4–8 | 9–16 / 4–7 | 6–14 / 4–7 |
| Finnish, Greek, Ukrainian, each | none | none | none | 97–100 / 34–48 |

The language is the one the uploader chose. The training column includes the sessions set aside for the verifier. Nothing says how many people there are or which accent an English speaker has.

**The sealed test cannot show the goal.** It has no false accepts for any language but English and Czech, and too few sessions of most others for a miss rate of their own. It is read once, as planned, and answers only what it was built for.

### A separate multilingual test

It is a new set beside the present one, chosen from lists, checksums and durations, reviewed, and sealed before any model runs on it. It also needs its own development part, which may be looked at; without one, nobody would know whether another training round is needed.

**The phrase.** The Collective's release has 47,640 files that were never chosen. Only sessions count that hold no chosen file and whose name ending occurs in no chosen file. That leaves:

| Accent group | Sessions | Files |
|---|---|---|
| German | 640 | 4,317 |
| English | 362 | 615 |
| French | 327 | 1,684 |
| Dutch, Afrikaans, Luxembourgish | 225 | 1,270 |
| Slavic without Czech and Slovak: Polish, Russian, Ukrainian, Bulgarian, Slovene, Croatian, Bosnian, Serbian, Macedonian, Belarusian | 177 | 1,015 |
| Spanish, Catalan, Galician | 128 | 620 |
| Nordic: Swedish, Danish, Norwegian, Icelandic, Faroese | 125 | 909 |
| East and South-East Asian: Japanese, Mandarin, Cantonese, Korean, Vietnamese, Thai, Malay, Indonesian, Filipino, Khmer | 107 | 761 |
| Portuguese | 92 | 608 |
| Italian, Romanian | 89 | 152 |
| Middle East: Hebrew, Turkish, Arabic, Persian | 85 | 492 |
| Hungarian, Finnish, Estonian, Lithuanian, Latvian | 92 | 512 |
| South Asian: Hindi, Urdu, Malayalam, Nepali and others | 49 | 504 |
| Czech, Slovak | 0 | 0 |

- Sorted by a hash, the first 120 sessions of a group go to the test, the next 40 to development, the rest to training. A group with fewer gives all to the test.
- A group needs 80 usable sessions for a verdict. With one recording a session, 6 misses in 80 (7.5 %) bound the rate below 14.3 %, and 11 in 120 (9.2 %) below 14.7 %. Smaller groups stay open, and each language inside a group is printed as well. The verdict counts one file of each session, the first after sorting by the SHA-256 of its name. All files together are printed beside it, with an interval that resamples whole sessions.
- The split was made on 27 December 2026 by [multilingual.py](../tools/wake-word-bench/multilingual.py), before anyone trained on or opened a file. The test has 7,621 files. Its list has the SHA-256 `fc354d99ff9d777220538b9407c062cb7cf2d862d5c73d865c8e131c4bb8af7e`; its audio has not been downloaded, and the script refuses to. Development and training take at most eight files a session. German, English, French, Dutch and Slavic have 40 development sessions each, Spanish 9 and Nordic 5. The other groups have none, so development can warn about a weak group but give no verdict.
- **Czech and Slovak have nothing left.** Every file of theirs is in the present split. They need new recordings, or the people of the [first run](wake-word-first-run.md).
- **The files name no speakers.** This part can be called session-disjoint, not speaker-disjoint. The proof with different people has to come from volunteers who are counted, or from a source with speaker names.
- English has to be split by accent, which this source cannot do.

**Speech without the phrase.**

| Source | Licence | Languages | Limits |
|---|---|---|---|
| [VoxPopuli](https://github.com/facebookresearch/voxpopuli), transcribed part | CC0 | English, German, French, Spanish, Polish, Italian, Romanian, Hungarian, Czech, Dutch, Finnish, Croatian, Slovak, with 27–543 h each and 83–1,313 speakers | parliament only |
| VoxPopuli, recordings without text | CC0 | also Portuguese, Swedish, Danish, Greek, Bulgarian and others, thousands of hours each | parliament and interpreters, speakers unknown |
| VoxPopuli, accented English | CC0 | English by speakers of 15 other languages, 28.9 h, 364 speakers | 0.25–3.5 h per accent, so one pooled group |
| [FLEURS](https://huggingface.co/datasets/google/fleurs) | CC BY 4.0 | 102, among them Mandarin, Japanese, Korean, Hindi, Arabic, Turkish and Hebrew | read sentences, about 10 h of training speech a language; its training speakers differ from those of its other parts |
| [Multilingual LibriSpeech](https://www.openslr.org/94/) | CC BY 4.0 | 8 | read books; for training only |

- The test takes 20 armed hours of each language where they exist. Up to four false accepts in 20 hours bound the rate below 0.5; none bound it below 0.15. The goal of 0.10 needs 30 hours without a single one, so it is shown for the total and not for one language.
- With 20 languages some land above four by chance even at a good rate: at 0.10 an hour each does with 5.3 % probability, and at least one of twenty with 66 % if the languages are independent. Five leave a language open; only from eleven on is the measured rate itself above 0.5. The number of languages tested is therefore printed next to the worst one.
- Outside Europe only FLEURS remains, with less than 20 hours. Those languages will mostly stay open.
- Speakers of the training, development and test parts are disjoint wherever the source names them, otherwise days or documents.
- Common Voice is left out for now: new releases need an account and [terms](https://datacollective.mozillafoundation.org/terms) on top of its CC0 licence.
- Speech is fetched in parts, measured, and thrown away. 400 hours would take 46 GB, more than the whole budget.

**Similar phrases.** Words that sound like the phrase differ by language, such as Czech "na buku". A list per language comes before the recordings, and a native speaker or a pronunciation dictionary has to check it.

### If a group turns out weak

The plan was to score the multilingual development part after the one reading of the sealed test. The second training ended before that: no model passed the development part, so the sealed test was not read. The multilingual development part was scored all the same, as a [diagnosis](wake-word-model-v2.md#second-run-development-verdict) that selects nothing. Its sealed test is untouched and is read only if a later model passes everything before it.

A later training round adds what the diagnosis asks for: speech without the phrase in many languages (VoxPopuli, FLEURS and Multilingual LibriSpeech, never the speakers or days of the tests), the free sessions above that were not used yet, and similar phrases per language. Synthetic voices may help to train, but show nothing about a language. The ranking then uses the worst of all groups instead of the present three.

## Other wake words

Prepared on 28 December 2026, after the second training. Nothing was trained or downloaded for it.

| Phrase | [Stock model](https://github.com/esphome/micro-wake-word-models/tree/40ff33f57f8fc6ad71a75ef085abbf742495b225/models/v2), Apache-2.0, trained for English | Checked by [Voice Support 0.4.0](https://github.com/OHF-Voice/app-voice-support/blob/0.4.0/voice_support/wake.yaml) | In the agent |
|---|---|---|---|
| Okay Nabu | yes, cutoff 0.97 | yes | yes, in the image |
| Hey Jarvis | yes, 0.97 | yes; its [changelog](https://github.com/OHF-Voice/app-voice-support/blob/0.4.0/voice_support/CHANGELOG.md#L16-L21) reports a measurement on 120 recordings from a household | known to the detector; no image contains it |
| Hey Mycroft | yes, 0.95 | yes | the same |

- The same directory has a model for "Alexa" and four [experiments](https://github.com/esphome/micro-wake-word-models/tree/40ff33f57f8fc6ad71a75ef085abbf742495b225/models/v2/experiments): Choo Choo Homie, Hey Home Assistant, Hey Peppa Pig, Okay Computer. Voice Support checks none of them, so they would work without a second opinion. OpenDot ships no "Alexa" model, in the repository or in a release.
- The models of [openWakeWord](https://github.com/dscripka/openWakeWord#license) are under a non-commercial licence and are not used.

**What is tied to "Okay Nabu" today.** The detector, the agent and the pin of a local model take the name and the phrase from the model, so they work with another phrase as they are. These do not:

| Where | What has to change |
|---|---|
| `buildroot/board/cannoli/post-build.sh`, the agent's supervisor script, `tools/check-wake-word-image.sh` | the stock file is always `okay_nabu.tflite`; choosing another stock word needs a build option |
| `tools/wake-word-bench`, `tools/wake-word-train-v2` | recordings, spellings, the similar phrases and the check of the transcripts are written for this phrase |
| `tools/wake-word-first-run.py`, `tools/ha-core-*.py` | the phrase that is said or expected |
| `tools/wake-word-recordings.py` | "Hey Jarvis" is its control phrase, which must not trigger; for that word another one has to take its place |

**What one more word costs.**

| | "Okay Nabu", second run | Another word |
|---|---|---|
| Recordings of real people | 59,526 files under CC0 in the release. The bench chose 11,886 of them; from the other 47,640 the second training used 11,818 pieces of sound in 10,034 files | none found under a free licence for the other two. The search covered Hugging Face and the Mycroft community's repositories; [OpenVoiceOS](https://huggingface.co/datasets/OpenVoiceOS/synthetic-wakeword-hey_mycroft) has synthetic ones for "Hey Mycroft", CC BY 4.0 |
| Speech and noise without the phrase | 490 h and 11 h | the same sources, but searched again for the new phrase and for what sounds like it |
| Training T and T-L | 8 h of work, 16 h with the queue | about the same |
| Scoring | 1 h | about the same |
| Disk | 4 GB more | about the same, and the recordings |

So the machine is not the obstacle; the recordings are. Without real people a word can only be shown to work on synthetic voices, and by the [rule above](#targets-per-group) that never counts as met. The order would be: first offer the two stock models as a choice in the build, which needs no training, and train an own model for a word only when "Okay Nabu" has passed and there are recordings for the new one.

## Disk

`/workspace/od-wakeword3` holds everything new and may grow to 20 GB, but the shared disk must keep 85 GiB free, which left about 12 GiB on 26 December. Earlier rounds are read in place.

| GiB | For |
|---|---|
| 2.4 | recordings of the wake word |
| 2.7 | one shard of a speech corpus at a time, read and removed |
| 2.0 | compact audio |
| 2.3 | features |
| 2.2 | tools, checkpoints, logs |
| 1.8 | reserve |

A guard checks the free space before every download, render and training slice, and stops the work below the limit.
