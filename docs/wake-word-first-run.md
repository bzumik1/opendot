# The first run of wake word v2 on an Echo

This page is for Jakub and for the thread that leads the first test of the [new wake word](wake-word-v2.md) on a real Echo Dot 5, with real voices, and next to an Echo running Alexa.

**State, 28 December 2026: reviewed plan, no-go, and no date.** No trained model [passed the bench](wake-word-model-v2.md#second-run-development-verdict), and no Echo meets the [preconditions](#what-must-be-true-first). Everything so far was measured on a computer, with recordings and generated microphones. That does not show how the device hears in a room, and it does not show that it is better than Alexa. This page approves nothing: each part needs Jakub's word in the thread that runs it.

## In short

| Part | What it answers | Time | Who |
|---|---|---|---|
| [1. First words](#part-1-first-words) | does it work at all, does Mute hold, does the processor keep up | 1 hour | Jakub |
| [2. Quiet week](#part-2-a-quiet-week) | how often it wakes for nothing in a home | 7 days | whoever is at home writes down each use and each light-up |
| [3. Pilot](#part-3-pilot) | does the comparison work as planned, is the noise at the right level | 1 hour | Jakub and one or two others |
| [4. Comparison with Alexa](#part-4-comparison-with-alexa) | does it miss fewer wake words than this Echo in this room, without lighting up for nothing much more often | 15 minutes a person, at least 20 people, and 14 days of listening | Jakub, guests |

Parts 1 and 2 are useful alone. Part 4 is large because a small one cannot decide anything: see [how much is enough](#how-much-is-enough).

Whoever runs the test makes no recording in any part: the results are ticks on a sheet and lines in a log. That says nothing about the services behind the devices. Amazon receives what is said to the Echo, Home Assistant and its Voice Support receive what OpenDot sends, and this page does not check what they keep.

## What must be true first

| # | Precondition | Today |
|---|---|---|
| 1 | A unit runs OpenDot with the voice satellite, and its way back is proven for that unit ([recovery limits](recovery-limits.md)) | **missing** |
| 2 | The [mute evidence](mute-evidence.md) for this board is complete. Without it the agent opens no microphone, and nothing here works | **missing** |
| 3 | The LED ring works under the agent, because the microphone opens only while the ring is verified ([satellite](satellite.md)) | **missing** |
| 4 | For the second opinion: the speaker may play. Home Assistant asks for the sound of the word only from a satellite that can also make announcements ([why](wake-word-ha-nextgen.md#the-choice-in-home-assistant)) | **missing**; without it run everything as "alone" |
| 5 | Only for the rows with the new model: it passed the locked bench, or Jakub decided to try it although it did not ([choice](#which-model)) | **did not pass**; Jakub's decision is open |
| 6 | The images for the chosen rows are built, signed for this unit and has passed the update checks ([updates on the device](ota-device.md)) | open |
| 7 | A Home Assistant 2026.12 with "Next-generation voice" and Voice Support, chosen by Jakub | open |
| 8 | Jakub's approval for this unit, the Echo lock, and `Start` with the way back in #1 | on the day |

One missing line means no start; lines 4 and 5 only decide which rows are possible.

### Which model

Both training runs ended without a model that meets the [limits](wake-word-v2.md#targets). So there are three ways, and the choice is Jakub's:

| Way | For | Against |
|---|---|---|
| **1. Stock model, with and without the check of Home Assistant** (recommended first) | needs no new model. It shows whether microphones, ring, Mute and the check work, and gives the rate to beat | on the bench the stock model missed most words in noise |
| **2. The same, and then T 30k at cutoff 254 as an experiment** | on the bench it heard more than the stock model, above all in noise, and took fewer similar phrases | it failed the limit for missed words (29.3 % against 15 %), and it had 3 false hits in 55 hours of speech where the stock model had none. Its bundle has not been made. It is no candidate for a release, whatever the test shows |
| **3. Wait for a third training** | only a model that passed would be tried | no date, and nothing is learned about the device until then |

With way 1 the table of parts 1 to 3 has two rows, both with image A, and part 4 compares the stock model with Alexa under the same rules. If the new model is tried, its rows say "experiment, did not pass the bench" on every sheet and in every report.

## What is put on the unit

The model is part of the image, and the agent accepts only the model whose SHA-256 was built into it. So a new model comes as a normal signed update into the slot that is not running. No file is copied onto the unit by hand.

Two images are prepared from the same commit: **A** with the stock model and **B** with the new one (`OPENDOT_WAKE_WORD=local`, see [satellite.md](satellite.md)). The second opinion is switched by a setting and not by the image: `--wake-audio` and `1500`, a line each, in `/etc/opendot/satellite.args`.

| Name on the sheet | Image | `satellite.args` |
|---|---|---|
| stock | A | nothing added |
| stock, with a check | A | `--wake-audio`, `1500` |
| new, alone | B | nothing added |
| new, with a check | B | `--wake-audio`, `1500` |

**The speaker** is the same in all rows, because it changes what can be measured. There are two cases, chosen before part 1 and kept to the end:

| | Settings | What is possible |
|---|---|---|
| **Speaker approved** ([Jakub's decision](audio.md#decision-for-jakub)) | every row also gets the same `--output`, `--announce-source` and `--announce-ca` lines ([satellite.md](satellite.md#speaker)), and Home Assistant sets the volume once after each start, since it begins at 0 | all rows; answers are heard |
| **Silent** | no speaker lines anywhere | only the rows without a check: the two `--wake-audio` lines do not enable announcements, and without those Home Assistant never asks for the sound of the word. Answers are read as text in the debug view of the run in Home Assistant |

Part 4 needs the first case if the check is to be compared. In the silent case the person at the debug view writes `right`, and the report says so.

**Way back.** The wake word cannot stop the unit from starting. If the agent fails three times in a row within 5 seconds each, the supervisor drops `satellite.args`; a model that does not load leaves the button working. If the unit itself does not come back after an update, its boot counter returns to the other slot, and at worst Jakub cuts the power. To undo everything: remove the two lines and update to image A.

## Part 1: first words

Jakub alone, 1 m from the unit, quiet room. The thread reads the log over SSH; it needs no lock for that:

```sh
grep opendot-agent /var/log/messages | grep -e 'wake' -e 'blue written' -e 'microphone' | tail -n 40
```

| Step | Do | Expected | Stop if |
|---|---|---|---|
| 1 | Nothing, for 10 minutes | no `wake: heard`; the temperature stays steady. Note the agent's share of the processor with `top`; more than a quarter of one core is not expected | the log shows `gap`, `stalled` or a restart |
| 2 | "Okay Nabu", pause, "what time is it", 10 times | the ring lights within about half a second of the word. At least 8 of 10 | fewer than 5: go to [if it does not hear](#if-it-does-not-hear) |
| 3 | The same 10 times in one breath | without a check the first half second of the question is missing, which is known. With a check it is sent, but how much of it is recognised depends on where the check ends the word. Note what arrived | |
| 4 | "Okay bamboo", "okay now", "okay Naruto", "okay, na boku", "okay, nebo zítra", 5 times each. Do it with each image that is tested | the new model: at most 2 of 25. The stock model takes "okay bamboo" for its word, as it did on the bench. With a check the ring may light and go dark again | |
| 5 | Press Mute once. Wait for `microphone: muted` in the log and for the light on top. "Okay Nabu" 10 times | **nothing at all**: no ring, no `wake: heard`, no run in Home Assistant | anything happens. End the session and unplug the unit |
| 6 | Five times, each from the start: press Mute so that the microphone is **open**, check `microphone: open`, wait two seconds, say "Okay Nabu" and press Mute **once** in the middle of the word, check `microphone: muted` | no run that starts after the press, and nothing more is sent by one that had already started. After the fifth time the unit is muted | the same |
| 7 | Press Mute, check `microphone: open`, wait two seconds, "Okay Nabu" | works again. In the first second or so after the microphone opens a word is not heard, because the detector starts with nothing and has to fill its window; that is meant to be so | |
| 8 | Only for the rows with a check, and only if the device page shows the selection "Wake word": choose "No wake word", say it 5 times; choose "Okay Nabu" again | nothing, then it works | the word still starts something |

Mute is a switch that turns over with each press, so the log decides which state it is in and not the number of presses. If the log and the light disagree, stop.

Steps 5 to 7 are repeated for each row with a check, because only there is sound from before the word sent at all. Between the two rows the unit is brought into the same state: microphone open, no run in progress, two seconds of silence.

**Is the check really on?** Before the first row with a check the log must have `wake audio: up to 1500 ms before the decision on request`, the device page must show the selection "Wake word", and the debug view of the first run in Home Assistant must have a "wake word" stage. If one is missing, nothing shows whether Home Assistant asked for the sound, and the row counts as "unknown". "Alone" is only a row whose unit was started without `--wake-audio`, so that no such sound can leave it. These three say that the check is possible, not that it happened. For a single run the log distinguishes three things, each on a line of its own with the number of the run: the word was *kept* for the check, it was *handed over* to the connection, and Home Assistant *reported* on it. Only runs with all three count for a row with a check; the others are listed apart, with the step they reached. Even then the unit cannot know that the word was verified: Home Assistant sends the same `wake-word-end` when its check gives no answer within 2 seconds. So every such run is called "reported, verification unknown". It is called verified, or not answered in time, only if Home Assistant itself shows for this run which of the two it was, and only after a try with the check switched off has shown that the two really look different there. How often each of these happened belongs in the report.

**What the log gives.**

| Line | Meaning |
|---|---|
| `wake: listening` | the detector starts with nothing. It drops the sound that is still from before, fills its window, and only then can it hear a word. That takes a little over a second |
| `wake: not listening, armed for N ms` | it stopped: Mute, a run, a sound being played, no Home Assistant, a gap in the input, or its own hit. N is the length of the sound in which it could have heard a word since it started, counted in samples. 0 is common for short stretches. Less than one millisecond of each stretch is cut off |
| `wake: heard …, started` or `…, refused, …` | the detector decided. A refused one starts nothing and lights nothing |
| `wake: run N` | the wake word, and not the button, started run N |
| `voice: run N blue written after …` | the driver of the ring took the order to show blue for that run. It is not read back at that moment, and it is not proof that somebody saw it. The end of the line says which kind of run it is: `the wake word is kept for the check`, or `earlier audio discarded` for one without a check. The line comes some time after `wake: heard`, also after the next `wake: listening` |
| `voice: run N wake word handed over` | the last piece of the kept word went to the connection of Home Assistant. Without this line the run ended before |
| `voice: run N event wake-word-end` or `… wake-word-rejected` | Home Assistant's report: it goes on with the run, or it turned the word away |

A **light-up** below is a run that has both `wake: run N` and `voice: run N blue written`, with the same N. A hit writes `wake: run N`, then the `wake: not listening` of its own stretch, then `wake: heard`, and the blue line last. N starts again when the agent does, so the numbers are compared only within one life of the agent. The delay is judged by eye here. A measured one needs a second microphone and is not part of this page.

### If it does not hear

Change one thing and repeat step 2: first 0.5 m instead of 1 m, then the stock image, then the Action button. The button does not use the detector, so it shows only that sound reaches Home Assistant. If the button works and both models fail, look at what they share: the level of the microphones ([mic.md](mic.md)) is one possible cause, others are the noise in the room, a gate that keeps closing (`gap` in the log) and a detector that is not listening. Save the log and stop there. If only the new model fails, note it and go back to image A. **Do not lower the cutoff on the unit.** It belongs to the model and was fixed on the bench.

## Part 2: a quiet week

The unit stands where it will be used and life goes on: conversations in Czech, television, music, cooking. Whoever lives there or visits should know about it. "Okay Nabu" may be used normally.

Nobody sees every light-up, at night for example. So the count comes from the log and not from what somebody noticed:

- **All light-ups** come from the [lines above](#part-1-first-words). Hits that were refused are counted too, on a line of their own: they are not light-ups, but many of them say that something is wrong. The log is in memory, has a limited size and is lost at a restart. So at least once a day somebody presses Mute twice, with a few seconds between, and then the thread saves a piece of the log ([below](#counted-hours)). No text of anything said is saved.
- **The wanted ones.** Everybody who says "Okay Nabu" on purpose makes a tick with the time on a list next to the unit. Whoever sees a light-up for nothing writes down what was going on (television, talk, music, nothing).
- **The rest.** Each tick explains **one** light-up, the nearest one within a minute, and no light-up is explained twice. What is left over is a false light-up. If somebody may have forgotten a tick, it is **unclear**. It is counted as false, and the report gives both numbers.

### Counted hours

They are the sum of the numbers in `wake: not listening, armed for N ms`. The agent counts them from the sound itself, to the sample, so the time to fill the window is already left out. The two presses of Mute before each saving end the stretch that is still running; otherwise it has no number yet. Each piece is saved whole, the older file first:

```sh
ssh root@ECHO 'cd /var/log; a=$(ls -i messages); grep -hs opendot-agent messages.0 messages | grep -e wake -e supervisor -e "blue written" -e microphone -e gap -e stalled; [ "$a" = "$(ls -i messages)" ] || echo "the log changed files, save again" >&2' > pieces/01
```

If it says "save again", the piece is thrown away and saved once more. The pieces are numbered in the order in which they were saved, and each has to begin before the previous one ends. On the computer:

```sh
python3 -I tools/wake-word-first-run.py hours pieces/*
```

The program puts the pieces together where they overlap and counts what they share once. A stretch counts only if both its beginning and its end are in the log without a break between them. If two pieces do not overlap there is a hole, and what was running at either edge of it does not count, nor does a hit whose blue line may be in the hole. The same holds for a start of the agent. A hit ends its own stretch, so a light-up counts exactly when its stretch does. The program lists the light-ups with their times, the runs without a light, the refused hits, the hours of each day (a stretch belongs to the day on which it ended), and what it left out and why. The numbers below are compared with its whole milliseconds, not with the rounded hours.

With `--stop 168` it stops at exactly 168 hours: the stretch that crosses the line counts up to it, and the hit at the end of that stretch came later and is left out.

Being switched on is not listening: with the microphone open and no Home Assistant the detector can stand still for hours. A quiet day without a log is not a day with zero; the week gets longer instead.

| Result over 168 counted hours | Meaning |
|---|---|
| 0 to 9 false light-ups, the unclear ones included | the rate is below 0.10 an hour with 95 % confidence |
| 10 to 68 | below the limit of 0.5 an hour, and worth comparing with the stock model |
| 69 or more | not shown to be below the limit. Back to image A |

These limits assume that false light-ups come one by one, independently and at a steady rate (a Poisson process). In a home they come in groups, with a film or a visit, so the true uncertainty is larger than "95 %" says. The report gives the count for each day next to the sum.

Do the same week with the stock model if there is time: only then is it known whether the new one is better at home. If only the stock model is tested, its week is the first one, and 69 or more means that a new model is needed for this home, not that something is broken.

## Part 3: pilot

The plan of part 4 with two or three people. These trials do not count later. It answers:

- Do both devices understand the sums? The numbers are always 11 to 89. If one device is wrong more than once in ten times in the quiet room, `right` will say more about sums than about wake words; that goes into the report, and the sums stay.
- Is the noise right? The television should make it harder, not impossible: 50 to 90 % of the wake words heard. After the pilot the level stays as it is.
- Does "Alexa" or "Okay Nabu" wake the other device? If so, move them further apart and note it.
- Can the Echo's light-ups be counted when nobody is looking? The owner of the account opens the list of activities in the Alexa app and compares it with light-ups that were seen. Only if every one of them is there can the list be used in part 4.

## Part 4: comparison with Alexa

**What is compared.** Two whole products: the phrase, the model, the microphones, the check on a server. The phrases differ, so the result does not say which model is better. A stock Echo Dot 5 is needed. Another model may be used, but then the result names it and says nothing about the Dot 5. The Echo is a black box: only what it does is noted. Nobody opens its software or reads its traffic.

**Set-up.** Both devices on one shelf, 75 cm high, near a wall, 30 cm apart, both on. They swap places after half of each person's trials. If OpenDot answers aloud, both are set to the same loudness; in a silent row there is nothing to set, and the report says that one device spoke and the other did not. Its software version, its language and the date are noted. The loudspeaker for the television sound stands 2 m from both devices, away from the talker, and plays the same licensed recording for everyone, about 55 dB(A) at the shelf. Neither device plays anything itself: that belongs to the test of the [echo canceller](audio-dsp-aec.md), which this image does not have.

**People.** At least 20, at least half with Czech as their first language, roughly half women. No one whose voice was used in the training. The program checks the number and the language; the other two have to be checked by whoever invites them. Each is told what is measured, that Amazon receives what is said to the Echo, and can stop at any time. The sheet has a number and the first language in a word (`Czech`, `Slovak`, `English`), the same in all rows of one person, and no name.

**The sheet** is made once, before the first person:

```sh
python3 -I tools/wake-word-first-run.py plan --people 20 --hours 336 --seed 20261226 > sheet.csv
```

It also prints a line `frozen:` with a checksum over the people, the repeats, the hours of listening, the seed and every line of the plan. The command and that line go into the thread before the first person comes. After that none of them changes.

It gives every person 48 trials in shuffled order: 6 on each device in each of 4 situations. Three have a short pause after the wake word: 1 m in a quiet room, 3 m in a quiet room, and 3 m with the television. The fourth is one breath, without a pause, at 2 m. The column `left` says which device stands on the left. The person reads the line in their normal voice, once. The helper writes:

| Column | Value |
|---|---|
| `language` | the person's first language |
| `woke` | 1 if the device's light came on within 2 seconds of the wake word, otherwise 0. This is the device's own reaction and not yet an accepted wake word |
| `right` | 1 if the spoken or shown answer is the number in `answer`. Without a reaction it is 0 |
| `note` | anything unusual |

A trial is repeated only if something disturbed it (a door, a wrong word) **and** that is written down before the result is known.

Three things are different and are not mixed: the **light-up** is the reaction of the device itself, the **accepted** wake word has also passed the check on a server, and the **right answer** shows that the command arrived as well. If the check in Home Assistant turns a real "Okay Nabu" away, the light came on and `woke` is 1, but `right` is 0. So both lines of the result are read together.

**False light-ups.** Both devices listen in the same room, to the same television and conversations, until **both have 336 counted hours**. An hour counts only if both were on, both microphones were open and the light-ups of both are known: from the log and the list of wanted uses for OpenDot, counted as in [part 2](#part-2-a-quiet-week), and for the Echo from the list in the Alexa app if the pilot showed that it is complete. Without such a list only hours count in which somebody sits with both devices and writes down each light-up, and 336 of those are hardly possible. Then the comparison ends without a verdict, and that is what the report says. Unknown time is never counted as quiet time.

Counting stops at 336 hours, not earlier and not later (`hours --stop 336` for OpenDot). Several reactions to one sound count once. The numbers go into a file:

```csv
device,hours,accepts,unclear
opendot,336,…,…
alexa,336,…,…
```

`accepts` is every light-up for nothing, for OpenDot also when Home Assistant then turned it off. `unclear` is a light-up of which nobody knows whether it was wanted. The program counts OpenDot's unclear ones as false and leaves out Alexa's, so what is not known can only make OpenDot look worse.

**The verdict** is computed, not judged:

```sh
python3 -I tools/wake-word-first-run.py score sheet.csv soak.csv --people 20 --hours 336 --seed 20261226 --frozen CHECKSUM
```

It makes the plan again and stops if it is not the frozen one. It refuses a sheet whose rows are not those of the plan, that has a row twice, or whose columns are not exactly the planned ones. If a trial has no result, or the devices did not listen for exactly the planned time, it prints the numbers and withholds the verdict. A person who has results with only one device in some situation is left out of the numbers for that situation; how many people are in each line is printed with it.

It cannot know what happened in the room. Whether the trials were spoken in the order of the sheet, whether a tick is right and whether the checksum was written down before the first person came is up to those who run it.

"Fewer missed light-ups than this Echo, with false light-ups within +0.02 an hour" is printed only if **both** hold, with at least 20 people, at least half of them Czech speakers, and all four situations:

1. OpenDot's light came on more often when it was called: the upper 95 % limit of the difference is below zero. The limit comes from drawing whole people again, 10,000 times, because 24 trials of one voice are not 24 independent ones.
2. It does not light up for nothing much more often: the upper 95 % limit of that difference is below +0.02 an hour. It may still be a little more often: 2 against 0 in 336 hours passes. That limit is an approximation. It joins the exact limits of the two rates and treats the two counts as independent, although both devices hear the same room. False light-ups that come in groups, on one evening with one film, make it too narrow.

Everything else is "not shown". That is not proof that it is worse.

The verdict is about the light and nothing else. A device whose light always comes on and which never answers would pass it. So the commands without a right answer stand in the same line for both devices, and "better than Alexa" is not a sentence this test can give. The plain rates, each situation, the Czech speakers alone and the right answers are printed next to it and belong in every report, also when they are unpleasant. The rule itself was fixed before the start and does not get a third condition after somebody has seen the results.

### How much is enough

From a simulation of these rules, with voices that differ as strongly as in earlier tests (an assumption, to be checked in the pilot):

| True misses, OpenDot and Alexa | Shown with 20 people | Shown with 40 people |
|---|---|---|
| 5 % and 15 % | 98 % | nearly always |
| 5 % and 10 % | 70 % | 91 % |
| 7 % and 10 % | 32 % | 52 % |
| 10 % and 10 % | 5 %, by chance | 6 %, by chance |

| True false light-ups an hour, OpenDot and Alexa | Shown in 7 days | in 14 days | in 29 days |
|---|---|---|---|
| 0.02 and 0.1 | nearly always | nearly always | nearly always |
| 0.02 and 0.02 | 28 % | 46 % | 78 % |
| 0.05 and 0.05 | 16 % | 30 % | 47 % |

So two devices that are equally good at staying quiet will often end in "not shown" after 14 days. The number of people and hours is fixed before the start and is not extended because the result is close.

## After the run

1. Put the result with the commit, the SHA-256 of image and model, the settings, the seed and the date into the thread. A sheet has no names, but it does not go into the repository without Jakub's word.
2. Leave the unit on the image that Jakub chooses. The stock model stays the default until they say otherwise.
3. Release the lock and post `Done` in #1 with the way back.
