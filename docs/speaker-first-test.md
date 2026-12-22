# First quiet playback test

A procedure for the first sound on an Echo under OpenDot. **It has not been run.** It takes about fifteen minutes, writes nothing to NAND and ends with the amplifier off. The levels and their reasons are in [audio.md](audio.md#levels-for-the-first-quiet-test).

## Before the test

1. Jakub has accepted the [decision](audio.md#decision-for-jakub) in the thread that runs the test, and the image contains the enabling commit.
2. The step has the review that `CLAUDE.md` asks for, and the Echo lock is held: `tools/echo-lock.sh root@ECHO acquire "<agent> · first speaker test"`.
3. A person sits next to the Echo with a hand at the plug. **Unplugging is always allowed** and is the way back: nothing is written, and the next start leaves the amplifier off.
4. The agent on the Echo is stopped, so that nothing else uses the speaker.
5. The room is quiet. The person keeps an ear at least 30 cm away from the grille.

On the computer:

```sh
python3 tools/speaker-test-wav.py /tmp/speaker-test
ssh root@ECHO 'mkdir -p /run/speaker-test'
tar -C /tmp/speaker-test -cf - . | ssh root@ECHO 'tar -C /run/speaker-test -xf -'
ssh root@ECHO 'cat > /run/speaker-test/test.sh' < tools/speaker-first-test.sh
```

Then open a session with `ssh -t root@ECHO`, run `cd /run/speaker-test`, and keep a second session ready with this line typed and not sent:

```sh
echo 1 > /sys/bus/i2c/devices/2-0038/speaker_silence
```

## What stops the test

The script checks these about ten times a second. It then switches the amplifier off through `speaker_silence` first and stops the player second:
- `speaker_fault` is 1;
- PVDD outside 4–18 V, or VBAT outside 3.0–5.5 V;
- amplifier temperature of 70 °C or more;
- measurements stop coming, or the player fails or runs longer than 8 s;
- the amplifier is still on, or its state is unknown, 1 s after the end.

It plays only the five generated files, recognised by their hashes, so nothing louder than −36 dBFS.

**The person unplugs the Echo at once** for: the line `UNPLUG THE ECHO NOW` (the script could not switch the amplifier off, and it may be on without a sound), any sound during silence other than a faint hiss, a loud click or bang, a buzz or a constant tone, a sound that goes on after the script has ended, distortion, a smell or warmth.

After a stop the test is over (except in steps 2 and 11, which expect one). The amplifier stays off until the next reboot. Save the kernel log (`dmesg | grep -i -e max98396 -e mendocino -e afe | tail -40`), then report. Do not repeat a step to see whether it happens again.

## Steps

Go to the next step only when the last one ended with `fault 0` and nothing on the list above was heard.

| # | Command | What to observe |
|---|---|---|
| 1 | `sh test.sh check` | `check ok`. Any refusal ends the test |
| 2 | `sh test.sh silence`, then `dmesg \| grep max98396 \| tail -3` | **Test of the reset line before any sound.** Expected as the last line: `amplifier does not answer after reset`. Anything else, or no such line, ends the test here |
| 3 | `sh test.sh check` | It must refuse, because the latch is set |
| 4 | Reboot, **take the Echo lock again** (it is a file in `/tmp`, which the reboot can empty), stop the agent, copy the files again, `sh test.sh check` | `check ok`: the latch is gone after a reboot |
| 5 | `sh test.sh play 0 silence.wav` | Digital silence for 5 s. Listen for clicks at start and end. **Write down PVDD, VBAT and temperature.** PVDD answers the 12 V or 15 V question |
| 6 | Decide on PVDD and VBAT | Go on only if both are steady (PVDD within 1 V, VBAT within 0.3 V between smallest and largest) and PVDD is near 12 V or 15 V. Otherwise stop and report |
| 7 | `sh test.sh play 0 tone-48.wav`, then `play 0 tone-36.wav` | Volume register at mute. **A tone here means that Safe Mode ignores the volume control**, as the datasheet says |
| 8 | `sh test.sh play 67 tone-48.wav` | Compare with the first tone of step 7 |
| 9 | `sh test.sh play 67 tone-36.wav` | Compare with the second tone of step 7. Same loudness: the volume control has no effect. No tone in 7 and a faint one here: it has |
| 10 | `sh test.sh play 67 left-36.wav`, then `right-36.wav` | Which channel is heard: left, right or both |
| 11 | `sh test.sh play 67 tone-36.wav`. **While the tone sounds, send the prepared line in the second session** | The tone ends at once and the script prints `STOP`. Then `dmesg \| grep max98396 \| tail -3` must again end with `amplifier does not answer after reset`. The ear alone cannot tell the reset line from the I²C write or the end of the player |
| 12 | Reboot, then take the lock again until the report is written | The normal state is back |

If nothing is heard in any step, that is a result too: write it down and stop. Do not raise the level in this session.

A sound level app on a phone, 10 cm from the grille, gives a useful number for steps 7 and 9. Write down the distance.

## After the test

1. Remove `/run/speaker-test` if the Echo was not rebooted, and check that the agent runs again.
2. Release the lock with the same text.
3. Report: the output of every command, what was heard in each step, the measured supply, and the kernel lines.

What the results decide:

| Result | Next step |
|---|---|
| PVDD and VBAT | condition 2 in [audio.md](audio.md#conditions-for-enabling-speaker-playback) |
| Loudness of steps 7 and 9 | whether `Digital Volume` acts, and roughly which gain applies in Safe Mode. The level table shrinks to one row |
| Clicks | condition 4 |
| Steps 2 to 4 and 11 | condition 6: the amplifier stopped answering when the reset line was pulled, the latch holds until a reboot, and a running tone ends. That the output stage stops in reset is the datasheet's statement. The way over I²C is tested in simulation only |
| Everything quiet and clean | Jakub can decide on a higher `--speaker-ceiling-dbfs`, in steps of at most 6 dB, each with the same stop conditions. Above −31 dBFS, a data monitor trip (bit 0 of R2002 or R2007 in the kernel log) means that the chip follows the envelope: raise its threshold in the DTS before going on |
