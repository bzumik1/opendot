import array
import ctypes
import os
import pathlib
import sys
import wave

QUESTION = "how is the garden"
REPLY = "The garden is sunny today."


def synthesize(path):
    flite = ctypes.CDLL("libflite.so.1", mode=ctypes.RTLD_GLOBAL)
    slt = ctypes.CDLL("libflite_cmu_us_slt.so.1")
    flite.flite_init.argtypes = []
    flite.flite_init.restype = ctypes.c_int
    slt.register_cmu_us_slt.argtypes = [ctypes.c_char_p]
    slt.register_cmu_us_slt.restype = ctypes.c_void_p
    slt.unregister_cmu_us_slt.argtypes = [ctypes.c_void_p]
    slt.unregister_cmu_us_slt.restype = None
    speak = flite.flite_text_to_speech
    speak.argtypes = [ctypes.c_char_p, ctypes.c_void_p, ctypes.c_char_p]
    speak.restype = ctypes.c_float
    flite.flite_init()
    voice = slt.register_cmu_us_slt(None)
    if not voice:
        raise RuntimeError("Cannot load the SLT voice")
    try:
        if speak(REPLY.encode(), voice, os.fsencode(path)) <= 0:
            raise RuntimeError("Flite synthesis failed")
    finally:
        slt.unregister_cmu_us_slt(voice)


def samples(path):
    with wave.open(str(path), "rb") as source:
        if (source.getframerate(), source.getnchannels(), source.getsampwidth()) != (16000, 1, 2):
            raise ValueError("Expected 16 kHz mono 16-bit speech")
        frames = source.getnframes()
        data = array.array("h", source.readframes(frames))
    if len(data) != frames or frames < 8000 or max(data) < 500 or min(data) > -500:
        raise ValueError("Missing or incomplete speech")
    return array.array("h", (sample for sample in data for _ in range(3)))


if __name__ == "__main__":
    synthesize(pathlib.Path(sys.argv[1]).resolve())
