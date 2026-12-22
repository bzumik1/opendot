# SPDX-License-Identifier: MIT OR Apache-2.0
import re

import numpy as np

from .audio import RATE, active, generator, resample, to_bytes
from .common import require

SECONDS = (0.35, 2.5)
MARGIN = RATE // 50


def sounds(phonemes):
    return re.sub(r"[\W_ˈˌː]+", "", "".join(phonemes))


def plan(rng, voices, texts, count, speech):
    weights = np.array([voice["weight"] for voice in voices], dtype=float)
    order = rng.choice(len(voices), count, p=weights / weights.sum())
    jobs = []
    for index in sorted(int(value) for value in order):
        voice = voices[index]
        low, high = voice["speakers"]
        jobs.append(
            {
                "corpus": voice["corpus"],
                "speaker": int(rng.integers(low, high + 1)),
                "text": texts[int(rng.integers(len(texts)))],
                "length_scale": round(float(rng.uniform(*speech["length_scale"])), 3),
                "noise_scale": round(float(rng.uniform(*speech["noise_scale"])), 3),
                "noise_w_scale": round(float(rng.uniform(*speech["noise_w_scale"])), 3),
            }
        )
    return jobs


def load(path, seed):
    import onnxruntime
    from piper_tts import PiperVoice

    onnxruntime.set_default_logger_severity(3)
    onnxruntime.set_seed(seed)
    options = onnxruntime.SessionOptions()
    options.intra_op_num_threads = 1
    options.inter_op_num_threads = 1
    options.execution_mode = onnxruntime.ExecutionMode.ORT_SEQUENTIAL
    voice = PiperVoice.load(path)
    voice.session = onnxruntime.InferenceSession(
        str(path), sess_options=options, providers=["CPUExecutionProvider"]
    )
    return voice


def speak(path, jobs, seed, targets):
    from piper_tts import SynthesisConfig

    voice = load(path, seed)
    speakers = voice.config.num_speakers
    wanted = {
        sounds(part) for text in targets for part in voice.phonemize(text) if part
    }
    results = []
    for job in jobs:
        require(
            job["speaker"] < speakers, f"{path.name} has no speaker {job['speaker']}"
        )
        if targets and any(
            sounds(part) in wanted for part in voice.phonemize(job["text"])
        ):
            results.append(None)
            continue
        settings = SynthesisConfig(
            speaker_id=job["speaker"] if speakers > 1 else None,
            length_scale=job["length_scale"],
            noise_scale=job["noise_scale"],
            noise_w_scale=job["noise_w_scale"],
        )
        chunks = [
            chunk.audio_float_array for chunk in voice.synthesize(job["text"], settings)
        ]
        samples = np.concatenate(chunks).astype(np.float64)
        samples = resample(samples, voice.config.sample_rate, RATE)
        found = active(samples)
        if found is None:
            results.append(None)
            continue
        start, end = found
        if not SECONDS[0] <= (end - start) / RATE <= SECONDS[1]:
            results.append(None)
            continue
        cut = samples[max(0, start - MARGIN) : end]
        results.append(to_bytes(cut))
    return results


def seed_of(*labels):
    return int(generator(*labels).integers(1, 2**31 - 1))
