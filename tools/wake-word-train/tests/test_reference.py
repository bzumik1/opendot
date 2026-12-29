# SPDX-License-Identifier: MIT OR Apache-2.0
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

from tests import fixture
from wwt.common import HERE
from wwt.window import KERNELS, WIDTHS

SEED = 26001226
TESTS = ("steps_equal_the_reference", "whole_windows_equal_the_reference")
SHAPES = {"T": (1, 193, 1, 40), "T-L": (1, 193, 1, 40), "V": (1, 208, 40, 1)}


def graph(name):
    import numpy as np
    import tensorflow as tf

    rng = np.random.default_rng(SEED + list(SHAPES).index(name))

    def normal(shape, scale):
        return tf.constant(rng.normal(0, scale, shape).astype("float32"))

    def layer(
        x, size, out, stride=(1, 1), dw=False, pad="VALID", dilation=1, relu=True
    ):
        depth = int(x.shape[-1])
        fan = size[0] * size[1] * (1 if dw else depth)
        scale = np.sqrt(2 / fan) / (20 if depth in (1, 40) else 1)
        weights = normal((*size, depth, 1 if dw else out), scale)
        strides = [1, *stride, 1]
        if dw:
            x = tf.nn.depthwise_conv2d(x, weights, strides, pad)
        else:
            x = tf.nn.conv2d(x, weights, strides, pad, dilations=[1, dilation, 1, 1])
        x = tf.nn.bias_add(x, normal((out,), 0.13))
        return tf.nn.relu6(x) if relu else x

    def chain(x):
        for kernel, out in zip(KERNELS, WIDTHS[name], strict=True):
            if isinstance(kernel, tuple):
                x = layer(x, (kernel[0], 1), out, (kernel[1], 1))
            else:
                x = layer(x, (kernel, 1), int(x.shape[-1]), dw=True)
                x = layer(x, (1, 1), out)
        return x

    def sums(x):
        for size, out in ((5, 16), (3, 24), (3, 32)):
            x = layer(x, (size, size), out, (2, 2), pad="SAME")
        x = layer(x, (1, 5), 64)
        for dilation in (1, 2, 4):
            y = layer(x, (3, 1), 64, pad="SAME", dilation=dilation)
            y = layer(y, (3, 1), 64, pad="SAME", dilation=dilation, relu=False)
            x = tf.nn.relu6(x + y)
        return x

    def forward(x):
        x = sums(x) if name == "V" else chain(x)
        count = int(np.prod(x.shape[1:]))
        weights = normal((count, 1), 2 / np.sqrt(count))
        x = tf.matmul(tf.reshape(x, [1, count]), weights)
        return tf.math.sigmoid(tf.nn.bias_add(x, normal((1,), 0.1)))

    signature = [tf.TensorSpec(SHAPES[name], tf.float32, name="features")]
    return tf.function(
        forward, input_signature=signature, autograph=False
    ).get_concrete_function()


def model(name):
    import numpy as np
    import tensorflow as tf

    def examples():
        rng = np.random.default_rng(SEED)
        for i in range(72):
            x = rng.uniform(0, 26 * (i % 6 + 1) / 6, SHAPES[name]).astype("float32")
            x.flat[:2] = [0, 26]
            yield [x]

    converter = tf.lite.TFLiteConverter.from_concrete_functions([graph(name)])
    converter.optimizations = [tf.lite.Optimize.DEFAULT]
    converter.representative_dataset = examples
    converter.target_spec.supported_ops = [tf.lite.OpsSet.TFLITE_BUILTINS_INT8]
    converter.inference_input_type = tf.int8
    converter.inference_output_type = tf.int8
    return converter.convert()


def windows(name):
    import numpy as np

    rng = np.random.default_rng(SEED + 100)
    shape = SHAPES[name]
    for value in (-128, 0, 127):
        yield np.full(shape, value, dtype=np.int8)
    for _ in range(9):
        yield rng.integers(-128, 128, shape, dtype=np.int8)
    for steps in (64, 7, 80):
        window = np.full(shape, -128, dtype=np.int8)
        for _ in range(steps):
            block = rng.integers(-128, 128, (1, 4, *shape[2:]), dtype=np.int8)
            window = np.concatenate((window[:, 4:], block), axis=1)
            yield window


def seeds(folder, name):
    import tensorflow as tf

    data = model(name)
    kind = tf.lite.experimental.OpResolverType.BUILTIN_REF
    runner = tf.lite.Interpreter(
        model_content=data, num_threads=1, experimental_op_resolver_type=kind
    )
    runner.allocate_tensors()
    [source], [result] = runner.get_input_details(), runner.get_output_details()
    fed, scores = bytearray(), bytearray()
    for window in windows(name):
        runner.set_tensor(source["index"], window)
        runner.invoke()
        fed += window.tobytes()
        scores.append(int(runner.get_tensor(result["index"]).item()) + 128)
    for end, value in (("tflite", data), ("windows.i8", fed), ("scores.u8", scores)):
        (folder / f"{name}.{end}").write_bytes(value)
    return scores


class Reference(unittest.TestCase):
    def test_the_runtime_equals_tensorflow_on_random_weights(self):
        fixture.needs("tensorflow", "harness")
        with tempfile.TemporaryDirectory() as folder:
            for name in SHAPES:
                scores = seeds(Path(folder), name)
                self.assertEqual(len(scores), 163)
                self.assertGreater(len(set(scores)), 20, name)
            command = [
                "cargo",
                "test",
                "--locked",
                "-p",
                "wake-word",
                "--test",
                "window",
            ]
            command += ["--manifest-path", str(HERE.parents[1] / "Cargo.toml")]
            command += ["--", "--ignored", "--exact", *TESTS]
            result = subprocess.run(
                command,
                env=os.environ | {"OPENDOT_WAKE_WORD_SEEDS": folder},
                capture_output=True,
                text=True,
                check=False,
            )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("test result: ok. 2 passed; 0 failed", result.stdout)
