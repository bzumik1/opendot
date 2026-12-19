import argparse
import collections
import math
import pathlib
import random
import shlex
import struct
import subprocess
import sys
import tempfile

RATE = 16000
SPELLINGS = {
    "okay_nabu": ["okay nabu", "okay naboo"],
    "hey_jarvis": ["hey jarvis"],
    "hey_mycroft": ["hey mycroft"],
}
NEAR = {
    "okay_nabu": [
        "okay", "nabu", "okay now", "okay nobody", "okay boo", "okay taboo",
        "okay bamboo", "okay granola", "hey nabu", "okay google", "okay no",
        "oh I knew", "a canoe", "okay then, a boat", "a K nap", "okay new boots",
    ],
    "hey_jarvis": [
        "hey", "jarvis", "hey jealous", "hey service", "hey marcus", "hey harvest",
        "hey java", "hey travis", "a jar of this", "hey charles", "they jar us",
        "hey jarring", "hey nervous", "hey drivers",
    ],
    "hey_mycroft": [
        "hey", "mycroft", "hey microphone", "hey microsoft", "hey minecraft",
        "hey my craft is here", "hey michael", "hey my cough", "a macro", "hey my car",
        "hey bancroft", "microscope", "hey mike wrote", "they might croft",
    ],
}
ORDINARY = [
    "Turn on the light in the kitchen.",
    "What is the weather going to be like tomorrow morning?",
    "Set a timer for ten minutes and remind me to call the office.",
    "The train leaves at half past seven from the second platform.",
    "He opened the window because the room was far too warm.",
    "Please close the blinds in the bedroom and lower the heating.",
    "I have never seen so many birds near the river before.",
    "The news today was mostly about the new bridge and the election.",
    "Can you play some quiet music in the living room?",
    "She said that the soup needed more salt and a little pepper.",
    "One two three four five six seven eight nine ten.",
    "They walked along the beach until it was completely dark.",
    "Okay, so now we have to decide what to do about the car.",
    "Hey, have you seen my keys anywhere around the house?",
    "Thank you very much, that will be all for today.",
]
ESPEAK = ["en-us", "en-gb", "en-us+f3", "en-us+m3", "en-gb+f2", "en-us+f5"]
SPEEDS = [130, 160, 190]
FLITE = ["kal", "kal16", "awb", "rms", "slt"]


def voices():
    for voice in ESPEAK:
        for speed in SPEEDS:
            yield f"espeak-{voice}-{speed}", ["espeak-ng", "-v", voice, "-s", str(speed), "-w"]
    for voice in FLITE:
        yield f"flite-{voice}", ["flite", "-voice", voice, "-o"]


def speak(command, text, out):
    if command[0] == "flite":
        command = [*command, out, "-t", text]
    else:
        command = [*command, out, text]
    subprocess.run(command, check=True)


def convert(source, out, peak, noise):
    command = ["sox", "-R", source, "-r", str(RATE), "-c", "1", "-b", "16", "-t", "raw", "-"]
    command += ["gain", "-n", str(peak), "pad", "1.5", "1"]
    raw = subprocess.run(command, check=True, capture_output=True).stdout
    if noise is None:
        out.write_bytes(raw)
        return
    random_source = random.Random(1)
    level = 32768 * 10 ** (noise / 20)
    samples = struct.unpack(f"<{len(raw) // 2}h", raw)
    mixed = (round(s + random_source.gauss(0, level)) for s in samples)
    out.write_bytes(b"".join(struct.pack("<h", max(-32768, min(32767, s))) for s in mixed))


def tones(directory):
    random_source = random.Random(2)
    signals = {
        "silence": lambda i: 0,
        "white-noise": lambda i: random_source.gauss(0, 3000),
        "full-scale-noise": lambda i: random_source.choice((-32768, 32767)),
        "tone-440": lambda i: 20000 * math.sin(math.tau * 440 * i / RATE),
        "tone-1000-pulsed": lambda i: 20000 * math.sin(math.tau * 1000 * i / RATE) * (i // 2400 % 2),
        "sweep": lambda i: 20000 * math.sin(math.tau * (100 + 190 * i / RATE) * i / RATE),
        "clicks": lambda i: 30000 * (i % 4000 < 8),
    }
    for name, signal in signals.items():
        path = directory / f"{name}.pcm"
        values = [max(-32768, min(32767, round(signal(i)))) for i in range(20 * RATE)]
        path.write_bytes(struct.pack(f"<{len(values)}h", *values))
        yield path


def score(runner, binary, model, paths):
    command = [*runner, binary, model, *map(str, paths)]
    done = subprocess.run(command, check=True, capture_output=True, text=True)
    rows = [line.split("\t") for line in done.stdout.splitlines()]
    if [row[0] for row in rows] != [str(path) for path in paths]:
        raise SystemExit("the scores do not match the recordings")
    return [(pathlib.Path(p).stem, int(n), int(peak)) for p, n, peak, _ in rows], done.stderr.strip()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("score")
    parser.add_argument("models", type=pathlib.Path)
    parser.add_argument("--model", action="append", choices=SPELLINGS)
    parser.add_argument("--runner", default="")
    parser.add_argument("--noise", type=float, help="white noise in dBFS RMS mixed into the positives")
    parser.add_argument("--peak", type=float, default=-6)
    parser.add_argument("--long", type=pathlib.Path, help="a text every voice reads as a negative sample")
    parser.add_argument("--require", type=float, default=0, help="share of the positives to detect")
    parser.add_argument("--list", action="store_true", help="print every recording")
    options = parser.parse_args()
    runner = shlex.split(options.runner)
    failed = False
    with tempfile.TemporaryDirectory() as temporary:
        directory = pathlib.Path(temporary)
        speech = directory / "speech.wav"

        def record(name, command, text, noise=None):
            speak(command, text, str(speech))
            path = directory / f"{name}.pcm"
            convert(str(speech), path, options.peak, noise)
            return path

        ordinary = [record(f"ordinary.{name}", c, " ".join(ORDINARY)) for name, c in voices()]
        other = list(tones(directory))
        for model in options.model or SPELLINGS:
            positive = [
                record(f"{text.replace(' ', '_')}.{name}", c, text, options.noise)
                for text in SPELLINGS[model]
                for name, c in voices()
            ]
            negative = {
                "near misses": [
                    record(f"{text.replace(' ', '_')}.{name}", c, text)
                    for text in NEAR[model]
                    for name, c in voices()
                ],
                "ordinary speech": ordinary,
                "noise and tones": other,
                "other wake words": [
                    record(f"other-{text.replace(' ', '_')}.{name}", c, text)
                    for rival, texts in SPELLINGS.items()
                    if rival != model
                    for text in texts
                    for name, c in voices()
                ],
            }
            file = str(options.models / f"{model}.tflite")
            rows, speed = score(runner, options.score, file, positive)
            found = sum(1 for _, count, _ in rows if count)
            repeated = [name for name, count, _ in rows if count > 1]
            print(f"{model}: {found} of {len(rows)} wake words detected, {len(repeated)} more than once")
            for engine in ("espeak", "flite"):
                part = [count for name, count, _ in rows if f".{engine}-" in name]
                print(f"  {engine}: {sum(1 for count in part if count)} of {len(part)}")
            if options.list:
                print("".join(f"  {name} {count} {peak}\n" for name, count, peak in rows), end="")
            failed |= found < options.require * len(rows) or bool(repeated)
            for kind, paths in negative.items():
                rows, _ = score(runner, options.score, file, paths)
                seconds = sum(path.stat().st_size for path in paths) / 2 / RATE
                wrong = [(name, peak) for name, count, peak in rows if count]
                highest = max(peak for _, _, peak in rows)
                print(f"  {kind}: {len(wrong)} false in {len(rows)} recordings, {seconds / 60:.1f} min, highest {highest}")
                for text, count in collections.Counter(name.split(".")[0] for name, _ in wrong).items():
                    print(f"    {text.replace('_', ' ')}: {count}")
                failed |= bool(wrong) and kind != "near misses"
            print(f"  {speed}", flush=True)
        if options.long:
            text = " ".join(options.long.read_text().split())
            for name, command in voices():
                path = record(f"long.{name}", command, text)
                for model in options.model or SPELLINGS:
                    rows, _ = score(runner, options.score, str(options.models / f"{model}.tflite"), [path])
                    minutes = path.stat().st_size / 2 / RATE / 60
                    print(f"long text {name} {model}: {rows[0][1]} false in {minutes:.0f} min, highest {rows[0][2]}", flush=True)
                    failed |= bool(rows[0][1])
                path.write_bytes(b"")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
