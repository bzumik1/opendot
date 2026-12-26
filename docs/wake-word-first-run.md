# The first run of wake word v2 on an Echo

This page is for Jakub and for the thread that leads the first test of the [new wake word](wake-word-v2.md) on a real Echo Dot 5, with real voices, and next to an Echo running Alexa.

**State, 26 December 2026: draft, no-go, and no date.** No Echo meets the [preconditions](#what-must-be-true-first). Everything so far was measured on a computer, with recordings and generated microphones. That does not show how the device hears in a room, and it does not show that it is better than Alexa. This page approves nothing: each part needs Jakub's word in the thread that runs it.

## In short

| Part | What it answers | Time | Who |
|---|---|---|---|
| [1. First words](#part-1-first-words) | does it work at all, does Mute hold, does the processor keep up | 1 hour | Jakub |
| [2. Quiet week](#part-2-a-quiet-week) | how often it wakes for nothing in a home | 7 days | nobody has to do anything |
| [3. Pilot](#part-3-pilot) | does the comparison work as planned, is the noise at the right level | 1 hour | Jakub and one or two others |
| [4. Comparison with Alexa](#part-4-comparison-with-alexa) | is it better than this Echo, in this room | 15 minutes a person, at least 20 people, and 14 days of listening | Jakub, guests |

Parts 1 and 2 are useful alone. Part 4 is large because a small one cannot decide anything: see [how much is enough](#how-much-is-enough).

No recording is made in any part. The results are ticks on a sheet and lines in a log.

## What must be true first

| # | Precondition | Today |
|---|---|---|
| 1 | A unit runs OpenDot with the voice satellite, and its way back is proven for that unit ([recovery limits](recovery-limits.md)) | **missing** |
| 2 | The [mute evidence](mute-evidence.md) for this board is complete. Without it the agent opens no microphone, and nothing here works | **missing** |
| 3 | The LED ring works under the agent, because the microphone opens only while the ring is verified ([satellite](satellite.md)) | **missing** |
| 4 | For the second opinion: the speaker may play. Home Assistant asks for the sound of the word only from a satellite that can also make announcements ([why](wake-word-ha-nextgen.md#the-choice-in-home-assistant)) | **missing**; without it run everything as "alone" |
| 5 | The new model passed the locked bench, or Jakub decided to try it although it did not | open |
| 6 | The image with the new model is built, signed for this unit and has passed the update checks ([updates on the device](ota-device.md)) | open |
| 7 | A Home Assistant 2026.12 with "Next-generation voice" and Voice Support, chosen by Jakub | open |
| 8 | Jakub's approval for this unit, the Echo lock, and `Start` with the way back in #1 | on the day |

One missing line means no start; line 4 only decides which rows are possible.

## What is put on the unit

The model is part of the image, and the agent accepts only the model whose SHA-256 was built into it. So a new model comes as a normal signed update into the slot that is not running. No file is copied onto the unit by hand.

Two images are prepared from the same commit: **A** with the stock model and **B** with the new one (`OPENDOT_WAKE_WORD=local`, see [satellite.md](satellite.md)). The second opinion is switched by a setting and not by the image: `--wake-audio` and `1500`, a line each, in `/etc/opendot/satellite.args`.

| Name on the sheet | Image | `satellite.args` |
|---|---|---|
| stock | A | nothing added |
| new, alone | B | nothing added |
| new, with a check | B | `--wake-audio`, `1500` |

**Way back.** The wake word cannot stop the unit from starting. If the agent fails three times in a row within 5 seconds each, the supervisor drops `satellite.args`; a model that does not load leaves the button working. If the unit itself does not come back after an update, its boot counter returns to the other slot, and at worst Jakub cuts the power. To undo everything: remove the two lines and update to image A.

## Part 1: first words

Jakub alone, 1 m from the unit, quiet room. The thread reads the log over SSH; it needs no lock for that:

```sh
grep opendot-agent /var/log/messages | grep -e 'wake' -e 'microphone' | tail -n 40
```

| Step | Do | Expected | Stop if |
|---|---|---|---|
| 1 | Nothing, for 10 minutes | no `wake: heard`; the temperature stays steady. Note the agent's share of the processor with `top`; more than a quarter of one core is not expected | the log shows `gap`, `stalled` or a restart |
| 2 | "Okay Nabu", pause, "what time is it", 10 times | the ring lights within about half a second of the word. At least 8 of 10 | fewer than 5: go to [if it does not hear](#if-it-does-not-hear) |
| 3 | The same 10 times in one breath | without a check the first half second of the question is missing, which is known. With a check it is sent, but how much of it is recognised depends on where the check ends the word. Note what arrived | |
| 4 | "Okay bamboo", "okay now", "okay Naruto", "okay, na boku", "okay, nebo zítra", 5 times each. Do it with both images | the new model: at most 2 of 25. The stock model takes "okay bamboo" for its word, as it did on the bench. With a check the ring may light and go dark again | |
| 5 | Press Mute. "Okay Nabu" 10 times | **nothing at all**: no ring, no `wake: heard`, no run in Home Assistant | anything happens. End the session and unplug the unit |
| 6 | Say "Okay Nabu" and press Mute in the middle of the word, 5 times | no run | the same |
| 7 | Press Mute again, wait two seconds, "Okay Nabu" | works again. In the first second or so after the microphone opens a word is not heard, because the detector starts with nothing and has to fill its window; that is meant to be so | |
| 8 | Only for "new, with a check", and only if the device page shows the selection "Wake word": choose "No wake word", say it 5 times; choose "Okay Nabu" again | nothing, then it works | the word still starts something |

Steps 5 and 6 are repeated for "new, with a check", because only there is sound from before the word sent at all.

**Is the check really on?** Before the first row with a check the log must have `wake audio: up to 1500 ms before the decision on request`, the device page must show the selection "Wake word", and the debug view of the first run in Home Assistant must have a "wake word" stage. If one is missing, Home Assistant did not ask for the sound, and the row counts as "alone".

**What the log gives.** Each hit is one line with the phrase, the probability and whether a run started. The delay is judged by eye here. A measured one needs a second microphone and is not part of this page.

### If it does not hear

Change one thing and repeat step 2: first 0.5 m instead of 1 m, then the stock image, then the Action button. The button does not use the detector, so it shows only that sound reaches Home Assistant. If the button works and both models fail, look at what they share: the level of the microphones ([mic.md](mic.md)) is one possible cause, others are the noise in the room, a gate that keeps closing (`gap` in the log) and a detector that is not listening. Save the log and stop there. If only the new model fails, note it and go back to image A. **Do not lower the cutoff on the unit.** It belongs to the model and was fixed on the bench.

## Part 2: a quiet week

The unit stands where it will be used and life goes on: conversations in Czech, television, music, cooking. Whoever lives there or visits should know about it. "Okay Nabu" may be used normally.

Each time the ring lights although nobody said the word, somebody writes down the time and what was going on (television, talk, music, nothing). At the end the lines `wake: heard` in the log are compared with that list. The log is in memory and is lost at a restart, so the thread saves the count, not the text of anything said, once a day.

| Result over 168 hours | Meaning |
|---|---|
| 0 to 9 false wake-ups | the rate is below 0.10 an hour with 95 % confidence |
| 10 to 68 | below the limit of 0.5 an hour, and worth comparing with the stock model |
| 69 or more | not shown to be below the limit. Back to image A |

Do the same week with the stock model if there is time: only then is it known whether the new one is better at home.

## Part 3: pilot

The plan of part 4 with two or three people. These trials do not count later. It answers:

- Do both devices understand the sums? If one is wrong more than once in ten times in the quiet room, the task is too hard and gets simpler numbers.
- Is the noise right? The television should make it harder, not impossible: 50 to 90 % of the wake words heard. After the pilot the level stays as it is.
- Does "Alexa" or "Okay Nabu" wake the other device? If so, move them further apart and note it.

## Part 4: comparison with Alexa

**What is compared.** Two whole products: the phrase, the model, the microphones, the check on a server. The phrases differ, so the result does not say which model is better. A stock Echo Dot 5 is needed. Another model may be used, but then the result names it and says nothing about the Dot 5. The Echo is a black box: only what it does is noted. Nobody opens its software or reads its traffic.

**Set-up.** Both devices on one shelf, 75 cm high, near a wall, 30 cm apart, both on. They swap places after half of each person's trials. Alexa's volume and OpenDot's are set to the same loudness. Its software version, its language and the date are noted. The loudspeaker for the television sound stands 2 m from both devices, away from the talker, and plays the same licensed recording for everyone, about 55 dB(A) at the shelf. Neither device plays anything itself: that belongs to the test of the [echo canceller](audio-dsp-aec.md), which this image does not have.

**People.** At least 20, at least half with Czech as their first language, roughly half women. No one whose voice was used in the training. Each is told what is measured, that Amazon receives what is said to the Echo, and can stop at any time. The sheet has a number and the accent in a word ("Czech", "Scottish"), no name.

**The sheet** is made once, before the first person:

```sh
python3 -I tools/wake-word-first-run.py plan --people 20 --hours 336 --seed 20261226 > sheet.csv
```

It also prints a line `frozen:` with a checksum over the people, the repeats, the hours of listening, the seed and every line of the plan. The command and that line go into the thread before the first person comes. After that none of them changes.

It gives every person 48 trials in shuffled order: 6 on each device in each of 4 situations. Three have a short pause after the wake word: 1 m in a quiet room, 3 m in a quiet room, and 3 m with the television. The fourth is one breath, without a pause, at 2 m. The column `left` says which device stands on the left. The person reads the line in their normal voice, once. The helper writes:

| Column | Value |
|---|---|
| `woke` | 1 if the device's light came on within 2 seconds of the wake word, otherwise 0 |
| `right` | 1 if the spoken or shown answer is the number in `answer`. Without a reaction it is 0 |
| `note` | anything unusual |

A trial is repeated only if something disturbed it (a door, a wrong word) **and** that is written down before the result is known. If the check in Home Assistant turns a real "Okay Nabu" away, the light came on and `woke` is 1, but `right` is 0. So both lines of the result are read together.

**False wake-ups.** Both devices listen for the same 14 days in the same room, to the same television and conversations. If one of them was off, that time is taken away from both and added at the end. Counting stops when both have listened for the planned 336 hours, not earlier and not later. Several reactions to one sound count once. The two numbers go into a file:

```csv
device,hours,accepts
opendot,336,…
alexa,336,…
```

For OpenDot the count is every time the ring lit up for nothing, also when Home Assistant then turned it off.

**The verdict** is computed, not judged:

```sh
python3 -I tools/wake-word-first-run.py score sheet.csv soak.csv --people 20 --hours 336 --seed 20261226 --frozen CHECKSUM
```

It makes the plan again and stops if it is not the frozen one. It refuses a sheet whose rows are not those of the plan, that has a row twice, or whose columns are not exactly the planned ones. If a trial has no result, or the devices did not listen for exactly the planned time, it prints the numbers and withholds the verdict.

It cannot know what happened in the room. Whether the trials were spoken in the order of the sheet, whether a tick is right and whether the checksum was written down before the first person came is up to those who run it.

"Better than this Echo in this room" is printed only if **both** hold, with at least 20 people and all four situations:

1. OpenDot missed fewer wake words: the upper 95 % limit of the difference is below zero. The limit comes from drawing whole people again, 10,000 times, because 24 trials of one voice are not 24 independent ones.
2. It does not wake up for nothing more often: the upper 95 % limit of that difference is below +0.02 an hour. That limit is an approximation. It joins the exact limits of the two rates and treats the two counts as independent, although both devices hear the same room. False wake-ups that come in groups, on one evening with one film, make it too narrow.

Everything else is "not shown". That is not proof that it is worse. The plain rates, each situation and the right answers are printed next to it and belong in every report, also when they are unpleasant.

### How much is enough

From a simulation of these rules, with voices that differ as strongly as in earlier tests (an assumption, to be checked in the pilot):

| True misses, OpenDot and Alexa | Shown with 20 people | Shown with 40 people |
|---|---|---|
| 5 % and 15 % | 98 % | nearly always |
| 5 % and 10 % | 70 % | 91 % |
| 7 % and 10 % | 32 % | 52 % |
| 10 % and 10 % | 5 %, by chance | 6 %, by chance |

| True false wake-ups an hour, OpenDot and Alexa | Shown in 7 days | in 14 days | in 29 days |
|---|---|---|---|
| 0.02 and 0.1 | nearly always | nearly always | nearly always |
| 0.02 and 0.02 | 28 % | 46 % | 78 % |
| 0.05 and 0.05 | 16 % | 30 % | 47 % |

So two devices that are equally good at staying quiet will often end in "not shown" after 14 days. The number of people and days is fixed before the start and is not extended because the result is close.

## After the run

1. Put the result with the commit, the SHA-256 of image and model, the settings, the seed and the date into the thread. A sheet has no names, but it does not go into the repository without Jakub's word.
2. Leave the unit on the image that Jakub chooses. The stock model stays the default until they say otherwise.
3. Release the lock and post `Done` in #1 with the way back.
