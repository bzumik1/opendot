# Comparing how an OpenDot and a stock Echo answer

For the owner of two Echo Dot 5: one with OpenDot, one with Amazon's software. A loudspeaker plays the same commands to one device at a time, a phone records commands and answers together, and `tools/echo-comparison.py` reads the recording. It covers the numbers of [Against a stock Echo](ha-streaming.md#against-a-stock-echo).

**Nothing has been measured with it yet.** The tool was tested only on generated recordings.

## What you need

- Both Echos and a computer with Python 3.12 or newer.
- A loudspeaker on a cable (a Bluetooth speaker may swallow the start of a command).
- A phone or recorder that writes WAV: 16 or 24 bit, 16 to 48 kHz. Switch off noise suppression and automatic gain ("raw" or "unprocessed"). Convert other formats to WAV first.
- A second phone with slow motion video for the ring.
- A quiet room.

Recordings contain voices. Keep everything under `local/echo-comparison/` on your computer. `local/` is ignored by Git.

## The commands

Make two folders, `opendot/` and `stock/`, with 20 WAV files each and **the same file names**. A file is the wake word ("Okay Nabu" or "Alexa"), then the command. Use the very same recording of the command in both and change only the wake word, for example by joining the parts in an audio editor. All files have the same sample rate.

The start of the name is the kind of command:

| Name | 5 commands each | Example |
|---|---|---|
| `short-…` | short answer | "what time is it" |
| `long-…` | long answer | "why is the sky blue" |
| `device-…` | switches something and answers aloud | "turn on the desk lamp" |
| `pause-…` | a pause of 0.5 to 1 s before the last word | "turn off the light in the … kitchen" |

Choose commands that both devices can do. Where the answer depends on the moment (time, weather), that is fine; only its length differs.

```sh
cd local/echo-comparison
T=../../tools/echo-comparison.py
for seed in 1 2; do
    python3 -I $T make --commands opendot --out opendot-$seed --seed $seed
    python3 -I $T make --commands stock --out stock-$seed --seed $seed
done
```

Each folder gets a `session.wav` to play (about 8 minutes) and a `session.json` that describes it. The same seed gives the same order for both devices. `--gap` sets the quiet time after a command (20 s); raise it if long answers do not fit.

If you also want the end of the wake word in the table, add `--wake-ends times.json` with the seconds in each file, such as `{"short-time.wav": 0.82}`. The tool does not guess it.

## Making it fair

- Put each device on the same spot, at the same distance from the loudspeaker and the recorder, with the same loudness of loudspeaker and device. The recorder is closer to the device than to the loudspeaker if you can.
- Unplug the other device, or mute its microphone.
- Stock Echo, in the Alexa app (names may differ): Follow-Up Mode off, Brief Mode off, start and end of request sounds off.
- OpenDot: no follow-up, and no start or end sound where you can switch one off.
- Write down with the result: the date, the Home Assistant version, the conversation agent and model, the speech-to-text and text-to-speech engines with their versions, the OpenDot version, the Echo's software version and both Alexa settings.

The delay includes the work of your server, its network and Amazon's cloud. The result compares the whole way to an answer, not the two devices alone.

## Running it

Do two rounds. Round 1: OpenDot, then the stock Echo (`session.wav` of `opendot-1` and `stock-1`). Round 2: stock first, then OpenDot (`stock-2`, `opendot-2`).

For each session: start the recorder, play `session.wav` once from the start, stop the recorder about 20 s after the end. Do not speak meanwhile.

**On a failure:**

- A device that does not answer, answers wrongly or cuts you off is a result. Keep it and do not repeat the command.
- If something outside disturbed the session (a phone call, somebody talking, a lost network at home), record that whole session again. Decide this before you look at any number.
- Many `not_found`: the recording is too quiet or too noisy, or it belongs to another session.

## Reading

```sh
python3 -I $T read --session opendot-1/session.json --recording opendot-1.wav --out opendot-1.csv
```

Do this for all four. The tool does not overwrite a CSV, because you write into it.

| Column | Meaning |
|---|---|
| `status` | `answered`, `no_answer`, `not_found` (the command was not found with confidence), `disturbed` (a command was heard again in the gap), `incomplete` (the recording ends too early) |
| `score` | how well the command matched, 1 is perfect |
| `speech_end_s`, `answer_start_s`, `answer_end_s` | seconds in the recording |
| `delay_s` | end of your speech to the first sound of the answer; empty without an answer |
| `tone_s` | a tone before the answer, not counted as the answer |
| `silences` | silences above 200 ms inside the answer, as `start:length` |
| `note` | `answer end unknown` (still sounding when the next command starts), `later sound ignored` (something after more than 5 s of quiet) |
| `cut_off`, `wrong` | for you: `y` or `n` |

Edit the CSV in a text editor, or in a spreadsheet with every column imported as text, so that the decimal points stay. Listen to each answer and fill `cut_off` (the device stopped listening before you finished) and `wrong`. Also listen to every row with an odd delay or with silences: the tool cannot tell a cough from an answer, or a pause between sentences from a gap inside one. Delete silences between sentences from the column on both devices or on neither.

**First sound** is the first stretch of at least 60 ms that is 10 dB above the room noise and at most 35 dB below the command. Just after the command, it must also be louder than the room's echo of the command, taken to fade by 100 dB a second.

**A tone** is a sound of at most 1 s that starts within 2 s after your speech, is followed by at least 0.1 s of quiet and has at least 90 % of its energy in two narrow bands above 400 Hz, with at most three such pitches in all. Speech should not look like that, but this was checked only with generated sound. A tone that runs straight into the answer counts as the answer. A device that only beeps to a command gets `no_answer` with a `tone_s`.

## Comparing

```sh
python3 -I $T compare --ours opendot-1.csv opendot-2.csv --stock stock-1.csv stock-2.csv
```

The output is Markdown: the counts, the delays of both devices, the difference per command (median of the rounds) and the goals. Rows marked `wrong` or `cut_off` are left out of delays and silences.

Each goal has a 95 % interval of OpenDot minus stock, from resampling the commands (bootstrap, fixed seed):

| Result | Meaning |
|---|---|
| `met` | the whole interval is at or below zero |
| `met within the margin` | OpenDot may be worse, but by no more than the margin |
| `not met` | the whole interval is beyond the margin |
| `not decided` | the interval includes a disadvantage beyond the margin, or there is too little to go on |

The margins, what counts as a disadvantage that matters, are a choice: 0.2 s for the median delay, 0.5 s for the 90th percentile, 5 % of commands cut off, 1 silence per minute of answer. A goal needs 10 commands heard on both devices for the median, 16 for the 90th percentile, 10 checked `pause-` rows per device for cut-offs and 1 minute of answers per device for silences. A delay goal is never `met` when OpenDot left more commands unanswered than the stock Echo.

## The ring

Sound does not show when a device reacts to the wake word. Film the device in slow motion with sound, for 10 commands of a session, the same ones for both devices.

1. Open the video in an editor that shows frames and the sound wave.
2. Note the time where the wake word ends in the sound, and the time of the first frame in which the ring is lit.
3. Subtract. If the editor shows slowed time, divide by the slowing factor (240 frames a second shown at 30: by 8).

Use the same phone and settings for both: its offset between picture and sound then cancels out in the difference. Compare the median of the two sets by hand.

## What it does not show

- It is one room, one loudspeaker voice and one day. The interval covers the differences between commands, not between days, rooms, voices or network states.
- It does not test how often the wake word is missed or fires falsely ([wake word](wake-word-v2.md)).
- It does not judge the answers or how they sound.
- A very early answer can hide in the room's echo of the command, and is then read late.
- A very quiet answer, about 20 dB below the command, can lose a soft first syllable and be read up to about 0.25 s late.
- Room echo lengthens the end of an answer and shortens silences. In the generated test room, with 0.1 s of echo, silences of 0.25 s were all missed and those of 0.8 s read as 0.74 s; a real room echoes longer. Both devices get the same room.

## The tool's checks

`python3 -IB tools/test-echo-comparison.py` builds recordings with known delays from 200 ms to 6 s, noise 30 dB below the speech, a simple room echo, a clock 100 ppm off and a level 20 dB lower. In them the delay is within 20 ms.
