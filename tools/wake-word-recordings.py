import argparse
import pathlib
import subprocess

RATE = 16000
TRIM = ["silence", "1", "0.01", "0.5%", "reverse", "silence", "1", "0.01", "0.5%", "reverse"]
SPOKEN = {
    "word": "okay nabu",
    "sentences": "Turn on the light in the kitchen. What is the weather going to be like tomorrow? Okay, so now we have to decide.",
    "other": "hey jarvis",
}
CONFUSABLE = {"similar": "okay nana"}


def sox(path, *arguments, effects):
    raw = ["-r", str(RATE), "-c", "1", "-b", "16", "-t", "raw", path]
    subprocess.run(["sox", "-R", *arguments, *raw, *effects], check=True)


def render(directory, voice):
    for name, text in (SPOKEN | CONFUSABLE).items():
        wav = directory / f"{name}.wav"
        subprocess.run(["flite", "-voice", voice, "-o", wav, "-t", text], check=True)
        sox(directory / f"{name}.pcm", wav, effects=["gain", "-n", "-6", *TRIM])
        wav.unlink()
    tone = ["synth", "3", "sine", "440", "synth", "3", "sine", "amod", "4", "gain", "-n", "-6"]
    sox(directory / "tone.pcm", "-n", effects=tone)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("directory", type=pathlib.Path)
    parser.add_argument("--flite-voice", default="slt")
    arguments = parser.parse_args()
    arguments.directory.mkdir(parents=True, exist_ok=True)
    render(arguments.directory, arguments.flite_voice)
