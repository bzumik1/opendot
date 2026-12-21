"""One private host process per synthesis or transcription."""
import array
import ctypes as c
import hashlib
import os
from pathlib import Path
import sys
import time
import wave
import zipfile


def synthesize(case):
    lib = c.CDLL("libflite.so.1")
    lib.flite_init.argtypes = []
    lib.flite_init.restype = None
    lib.flite_init()
    voice = c.CDLL("libflite_cmu_us_rms.so.1")
    voice.register_cmu_us_rms.argtypes = [c.c_char_p]
    voice.register_cmu_us_rms.restype = c.c_void_p
    speaker = voice.register_cmu_us_rms(None)
    lib.flite_text_to_speech.argtypes = [c.c_char_p, c.c_void_p, c.c_char_p]
    lib.flite_text_to_speech.restype = c.c_float
    if not speaker or lib.flite_text_to_speech(b"turn on the light", speaker, b"speech.wav") <= 0:
        raise RuntimeError("synthesis")
    with wave.open("speech.wav", "rb") as wav:
        if (wav.getframerate(), wav.getsampwidth(), wav.getnchannels()) != (16000, 2, 1):
            raise RuntimeError("format")
        samples = array.array("h", wav.readframes(wav.getnframes()))
    Path("speech.wav").unlink()
    if not any(samples) or len(samples) > 28000:
        raise RuntimeError("length")
    if case == "reverse":
        samples.reverse()
    padding = bytes(8000)
    if case == "tapfast":
        first = next(i for i, sample in enumerate(samples) if abs(sample) > 100)
        samples = samples[first:]
        padding = b""
    audio = (padding + samples.tobytes()).ljust(64000, b"\0")
    Path("stimulus/input").write_bytes(bytes(64000) if case == "silence" else audio)


def transcribe():
    deadline = time.monotonic() + 90
    request = Path("exchange/request")
    while not request.exists():
        if Path("stop").exists():
            return
        if time.monotonic() >= deadline:
            raise TimeoutError
        time.sleep(0.02)
    audio = request.read_bytes()
    if len(audio) != 64000:
        raise RuntimeError("size")
    if any(audio):
        sys.path.insert(0, str(Path("wheel").resolve(strict=True)))
        from pocketsphinx import Decoder

        decoder = Decoder(loglevel="ERROR")
        decoder.start_utt()
        decoder.process_raw(audio, False, True)
        decoder.end_utt()
        hypothesis = decoder.hyp()
        text = hypothesis.hypstr if hypothesis else ""
        Path("decoded").touch()
    else:
        text = ""
        Path("silent").touch()
    reply = Path("exchange/partial")
    reply.write_text(text)
    reply.rename("exchange/result")


if sys.version_info[:2] != (3, 12) or os.nice(0) != 19 or not sys.flags.isolated:
    raise RuntimeError("isolation")
if len(sys.argv) == 1:
    transcribe()
else:
    with open("../speech.whl", "rb") as wheel:
        digest = hashlib.file_digest(wheel, "sha256").hexdigest()
        if digest != "efd1ab4a14560764b4d635f4995994e6d94d6fa70a00f5e38d08418a90ea8547":
            raise RuntimeError("wheel")
        with zipfile.ZipFile(wheel) as archive:
            archive.extractall("wheel")
    synthesize(sys.argv[1])
