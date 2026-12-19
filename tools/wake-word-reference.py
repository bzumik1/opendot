import argparse
import pathlib
import subprocess
import sys
import tempfile
from importlib.metadata import version

import numpy as np
from ai_edge_litert.interpreter import Interpreter, OpResolverType
from pymicro_features import MicroFrontend

FEATURE_SCALE = 0.0390625
HOP = 320


def signal():
    samples = []
    state = 1
    for i in range(48_000):
        state = (state * 1_664_525 + 1_013_904_223) & 0xFFFF_FFFF
        noise = (state >> 16) % 2001 - 1000
        period = 40 + i // 400
        ramp = (i % period) * 16_000 // period - 8_000
        gate = (i // 4_000) % 3
        samples.append(noise // 4 if gate == 0 else ramp + noise if gate == 1 else ramp // 8 + noise)
    return np.array(samples, dtype="<i2").tobytes()


def digest(values):
    value = 0xCBF2_9CE4_8422_2325
    for item in values:
        value = ((value ^ int(item)) * 0x100_0000_01B3) & 0xFFFF_FFFF_FFFF_FFFF
    return value


def reference_features(pcm):
    frontend = MicroFrontend()
    rows = []
    while len(pcm) >= HOP:
        result = frontend.process_samples(pcm)
        if not result.samples_read:
            break
        pcm = pcm[result.samples_read * 2:]
        if result.features:
            rows.append([round(value / FEATURE_SCALE) for value in result.features])
    return np.array(rows)


def reference_probabilities(model, features):
    interpreter = Interpreter(str(model), experimental_op_resolver_type=OpResolverType.BUILTIN_REF)
    interpreter.allocate_tensors()
    source = interpreter.get_input_details()[0]
    target = interpreter.get_output_details()[0]["index"]
    slots = source["shape"][1]
    quantized = np.clip((features.astype(np.int64) * 256 + 333) // 666 - 128, -128, 127).astype(np.int8)
    out = []
    for at in range(0, len(quantized) - slots + 1, slots):
        interpreter.set_tensor(source["index"], quantized[at:at + slots][None])
        interpreter.invoke()
        out.append(int(interpreter.get_tensor(target)[0, 0]))
    return out


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("trace")
    parser.add_argument("models", type=pathlib.Path)
    parser.add_argument("pcm", type=pathlib.Path, nargs="*")
    parser.add_argument("--runner")
    args = parser.parse_args()
    print(f"pymicro-features {version('pymicro-features')}, ai-edge-litert {version('ai-edge-litert')}")
    good = True
    with tempfile.TemporaryDirectory(prefix="opendot-wake-word-") as directory:
        generated = pathlib.Path(directory) / "signal"
        generated.write_bytes(signal())
        for pcm in [generated, *args.pcm]:
            theirs = reference_features(pcm.read_bytes())
            for model in sorted(args.models.glob("*.tflite")):
                command = [args.trace, str(model), str(pcm)]
                lines = subprocess.run(
                    [args.runner, *command] if args.runner else command, capture_output=True, text=True, check=True
                ).stdout.splitlines()
                ours = np.array([line.split()[1:] for line in lines if line[0] == "f"], dtype=np.int64)
                probabilities = [int(line[2:]) for line in lines if line[0] == "p"]
                expected = reference_probabilities(model, ours)
                off = np.abs(ours - theirs) if ours.shape == theirs.shape else None
                fine = probabilities == expected and off is not None and off.max() <= 2 and (off > 0).sum() <= off.size // 5000
                good &= bool(fine)
                print(
                    f"{'ok' if fine else 'FAILED'}: {pcm.stem} {model.stem}: "
                    f"{0 if off is None else int((off > 0).sum())} of {ours.size} features differ, "
                    f"{sum(a != b for a, b in zip(probabilities, expected))} of {len(expected)} probabilities differ, "
                    f"highest {max(probabilities)}, digests {digest(ours.flatten()):#x} {digest(probabilities):#x}"
                )
    return 0 if good else 1


if __name__ == "__main__":
    sys.exit(main())
