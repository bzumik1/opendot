# Offline wake word bench

Read [the measurements and limits](../../docs/wake-word-bench.md) and [the selection rule](../../docs/wake-word-v2.md#rules-fixed-before-training) first. Use a private work root. Keep audio, weights, metadata, access logs and per-input results outside Git. There is no downloadable test bundle. Only development inputs have been scored.

## Reproduce development

Run here with Rust 1.100.0 and Python 3.12. Set `ROOT` to the private root, `ROUND2` to the previous work root, `TRAINER` to the reviewed Round 2 training tool directory, and `ASR` to the local SYSTRAN small.en snapshot. Use a Python environment with NumPy 2.5.5, PyAV 19.1.0, faster-whisper 1.2.1, CTranslate2 4.9.4, TensorFlow CPU 2.22.0, PyArrow 21.0.0, piper-tts 1.9.2 and ONNX Runtime 1.32.0. Set `PY` to its interpreter. The renderer is imported from `TRAINER`. piper-tts is GPL-3.0-or-later: install it yourself on the host that runs the bench; nothing of it is in this repository or in an image. The guards and shared lock belong to the work root. Stop on any guard refusal.

```sh
export CARGO_TARGET_DIR="$ROOT/run/astra-target" CARGO_BUILD_JOBS=2
export OMP_NUM_THREADS=1 OPENBLAS_NUM_THREADS=1 HF_HUB_OFFLINE=1
export TF_ENABLE_ONEDNN_OPTS=0 TF_NUM_INTRAOP_THREADS=1 TF_NUM_INTEROP_THREADS=1
export TMPDIR="$ROOT/run/astmp" HOLD=1190 PYTHONDONTWRITEBYTECODE=1
B="$ROOT/run/bench"
HEAVY="$ROOT/bin/heavy.sh"
NEED_MB=120 "$HEAVY" cargo build --release --locked --offline
NEED_MB=32 "$HEAVY" cargo clippy --locked --offline --all-targets -- -D warnings
NEED_MB=32 "$HEAVY" cargo test --locked --offline
"$PY" -B -m unittest discover
"$PY" -B freeze.py "$ROOT"
NEED_MB=16 "$HEAVY" "$PY" -B runtime.py "$ROOT/run/seedmodels"
NEED_MB=32 "$HEAVY" "$PY" -Bu labels.py "$ROOT" "$ASR"
NEED_MB=4 "$HEAVY" "$PY" -B noise_index.py "$ROUND2/run" "$B/noise-index.json"
NEED_MB=4 "$HEAVY" "$PY" -B noise_index.py "$ROUND2/run" "$B/noise-test.json" test
NEED_MB=4 "$HEAVY" "$PY" -Bu reserve_readers.py "$B" "$ROUND2/run"
```

Use existing reviewed inventories where available. To rebuild the Czech remainder after the original test inventory is frozen, run the following in order. Each transfer uses a temporary directory, verifies the publisher hash and removes its shard. Only development PCM is retained. The final step excludes every test day, rejects duplicate or out-of-range PCM and creates `vox-dev.jsonl` and `vox-cal.jsonl`.

```sh
for i in 0 1 2 3 4 5; do
    NEED_MB=3150 "$HEAVY" "$PY" -Bu reserve_vox.py "$ROOT" "$i" || exit 1
done
"$PY" -B reserve_vox.py "$ROOT"
"$PY" -B configure.py "$B" "$B/dev-breath.json" "$TRAINER"
BIN="$CARGO_TARGET_DIR/release/wake-word-bench"
CFG="$B/dev-soak.json"
NEED_MB=140 "$HEAVY" "$PY" -Bu score.py "$ROOT" "$BIN" "$CFG"
RUN=$("$PY" -B score.py "$ROOT" "$BIN" "$CFG" --describe)
NEED_MB=16 "$HEAVY" "$PY" -B report.py "$B/$RUN" --labels "$B/labels-dev" --noise-index "$B/noise-index.json"
NEED_MB=16 "$HEAVY" "$PY" -B phrases.py "$TRAINER" "$ROOT" "$ROUND2" "$CFG"
```

`speech-train-dev.json` is the mandatory exclusion list. Its zero-based `index` refers to the pinned `speech-train.json`, with length in samples and a hashed reader group. Remove every listed item and any derived features from training, augmentation, verifier work and mining. Reusing an unfiltered Round 2 feature or mining bank would leak the development readers. The other two reading manifests cover all validation and spent test items. The report keeps the original panels intact and adds reader-grouped English, Czech, pooled speech, and pooled noise. The TV stress and music subset have overlapping exposure and never add hours.

The development template contains absolute `prepared` and `labels` paths, a `models` object and `panels` equal to `["raw","breath","moderate","severe","overlap","timed","room","similar","speech","noise","tv"]`. Set `labels_sha256` to the SHA-256 of UTF-8 Python `json.dumps(labels_by_id, sort_keys=True)`. The reference digest is `13fd722a09b2b40b217c808d4985c0b15fe8a5ea52b7bde72b211238cdf74203`. Alternatively supply `asr` for inline labels and omit `--labels`. The configurator adds `speech-test`, `speech-train`, `noise-test` and `vox-dev`, binds the additional manifests and writes `exposure.json` and `rights-soak.json`.

Each model has `kind`, `model` (absolute file path), `sha256` and integer `cutoff`. Use `rust` for the native comparators. Names `stock` and `r2` enforce the published settings. Other names allow alternative cutoffs. The report orders stock first. Use `--compare r2 CANDIDATE` for a separate report from a single completed run, including common-hit latency. The proxy describes the listed points and does not apply resource or eligibility gates.

## Streaming and parity

Use `stream` for T and T-L. Optional integer `paired` must be at most `cutoff`. The scorer calls the shipping Rust Detector on 160-sample blocks and switches to the lower cutoff only when at least 22,400 samples precede the block since start or last event. Reset and changeover keep the same semantics in the independent TensorFlow Lite `trigger` reference. The reference uses BUILTIN_REF and repeats frontend extraction after a reset. `cascade` takes `verifier`, `verifier_sha256` and `v` for synchronous diagnostic verification. Its cutoff is the proposal threshold.

The helper reads a little-endian u32 sample count followed by that many mono s16le samples, at most four hours. Each input starts a new session. `detect MODEL SHA256 CUTOFF` checks native event, score and peak agreement every 10 ms with a separate aggregation. `stream MODEL SHA256 CUTOFF [PAIRED]` requires 193 rows and a four-frame hop. Both emit JSON with disabled samples and event pairs of end sample and score. `features` emits a little-endian u32 frame count followed by 40 signed bytes per frame.

To check random seed graphs against a previous development run, set `ORIGINAL` to its directory. Run each graph with worker index 0 and count 1, or split over indices 0 to 3 with count 4 under one heavy lock. Repeat unfinished slices with identical parameters. The script reuses only identical window bytes within each graph and compares every event, score and disabled sample count. It rejects input drift from the original run.

```sh
NEED_MB=16 "$HEAVY" "$PY" -Bu parity.py "$ROOT" "$BIN" "$B/dev-breath.json" "$ORIGINAL" T 0 1
NEED_MB=16 "$HEAVY" "$PY" -Bu parity.py "$ROOT" "$BIN" "$B/dev-breath.json" "$ORIGINAL" T-L 0 1
```

## Inventory and sealing

- `freeze.py` checks the five pinned inventory files, upload bursts, exact duplicates and landmark counts. It writes the split and checksum without opening audio. `catalog.py` inventories meeting headers and Czech shard references. `meetings.py ROOT icsi` uses NXT word times and fetches one WAV at a time. For Edinburgh’s single distant microphone AMI release use `sdm.py ROOT INDEX` for each of 36 shards, then `select_ami.py ROOT`. These tools verify Parquet hashes and overlap bytes and select maximum disjoint duration across shards per meeting. Do not mix in the earlier direct WAV inventory.
- `parliament.py ROOT INDEX` processes a pinned Czech Parquet shard. After all six, omit INDEX to combine them. `urban.py ROOT` checks the noise release. These are blind inventory steps before locking. Inputs are under `dl/astra`. Freeze the manifests before any scoring. `playback.py ROOT PREPARED AEC SHA256` checks training-only simulated playback. Keep the held text families and their variants out of training.
- The scorer defaults to development. Calibration requires panels `raw, moderate, severe, icsi, vox-cal`. Final test requires `raw, breath, similar, moderate, severe, ami, vox, sonyc, overlap`. Both require `asr`, stock, r2, a streaming candidate and `exposures` with SHA-256 values for the external JSONL inventories, including sonyc for both. The test caches at most 256 verified speech excerpts during the Czech soak for overlap. Calibration has no overlap pass. The test voice in `command_voice` must have its pinned metadata and model card beside it. Set `trainer` to the reviewed directory containing `wwt/speech.py`. The one-voice held control yields counts only.
- `--partition cal` and `--partition test` with `--describe` give the corresponding digest without reading audio. With `--preflight` and no opening flag they check the local hashes, models on silence, imports, voice loading where required, output paths and guarded disk headroom without opening the ledger. Repeat with the actual configuration on separate training stand-ins, including interruption and resume, before touching the sealed partitions. Unavailable remote payloads can still interrupt scoring. Their checksums are verified on arrival. Only anonymous public URLs are requested.
- A real opening requires the reviewed digest as `--lock` plus exactly one applicable flag, `--open-calibration` or `--unblind-test`. Automatic preflight runs under the partition lease before the first ledger entry. Every opening, read, resume, void and completion is synced to `run/bench/access.jsonl`. For final testing only, SHA-256 of UTF-8 `reference/PANEL/ID` interpreted as an integer modulo 100 selects residue zero for independent reference replay. A disagreement voids the comparison and prevents resume. Only an interrupted run with identical hashes may resume using `--resume`. Repeating a development command continues its matching journal.
- Keep an independently reviewed copy of the input hashes and ledger. This procedural seal relies on the file owner. Do not unblind before the operating points, data, code, rehearsal and unresolved gaps have been reviewed.
