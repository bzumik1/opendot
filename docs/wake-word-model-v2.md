# Okay Nabu trigger training and development selection

**No model qualified.** Even at the strictest deployable cutoff, the four triggers fired 7, 24, 23 and 62 times in about 54.65 armed hours of development speech. At most five events would have met the 0.10/h cap. All 508 standalone candidates failed that cap. There is no standalone or paired selection. Calibration and test remain sealed.

The [design](wake-word-v2.md#rules-fixed-before-training) and [offline protocol](wake-word-bench.md#selection-before-training) apply at the Stage 3 lock `b47ce7b6`. This is a CPU experiment with weak human labels. The primary ranking measure is the worst of three group averages of file no-hit, using original and moderate in equal shares. Only timed synthetic examples measure misses, strays and capture latency. No device, recognition, household or retail inference follows from these measurements.

## Decisions before scoring

- Fit T and T-L once with seed 26001226, the same source bank, sampler cursor and batch sizes. The input is the shipping frontend's signed 40-channel grid. Each 213-frame training crop shares computation across six overlapping 193-frame windows. The first ends 40 ms before the estimated end and the last 160 ms after it, to the nearest 10 ms. Use the maximum adjacent-pair mean logit for each weak region. Choose one of the last five windows for each other example.
- Use only training uploads outside the verifier reservation. Use the locked 20 ms energy regions with 10 ms hop, bridge 250 ms, retain 350–2,500 ms candidates and compress to at most 1,740 ms. No uncertain recording becomes a negative. Draw Czech, English and remaining languages with probabilities 30%, 40% and 30%, then uniformly over groups, regions and two renders. No human annotation or strong training alignment is assumed.
- Use only the previous trainer's dry training voices, training noise and allowed LibriSpeech training items. Exclude every reserved index and reader before drawing, including from mixtures and mining. Use no earlier feature bank, mining results, spent validation or test item for fitting. The [bench inventory](wake-word-bench.md#other-sources-and-limits) describes the reservations. Check text against the reserved families. Balance synthetic speech by voice family, then speaker.
- On 35% of human, synthetic and confusable renders append level-matched training speech. A quarter of those draws start immediately and the rest uniformly 1–4,800 samples later. Keep the end at the wake word through time scaling and propagation. Randomize the lead from 2.2 to 3 s and render 1.2 s of tail. Keep original gain on a quarter of human renders. Add rooms only to dry renders, half the time, with nominal RT60 of 0.15 to 0.75 s. Use a 70/20/10 split of background, competing speech and hard mixes with SNR ranges 5–25, 3–20 and −3 to 5 dB. Substitute simulated playback residue on a tenth of augmented draws.
- The storage budget limits the number of unique mixtures. Cache signed features of two variants per eligible human region and 24,576 positive, 24,576 confusable, 65,536 speech and 12,288 noise crops. Sample with replacement and mask up to two channels and five frames on half the draws. Synthetic voices are the available Round 2 training prompts. The new Czech controls remain diagnostic. There is no extra Czech speech bank or matched re-encoding of negatives.
- Each batch contains 15 weak, nine synthetic positive, 16 confusable, 32 speech, eight noise and 16 mined examples. Replace the last 16 by speech before mining. Divide binary cross-entropy by the sum of weights, using 0.3 for weak, 1 for synthetic positives, 2 for ordinary negatives and 3 for confusable and mined. Use Adam with β of 0.9 and 0.999, clip global norm to 5, warm up for 1,000 steps to 0.001 and use cosine decay to 0.0001. Update EMA with decay 0.999.
- At each mining round scan 45 h of reading and 5 h of noise, rotating sources. Rank local maxima of three consecutive scores from the folded float EMA, at most ten per item, at least one second apart. Screen reading by transcript and the highest 100 automatically by ASR. Keep up to 2,048 per domain to fit the shared storage budget, replace half on refresh, jitter up to 80 ms. The two networks can choose different peaks in the same source hours.
- Refresh normalization layer by layer on 2,048 fixed training windows. Fold the scales and offsets, replace two representative inputs by silence and saturation for full-integer conversion, and require the Stage 5 graph check. The dense layer before logistic is the same fully connected operator as the Stage 1 fixtures. The 193×1×40 input uses 26/255, the output 1/256, both with zero point −128.
- Check every trained export against the reference before ranking. Sweep all 256 integer cutoffs with genuine resets. Use 128–254 for standalone, pooled development speech at most 0.10 events per armed hour, noise at most 1, timed miss at most 15% pooled and by voice/reader macro, similar at most 5%, timed stray at most 1% and p95 at most 500 ms. Weak file no-hit and multiple-hit are separate proxies. Show the 15% clear target against original no-hit as well. If none qualify, retain only diagnostic results and leave both seals closed.
- Use 10,000 paired, language-stratified group draws, compare directly to the minimum worst bucket, then break one-standard-error ties by pooled file no-hit, MACs, earlier step and higher cutoff. For the chosen trigger only, use the same ranking for paired 64 through standalone with a 2/h speech cap and the same latency limit. Keep the lower cutoff only on improvement. Require 22,400 samples before the current block since reset. No V admission without credible adjudication of false proposals.

## Smoke and schedule

Before any Stage 4 development score, the first 500-step run reached 37.38 steps/s for T and 14.99 for T-L, excluding the tracing step. Restarting a separate run in a fresh process at step 250 reproduced the final checkpoint, folded float parameters and int8 graph byte for byte for both networks. Stage 5 accepted both graphs, 70,128 and 214,928 bytes. The two 60,000-step fits project to 5,607 seconds of lock time at those rates, leaving more than ten hours for mining, conversion and overhead. Keep both full schedules, with mining at 15,000 and 35,000 and EMA exports at 30,000 and 60,000. Lock waits are additional wall time.

The first transcript audit reproduced all 32,097 item lengths and the whole-reader reservation, then flagged possible mentions. The initial smoke models were discarded for selection. Quarantine every reading item matching the broad transcript rule before drawing or mining, rebuild the feature bank and repeat the interrupted smoke. No new development score informed this decision.

The screen found one training item with the token “NABU”. That left 30,013 eligible reading items. The rebuilt training set contains 10,159 weak regions from 6,072 files across the training groups and 147,294 cached crops in all. After rebuilding all crops, both 250 + 250 step runs again matched the uninterrupted 500 steps, including checkpoint bytes, folded parameters and int8 files. T reached 38.11 steps/s and T-L 15.14, projecting 5,537 s combined for updates, so the 60,000-step decision stands. Both Stage 5 inspections passed again. On a training-only smoke clip, 149 full-window and cached scores per model matched TensorFlow Lite reference. The development sweep agreed with the native detector on that clip at standalone 0 and 128 and paired 179 to 64.

## What ran

Both schedules reached 60,000 steps. The shared disk guard paused T-L at step 37,714. After space became available, the original launcher verified the freeze, feature chunks and checkpoint identity and resumed with update 37,715. Every later slice used the same optimizer, EMA and sampler state. Each of four mining passes covered 50 training hours and produced 4,096 examples. The automatic screen of the top 100 in each pass found no further quarantine candidates. We did not train V. There were no adjudicated false proposals to meet the admission rule. The design therefore missed its verifier objective.

| Export | Bytes | SHA-256 of signed int8 TFLite |
|---|---:|---|
| T 30k | 70,128 | `883b74f566d161a8d889c0afb5878da19828fa9f7195f4c65a11bab39455f090` |
| T 60k | 70,128 | `f2d8dabe84ba09e85cffb22a7c1d9b20fd860f1b8db0d156dbec760417a90289` |
| T-L 30k | 214,928 | `5fd8588cd3c2e199881e3613897b25b75bbad7f2a51e250654f787907f13f44c` |
| T-L 60k | 214,928 | `fd86e92f050da5ae6df53cefbb9829a0b41eb1fab41dbacee1a02419f2edfbf5` |

The Stage 5 inspector accepted all four graphs. Their full-window costs are 1,447,920 MACs for T and 4,710,032 for T-L. The cached estimates are 47,536 and 173,648 per 40 ms respectively. Timing on an Echo is unmeasured.

### Parity before the sweep

For each export, the shipping detector at 179 and at 179 switching to 90 agreed with the independent TensorFlow Lite BUILTIN_REF detector on all 1,173 decodable raw files and 10,584 one-breath splices. All 94,056 comparisons included event edges, scores and disabled samples. The frontend is shared. The independent path recomputes windows after a hit. Identical windows within a graph can reuse their reference result.

Every 127th trial, starting with the first in each panel, also went through whole-window Rust, cached Rust and BUILTIN_REF without detector resets. There were 1,468 raw and 12,862 splice score comparisons per export. In a separate check on the same sampling grid, start at offsets 0, 37, 223 and 559 samples. For each of these 376 streams per export we compared all three inference paths (57,188 scores per model) and compared both detector settings with feeds of 80, 160 and 320 samples (9,024 comparisons overall). All agreed. Feed widths divide the decision interval and the first possible event edge. Arbitrary packet sizes and discontinuities remain outside this check.

### Quantization review

For each standalone cutoff 128–254, compare the int8 detector with the folded float EMA on the same signed frontend features. Round and clip float probabilities to the same score grid before summing. No increase in original or moderate no-hit or timed misses exceeded one percentage point. All four models exceeded the 0.02/h speech regression threshold somewhere, so ranking waited for the following review.

| Model | Flagged cutoffs | Cutoff with largest increase | Float → int8 events | Increase per armed hour | Float → int8 events at 254 |
|---|---:|---:|---:|---:|---:|
| T 30k | 81 | 150 | 329 → 354 | 0.459 | 8 → 7 |
| T 60k | 1 | 204 | 184 → 186 | 0.037 | 27 → 24 |
| T-L 30k | 1 | 239 | 90 → 94 | 0.073 | 22 → 23 |
| T-L 60k | 4 | 221 | 278 → 280 | 0.037 | 60 → 62 |

We checked per-source counts at every flagged cutoff. For each graph at its peak regression and at 254 we replayed up to two files per source and direction of count change, 51 file/cutoff pairs in all. Native Rust reproduced the int8 counts and disabled samples. At each first different decision, three BUILTIN_REF windows and three individually evaluated float windows confirmed the opposite crossings. For example, on validation reading item 137 at T 30k cutoff 150, the int8 scores 128, 182 and 163 sum to 473, above 450. Float gave 117, 170 and 145, summing to 432. A changed hit also changes subsequent resets. At 254 one point can matter. On spent reading item 67 with T-L 30k, 253 + 255 + 255 crossed while 252 + 255 + 255 equalled the strict threshold.

Even the lowest float speech rates were 0.146, 0.494, 0.403 and 1.098/h in table order. Quantization contributed to the failures at some cutoffs. The float triggers already missed the speech goal. We retained the original exports, scoring and limits.

## Development failure at the strictest setting

The table uses **254 on every trigger for diagnosis only**. All other deployable points failed the speech cap too. Timed misses and strays use the 1,500 synthetic validation positives. Macro weights voice/reader pairs equally. Similar phrases are the 998 validation controls. Stray means at least one unmatched event. Latency ends at the capture edge and excludes compute, queueing and the gate.

| Model | Speech events/h | Noise events/h | Timed miss % | Macro % | Similar % | Stray % | p95 ms |
|---|---:|---:|---:|---:|---:|---:|---:|
| T 30k | 0.128 | 0.381 | 36.40 | 36.63 | 4.11 | 0.47 | 493.5 |
| T 60k | 0.439 | 11.851 | 26.47 | 23.75 | 10.72 | 4.87 | 429.0 |
| T-L 30k | 0.421 | 18.770 | 23.67 | 22.29 | 9.82 | 5.87 | 498.0 |
| T-L 60k | 1.135 | 85.027 | 14.73 | 12.22 | 22.34 | 19.33 | 363.0 |

The only point below both the noise and similar-phrase limits was T 30k at 254. It missed 546 timed positives. T-L 60k at 254 kept both timed miss limits but fired 218 times on noise and had unmatched events on 290 timed files. One 30-second noise clip alone produced seven hits. Some fires came at the first possible decision 1.06 s after reset. Neither ten seconds of digital silence nor a seeded low-level uniform-noise probe fired at 254 on any model. The observed false accepts warrant checking cold-start padding and the difference between training backgrounds and weak positive crops. These probes cannot identify the cause.

### Comparison with stock and Round 2

Stock runs at 247 and Round 2 at 179. The four development exports below all run at 254. The cutoffs produce different false accept rates. No calibration-matched comparison is available. The [bench](wake-word-bench.md) describes possible stock exposure to Collective, Round 2's earlier use of these banks and the limited independence of upload groups and synthetic voices.

Human entries are percentages of eligible files without a hit anywhere. Parentheses are 95% percentile intervals from 10,000 paired resamples of whole upload groups within plurality language, seed 26001226. Average the two conditions within file before resampling. The worst bucket is recomputed in every draw over 20 Czech and Slovak, 175 English and 211 other groups. There are 1,123 files, including 115 Czech files from 13 groups.

| Detector | Original | Moderate | Czech original | Pooled both | Worst group average |
|---|---:|---:|---:|---:|---:|
| Stock | 14.51 (11.85–17.31) | 24.58 (21.40–27.77) | 7.83 (0.00–16.44) | 19.55 (16.87–22.39) | 23.42 (19.43–27.83) |
| Round 2 | 22.26 (19.31–25.26) | 27.34 (24.04–30.69) | 19.13 (12.23–25.93) | 24.80 (21.81–27.82) | 26.05 (23.17–31.16) |
| T 30k | 20.57 (17.48–23.81) | 28.05 (24.57–31.55) | 14.78 (3.08–28.57) | 24.31 (21.20–27.52) | 27.00 (23.65–36.37) |
| T 60k | 12.73 (10.45–15.13) | 17.36 (14.72–20.15) | 7.83 (1.00–15.84) | 15.05 (12.69–17.51) | 20.02 (16.06–24.16) |
| T-L 30k | 11.84 (9.54–14.31) | 18.08 (15.49–20.75) | 6.96 (1.06–13.71) | 14.96 (12.66–17.37) | 19.11 (15.23–23.22) |
| T-L 60k | 4.72 (3.47–6.01) | 8.64 (6.91–10.43) | 3.48 (0.00–7.07) | 6.68 (5.32–8.06) | 10.37 (7.38–13.56) |

Differences are trigger minus comparator in percentage points with paired 95% intervals. Negative means fewer files without a hit. For all four triggers, the highest group-average no-hit rate was in the remaining languages.

| Trigger | Czech + Slovak % | English % | Worst minus stock | Worst minus Round 2 |
|---|---:|---:|---:|---:|
| T 30k | 23.78 | 22.95 | +3.58 (+0.40 to +13.56) | +0.96 (−4.17 to +9.80) |
| T 60k | 11.30 | 11.70 | −3.40 (−7.21 to +0.46) | −6.02 (−12.49 to −2.47) |
| T-L 30k | 9.01 | 13.20 | −4.31 (−8.37 to −0.17) | −6.94 (−13.29 to −3.49) |
| T-L 60k | 4.08 | 5.11 | −13.05 (−17.03 to −9.21) | −15.68 (−21.57 to −12.45) |

A detector that fires on unrelated sounds can score well on weak files. On original files, multiple hits occurred in 135 for stock, 121 for Round 2 and 134, 210, 244 and 474 for the four exports. Human files can contain several attempts. The apparently low no-hit rates for T-L 60k cannot establish the 5% clear or 10% moderate miss goals.

| Detector | Severe no-hit % | Overlap no-hit % | Word alone % | Zero gap % | Zero gap penalty in points, 95% interval |
|---|---:|---:|---:|---:|---:|
| Stock | 44.70 | 53.61 | 9.98 | 24.94 | +14.97 (9.45–21.00) |
| Round 2 | 36.33 | 36.95 | 12.47 | 19.05 | +6.58 (3.51–10.15) |
| T 30k | 43.72 | 38.38 | 14.63 | 23.64 | +9.01 (5.22–13.12) |
| T 60k | 31.43 | 28.05 | 9.35 | 15.48 | +6.12 (3.17–9.36) |
| T-L 30k | 29.83 | 26.18 | 3.57 | 11.22 | +7.65 (4.55–11.17) |
| T-L 60k | 18.34 | 15.94 | 0.34 | 4.42 | +4.08 (2.04–6.47) |

The splice comparison averages 12 phases within each of 147 files. A zero-gap command lost 159, 108, 135 and 72 hits respectively out of 1,764 file/phase pairs. None gained hits. The command can itself cause a hit, and splicing cannot reproduce a person's continuous speech.

The speech soak covers 55.798 wall hours and noise 2.916. Armed hours exclude warm-up after every reset. Intervals for event rates are central exact 95% Poisson intervals. Counts can cluster within a recording. The short Czech and noise panels remain incomplete for tight bounds.

| Detector | English /h | Czech /h | Speech events / armed h | Speech /h (95%) | Noise events / armed h | Noise /h (95%) |
|---|---:|---:|---:|---:|---:|---:|
| Stock | 0 | 0 | 0 / 54.659 | 0 (0–0.067) | 0 / 2.624 | 0 (0–1.406) |
| Round 2 | 0.197 | 1.528 | 16 / 54.655 | 0.293 (0.167–0.475) | 1 / 2.624 | 0.381 (0.010–2.123) |
| T 30k | 0.099 | 0.509 | 7 / 54.657 | 0.128 (0.051–0.264) | 1 / 2.624 | 0.381 (0.010–2.123) |
| T 60k | 0.394 | 1.018 | 24 / 54.652 | 0.439 (0.281–0.653) | 31 / 2.616 | 11.851 (8.052–16.822) |
| T-L 30k | 0.296 | 2.037 | 23 / 54.653 | 0.421 (0.267–0.631) | 49 / 2.611 | 18.770 (13.886–24.815) |
| T-L 60k | 0.808 | 5.352 | 62 / 54.642 | 1.135 (0.870–1.455) | 218 / 2.564 | 85.027 (74.114–97.094) |

T 30k at 254 had the fewest speech events. Its rate difference was +0.128/h (+0.036 to +0.249) against stock and −0.165/h (−0.342 to approximately zero) against Round 2, resampling readers and parliamentary days. On timed synthetic positives, its miss rate was 36.40% (29.91–44.52), versus 62.93% (54.47–69.83) for stock and 14.33% (10.04–18.89) for Round 2. The paired differences were −26.53 points (−33.24 to −18.81) and +22.07 (+18.20 to +26.81), resampling voice/reader pairs. Its 493.5 ms p95 was within the 500 ms limit but missed the 200 ms goal. By 300 ms it found 879 of 1,500 examples, versus 547 and 1,265. No graph reached the 2% similar-phrase goal.

## Why it failed

We found two faults on training and development audio after the first run. Their separate effects need a controlled comparison.

**A third of the human examples lacked detection evidence.** The recipe took every stretch of sound between 350 and 2,500 ms in a Collective upload as an example of the word. At stock 128 and Round 2 at 90, 3,387 of 10,159 regions lacked a detection between 0.2 s after the start and 0.5 s after the end. Isolating the regions recovered 38, leaving 3,349 (33 %). In 6,080 of 6,324 whole files at least one detector found a candidate somewhere. A 90-file ASR sample showed that the rejected regions include plausible wake words as well as other speech and empty transcripts. See the [recount](#what-the-diagnosis-establishes).

**The models never saw a window that is not full yet.** After the start and after every hit the detector clears its history and decides again from 1.06 s on, while part of the 1.93 s window is still blank. Every training crop had at least 2.2 s of sound before the word, and the search for hard negatives skipped the first 2.2 s of each recording. On development noise at 254 most false accepts fall in exactly that state:

| Model | Noise events | Within 2 s of a reset | At the first possible decision |
|---|---:|---:|---:|
| T 30k | 1 | 1 | 1 |
| T 60k | 31 | 30 | 9 |
| T-L 30k | 49 | 46 | 25 |
| T-L 60k | 218 | 202 | 91 |

On Czech parliamentary speech it was 2 of 2, 3 of 4, 5 of 8 and 13 of 21. The English speech panels were not split this way.

Longer training on examples that say background sound is the word fits the pattern that the later checkpoints and the larger model fired more. That link is a conclusion, not a measurement. Whether correcting both faults is enough has to be shown by another training run. The size of the models is not shown to be the limit.

## Reproduction and refusal

The private training root holds the original source snapshot in `locked/`, including the pre-result version of this document as `recipe.md`. The SHA-256 of `freeze.json` is `c9ba212f2b97afeda2f06d10aa0ca4a6473ae3172b8ae8369dca0f6020ccb3e7`. The original source, data and package digests in that file are the training provenance. Both model families and all four exports were complete before any of the following edits. The SHA-256 of `trained.json` is `c7b443d34fd6b4683d4fd62ad8b07e2749ef0f5389035546811de87163de2f69`.

- `launch.sh` now uses the current Stage 5 tooling. It moves the already hashed sweep executable to `locked/sweep` because `sweep/` is also the result directory. It verifies the executable digest and requires the additional feed checks before the sweep.
- `rehearse.py` adds `feeds` for the different input widths and offsets. For a failed selection the stand-in also exercises the paired path. `provenance.py` now records the scoring code separately and writes the current report fields. This document adds the results. No fit, prediction, sweep, ranking, bench or design source changed. These operations only read the completed weights. The 576 disposable feature chunks were removed after all four export hashes matched.
- The [trainer](../tools/wake-word-train-v2/) runs via `sh tools/wake-word-train-v2/launch.sh TASK` with the shared lock and disk guard. The post-fit sequence is `rehearse feeds`, then `sh tools/wake-word-train-v2/evaluate.sh`. On flags, inspect before supplying the matching review and running `rank T-30000 T-60000 T-L-30000 T-L-60000`. Only a winner permits the paired pass. Then run `provenance`, `summary` and `rehearse`. To reproduce fitting, restore the frozen sources, recipe and inputs in a separate clean run before rebuilding the feature bank. The revised launcher has a different hash.
- The frozen diagnostic fallback minimizes the number of failed gates, then prefers compliance with the speech cap, lower worst and pooled no-hit and a higher cutoff. Its four failed report cutoffs are 254, 130, 134 and 129. These are the points in `points.json` and `summary.json`. The comparison above instead reads the same sweep at 254 for each graph, saved in `strict.json`. Neither set supplies an operating point.

Each export contains the graph, pinned licence, training record, 28 corpus entries and a failed schema 2 report. The development measurements stand in for calibration and test fields solely to exercise the packer. During the run Stage 5 added `selection` and renamed `timing.step_ms` to `timing.step_p95_ms`. The first report attempt stopped on the changed timing field. The revised writer records null with the reason. The current packer rejected all four at the development speech gate. No installable bundle was made.

For rehearsal only, T 30k at 254 with an additional paired path at 90 ran against training media in a temporary root. The stand-in substituted labels, command audio, a training voice and local inventory reads. Each partition stopped after one complete raw row, took a truncated write, resumed with the identical digest, preserved the row and refused a later reopening. All 13 calibration and 265 test stand-in trials had checked panel hashes. Six test rows also exercised independent reference replay. This checks the ledger and replay paths only. Actual remote acquisition, held voice synthesis, sealed performance and timing on hardware remain untested. With no eligible checkpoint, neither seal may be opened for this run.

## Second run recipe fixed before the short fits

Development has already been inspected twice, for selection and for failure analysis. The old search considered 508 deployable standalone points across four exports. Four short diagnostic fits at two fixed cutoffs add eight comparisons. They are ineligible for selection. The proposed full run adds a separate 508 points, then only for a qualifying winner the inclusive grid from 64 to its standalone cutoff. Report the actual counts and every failed gate. Reusing these recordings makes development intervals descriptive. Calibration and test stay sealed.

### What the diagnosis establishes

Recounting the training logs gives 5,801 spans with both detectors in range, 971 with one and 3,387 with neither. Of those last spans 38 have a detection in isolation, leaving 3,349 without either kind of evidence. Of the spans with a hit, 559 have their last hit over 500 ms before the energy endpoint. The old length cap alone forced faster playback for 764 spans. In the 90-file ASR sample, 26 of the 48 spans without a whole-file detection returned empty transcripts, but two transcribed as “Okay Naboo”. A detector miss or an empty transcript cannot certify absence. The contamination rate and its causal contribution remain unknown.

The old 147,294 cached crops served 5.76 million batch slots, about 39 slots per crop before accounting for mining and uneven sampling. Only one negative edge contributed to each update. The training noise bank has 11.397 hours. The old miner used a different phase from streaming and omitted every first decision. Count reset-relative events separately from files. The first three contributing scores end on rows 96, 100 and 104. Even a decision at 2.02 s still uses a partly blank first score. A fixed two-second bin approximates this state. An event resets both the feature extractor and history and can create another such event.

### Data and supervision

- Use seed 26001227 under a separate round4 root. Preserve the first exports. Drop V and release its 423 reserved training groups subject to the same quarantine. Keep the held reader and prompt exclusions. Require the pinned original banks and the multilingual training speech, training human and development human banks for a real run. Cross-check training and development sessions and PCM before use. Never draw development examples for fitting. Exclude Finnish, Greek and Ukrainian wake recordings from training. Use the reviewed FLEURS training split only, CC BY 4.0. No claim of independent speakers follows from upload groups or FLEURS metadata.
- Preserve the old energy proposals. Match stock at 128 and Round 2 at 90 on the whole training recording with the same two seconds of silence before and one after. Require both within the proposal from start +200 ms through end +500 ms, within 320 ms of one another. Anchor at the later detection plus 120 ms, bounded by the energy end plus 120 ms. Take at most 1.74 s back, with up to 120 ms of context before onset. Keep one matched pair per proposal and never reuse it. These are approximate endpoints. Keep natural speed variation without forcing long human regions through the old compressor.
- Changed after the review, before any full fit: a proposal where stock at 128 fires and Round 2 does not is also kept, anchored at the stock detection plus 120 ms with the same bounds. Pairs are assigned first. A proposal where only Round 2 fires, or where both fire more than 320 ms apart, stays out. [Why](#words-that-only-stock-heard). The pilot and the short fits used the rule without this.
- If neither detector finds the word anywhere in a file, also test each proposal independently with pinned Whisper small.en and the bench spelling rule. Keep corroborated spans anchored at their local energy end. This rescue route can still miss unusual pronunciations. Report retained, rescued and dropped spans and sessions by language. Neither rejected nor ambiguous human audio becomes a negative. Sample the old 30/40/30 Czech, English and remaining buckets, uniformly over sessions inside each, then proposals and variants. In speech draws and interference use equal chances for eligible LibriSpeech and FLEURS, uniform by available language within FLEURS.
- Before the smoke test, the FLEURS audit found that raw Czech and Danish speech was much quieter than most other languages. In all four diagnostic cells and both full fits, reject speech segments below −70 dBFS RMS before any amplification. Apply the same active level target as for augmented positives (uniform −42 to −15 dBFS) to 75% of speech negatives before adding noise. Leave 25% at the source gain, as for human positives. Peak-limit the final mixture. For mining, scan eligible speech twice, once raw and once at a deterministic random target in the same range, and noise once. Apply the same speech floor. Limit each source item to ten peaks across both gains and store the gain with its reset position for replay.
- Cache four variants per human proposal plus 49,152 synthetic positives, 49,152 confusables, 172,032 speech and 40,960 noise crops. Keep the first run's augmentation, weights, optimizer, EMA, folding and conversion unless specified here. In every class, select a fresh start on one third of renders, half targeting the first decision and half a later partially padded decision. Preserve the word if long by moving the start earlier. Reset on PCM, recompute the shipping frontend, left fill missing feature rows with signed −128 and align to the four-frame grid. No fake silence through the frontend. One bag covers six consecutive scores, including the first armed triple on first-decision crops. Use mean binary cross-entropy over all six negative scores, retaining positive pooling and the synthetic edge draw.
- Mine at 10k, 20k, 35k and 50k for each model. Scan every eligible training speech and noise item, including multilingual speech. Use the folded EMA rounded to the detector grid, strict three-score crossing at 128 to reset, restart at the exact sample after a hit and include endpoint maxima. Keep up to ten peaks a second or more apart per item, screen the top 100 by ASR and keep 4,096 distinct crops per domain with half carried forward. Use exact aligned bags containing each peak triple without jitter. The mining cutoff defines trajectories only.
- Fit T and T-L once each for 60k steps with the same draws and export at 30k and 60k. Keep the runtime, accelerator constraints, parity checks, all standalone and paired limits, ranking, uncertainty and sealed procedure above. Keep the original three ranking buckets. Report new development groups separately as weak diagnostics. None has the 80 sessions needed for a verdict. Freeze the reviewed data manifests, code and rules before starting full training.

### Diagnostic design

First run the 500-step uninterrupted and split smoke for both models with conversion and reference replay. For the factorial check use only the original training cohort and banks, no mining, two variants per human proposal and a smaller shared background sample. Compare old energy spans and corrected spans, each with full history alone and with reset examples. Hold initialization, augmentation draws, negative loss and batch schedule fixed. Fit T for 3,000 steps per cell with the 3,000-step cosine schedule. Score final int8 EMA at 128 and 254 on both development noise banks and Czech vox-dev with native resets and armed exposure. Include timed synthetic development positives as a check for an inert detector. Report both within-factor contrasts, including reversals. These small fits cannot establish acceptance or isolate each component of the label change.

### Second smoke results and independent replay

The revised recipe including the speech level amendment was saved before rendering or fitting (SHA-256 `549af85161bd50c0d6b0acb1a9c9b2d1d9d146eb7dc51d52bf0ceec9dd6129a5`). The independent replay used the native streaming detector on the four earlier exports. It reproduced every two-second and first-edge count above. Counting exactly whether any of the three contributing windows was padded gave the same totals. On noise, 0, 4, 5 and 70 events respectively followed an earlier hit in the same file. On Czech speech the corresponding counts were 0, 0, 1 and 0.

Pilot runs use `RUN_KIND=pilot` with the launcher and write under `run/round4/astra/pilot`. Run the tasks `inputs`, `test_trainer`, `trial` and `ablate` in order, repeating incomplete slices. The first step verifies the original training cohort and bank identities against the earlier freeze and imports its audited reader map, quarantine and playback simulation. The pilot takes only the original 6,324 uploads. The full input task also requires all three new bank manifests and verifies the new PCM digests. The default destination is the separate `run/round4/astra/full`. Neither the pilot nor the input task can create a selected export.

The pilot retained 5,752 of 10,159 proposals, 5,719 from agreement and 33 from ASR. The cache holds both history conditions for each of 64,590 renders (1,100,613,600 bytes in 161.9 s). The 500-step smoke measured 34.82 steps/s for T and 16.45 for T-L after tracing. At these rates, 60,000 steps each requires about 5,371 seconds of updates. Both 250 + 250 restarts matched the uninterrupted checkpoints, folded float parameters and signed int8 graphs byte for byte. The graphs passed inspection at 70,128 and 214,928 bytes. All 149 reference scores per graph matched full and cached Rust. The smoke also checked the sweep against native resets and verified nonzero loss gradients at every negative edge.

### Short ablation on development

All four T fits ran for 3,000 steps. Each used the new negative loss, level matching, aligned phase and seed. “Old” uses the original spans and length compression. “New” combines filtering, endpoint placement and the revised speed rule. “Warm” uses a full history on every crop. “Mixed” adds fresh starts. The pilot has 6,144 synthetic positives, 6,144 confusables, 16,384 speech and 4,096 noise crops per condition. None of the four saw the added training banks or the expanded miner.

The two noise panels are the same development panels as before, including the spent Round 2 bank. Speech here covers only Czech parliamentary development audio. Each rate uses the actual armed hours after resets. “Padded” counts events for which any of the three contributing scores used blank history. “First” is a subset at 1.06 s. Timed misses use 1,500 synthetic development positives.

| Cutoff | Fit | Noise events / armed h (rate) | Padded / first | Czech events / armed h (rate) | Padded / first | Timed misses |
|---:|---|---:|---:|---:|---:|---:|
| 128 | old-warm | 1416 / 2.235 (633.63) | 1342 / 363 | 310 / 3.845 (80.62) | 149 / 17 | 308 (20.53%) |
| 128 | new-warm | 118 / 2.592 (45.52) | 99 / 15 | 412 / 3.820 (107.86) | 168 / 19 | 280 (18.67%) |
| 128 | old-mixed | 62 / 2.607 (23.78) | 36 / 3 | 302 / 3.848 (78.49) | 79 / 8 | 331 (22.07%) |
| 128 | new-mixed | 49 / 2.611 (18.77) | 21 / 0 | 419 / 3.816 (109.79) | 113 / 4 | 231 (15.40%) |
| 254 | old-warm | 0 / 2.624 (0.00) | 0 / 0 | 0 / 3.929 (0.00) | 0 / 0 | 1368 (91.20%) |
| 254 | new-warm | 0 / 2.624 (0.00) | 0 / 0 | 1 / 3.929 (0.25) | 1 / 0 | 1149 (76.60%) |
| 254 | old-mixed | 0 / 2.624 (0.00) | 0 / 0 | 0 / 3.929 (0.00) | 0 / 0 | 1332 (88.80%) |
| 254 | new-mixed | 0 / 2.624 (0.00) | 0 / 0 | 2 / 3.928 (0.51) | 0 / 0 | 1118 (74.53%) |

At 128 both changes reduced noise events independently. Correcting labels reduced 1,416 to 118 with warm history and 62 to 49 with mixed history. Adding resets reduced 1,416 to 62 on old labels and 118 to 49 on new labels. The combined change eliminated first-decision noise events on these panels. Of the 1,416 baseline events, 920 followed another hit in the same file. Just three of the 49 combined events did. The large improvement partly reflects fewer chains of repeated hits.

**The speech result went the other way.** Correcting labels increased Czech events from 310 to 412 and from 302 to 419. Resets reduced padded Czech events in both comparisons, but total Czech events moved from 310 to 302 and from 412 to 419. Correcting labels improved timed misses in both conditions. Adding resets cost 23 timed hits with old labels and gained 49 with new labels. No comparison matches false accept rates. At 254 all four fits missed most timed positives, so zero noise events there tell little about the two changes.

These eight points were diagnostics only. None even passed the timed miss limit. The two faults matter for noise, especially at reset. They do not explain all the speech failures. One short fit per condition gives no estimate of variation across seeds. The effect of multilingual speech, more unique mixtures and expanded mining remains unmeasured.

The matched comparison is left open on purpose. It needs every cutoff of the four fits, 508 more looks at development, and its answer would not change the recipe: spans without the word have to leave the positives, and mining over speech in 25 languages is the planned answer to false accepts on speech. The full run decides under the unchanged limits.

### Words that only stock heard

The first version of the rule needed both detectors. Round 2 missed 23 % of unseen synthetic voices, so whatever it missed was dropped, and the new model would have learned mostly from words that both old models already hear. Training recordings of the old cohort show the size of it:

| Proposals | Both agree | Only stock | Only Round 2 | Both, far apart | Neither |
|---|---:|---:|---:|---:|---:|
| All 10,159 | 5,719 | 895 | 76 | 82 | 3,387 |
| French, 518 | 236 | 101 | 3 | 7 | 171 |

- Whisper small.en found the phrase in 36 of 60 random spans where both agree, in 27 of 60 where only stock fired, and in 0 of 26 where neither did. It misses many real ones, so this is a comparison and not a share of correct labels.
- The stock detection lies at the same place in both groups: its median is 20 ms before the end of the sound when both agree and 20 ms after it when stock is alone.
- Of the old cohort's 2,349 sessions 2,228 now keep at least one word, before 2,082. For French it is 190 of 197, before 152.

What stock itself does not hear is still missing from the human examples. Only the synthetic voices and the few spans found by speech recognition cover it, so this bias remains.

### Training data audit for the full run

The previous verifier reservation numbered 423 training groups. Of these, 414 have usable recordings after quarantine (1,109 files). The new Collective training bank has 3,843 files, six excluded as Ukrainian, and the development bank has 798. Neither IDs, sessions nor PCM hashes intersect between these two banks. Training consequently has 11,270 eligible uploads across 3,691 sessions. Of 18,294 energy proposals, 11,818 were retained from 10,034 files and 3,470 sessions: 10,327 by agreement, 1,451 by stock alone and 40 by ASR. The rule that needed both detectors kept 10,367 from 8,952 files and 3,257 sessions; the later rule changed none of those labels. The full label pass took 1,055 s without the heavy lock.

Counts below are proposals per language, with sessions counted separately within each language. A mixed session can appear in more than one row. A lost session has no retained proposal in that language, which includes files with no eligible energy interval. Excluded files are outside this table. The English recognizer rescued 29 English proposals and 11 others. This is weak evidence of accent coverage. French lost 18 of 397 sessions, before the change 88.

| Language | Files | Kept | Of which stock alone | Of which ASR | Dropped | Sessions kept | Sessions lost |
|---|---:|---:|---:|---:|---:|---:|---:|
| af | 32 | 37 | 0 | 0 | 20 | 4 | 0 |
| cs | 561 | 640 | 77 | 0 | 301 | 68 | 2 |
| da | 64 | 67 | 15 | 1 | 39 | 38 | 0 |
| de | 2789 | 2965 | 124 | 0 | 1802 | 690 | 50 |
| en | 4331 | 4475 | 653 | 29 | 2271 | 1365 | 77 |
| es | 347 | 335 | 41 | 0 | 181 | 168 | 16 |
| fr | 1030 | 1140 | 339 | 0 | 573 | 379 | 18 |
| hr | 17 | 17 | 0 | 0 | 11 | 3 | 0 |
| hu | 66 | 68 | 5 | 0 | 45 | 36 | 2 |
| it | 339 | 332 | 16 | 2 | 195 | 120 | 10 |
| lb | 8 | 8 | 0 | 0 | 8 | 1 | 0 |
| mk | 8 | 8 | 0 | 0 | 0 | 1 | 0 |
| nl | 633 | 613 | 68 | 2 | 365 | 260 | 24 |
| no | 70 | 65 | 10 | 0 | 49 | 29 | 0 |
| pl | 359 | 367 | 20 | 1 | 272 | 110 | 9 |
| pt | 66 | 74 | 4 | 1 | 30 | 45 | 3 |
| ro | 73 | 77 | 8 | 0 | 36 | 27 | 1 |
| ru | 91 | 95 | 15 | 0 | 35 | 44 | 4 |
| sk | 302 | 344 | 41 | 4 | 201 | 37 | 2 |
| sl | 9 | 13 | 7 | 0 | 2 | 2 | 0 |
| sr | 8 | 7 | 0 | 0 | 3 | 1 | 0 |
| sv | 67 | 71 | 8 | 0 | 37 | 44 | 3 |

The original training speech and noise banks contribute 434.011 and 11.397 hours after exclusions. The FLEURS training bank has 17,941 items in 25 languages and 56.042 hours before the level screen. Measured median RMS was −48.6 dBFS for Czech, −51.9 for Danish and −40.2 for Ukrainian. The mining floor excludes 112 Spanish items and one Finnish item. The renderer screens the actual speech segment before mixing. The multilingual manifests and training split hashes are pinned. The bank loader checks all three new PCM digests during preparation and refuses absent banks in full mode.

### Projected cost and stop

- The full cache would hold 358,568 crops (3,054,999,360 bytes, 2.85 GiB). Eight hard banks add 0.78 GiB. Allow about 4.5 GiB extra in total including journals, checkpoints, exports and development files. The working root with the pilot and new banks measured 11.29 GiB. Even reserving the entire 9 GiB for the new banks in place of their present 6.92 GiB leaves the projection below 20 GiB. Check the disk guard on every slice.
- A timing probe used 256 items from each domain per model with folded smoke weights, including both speech gains. The projected full scan was 2,697 s for T and 2,225 s for T-L per pass. These measurements include frontend work and cache effects. Rebuilding the selected crops projects to another 54–58 s per pass. Updates plus eight scans total about 6.96 hours. Budget roughly **8 hours of lock time to fit and export**, including rendering, ASR screening, repeated launches and conversion. More resets, disk contention or slow scans can extend this. Development parity, scoring, review and lock waits are additional. Use the launcher with at most 1,190 seconds per slice. The mining journal resumes in blocks of 256 items.
- **Stopped before full training.** Only inputs, labels, small rendering and mining probes, the smoke and the four short diagnostics have run. The two main schedules, expanded hard banks, development selection, calibration and test have not run for this recipe. The old exports remain in the original root. The review of the Czech speech regression and the accent losses is done: it changed the label rule and approved the full fits.

The pilot source snapshot is kept in its own `source/` directory. After the four diagnostics, the full-run restart path was corrected for an interruption between writing a checkpoint and producing its mining snapshot. A restart with no remaining updates at that boundary can recreate the snapshot without loading the bank it is about to produce. A synthetic regression test verifies the boundary, mandatory bank on the following update, replay gain, reset offset, padding and saved shape. The pilot never takes this branch.
