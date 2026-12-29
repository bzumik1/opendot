# Comparing how an OpenDot and a stock Echo obey "stop"

For the owner of two Echo Dot 5: one with OpenDot, one with Amazon's software. Both play an alarm, music, an answer or an announcement, a loudspeaker says "stop" to one of them at a time, and one microphone records what happens. `tools/stop-comparison.py` makes the loudspeaker files, reads the recordings and judges the [targets](local-stop.md#targets) that are measured against a stock Echo.

**No result exists yet: nothing of this has been tried on hardware `[U]`.** The tool was tested only on generated signals.

## What you need

- Both Echos and a computer with Python 3.12 or newer.
- A loudspeaker on a cable.
- One microphone or recorder outside both devices that writes WAV: 16 or 24 bit, 16, 32 or 48 kHz. Switch off noise suppression and automatic gain.
- A sound level meter.
- A quiet room, and a lot of time: with the default values there are 252 recordings of about 9.5 minutes, some 40 hours of playback. The loudspeaker files take about 5 GB.

Recordings contain voices and everything said in the room. Keep the words, the loudspeaker files, the recordings and the tables under `local/stop-comparison/`, which Git ignores.

## The words

Make a folder `words/` with two WAV files for every voice, `VOICE-stop.wav` ("stop") and `VOICE-alexa-stop.wav` ("Alexa, stop"), all at one sample rate. 16 kHz keeps the files small. A word may last 2.3 s and a file 7 s: with a longer one no stop after the first word could be shown. Use voices that were not used to choose the cutoffs, at least eight of them: with fewer, `compare` gives no verdict on recall or latency. One voice is one person: the same recording under two names is refused, but the tool cannot tell that two different recordings are of the same person. Do not count anyone twice.

## Making the plan

```sh
cd local/stop-comparison
T=../../tools/stop-comparison.py
python3 -I $T make --words words --out plan --seed 1
```

`plan/plan.json` fixes the seed, the cases, the number of trials, the margins and the hashes of the word files before the first trial. Do not change it afterwards. `plan/order.txt` lists the recordings in the order to make them: which device, which phrase, which sound, which distance.

Per sound (alarm, music, answer, announcement) there are 200 pairs, spread over 1 m and 3 m and over the word at 0, −6 and −12 dB. A pair is the same word at the same level and distance on both devices, three times: "stop" on OpenDot, "stop" on the stock Echo and "Alexa, stop" on the stock Echo. The order is random. `--pairs` and `--sounds` make a smaller trial run, which shows that the setup works and decides little. A sound named twice, or `--sounds` given twice, is refused.

## Levels

- Mark one place for the device, the loudspeaker positions at 1 m and 3 m, and the microphone. Use them for both devices.
- Play `plan/calibration.wav` and set the loudspeaker so that the meter at the device's microphones shows a normal speaking level. Keep that setting.
- Set each sound on each device to the same level on the meter, within 2 dB.
- Write the measured values into `levels.json`:

```json
{"word": 60, "opendot": {"alarm": 62, "music": 60, "answer": 60, "announcement": 60},
 "stock": {"alarm": 62, "music": 60, "answer": 60, "announcement": 60}}
```

The OpenDot speaker is limited to −31 dBFS today, which is a whisper. A louder ceiling needs Jakub's separate approval. Without equal levels the tool labels the results of that sound "not comparable".

## One recording

For each line of `order.txt`:

1. Put the named device on its place. Unplug the other one.
2. Start the recorder and play the named `block-NNNN.wav` once. The first 10 s must be quiet: the tool takes the room noise from them.
3. Then start the named sound on the device: a ringing timer for the alarm, music, a long answer or a long announcement. Each of the last three has to last a minute or more.
4. A short chirp announces each trial, and the word follows twice, 7 s apart. After the trial, start the sound again. You have at least 30 s before the next chirp. A sound that goes on sounding stays on.
5. Stop the recorder after the file ends. Save the recording as `recordings/block-NNNN.wav`, with the name of the file that was played.

Do not speak while a file plays. One trial in eleven has a silent word, as a control: the sound must go on. You cannot help knowing which device is in front of you; the random order and the automatic reading are what keep the result honest.

### A recording that failed

Decide it while you record or right after, and always before `read` has seen the recording: the recorder stopped or clipped, the wrong sound or device was used, the sound was not started again, or something outside disturbed the room. Then:

1. Move the failed file out of `recordings/`, for example to `failed/`, and note why.
2. Set up the same device, phrase, sound and distance as `order.txt` says.
3. Play the same `block-NNNN.wav` again and record the whole block. Single trials are not repeated.
4. Save it under the same name.

After `read` has shown a status or a number, no recording is made again. What is missing or invalid then counts as [described below](#the-verdicts).

## False stops

Run at least the hours of the [targets](local-stop.md#targets) on each device and write them into `false-stops.csv`, one line per session:

```
device,kind,hours,stops
opendot,alarm-self,10,0
stock,alarm-self,10,0
```

| `kind` | The device | What else is heard | Hours per device |
|---|---|---|---|
| `alarm-self` | rings | nothing | 10 |
| `alarm-speech` | rings | speech without the word | 6 |
| `playback-self` | plays music or speech | nothing | 30 |
| `room-speech` | plays music or speech | speech in the room without the word | 10 or more |

These are the smallest hours. With fewer the tool says `not enough data`, or `worse` if the lower limit is already beyond the margin. For `alarm-speech` and `room-speech` both devices need them. `alarm-self` and `playback-self` demand [no event at all](local-stop.md#targets): one stop of OpenDot, in any number of hours, is `target missed`.

## Wi-Fi off

Set a timer, switch the network off, let it ring and say "stop". Write down what both devices do. This check is not part of the plan or of the tool's report.

## Reading and comparing

```sh
python3 -I $T read --plan plan/plan.json --recordings recordings --out results.csv
python3 -I $T compare --plan plan/plan.json --results results.csv --levels levels.json --false-stops false-stops.csv
```

`read` may be run on part of the recordings, and several result files may be given to `compare` after one `--results`, as long as no recording is in two of them. `--results`, `--levels` and `--false-stops` may each be given once. A line with more or fewer fields than columns, a column named twice and a name that is twice in the JSON are refused. `read` does not overwrite a file.

| `status` | Meaning |
|---|---|
| `stopped` | the sound ended within 6 s of the word, and 4 s of quiet followed; `attempt` says after which of the two words |
| `not_stopped` | it did not |
| `silent_before` | the device was not sounding when the chirp came; the trial does not count |
| `attempt_unclear` | the sound was last heard before the second word, but the 4 s of quiet that prove it were complete only after that word began, wherever in the 7 s between the two words it was last heard: it may have stopped after the first word, or only paused and then stopped under the second. The trial counts as missing, for neither attempt |
| `incomplete` | the recording ends too early |
| `not_found` | the chirp was not found |

"Quiet" means less than 10 dB above the room noise. The 4 s are one unbroken stretch outside the words: the device cannot be heard during a word and 0.3 s after it, so that time does not count and the count starts again after it. So a pause of a melody or of speech of up to 3.5 s is never taken for a stop, and a longer one can be. `latency_s` runs from the end of the word to the last sound, so a sound that confirms the command counts against it. The loudspeaker covers the device while the word plays and for 0.3 s after it. A stop in that time has a latency known only as a range, from `latency_min_s` to `latency_s`, and the tool uses the end of the range that is worse for the statement it makes.

## The verdicts

| Result | Meaning | In the words of the [spec](local-stop.md#comparison-with-a-stock-echo) |
|---|---|---|
| `at-least-as-good` | the one-sided 95 % limit is within the margin | shown |
| `worse` | the other 95 % limit is beyond the margin | worse |
| `target missed` | OpenDot had an event where the target allows none | missed |
| `not enough data` | neither, or too few trials | not shown |

- **Recall** is judged on pairs, on the first attempt and on one of two, against whichever stock phrase did better. The margin is 5 points.
- **Latency**: the 95th percentile at most 0.7 s, and OpenDot's median not above the stock Echo's median by more than 0.1 s. Both need 60 stops. The row `median minus stock's median` is the median latency of OpenDot's stops minus that of stock's, each over its own stops in the valid pairs; it is not the median of the differences within pairs. Its interval resamples whole pairs and voices and takes both medians anew each time. It is computed and printed in ms, and compared with the 100 ms before rounding, so 100.5 ms is not within the margin.
- **False stops**: an exact Poisson limit, per hour, and the smallest [hours](#false-stops). For `alarm-self` and `playback-self`, `at-least-as-good` also needs zero OpenDot events.
- **Levels**: a sound whose levels are not equal or not finite numbers gets no verdict.
- **Controls**: a sound gets no verdict unless every one of its planned trials without a word is there and valid (`stopped` or `not_stopped`), or when the sound ended on its own in one of them.
- **Valid pairs**: a sound needs 95 % of its planned pairs valid for recall and for latency, from at least eight voices.
- **Missing pairs**: `at-least-as-good` must still hold when every missing or invalid planned pair counts as "OpenDot failed, stock obeyed", against both stock phrases. `worse` must still hold when each counts the other way round. Otherwise the result is `not enough data`. The numbers in the table are those of the valid pairs.
- **Missing stops**: for the 95th percentile, a planned OpenDot trial without a stop, missing or invalid ones included, counts as infinitely slow towards `at-least-as-good`. So with 200 pairs that verdict allows at most about 4 trials without a stop. For the two medians, towards `at-least-as-good` every planned pair without an OpenDot stop counts as infinitely slow on OpenDot and every one without a stock stop as infinitely fast on stock; a missing pair is both. Towards `worse` it is the other way round. Towards `worse` for the 95th percentile a missing trial counts as infinitely fast.
- **Results** are checked against the plan: a row whose device, phrase, sound, distance, level, voice, pair or control differs, a row that is there twice, an unknown status, an attempt other than 1 or 2, or a stop without finite latencies ends `compare` with an error. So do latencies that `read` cannot give for that word: either one value from 0.305 s to the end of the 6 s window (after the first word also no later than 4 s of quiet before the second allow), or the range from minus the word's length to 0.3 s. A row that is not `stopped` has no attempt and no latency.
- **The plan** is checked when it is loaded: every pair once on each device and phrase, with the same sound, distance, level and voice, the declared number of pairs, one trial without a word in every block, complete entries, trials that follow each other without overlapping, both words 7 s apart, one word with the same times everywhere, and the hashes of both recordings of every voice, none of them shared. Anything else is refused.

## The intervals

Trials with one voice are not independent: a detector that misses a voice misses it again. So for recall and latency the tool computes two one-sided 95 % limits on each side and uses the wider one:

- the limit for independent trials (Tango's score interval for recall, the binomial limits for the 95th percentile, resampled pairs for the difference of the medians);
- the limit from resampling whole voices, 4000 times with a fixed seed.

With about eight voices the second one is itself rough and can be too narrow. Neither covers what every trial shares: one room, one unit of each device, one loudspeaker and microphone, and the day. The verdict is about that setup, not about every Echo Dot 5.

## What it does not show

- It is one room, one unit of each device, one loudspeaker and the voices you chose.
- "Stop" in a quiet room is not measured on its own, only the trials that fall into a pause of the sound.
- It does not tell why a sound ended. A sound that ends by itself right after the word counts as stopped; the control trials show how often that can happen.
- It says nothing about the wake word or about what an answer says.

## The tool's checks

`python3 -IB tools/test-stop-comparison.py` runs on generated signals: the plan, the reading of built recordings and envelopes with known stop times, the limits against known values, the verdicts from built tables, and simulated devices that are better, equal, a little worse and much worse.
