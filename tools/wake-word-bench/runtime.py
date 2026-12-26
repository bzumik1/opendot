from collections import deque
import json
import struct
import subprocess

import numpy as np

from freeze import checked, sha


class Process:
    def __init__(self, args):
        self.child = subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE)

    def send(self, pcm):
        self.child.stdin.write(struct.pack("<I", len(pcm)))
        self.child.stdin.write(pcm.astype("<i2", copy=False).tobytes())
        self.child.stdin.flush()

    def close(self):
        self.child.stdin.close()
        if self.child.wait():
            raise RuntimeError("runtime failure")
        self.child.stdout.close()

    def score(self, pcm):
        self.send(pcm)
        return json.loads(self.child.stdout.readline())

    def features(self, pcm):
        self.send(pcm)
        (n,) = struct.unpack("<I", self.child.stdout.read(4))
        return np.frombuffer(self.child.stdout.read(n * 40), np.int8).reshape(n, 40)


class Graph:
    def __init__(self, path, digest, verifier=False):
        import tensorflow as tf

        data = checked(path, digest)
        if len(data) > (1500000 if verifier else 262144):
            raise ValueError("model size")
        self.vm = tf.lite.Interpreter(
            model_content=data,
            num_threads=1,
            experimental_op_resolver_type=tf.lite.experimental.OpResolverType.BUILTIN_REF,
        )
        self.vm.allocate_tensors()
        (inp,) = self.vm.get_input_details()
        (out,) = self.vm.get_output_details()
        shape = (1, 208, 40, 1) if verifier else (1, 193, 1, 40)
        if (
            tuple(inp["shape"]) != shape
            or tuple(inp["shape_signature"]) != shape
            or inp["dtype"] != np.int8
            or out["dtype"] != np.int8
            or np.prod(out["shape"]) != 1
            or inp["quantization"] != (float(np.float32(26 / 255)), -128)
            or out["quantization"] != (1 / 256, -128)
        ):
            raise ValueError("wrong quantization or shape")
        self.shape = shape
        self.indices = inp["index"], out["index"]

    def __call__(self, window):
        self.vm.set_tensor(self.indices[0], window.reshape(self.shape))
        self.vm.invoke()
        return int(self.vm.get_tensor(self.indices[1]).item()) + 128


class Trigger:
    def __init__(self, frontend, model, cutoff, verifier=None, threshold=None, paired=None):
        if not 0 <= cutoff <= 255 or (verifier is not None and not 0 <= threshold <= 255):
            raise ValueError("cutoff")
        if paired is not None and (verifier is not None or not 0 <= paired <= cutoff):
            raise ValueError("paired cutoff")
        self.paired = paired
        self.frontend, self.model, self.c = frontend, model, cutoff
        self.verifier, self.v = verifier, threshold

    def score(self, pcm):
        cursor = 0
        events, calls, drops = [], [], []
        disabled = 0
        recent = deque()
        while cursor < len(pcm):
            disabled += min(len(pcm) - cursor, 102 * 160)
            features = self.frontend.features(pcm[cursor:])
            history = np.full((208, 40), -128, np.int8)
            scores = deque(maxlen=3)
            ready = True
            for i in range(4, len(features) + 1, 4):
                history[:-4] = history[4:]
                history[-4:] = features[i - 4 : i]
                s = self.model(history[-193:])
                scores.append(s)
                if i <= 100:
                    continue
                edge = cursor + (i + 2) * 160
                if self.verifier is not None:
                    if not ready:
                        ready = max(scores[-2], s) <= self.c
                        continue
                    if min(scores[-2], s) <= self.c:
                        continue
                    ready = False
                    while recent and recent[0] <= edge - 16000:
                        recent.popleft()
                    if len(recent) >= 5:
                        drops.append(edge)
                        continue
                    calls.append(edge)
                    recent.append(edge)
                    s = self.verifier(history)
                    if s <= self.v:
                        continue
                else:
                    cutoff = self.c
                    if self.paired is not None and edge - cursor - 160 >= 22400:
                        cutoff = self.paired
                    if sum(scores) <= 3 * cutoff:
                        continue
                events.append([edge, s if self.verifier else sum(scores) // 3])
                cursor = edge
                break
            else:
                break
        return dict(events=events, disabled=disabled, calls=calls, drops=drops)


def fixtures(path):
    for name in ("T", "T-L", "V"):
        meta = json.loads((path / (name + ".json")).read_bytes())
        graph = Graph(path / (name + ".tflite"), meta["sha256"], name == "V")
        data = checked(path / (name + ".windows.i8"), meta["windows_sha256"])
        target = checked(path / (name + ".scores.u8"), meta["scores_sha256"])
        actual = []
        for record in meta["records"]:
            window = np.frombuffer(
                data, np.int8, count=np.prod(graph.shape), offset=record["offset"]
            ).reshape(-1, 40)
            if record["kind"] == "single":
                value = window
            else:
                if record["kind"] == "reset":
                    value = np.full_like(window, -128)
                value[:-4] = value[4:]
                value[-4:] = window[-4:]
                np.testing.assert_array_equal(value, window)
            actual.append(graph(value))
        if bytes(actual) != target:
            raise ValueError(name)
        print(name, len(actual), sha(target))


if __name__ == "__main__":
    from pathlib import Path
    import sys

    fixtures(Path(sys.argv[1]))
