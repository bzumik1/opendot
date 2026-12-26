# Okay Nabu offline evaluation

The [bench](../tools/wake-word-bench/README.md) compares detectors on the same mono 16 kHz signed 16-bit streams. Only development inputs have been scored. The data come from uploaded files, reading, synthetic speech and simulations. There is no device, listening, retail comparison or evidence about command completion.

## Positive files

The [Wake Word Collective](https://huggingface.co/datasets/rhasspy/okay-nabu/tree/9ff59c56a46d8430316e02ba5cd44afa58cc442b) contributors released their recordings under CC0. We selected 11,886 of 59,526 by language and SHA-256 of the repository path, including every Czech and Slovak file. PyAV 19.1.0 decoded the original gain and timing. For the primary panel a file must decode within 30 s, last at least 350 ms, have 200 ms of 10 ms frames above or at −60 dBFS after DC removal, and have fewer than 5% of samples on either rail. Of 367 exclusions, 364 were quiet, one clipped and two failed decoding within the limit. The screen removed 284 of 2,455 MP4 files. Quiet speech matters, so the bench keeps these exclusions separate and also scores all decodable files at original gain.

The split is **upload-session-disjoint, speakers unknown**. A session is an estimate. Group files with the same last four hexadecimal digits by consecutive gaps of at most 600 in the first eight, across the full release. Compare nonempty file and centred PCM hashes across languages. In the pre-split audit, 3,287 pairs shared at least three rare spectral landmarks. Full-file lagged correlation at 0.90 joined no extra groups. Short shared passages, repeat contributors and bilingual speakers can escape.

Group keys are the lowest selected path hash. Any group touching Finnish, Greek or Ukrainian goes to test. Otherwise sort groups within the most frequent language, ties in lexical order, by SHA-256 of `split-v2/` followed by the key. Round cumulative group cuts at 55/65/75% for Czech and Slovak, 70/80/90% elsewhere. All derivatives follow their parent. Of 2,821 training groups including exclusions, 423 are reserved for verifier replay by the `verifier/` ordering. The split SHA-256 is `c62e9499fd33d64a651508e6f8dce525b98bc233a17e5fe6c2d297555ef95952`.

| Partition | Selected | Eligible | Eligible groups | Eligible hours | Czech files / groups | Slovak files / groups |
|---|---:|---:|---:|---:|---:|---:|
| Train | 7,657 | 7,433 | 2,763 | 13.618 | 561 / 70 | 302 / 39 |
| Development | 1,173 | 1,123 | 406 | 2.064 | 115 / 13 | 59 / 7 |
| Calibration | 1,216 | 1,186 | 406 | 2.208 | 153 / 13 | 89 / 8 |
| Test | 1,840 | 1,777 | 556 | 3.248 | 300 / 32 | 174 / 18 |

The [Home Voice Commands](https://huggingface.co/datasets/domdomegg/home-voice-commands/tree/57e2e217768c2f80cb70a2f377d4cd41bbe1578c) v1.0 test shard by domdomegg (CC BY 4.0) remains sealed. Its 916 guided phrases across microphones are a separate single-talker case study.

## What counts

A weak file counts once. Report no detection, and separately more than one detection. A file may contain several attempts, a wrong phrase or none. These rates cannot estimate per-attempt rejection or stray events. Candidate regions use 20 ms frames, 10 ms hops, the 20th percentile energy floor plus 10 dB to enter and 6 dB to stay, gaps up to 250 ms and 120 ms review margins. The energy rule gave multiple regions in 888 eligible development files and none in four. Each file starts cold. In 352 files the first region ended within the initial 1.02 s of warm-up. Two of those had all their regions inside warm-up and neither detector fired. Both recordings extended past warm-up (1.50 and 2.16 s). Among the remaining 350 early files, stock had no hit in 52 (14.9%) and Round 2 in 89 (25.4%). Among 767 with a later first region the counts were 107 (14.0%) and 158 (20.6%). The four files with no region and the two with only early regions remain in the main panel.

[OpenAI Whisper small.en converted by SYSTRAN](https://huggingface.co/Systran/faster-whisper-small.en/tree/d1d751a5f8271d482d14ca55d9e2deeebbae577f) (MIT) independently corroborated 598 of 1,123 eligible files, 60/115 Czech, 343/564 English and 195/444 other. The English-only recogniser used int8 CPU inference, one beam, no prompt or carried text, and a fixed two-word spelling rule. This is a selected subset. All human labels remain weak. A stratified packet of 72 cases awaits optional listening.

Moderate adds 5–15 dB SNR background, severe −3 to 5 dB, and overlap 5–15 dB competing speech, using development sources only. SNR uses active 10 ms signal frames within 30 dB of peak frame power against whole-background RMS. The recipe preserves headroom. Unknown original distance rules out adding another room to Collective. The separate dry synthetic panel uses a simulated direct path with propagation delay and a diffuse exponential tail of nominal RT60 0.25–0.6 s. Replay draws use seed 26001226, source key, partition and condition.

Only synthetic examples have timed labels. Match one event to one attempt in chronological order, strictly after midpoint through end plus 1 s. Also report end minus 150 through end plus 500 ms, prefix fires, extras, hits by 300 ms including misses in the denominator, and signed capture-edge latency relative to the labelled end. Synthetic endpoints are crop boundaries. No queue, wall or microphone latency is included.

## Selection before training

Use the file no-hit proxy because human labels are weak. Apply the [eligibility limits](wake-word-v2.md#rules-fixed-before-training) first. Average the original and moderate no-hit indicators per file, then average files within each upload group. Take the largest group mean across three buckets, with groups weighted equally within each bucket. Pool Czech and Slovak (20 development groups), keep English separate, and combine the remaining languages. Report Czech alone without using it for selection.

Use 10,000 paired resamples of whole groups within their plurality language, seed 26001226. Recompute the maximum across buckets in every draw. Anchor on the lowest observed maximum, breaking exact ties by pooled file no-hit then model key. Tie each candidate to the anchor if the observed difference is at most the sample standard deviation of their paired differences. This avoids chaining ties. Within that set prefer lower pooled file no-hit, fewer multiplications per hop, earlier checkpoint, then higher cutoff. Reuse this rule on calibration for the chosen model. The report shows the proxy over the supplied model list. Restrict it to eligible points for selection. Sweep 0–255 for diagnosis. Selection requires a deployable point, standalone 128–254 and paired 64 through the standalone cutoff, subject to the shipping build accepting it. The reviewed build at `3210d3fe` still requires at least 128 for both pins. No model or cutoff was selected in this run.

## Detector and seal

Stock at 247 and Round 2 at 179 run through this checkout's Rust Detector. The 480-sample frontend advances 160 samples. Warm-up counts 100 feature frames whose latest score is below cutoff. At completed model hops the widened sum of five results must exceed five times cutoff. A hit resets immediately. A separate aggregation checks the event, probability and running peak every 10 ms using the same Rust frontend and graph. It matched on all 36,411,021 blocks per detector across 24,395 development inputs. The 19,983 trials on the 11 original panels reproduced every input hash, event, probability and disabled sample count from the earlier runtime. All 126 separately rendered control trials also matched. The signed int8 T and T-L reference path uses 193 rows, left-filled with −128, a four-frame hop, first eligible at frame 104 and a strict three-score sum. The optional 208-row verifier takes two consecutive high proposals and needs two low results to rearm after rejection. It runs synchronously with a five-call rolling limit. TensorFlow Lite reference inference matched all 163 fixture outputs for each of T, T-L and V. The streaming trigger uses the shipping Rust Detector. Before each 10 ms block it enables a configured paired cutoff only after 22,400 samples have accumulated since start or reset. The first paired decision can therefore arrive at 1.42 s. The three-score history carries across a cutoff change. A detection clears it and starts warm-up again. Seed T uses standalone cutoffs 0, 100 and 120 and paired changes 100→0, 120→100 and 254→120. T-L uses 0, 120 and 140 and changes 120→0, 140→120 and 254→140. Across 1,173 raw inputs and 10,584 one-breath trials, all 141,084 comparisons agreed on event sample, score and disabled samples. At cutoff zero each graph fired 6,790 times on raw recordings and 56,178 times on splices. These random models check arithmetic only.

The scorer binds the config, code including the held renderer, library versions, executable, partition, exposure manifests and split to a digest. Before opening the ledger it checks the local inputs, imports, scratch space, models and a silence probe. Fetched media are checked again on arrival. On final test a fixed 1% hash sample of inputs goes through the independent TensorFlow Lite reference as well. A discrepancy in events, scores or disabled samples voids the run. A separate opening flag and that digest are required for calibration or test. The append-only access log records openings, media reads, resumes and completion. A completed run cannot reopen. Only an interrupted run with matching hashes can continue. Separate acquisition logs cover blind checksums and duration screening. The seal relies on operators preserving the ledger. Review and freeze all inputs and operating points before calibration or final use.

## Development results

Stock missed fewer original files. The ordering reversed under severe noise and competing speech. Stock may have seen Collective. Round 2 used its old validation banks in development. Neither comparison estimates performance on new people.

The table gives the percentage of files with no hit anywhere. Differences are Round 2 minus stock in percentage points. Parentheses give paired 95% percentile intervals from 10,000 resamples of whole upload groups within their plurality language. Variants stay together. The intervals describe this collection and depend on the session proxy.

| Panel | Files | Stock % | Round 2 % | Difference |
|---|---:|---:|---:|---:|
| Original | 1,123 | 14.51 (11.85–17.31) | 22.26 (19.31–25.26) | +7.75 (5.00 to 10.53) |
| ASR subset | 598 | 6.02 (3.85–8.54) | 11.54 (9.03–14.19) | +5.52 (2.52 to 8.52) |
| Moderate | 1,123 | 24.58 (21.40–27.77) | 27.34 (24.04–30.69) | +2.76 (−0.17 to 5.68) |
| Severe | 1,123 | 44.70 (41.21–48.24) | 36.33 (32.86–39.70) | −8.37 (−11.64 to −5.27) |
| Competing speech | 1,123 | 53.61 (49.69–57.47) | 36.95 (33.42–40.49) | −16.65 (−19.94 to −13.36) |
| Quiet only | 49 | 30.61 (19.61–41.46) | 38.78 (27.08–50.00) | +8.16 (−4.26 to 21.62) |
| Quarantine including quiet | 50 | 32.00 (21.28–43.18) | 40.00 (28.57–51.79) | +8.00 (−4.17 to 20.83) |
| All decodable | 1,173 | 15.26 (12.54–18.09) | 23.02 (20.09–25.92) | +7.76 (5.08 to 10.40) |

On originals, 135 stock files and 121 Round 2 files had multiple hits. Giving each group equal weight, the no-hit means were 15.17% and 21.96%. The highest group mean among Czech, English and all other languages pooled was 16.15% for stock and 22.66% for Round 2. On moderate these worst values were 30.25% and 29.44%. Czech alone went from 6.04% to 11.01% for stock and from 18.21% to 21.72% for Round 2. Just 13 Czech groups contributed.

Under the revised proxy, stock and Round 2 respectively had 11.35% and 21.18% no-hit in the combined Czech and Slovak bucket, 18.23% and 26.05% in English, and 23.42% and 24.70% elsewhere. The worst-bucket difference was 2.63 percentage points with a paired standard error of 2.61 points. These are diagnostic results at the published settings.

### One breath

This secondary comparison uses the 147 original files with one energy region and ASR corroboration, from 87 groups, including ten Czech files. Selection ignores detector results. Each file gets one of five synthetic English command texts, 12 paired phases 10 ms apart after 2.4 s of silence and the same sub-frame offset. A 35 dB cutoff relative to peak frame RMS estimates the word end and command onset. We match levels, hold the word and total duration fixed and vary the gap. A splice between talkers cannot reproduce coarticulation.

Averaging phases within each file before resampling, immediate speech adds 14.97 points of no-hit for stock (9.45 to 21.00) and 6.58 for Round 2 (3.51 to 10.15). At zero gap the difference between models is −5.90 points (−12.10 to +0.24). There were no gains over the same phase alone. Each loss count is out of 1,764 paired file and phase combinations.

| Gap | Stock no-hit % | Round 2 no-hit % | Lost hits, stock / Round 2 |
|---|---:|---:|---:|
| Word alone | 9.98 (5.28–15.27) | 12.47 (7.90–17.57) | 0 / 0 |
| 0 ms | 24.94 (18.06–32.19) | 19.05 (13.53–25.00) | 264 / 116 |
| 50 ms | 20.18 (13.85–27.19) | 17.46 (12.22–23.14) | 180 / 88 |
| 100 ms | 15.42 (9.93–21.74) | 15.19 (9.98–20.95) | 96 / 48 |
| 200 ms | 10.66 (5.99–15.93) | 13.83 (8.78–19.48) | 12 / 24 |
| 400 ms | 9.98 (5.28–15.27) | 12.93 (8.10–18.39) | 0 / 8 |

A hit anywhere can include the command. From after the estimated midpoint through 300 ms after the estimated end, stock detected 88.44% alone and 74.38% with no gap. Round 2 detected 83.90% and 78.68%. These are diagnostic counts only.

### Synthetic speech

These are diagnostics on previously used voices. The intervals resample voice and reader pairs, which can share a base model. The first two panels have 1,500 examples each, the third has 998 and the last has 126.

| Metric | Stock % | Round 2 % |
|---|---:|---:|
| Miss, Round 2 timed positives | 62.93 (54.47–69.83) | 14.33 (10.04–18.89) |
| Miss, fresh room and moderate noise | 51.87 (41.52–60.53) | 7.53 (4.40–11.68) |
| Any hit, Round 2 similar phrases | 6.91 (4.84–9.83) | 4.31 (2.88–5.91) |
| Any hit, added English and Czech controls | 20.63 (3.97–39.68) | 16.67 (7.94–34.13) |

On timed positives the capture p50/p95/p99 was 130/270/310 ms for stock and −50/158/382 ms for Round 2. On the 550 common hits Round 2 fired a median 210 ms earlier. By 300 ms stock had found 547 of 1,500 and Round 2 had found 1,265. The tighter window raises misses to 65.33% and 33.40% respectively, with 36 and 284 prefix fires. Negative latency means an event before the synthetic crop ended.

Four validation voices at two speeds read 16 control prompts, including “okay now”, “okay no”, “okay bamboo”, “oukej” and “okej na bod”. Two “oukej” outputs failed automatic screening. No one verified the pronunciations. The [text manifest](../tools/wake-word-bench/families.json) keeps eight other families out of training, including “okay naruto”, “nabuď” and “na buku”. Final synthesis reserves a single Czech medium voice outside the Round 2 banks. Its base model is shared. These families have no scores yet. The single-voice control is secondary and reports counts only, without rates or intervals. No Round 2 test voice qualifies for final evaluation.

### Background events

Rates use armed hours after removing warm-up on every reset. Each cell gives the event count, armed hours and rate per hour with its central 95% Poisson interval.

| Input | Wall hours | Stock | Round 2 |
|---|---:|---:|---:|
| English reading, validation | 10.509 | 0 / 10.455, 0 (0–0.353) | 4 / 10.454, 0.383 (0.104–0.980) |
| English reading, spent test | 10.745 | 0 / 10.695, 0 (0–0.345) | 2 / 10.694, 0.187 (0.023–0.676) |
| English reading, reserved readers | 30.171 | 0 / 29.581, 0 (0–0.125) | 4 / 29.579, 0.135 (0.037–0.346) |
| All English reading | 51.425 | 0 / 50.730, 0 (0–0.073) | 10 / 50.727, 0.197 (0.095–0.363) |
| Czech parliament | 4.373 | 0 / 3.929, 0 (0–0.939) | 6 / 3.927, 1.528 (0.561–3.325) |
| **Pooled development speech** | **55.798** | **0 / 54.659, 0 (0–0.067)** | **16 / 54.655, 0.293 (0.167–0.475)** |
| Validation reading with looped noise | 10.509 | 0 / 10.455, 0 (0–0.353) | 9 / 10.452, 0.861 (0.394–1.635) |
| Noise, validation | 1.308 | 0 / 1.176, 0 (0–3.136) | 0 / 1.176, 0 (0–3.136) |
| Noise, spent test | 1.608 | 0 / 1.448, 0 (0–2.547) | 1 / 1.448, 0.691 (0.017–3.848) |
| All development noise | 2.916 | 0 / 2.624, 0 (0–1.406) | 1 / 2.624, 0.381 (0.010–2.123) |
| Music subset of validation noise | 0.169 | 0 / 0.146, 0 (0–25.293) | 0 / 0.146, 0 (0–25.293) |

The mixture at 3–12 dB is a TV-like stress test. There is no actual TV, home conversation or independent music soak. Do not add these overlapping rows. Across 225 English readers and 50 Czech days, the paired pooled rate difference was +0.293/h (0.159–0.449). Six of Round 2’s 16 events came from Czech speech in under four armed hours. This short panel warrants separate reporting. Speech events can cluster. Under homogeneous Poisson arrivals the one-sided 95% upper limit is 2.996 divided by armed hours for zero events. The pooled development upper limits were 0.055/h for stock and 0.445/h for Round 2. These development results cannot confirm a population claim.

## Blind inventory for later runs

These are checksum and duration measurements before any scoring. No model saw these signals. Public sources are fetched again at scoring and checked against the inventory. WAV files pass through memory. Compressed releases use temporary shards. Each discontinuity starts a fresh stream. Armed hours below are ceilings after the shortest warm-up. The final column is the best possible one-sided 95% upper limit with zero events, in events per armed hour.

| Partition and source | Wall hours | Armed at most | Zero upper |
|---|---:|---:|---:|
| Calibration, English ICSI | 50.888 | 50.846 | 0.059 |
| Calibration, Czech VoxPopuli | 5.824 | 5.245 | 0.571 |
| Calibration, pooled speech | 56.711 | 56.090 | 0.053 |
| Test, English AMI | 70.164 | 62.185 | 0.048 |
| Test, Czech VoxPopuli | 30.012 | 26.996 | 0.111 |
| Test, SONYC backgrounds | 1.222 | 1.098 | 2.729 |

The 100.177 hours of test speech allow at most 89.181 armed hours. At this ceiling the pooled upper limit is 0.034/h for zero events, 0.087/h for three and 0.103/h for four. Czech alone cannot bound 0.10/h even with zero events. The independent noise sample cannot bound 1/h. Any pooled test claim is limited to English meetings and Czech parliamentary speech in cuts of 5.68 s median. Czech alone and independent noise remain incomplete regardless of the count. The pooled result cannot establish a household rate. Calibration pools English meetings and Czech parliamentary speech and shows achieved rates by language beside the 0.10/h standalone and 2/h local paired caps. The separate Czech FLEURS training option contributes no bench hours. Bounds on the selected calibration operating point are descriptive.

- [ICSI](https://groups.inf.ed.ac.uk/ami/icsi/download/), Janin et al., CC BY 4.0. One interaction mix for each of 58 meetings, core NXT v1.0 word times, trimmed ends and splits at gaps over 30 s. There are 156 continuous spans.
- [AMI](https://groups.inf.ed.ac.uk/ami/download/), Carletta et al., CC BY 4.0. We used Edinburgh CSTR’s [single distant microphone release](https://huggingface.co/datasets/edinburghcstr/ami/tree/46f28f2503e2ec48f8867a84eef356c70476beab/sdm) after repeated direct WAV failures. We merged overlapping cuts with identical samples within each shard, then kept the longest disjoint collection of whole spans across shards. No direct WAV contributes hours. We dropped 493 cuts with unexpected format and seven duration mismatches. The panel covers 31,548 spans in 145 meetings, resampled in 58 meeting series.
- [VoxPopuli](https://huggingface.co/datasets/facebook/voxpopuli/tree/42f01879c780b4a2e90ec0b4f616c2ece526e4f1/cs), Wang et al., European Parliament, [CC0 data only](https://github.com/facebookresearch/voxpopuli#license). The test inventory contains 10,652 Czech excerpts in 403 day blocks. Sorting the other 125 days by SHA-256 of the eight-digit date assigns the first 50 to development and the remaining 75 to calibration. Dates are disjoint. Speaker IDs repeat. There are 65 IDs in the source splits on test dates and 58 in the exact test inventory. All 37 development IDs and 40 of 46 calibration IDs appear in test. The additional split has 1,569 development cuts and 2,045 calibration cuts. The 10.651 hours of candidate annotation spans yielded 10.197 hours of decoded speech. The original and remaining inventories each excluded one empty or oversized payload. Meeting and parliamentary selection follows session hash order through the target duration, screening transcripts for possible mentions. Transcripts can miss real mentions. The final overlap panel uses the longest test excerpt and the first 255 others by SHA-256 of `overlap/` and the excerpt ID. It draws uniformly from excerpts long enough for the positive, then uniformly by offset at 5–15 dB SNR. It reuses the speech soak without adding hours. Calibration omits this extra scoring pass.
- [SONYC Backgrounds](https://zenodo.org/records/5129078), Cramer, Cartwright, Pishdadian and Bello, WASPAA 2021, CC BY 4.0. The archive yielded 550 distinct ten-second recordings. We reserved 110 from five sensors for calibration mixes. The other 440 from ten different sensors supply both the final noise panel and final mixes. Short backgrounds repeat when needed.

## Other sources and limits

- [LibriSpeech](https://www.openslr.org/12/), Panayotov et al. and LibriVox readers, CC BY 4.0. Development reading combines Round 2 validation and spent test banks with 30.171 hours reserved by whole reader from train-clean-100 and train-clean-360. We reconstructed bank boundaries from the FLAC lengths and chapter changes in archive order. All 32,097 training items matched. Ascending SHA-256 of `reader/` and the decimal reader ID through 30 hours reserved 2,083 items from 79 readers. Exclude those items and their derivatives from all v2 fitting, mixtures and mining. Round 2 could have seen them. [DEMAND](https://zenodo.org/records/1227121), Thiemann, Ito and Vincent, CC BY 4.0, washing and street traffic, first channel. [FSD50K](https://zenodo.org/records/4060432), Fonseca et al., CC BY 4.0 metadata, CC0 Freesound clips only. Validation backgrounds supply development mixes. The spent noise test adds office and restaurant recordings and CC0 clips to the development soak. Earlier simulated rooms use [OpenSLR 26](https://www.openslr.org/26/), Ko et al., Apache-2.0.
- [Piper voices](https://huggingface.co/rhasspy/piper-voices/tree/97f2183611472245675bc257b5849a85ad0e853e), MIT repository. LibriTTS by Zen et al., VCTK 0.92 by Yamagishi et al. and Hi-Fi TTS reader 92 by Bakhturina et al. are CC BY 4.0. Open Home Foundation recordings, the rdh base and NST Swedish recordings are CC0. The private ledger lists each voice and parent. A training-only simulation runs synthetic playback through a nonlinear speaker, three simulated paths and the AEC prototype. It contributes no test hours or evidence about barge-in.
- [Stock model and training provenance](wake-word.md#licences), Open Home Foundation, Apache-2.0 weights, evaluation only. No upstream training corpus was collected for stock. The other comparator is the existing OpenDot Round 2 int8 model. No v2 model was trained, selected or calibrated here.
