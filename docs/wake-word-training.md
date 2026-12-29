# Training a wake word from open data

`tools/wake-word-train/` trains a model for the detector in [wake-word.md](wake-word.md) from corpora under CC0-1.0, CC-BY-4.0, MIT or Apache-2.0 only. It is meant to replace the stock model where the [training data the publisher of the stock models documents](wake-word.md#licences), some of it non-commercial, is a problem.

- Every input is pinned by SHA-256 and has a licence with a page that states it. A source with any other licence, or with none, stops the pipeline.
- The quantized model is measured with OpenDot's own Rust detector, the code that runs in the agent, not with TensorFlow.
- No audio, features or weights are in Git. The model is a build input, as the stock one is.

**State: the pipeline is complete, the model is not good enough yet.** With the shipped recipe the model stays within the limits on the validation set and misses 35 % of the phrases on the test set, where the limit is 25 %. `verify` fails, `bundle` refuses it, and there is nothing to install until a better recipe passes. [Results](#results) has the numbers and the likely reason.

**All results below use synthesized speech and mixed noise on an x86 host. No person spoke to it and nothing was measured on an Echo.** This page is not legal advice.

## Licences

### Stock models and this pipeline

| Role | Stock models, as their publisher documents them | This pipeline |
|---|---|---|
| Wake phrase | speech made with Piper. The voices of the released models are not named; the public notebook uses `en_US-libritts_r-medium`, tuned from `lessac` (research licence) | speech made with seven Piper voices whose recordings and base voices are listed below |
| Negative speech | LibriSpeech (CC BY 4.0), VOiCES (CC BY 4.0), CHiME-6 (CC BY-SA 4.0), DiPCo (CDLA-Permissive-1.0) | LibriSpeech, Speech Commands (both CC BY 4.0) |
| Noise | **WHAM! (CC BY-NC 4.0)**, FSD50K (per clip; of the 10231 evaluation clips 1425 are CC BY-NC, and the publisher does not say which part it used), FMA (per track); the public notebook uses FMA and AudioSet (only the labels are licensed) | DEMAND (CC BY 4.0), FSD50K evaluation clips under CC0 only, the background files of Speech Commands |
| Rooms | the public notebook uses the MIT IR Survey (no licence stated) | Simulated RIR database (Apache-2.0) |
| Features | precomputed set, **CC BY-NC 4.0** as a whole | computed from the audio above by OpenDot's front end |
| Weights | Apache-2.0 | Apache-2.0 |
| Can the training be repeated? | no; the data of each model is not published | yes, from pinned files |

The model repository does not say which corpora went into which stock model. The left column is what the publisher says about its trainer and its feature set, and what its [public training notebook](https://github.com/OHF-Voice/micro-wake-word/blob/4665173cd35f1cff9a61e06fc427f124766c488e/notebooks/basic_training_notebook.ipynb) downloads. The notebook warns that models trained with its data "should be considered as appropriate for **non-commercial** personal use only". That sentence is about the data of the notebook. It does not mention the released weights, which the publisher puts under Apache-2.0.

### Corpora

`corpora.json` is the machine-readable form, with the address, size and SHA-256 of all files (18.9 GB), the attribution and the page that states the licence.

| Corpus | Licence | Used for | What was checked |
|---|---|---|---|
| [LibriSpeech](https://www.openslr.org/12/) `train-clean-100`, `dev-*`, `test-*` | CC-BY-4.0 | negative speech, background talk | page of the corpus |
| [Speech Commands v0.02](https://research.google/blog/launching-the-speech-commands-dataset/) | CC-BY-4.0 | short words, six noise recordings | announcement by Google; `README.md` and `LICENSE` in the archive, which cover `_background_noise_` too |
| [DEMAND](https://zenodo.org/records/1227121), 17 scenes at 16 kHz | CC-BY-4.0 | noise | Zenodo record |
| [FSD50K](https://zenodo.org/records/4060432), evaluation set | clips under CC0-1.0 only, 4914 of 10231 | noise | the licence of every clip in `eval_clips_info_FSD50K.json`; the metadata is CC-BY-4.0 |
| [Simulated RIR database](https://www.openslr.org/26/) | Apache-2.0 | rooms | page of the corpus |
| Piper `en_US-libritts-high`, 904 speakers | CC-BY-4.0 | speech | LibriTTS (CC-BY-4.0) |
| Piper `en_GB-vctk-medium`, 109 speakers | CC-BY-4.0 | speech | VCTK 0.92 and Hi-Fi TTS reader 92 (both CC-BY-4.0) |
| Piper `en_US-hifi_tts_92-medium`, `en_GB-cori-medium` | CC-BY-4.0 | speech, test only | Hi-Fi TTS (CC-BY-4.0) |
| Piper `en_US-joe-medium`, `en_US-mike-medium` | CC0-1.0 | speech | OHF voice datasets and rdh recordings (CC0-1.0) |
| Piper `en_US-kathleen-medium` | CC0-1.0; its base voice CC-BY-4.0 | speech | OHF voice datasets (CC0-1.0), Hi-Fi TTS reader 92 (CC-BY-4.0) |

The last column of a voice names the recordings behind it, the base voice included. The voice repository as a whole is marked MIT; each voice has a model card with the licence of its recordings and the voice it was tuned from, and `prepare` refuses a voice whose card says something else than the manifest. Many Piper voices were tuned from `lessac`, whose recordings allow research only; none of those is here. All pages were read in December 2026. A page can be wrong or change, which is why the evidence address is part of the manifest.

CC BY 4.0 asks for attribution. The bundle's `NOTICE` lists every corpus and parent work with its attribution, address, licence and the address of the licence, says what it was used for and that it was changed; the image installs that file. Works that only chose the cutoff or measured the model are listed too.

### Rejected sources

These are listed in `corpora.json` with their evidence. An entry that names one of them by a name under `match` is refused, whatever licence it claims.

| Source | Licence | Why |
|---|---|---|
| WHAM!, WHAMR! | CC BY-NC 4.0 | non-commercial |
| `kahrendt/microwakeword` features | CC BY-NC 4.0 | non-commercial, made from WHAM! |
| UrbanSound8K, ESC-50 | CC BY-NC | non-commercial |
| CMU L2-ARCTIC; Piper `ryan`, `hfc_male`, `hfc_female` | CC BY-NC, CC BY-NC-SA | non-commercial |
| FMA | per track | many tracks NC or ND |
| CHiME-5, CHiME-6; Piper `northern_english_male`, `southern_english_female` | CC BY-SA 4.0 | share-alike |
| DiPCo | CDLA-Permissive-1.0 | permissive, but not on the allow-list |
| MUSAN | CC BY 4.0 | its parts have their own licences, not checked |
| AudioSet | labels only | the sound is not licensed |
| MIT IR Survey; Piper `amy`, `danny`, `kusal`, `jenny_dioco`, `alan` | not stated or custom | unknown |
| Blizzard `lessac` and voices made from it | research only | proprietary |
| ARU speech corpus | CC BY 3.0 or 4.0 | the voice card and the record of the corpus disagree |
| Sam, the non-binary voice; Piper `sam` | Apache-2.0 | the repository also has audio of other speakers, described only as publicly available, and the voice card does not say which files were used |
| Alba speech corpus; Piper `alba` | CC BY 4.0 and a condition | the record adds "Any use derogatory to the voice talent is prohibited." |

A small pilot on 22 December 2026, before the list was final, used two of these voices: `alba` for test phrases and `sam` for training phrases. Its model failed, is not used and is not in the repository; no later training, validation or test data of a model has either voice.

### Rules of the validator

`python3 -I tools/wake-word-train/run.py check` reads the manifest, the trainer list and the recipe. Every other command does the same before it starts. It refuses:

- a licence that is not exactly `CC0-1.0`, `CC-BY-4.0`, `MIT` or `Apache-2.0`. Non-commercial, no-derivatives, share-alike, proprietary, unknown and missing licences each have their own message; an expression such as `MIT OR CC-BY-NC-4.0` is refused as well;
- every rejected source by the names that `match` lists for it, in an id, title, attribution, address, file name or parent work. Case, accents, punctuation and spaces do not matter, so `W.H.A.M.` and `ESC50` are found; a harmless name that contains a rejected one is refused too, and titles must be plain ASCII. WHAM! and the precomputed feature set are refused by the code itself, and a manifest that does not list them as rejected is refused too;
- a voice without the recordings it was made from, its base voice (or `none`) and its model card, a base voice that was rejected or that the parent works do not name, and a parent work with a licence that is not allowed;
- FSD50K or anything else from Freesound without a rule for its single items, also as a parent work;
- a rule for single items that maps a licence page to a licence which is not that of the page. FSD50K has such a rule, and a clip whose licence is not in it is left out when the data is prepared;
- unknown or repeated keys, a file without HTTPS, size or SHA-256, and a name that would leave its directory;
- a recipe that uses a corpus the manifest does not have, or the same file set or speaker for training and for test.

The validator cannot read a licence page. It checks that what somebody wrote down is allowed and complete; the table above says who published what, and a new corpus needs the same reading.

The bundle is checked by the same rules when it is made and when it is installed.

### Tools

| Tool | Licence | Role |
|---|---|---|
| [microWakeWord](https://github.com/OHF-Voice/micro-wake-word) at `4665173c` | Apache-2.0 | network and streaming export, nine files pinned in `trainer.json` |
| TensorFlow CPU 2.22.0, Keras 3.16.0 | Apache-2.0 | training and conversion |
| Piper 1.9.2 with espeak-ng | GPL-3.0-or-later | makes the speech |
| ONNX Runtime 1.32.0, NumPy 2.5.5, soundfile 0.14.0 (libsndfile, LGPL-2.1-or-later) | MIT, BSD-3-Clause | audio |

Piper is a program on the training host. Nothing of it is linked into OpenDot, copied into the repository or shipped in an image. Its licence covers the program, not the sound it writes; the voices are covered above.

The pipeline itself is `MIT OR Apache-2.0`.

## Requirements

| | |
|---|---|
| Host | Linux x86-64 with AVX2 and glibc 2.28 or later, Python 3.12, Rust, network for `fetch` and `pip` |
| Disk | about 52 GB: 19 GB of downloads, 31 GB of prepared data, 2 GB of Python packages |
| Memory | 2.5 GB at the peak of mixing the scenes with 8 processes, 0.3 GB for the training, both without the page cache; the speech synthesis was not measured. The host had 16 GB |
| CPU time | about 7 hours for `prepare`, one hour by the clock with 8 processes on a Core Ultra 5 235T; 37 minutes for `train`, 49 by the clock because the host had other work; 3 minutes by the clock for `verify` |
| GPU | not needed and not used |

The network has about 30,000 weights, so the time goes into speech synthesis and into copying small batches. Training uses one thread on one processor core; [repeating a result](#repeating-a-result) says why. A GPU would shorten only the 37 minutes of training, and TensorFlow promises repeatable results on a GPU only for the same card, driver and version. It was not tried; for another recipe with a much larger network it could pay off.

### On the Echo

| Budget | Limit | This model | Stock `okay_nabu` |
|---|---|---|---|
| Model file | 102,400 bytes | 62,280 | 60,264 |
| Memory of the detector, model included | 98,304 bytes | 70,159 | 65,231 |
| Multiplications per second of audio | 1,200,000 | 826,666 | 803,200 |
| Speed on the training host | 50 times real time | 1099 | 1116 |

The first three do not depend on the machine: `verify` refuses a model that is over them. The speed is a coarse check for a mistake, not a statement about the MT8519. No measurement on an Echo exists for either model. The multiplications are the useful comparison: a model at the limit costs 1.5 times as much as the stock one in the network, and the front end costs the same for both.

## From nothing to a model

```sh
python3.12 -m venv local/prepare
local/prepare/bin/pip install --require-hashes --only-binary :all: -r tools/wake-word-train/requirements/prepare.txt
python3.12 -m venv local/train
local/train/bin/pip install --require-hashes --only-binary :all: -r tools/wake-word-train/requirements/train.txt

run=tools/wake-word-train/run.py
python3 -I $run check
python3 -I $run fetch --work local/wake-word-work
local/prepare/bin/python -I $run prepare --work local/wake-word-work --jobs 8
local/train/bin/python -I $run train --work local/wake-word-work
python3 -I $run verify --work local/wake-word-work --jobs 8
python3 -I $run bundle --work local/wake-word-work local/wake-word-local
```

`check`, `fetch`, `verify`, `bundle` and `install` need only Python 3.12 and, for `verify`, Cargo. `prepare` and `train` have separate environments because one of them needs Piper and the other TensorFlow. `--corpora` and `--recipe` take other files, for example for another phrase; the rules above hold for them too.

| Step | What it does |
|---|---|
| `fetch` | Downloads over HTTPS, checks size and SHA-256, and only then gives the file its name. A wrong file is deleted. |
| `prepare` | Reads the archives without unpacking them to disk, synthesizes the speech, mixes the scenes, and computes the features of the training scenes with the Rust front end. Finished stages are kept; a stage is made again when its files or their licences, its part of the recipe, its code or the pinned packages changed, or when its result no longer has the recorded SHA-256. The code that decides only what is allowed (`manifest.py`, `licences.py`, `recipe.py`, `fetch.py`) is not part of that, because it runs again each time. |
| `train` | Imports the pinned files of microWakeWord after checking their bytes, trains, quantizes to INT8 and checks the [contract](#the-model-contract). |
| `verify` | Chooses the cutoff on the validation set, measures once on the test set, checks the limits. |
| `bundle` | Refuses unless model, training, prepared data and report belong together and the report passed. Writes `model.tflite`, `LICENSE`, `NOTICE` and `provenance.json`. |

### Data

| | Train | Validate | Test |
|---|---|---|---|
| Phrase, clips | 12,000, each in 6 scenes | 1000 | 2000 |
| Similar phrases, clips | 8000, each in 6 scenes | 1000 | 2000 |
| Of these left out: silent, too short or long, or a similar phrase spoken like the phrase itself | 28 similar phrases | 0 | 1 phrase |
| LibriTTS speakers | 0–779 | 780–841 | 842–903 |
| VCTK speakers | 0–89 | 90–98 | 99–108 |
| Single voices | Joe, Kathleen | Mike | Cori, Hi-Fi TTS 92 |
| LibriSpeech | `train-clean-100` | `dev-clean`, `dev-other` | `test-clean`, `test-other` |
| DEMAND scenes | 13 | washing machine, traffic | office, restaurant |
| FSD50K CC0 clips | by uploader | by uploader | by uploader |
| Rooms | by room | by room | by room |

No speaker, room, uploader or recording is in two columns. Two limits of that: VCTK, Cori and Hi-Fi TTS 92 share one base voice, and Kathleen, a training voice, was tuned from it too, so the reader behind that base, who is also the reader of both single test voices, is not wholly new to the model; and all speech comes from one family of synthesizers. The 70 similar phrases are the same texts in all three columns, only the voices and the scenes are new. The rate for them says how well the model tells known texts apart, not how it does with a phrase it never saw; LibriSpeech is the test for that.

A scene has a random level from −45 to −15 dBFS. 80 % have noise at −3 to 20 dB, 60 % a room, 20 % other talk at the same time and 50 % talk right before the phrase. The ranges are in `recipe.json`.

### Training

The network is microWakeWord's MixedNet with the sizes in the recipe: 1.5 s of context, one result every 30 ms. The loop is OpenDot's: Adam, 52,000 steps of 128 windows, a weight of 15 on negative windows, and a running average of the weights as the result. There is no early stop and no choice between checkpoints, so within one run nothing depends on the validation set except the cutoff. The recipe itself was tuned on the validation set, as [Results](#results) says.

### The model contract

The export must be a TensorFlow Lite file of at most 256 KiB with

- one INT8 input `[1, n, 40]` with n from 1 to 10, scale 26/255 and zero point −128;
- one UINT8 output with scale 1/256;
- state kept in resource variables, and only these operators: `CALL_ONCE`, `VAR_HANDLE`, `READ_VARIABLE`, `ASSIGN_VARIABLE`, `CONCATENATION`, `STRIDED_SLICE`, `SPLIT_V`, `RESHAPE`, `CONV_2D`, `DEPTHWISE_CONV_2D`, `FULLY_CONNECTED`, `LOGISTIC`, `QUANTIZE`.

`wwt/contract.py` checks this without TensorFlow and without running the model. The Rust detector is a little more generous, for example with the input scale; the contract follows what the front end produces. A model that passes has also been loaded and run by the detector, because `verify` does that.

## Measuring

`tools/wake-word-train/harness` is a small program around the crate `wake-word`. Its command `load` takes models and answers for each whether the shipping loader accepts it, and if not why; the tests use it. For a measurement it gives each clip to a fresh detector in steps of 10 ms and prints when it fired. The crate's feature `evaluate` lets it load a model that is not pinned; the SHA-256 is still required and checked. The agent never enables the feature, and CI builds it without.

| Number | Meaning | Limit |
|---|---|---|
| False rejects | phrases without a detection between the middle of the phrase and 1 s after its end | 25 % |
| Stray | other detections in the clips with a phrase, per clip | 1 % |
| False accepts | detections per hour of LibriSpeech and noise together | 0.5 per hour |
| False accepts in noise | the same for the noise alone | 1 per hour |
| Similar phrases | clips of a similar phrase with a detection | 5 % |
| Latency | end of the phrase to the detection, 95th percentile | 500 ms |

The first second of each clip does not count as time, because the detector cannot fire while it warms up. There are only about 1.5 hours of noise, so its limit is coarse: one detection passes and two do not.

The cutoff is the one with the fewest false rejects among those within the limits on the validation set. There, false accepts have the stricter limit of 0.25 per hour (`selection` in the recipe): the best of several cutoffs looks better on the set that chose it than on another, and at the limit itself about half of the good models would fail the test set by chance. If no cutoff is within these limits, `verify` stops before it reads the test set. The report has a one-sided 95 % upper bound next to each rate. `verify` fails if a limit or a budget is missed, and `bundle` refuses a model without a passed report, a report made with another recipe and a cutoff that is not the one the validation set gives. For that reason `--cutoff` and `--model` write their report elsewhere.

Another model runs on the same test set with

```sh
tools/wake-word-models.sh --okay-nabu local/wake-word
python3 -I tools/wake-word-train/run.py verify --work local/wake-word-work --model local/wake-word/okay_nabu.tflite --cutoff 247 --report local/stock.json
```

### Results

Measured on 22 December 2026. The cutoff, 250 of 255, comes from the validation set.

| | Limit on test | This model, validation | This model, test | Stock `okay_nabu` at its cutoff 247, test |
|---|---|---|---|---|
| Missed phrases | 25 % | 19.7 % | **34.9 %, fails** | 60.4 %, fails |
| Stray detections per clip | 1 % | 0 | 0.05 % | 0 |
| False accepts per hour | 0.5 (0.25 on validation) | 0.17 (2 in 11.6 h) | 0.08 (1 in 12.1 h) | 0 in 12.1 h |
| False accepts per hour of noise | 1 | 0 | 0 | 0 |
| Similar phrases accepted | 5 % | 1.1 % | 0.8 % | 6.5 %, fails |
| Latency, 95th percentile | 500 ms | 110 ms | 180 ms | 280 ms |

**The model does not pass.** Misses on the test set by voice:

| Voice | Clips | This model | Stock |
|---|---|---|---|
| VCTK, new speakers | 684 | 24 % | 50 % |
| LibriTTS, new speakers | 965 | 25 % | 57 % |
| Cori | 170 | 75 % | 90 % |
| Hi-Fi TTS 92 | 180 | 92 % | 91 % |

With new speakers of the two voices that gave most of the training speech, the misses are near those of the validation set. With the two voices that have a model of their own they are three to four times as high, and the stock model misses about 90 % there too. Two explanations fit: 870 speakers from two synthesizer models are less variety than the number suggests, or these two voices say the phrase badly. Nobody has listened to the clips, so this is open. Noise matters as well: 47 % are missed below 0 dB and 23 % without added noise or talk.

How to read the table:

- The comparison favours this model. Its test speech and scenes come from the same synthesizer family and the same mixer as its training data; those of the stock model do not. It does not show that this model is better with people.
- The recipe was tuned on the validation set. Seven trainings differed in steps, weight of the negatives, width of the network, mix and scenes per phrase; the shipped recipe is one of them, and the only one with a cutoff within 0.25 false accepts per hour. On the validation set, at cutoff 252, the highest in the recipe:

  | Training | Steps | Weight of the negatives | Scenes per phrase | Other change | False accepts per hour | Missed |
  |---|---|---|---|---|---|---|
  | first draft | 22,000 | 5 | 2 | | 0.52 | not recorded |
  | A | 52,000 | 5 | 2 | | 1.03 | 9.5 % |
  | B | 22,000 | 15 | 2 | | 0.26 | 22.6 % |
  | C | 52,000 | 5 | 2 | 80 filters instead of 64 | 1.63 | 9.3 % |
  | D | 52,000 | 15 | 2 | | 0.60 | 14.7 % |
  | E | 52,000 | 10 | 2 | speech has a share of 16 instead of 10 | 0.60 | 14.3 % |
  | F, shipped | 52,000 | 15 | 6 | | 0.09 | 21.5 % |

  One detection is 0.09 per hour, so small differences in that column mean little.
- The limit for missed phrases was 5 % in the first draft, a guess. After the validation results, and before this model was measured on the test set, it became 25 %; the stricter limit for choosing the cutoff was added at the same time. The stock model's result on the test set was already known then. The limits were not changed afterwards.
- The test set has now been looked at, voice by voice. A recipe changed because of it needs new test voices, or its result has to say that the test set is no longer unseen.

What to try next: more training voices with a model of their own, if their licences allow it, and more negative speech, for example `train-clean-360` of LibriSpeech (23 GB more). And recordings of real people, with their consent, before any claim about use in a home.

## Repeating a result

| Pinned | How |
|---|---|
| Corpora and trainer | SHA-256 of every file |
| Python packages | version and SHA-256 of every wheel, for `prepare`, `train` and the linter; both steps refuse to run with other versions and record the SHA-256 of the list |
| Randomness | one seed; each scene has its own generator from the seed and its place, so the number of processes does not matter |
| Speech | ONNX Runtime with one thread and seeded noise for each batch |
| Training | one thread on one core, deterministic TensorFlow kernels, oneDNN and the graph optimizer off |
| Order | archives are read in a fixed order, results are written in the order of the plan |

The scenes and the model of the results above were made twice, in two directories, with 6 and 8 processes, and with the training pinned to two different fast cores. The digest of the prepared data (`01d004bf…`) and the model (`061bee60…`) were the same both times. The voices and the other banks were made once in full and checked by SHA-256 the second time; that they repeat was shown with a small data set, as described below.

The digest of each stage is in `prepared.json`, the digest of the model in `training.json`, and both in the bundle. The model depends on the kind of processor core. TensorFlow's kernels probably cut their work into blocks by the cache sizes the core reports, and the order of floating-point sums follows from the blocks. On the host here, whose processor has fast and slow cores, twelve trainings pinned to a fast or a slow core gave one model per kind, each of them every time; without a pin the result changed with the core the process happened to start on. `train` therefore pins itself to the first processor it may use and records the model and the caches of that one in `training.json` and in the bundle. `taskset -c N` chooses another.

The preparation does not show this: a small data set made on the fast cores with three processes and on the slow cores with five was the same byte for byte, the speech included. A processor of another family can still round differently in ONNX Runtime or NumPy.

So another host may get other bytes with rates close to these. Compare the digest of `prepare` first: it shows which half differs.

## Putting the model into an image

```sh
OPENDOT_SATELLITE=1 OPENDOT_WAKE_WORD=local tools/build-image.sh
```

The build takes the bundle from `local/wake-word-local`, checks it again, installs the model with its `LICENSE`, `NOTICE` and `PROVENANCE.json`, and compiles its SHA-256, name, phrase and cutoff into the satellite agent. See [satellite.md](satellite.md#what-the-image-contains). `tools/wake-word-models.sh --local BUNDLE DIRECTORY` does the check and the copy alone; its file `PIN` has the four values that the build passes on as `OPENDOT_WAKE_WORD_PIN_SHA256`, `_NAME`, `_PHRASE` and `_CUTOFF`. A model with a lower cutoff for a [checked word](wake-word-ha-nextgen.md#a-lower-cutoff-while-the-word-is-checked) has a fifth line, `paired`, passed on as `OPENDOT_WAKE_WORD_PIN_PAIRED`; this trainer makes none. An incomplete or malformed pin stops the compiler.

### A model that sees a whole window

`run.py bundle` makes the bundle of a model trained by the steps above. A model of the [second kind](wake-word.md#models-that-see-a-whole-window) comes from another trainer, which writes five files into one directory; `run.py pack DIRECTORY BUNDLE` turns them into a bundle that the build takes in the same way:

| File | Contents |
|---|---|
| `model.tflite` | the model, one of the two known designs and nothing else |
| `LICENSE` | the same Apache-2.0 text as above |
| `training.json` | SHA-256 of the model, its name and phrase, digests of the recipe, code, data and packages, the seed, the processor |
| `corpora.json` | every work used to train, select, calibrate or test, with its licence, as in the first kind of bundle |
| `report.json` | both cutoffs, digests of the split and of the scoring code, the result on development with which the model was selected, the calibration at each cutoff, the test value for each limit, and the time of a step or why there is none |

`report.json` in full:

| Key | Value |
|---|---|
| `schema`, `model_sha256` | 2, and the model it is about |
| `split`, `score` | SHA-256 of the split and of the scoring code |
| `cutoff`, `paired`, `unpaired` | the two cutoffs, the second lower than the first; without a lower one `paired` is null and `unpaired` says why |
| `selection` | the result on the development part with which this checkpoint was selected: the same five values as a point of the calibration. Its cutoff may differ from the one set later on calibration |
| `calibration` | `standalone` and `paired`, each with `cutoff`, `armed_hours`, `speech_accepts_per_hour`, `missed_worst` (the worst language group) and `missed` (all files), from 0 to 1. `paired` is null without a lower cutoff |
| `limits` | the value measured on the test for each limit. `latency_p95_ms` may be negative: a hit can come before the marked end of the word |
| `timing` | `step_p95_ms`, the 95th percentile of the time of a step on one core of the device, or null with the reason in `unmeasured` |
| `passed` | true |

`pack` and the build both check, whatever the report calls it:

- **The graph.** It has to be exactly one of the two designs: the operators and their versions, shapes, scales, zero points and options, no tensor that no layer uses, and no numbers the integer arithmetic cannot carry. Layers may share a constant that suits each of them. The loader in the agent is a small interpreter and takes a wider family of models than this, so it accepts some that are refused here. The other direction must not happen: what is packed has to load. Tests give both sides the same good, wrong and damaged models to look for that. The size is checked per design: 150,000 bytes for T, 256 KiB for T-L.
- **The selection.** On development the model accepted speech at most 0.10 times an armed hour, at a cutoff from 128 to 254.
- **The calibration.** Each point has to be of the cutoff that is built in. The ordinary cutoff may accept speech at most 0.10 times an armed hour, the lower one 2 times. The lower one has to be below the ordinary one, because an equal one changes nothing, and it has to miss fewer words: in the worst group or over all files, and more in neither.
- **The test.** Each value against its [limit](wake-word-v2.md).
- **The time of a step.** Below 3 ms. Until the model has run on an Echo the report can only say that it has not. The bundle then passes, and its provenance keeps saying that this limit is open. A time measured on a computer does not belong there.

What they cannot check: whether the numbers were measured as the report says, on the audio it says, and whether the test was opened only once. That is up to whoever scored, and to the review. `tools/check-wake-word-image.sh` looks for the SHA-256 of the model in the agent. This shows that the agent expects this file, not that it can load it; the check of the graph shows that.

The provenance of this kind has `schema` 2.

The way back is a build without `OPENDOT_WAKE_WORD`. Images with a satellite are not uploaded by CI, whichever model they have.

`provenance.json` is a statement by whoever trained the model. The checks find a wrong licence, a damaged file and a report about another model. They cannot find a person who writes down something else than what they did. Install a bundle only if you made it or trust its author.

## Security

- `fetch` follows redirects to HTTPS addresses only and names itself `file-fetch`, nothing about you or the project. A download is limited to its pinned size.
- Archives are untrusted: the readers take regular files by name pattern, never write a member to disk, and limit the size of a member.
- `train` runs code from the pinned files of microWakeWord and the hashed wheels, and nothing else that was downloaded. It never loads a pickle, a Keras file or a model from the network. Piper voices are ONNX graphs without custom operators.
- The bundle is data. Installing it runs no code from it, and its texts must be what the checker itself would write.
- The TensorFlow Lite file is parsed by safe Rust with fixed limits, and the agent does so only for the hash that was compiled in.

## Tests

```sh
python3 -m unittest discover -s tools/wake-word-train/tests -t tools/wake-word-train
cargo test --locked --manifest-path tools/wake-word-train/harness/Cargo.toml
sh tools/test-wake-word-image.sh
python3 -I tools/check-model-files.py
```

The tests make their own corpora, voices and models from generated signals. Tests that need NumPy, soundfile, TensorFlow, the harness or the pinned trainer are skipped when it is missing; `WWT_HARNESS` and `WWT_TRAINER` name the harness and the trainer directory, and `WWT_REQUIRE` turns a skip into a failure. `test_reference.py` makes three window models with random weights and runs the ignored tests of `wake-word/tests/window.rs` against the reference kernels of TensorFlow; it needs TensorFlow and `cargo`. The workflow `wake-word-train` runs all of them in three environments. It downloads no corpus.
