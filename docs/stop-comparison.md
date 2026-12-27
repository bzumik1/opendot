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

Make a folder `words/` with two WAV files for every voice, `VOICE-stop.wav` ("stop") and `VOICE-alexa-stop.wav` ("Alexa, stop"), all at one sample rate. 16 kHz keeps the files small. Use voices that were not used to choose the cutoffs, and several of them.

## Making the plan

```sh
cd local/stop-comparison
T=../../tools/stop-comparison.py
python3 -I $T make --words words --out plan --seed 1
```

`plan/plan.json` fixes the seed, the cases, the number of trials, the margins and the hashes of the word files before the first trial. Do not change it afterwards. `plan/order.txt` lists the recordings in the order to make them: which device, which phrase, which sound, which distance.

Per sound (alarm, music, answer, announcement) there are 200 pairs, spread over 1 m and 3 m and over the word at 0, −6 and −12 dB. A pair is the same word at the same level and distance on both devices, three times: "stop" on OpenDot, "stop" on the stock Echo and "Alexa, stop" on the stock Echo. The order is random. `--pairs` and `--sounds` make a smaller trial run, which shows that the setup works and decides little.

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

Do not speak while a file plays. One trial in eleven has a silent word, as a control: the sound must go on. You cannot help knowing which device is in front of you; the random order and the automatic reading are what keep the result honest. If something outside disturbs a recording, make that whole recording again, and decide this before looking at any number.

## False stops

Run the hours of the [targets](local-stop.md#targets) on each device and write them into `false-stops.csv`, one line per session:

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

## Wi-Fi off

Set a timer, switch the network off, let it ring and say "stop". Write down what both devices do. This check is not part of the plan or of the tool's report.

## Reading and comparing

```sh
python3 -I $T read --plan plan/plan.json --recordings recordings --out results.csv
python3 -I $T compare --plan plan/plan.json --results results.csv --levels levels.json --false-stops false-stops.csv
```

`read` may be run on part of the recordings, and several result files may be given to `compare`, as long as no recording is in two of them. It does not overwrite a file.

| `status` | Meaning |
|---|---|
| `stopped` | the sound ended and stayed quiet for 4 s, within 6 s of the word; `attempt` says after which of the two words |
| `not_stopped` | it did not |
| `silent_before` | the device was not sounding when the chirp came; the trial does not count |
| `incomplete` | the recording ends too early |
| `not_found` | the chirp was not found |

"Quiet" means less than 10 dB above the room noise, so a pause of a melody or of speech must be shorter than 4 s. `latency_s` runs from the end of the word to the last sound, so a sound that confirms the command counts against it. The loudspeaker covers the device while the word plays and for 0.3 s after it. A stop in that time has a latency known only as a range, from `latency_min_s` to `latency_s`, and the tool uses the end of the range that is worse for the statement it makes.

## The verdicts

| Result | Meaning | In the words of the [spec](local-stop.md#comparison-with-a-stock-echo) |
|---|---|---|
| `at-least-as-good` | the one-sided 95 % limit is within the margin | shown |
| `worse` | the other 95 % limit is beyond the margin | worse |
| `not enough data` | neither, or too few trials | not shown |

- **Recall** is judged on pairs, on the first attempt and on one of two, against whichever stock phrase did better. The margin is 5 points (Tango's score interval).
- **Latency**: the 95th percentile at most 0.7 s, and the median not above the stock Echo's by more than 0.1 s. Both need 60 stops.
- **False stops**: an exact Poisson limit, per hour.
- A sound gets no verdict when less than 95 % of its planned pairs are valid for recall or latency, when a sound ended on its own in a control trial, or when its levels are not equal.

## What it does not show

- It is one room, one loudspeaker and the voices you chose.
- "Stop" in a quiet room is not measured on its own, only the trials that fall into a pause of the sound.
- It does not tell why a sound ended. A sound that ends by itself right after the word counts as stopped; the control trials show how often that can happen.
- It says nothing about the wake word or about what an answer says.

## The tool's checks

`python3 -IB tools/test-stop-comparison.py` runs on generated signals: the plan, the reading of built recordings with known stop times, and the verdicts from built tables.
