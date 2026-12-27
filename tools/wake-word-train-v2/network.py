# SPDX-License-Identifier: MIT OR Apache-2.0
import math

import numpy as np
import tensorflow as tf
from wwt import window

from inputs import SEED

EPS = 1.0e-3
SCALE = np.float32(26 / 255)
BATCH = 96
WEIGHTS = tf.constant([0.3] * 15 + [1.0] * 9 + [3.0] * 16 + [2.0] * 40)


def rate(step, total):
    warmup = min(1000, total // 10)
    if step <= warmup:
        return 0.001 * step / warmup
    return 0.00055 + 0.00045 * math.cos(math.pi * (step - warmup) / (total - warmup))


def conv(x, w, stride, dw):
    return (tf.nn.depthwise_conv2d if dw else tf.nn.conv2d)(x, w, [1, stride, 1, 1], "VALID")


def layout(name):
    depth = 40
    for k, out in zip(window.KERNELS, window.WIDTHS[name], strict=True):
        if isinstance(k, tuple):
            yield (k[0], 1, depth, out), k[1], False
        else:
            yield (k, 1, depth, 1), 1, True
            yield (1, 1, depth, out), 1, False
        depth = out


def bag_losses(scores, edges):
    weak = tf.reduce_max((scores[:15, 1:] + scores[:15, :-1]) * 0.5, axis=1)
    strong = tf.gather(scores[15:24], edges[15:24], batch_dims=1)
    positive = tf.nn.softplus(-tf.concat((weak, strong), axis=0))
    negative = tf.reduce_mean(tf.nn.softplus(scores[24:]), axis=1)
    return tf.concat([positive, negative], axis=0)


class Network:
    def __init__(self, name):
        rng = np.random.default_rng(SEED)
        self.name = name
        self.layers = list(layout(name))
        self.params = []
        self.stats = []
        self.ema = []
        for shape, _, dw in self.layers:
            n = shape[2] if dw else shape[3]
            fan = shape[0] * (1 if dw else shape[2])
            self.params.extend(
                [
                    tf.Variable(rng.normal(0, math.sqrt(2 / fan), shape), dtype=tf.float32),
                    tf.Variable(tf.ones(n)),
                    tf.Variable(tf.zeros(n)),
                ]
            )
            self.stats.extend(
                [
                    tf.Variable(tf.zeros(n), trainable=False),
                    tf.Variable(tf.ones(n), trainable=False),
                ]
            )
        self.params.extend(
            [
                tf.Variable(rng.normal(0, 1 / math.sqrt(n), (n, 1)), dtype=tf.float32),
                tf.Variable([-1.0]),
            ]
        )
        self.ema = [tf.Variable(p.read_value(), trainable=False) for p in self.params]
        self.opt = tf.keras.optimizers.Adam(learning_rate=0.001, beta_1=0.9, beta_2=0.999)
        self.opt.build(self.params)

    def state(self):
        return self.params + self.stats + self.ema + list(self.opt.variables)

    @tf.function(autograph=False, reduce_retracing=True)
    def step(self, features, edges, lr, mined):
        self.opt.learning_rate.assign(lr)
        with tf.GradientTape() as tape:
            x = (tf.cast(features, tf.float32) + 128) * SCALE
            for i, (_, stride, dw) in enumerate(self.layers):
                w, g, b = self.params[3 * i : 3 * i + 3]
                m, v = self.stats[2 * i : 2 * i + 2]
                z = conv(x, w, stride, dw)
                y, mu, var = tf.compat.v1.nn.fused_batch_norm(
                    z, g, b, epsilon=EPS, is_training=True
                )
                m.assign_add(0.01 * (mu - m))
                v.assign_add(0.01 * (var - v))
                x = tf.nn.relu6(y)
            logits = tf.squeeze(
                tf.matmul(tf.squeeze(x, axis=2), self.params[-2]) + self.params[-1], axis=2
            )
            bce = bag_losses(logits, edges)
            weights = tf.concat([WEIGHTS, tf.fill([16], mined + 2.0)], axis=0)
            loss = tf.reduce_sum(weights * bce) / tf.reduce_sum(weights)
        gradients, _ = tf.clip_by_global_norm(tape.gradient(loss, self.params), 5.0)
        self.opt.apply_gradients(zip(gradients, self.params, strict=True))
        for avg, p in zip(self.ema, self.params, strict=True):
            avg.assign_add(0.001 * (p - avg))
        return loss

    def fold(self, inputs):
        x = tf.constant(inputs)
        result = []
        for i, (_, stride, dw) in enumerate(self.layers):
            w, g, b = self.ema[3 * i : 3 * i + 3]
            z = tf.concat([conv(batch, w, stride, dw) for batch in tf.split(x, 16)], axis=0)
            mean, var = tf.nn.moments(z, [0, 1, 2])
            s = g * tf.math.rsqrt(var + EPS)
            bias = b - mean * s
            result.extend([(w * (tf.reshape(s, [1, 1, -1, 1]) if dw else s)).numpy(), bias.numpy()])
            x = tf.nn.relu6(z * s + bias)
        result.extend(p.numpy() for p in self.ema[-2:])
        return result


def frozen(name, arrays):
    def forward(x):
        for i, (_, stride, dw) in enumerate(layout(name)):
            w, b = arrays[2 * i : 2 * i + 2]
            x = tf.nn.relu6(tf.nn.bias_add(conv(x, tf.constant(w), stride, dw), tf.constant(b)))
        x = tf.reshape(x, [1, -1])
        return tf.math.sigmoid(
            tf.nn.bias_add(tf.matmul(x, tf.constant(arrays[-2])), tf.constant(arrays[-1]))
        )

    signature = [tf.TensorSpec([1, 193, 1, 40], tf.float32, name="features")]
    return tf.function(forward, input_signature=signature, autograph=False).get_concrete_function()


def convert(name, arrays, examples):
    converter = tf.lite.TFLiteConverter.from_concrete_functions([frozen(name, arrays)])
    converter.optimizations = [tf.lite.Optimize.DEFAULT]
    converter.representative_dataset = lambda: ([x[None]] for x in examples)
    converter.target_spec.supported_ops = [tf.lite.OpsSet.TFLITE_BUILTINS_INT8]
    converter.inference_input_type = tf.int8
    converter.inference_output_type = tf.int8
    data = converter.convert()
    details = window.inspect(data)
    if details["design"] != name or (name == "T" and len(data) > 150000):
        raise ValueError(details)
    print(details)
    return data
