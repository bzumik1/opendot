# SPDX-License-Identifier: MIT OR Apache-2.0
import importlib.util
import os
import random
import struct
import unittest

from wwt import harness
from wwt.common import Refused

RATE = 16000


def needs(*names):
    demanded = os.environ.get("WWT_REQUIRE", "").split()
    for name in names:
        if name == "harness":
            present = "WWT_HARNESS" in os.environ or name in demanded
        elif name == "trainer":
            present = "WWT_TRAINER" in os.environ
        else:
            present = importlib.util.find_spec(name) is not None
        if not present:
            if name in demanded or "all" in demanded:
                raise Refused(f"{name} is required and missing")
            raise unittest.SkipTest(f"{name} is missing")


def binary():
    needs("harness")
    return harness.build()


def trainer():
    needs("trainer")
    return os.environ["WWT_TRAINER"]


def _put(out, at, value):
    out[at : at + len(value)] = value


def vector(form, values):
    return ("vector", form, values)


def tables(values):
    return ("tables", values)


def table(value):
    return ("table", value)


def _table(out, fields):
    count = max(fields, default=-1) + 1
    out.extend(b"\0" * (-len(out) % 4))
    head = len(out)
    size = 4 + 2 * count
    out.extend(b"\0" * (size + (-size % 4)))
    at = len(out)
    body, places, children = 4, {}, []
    for index, value in fields.items():
        places[index] = body
        children.append((at + body, value))
        body += 8
    out.extend(b"\0" * body)
    _put(out, head, struct.pack("<HH", size, body))
    for index, place in places.items():
        _put(out, head + 4 + 2 * index, struct.pack("<H", place))
    _put(out, at, struct.pack("<i", at - head))
    for place, value in children:
        _value(out, place, value)
    return at


def _value(out, place, value):
    kind = value[0]
    if kind == "table":
        _put(out, place, struct.pack("<I", _table(out, value[1]) - place))
    elif kind == "vector":
        out.extend(b"\0" * (-len(out) % 4))
        _put(out, place, struct.pack("<I", len(out) - place))
        out.extend(struct.pack("<I", len(value[2])))
        out.extend(struct.pack(f"<{len(value[2])}{value[1]}", *value[2]))
    elif kind == "tables":
        out.extend(b"\0" * (-len(out) % 4))
        start = len(out)
        _put(out, place, struct.pack("<I", start - place))
        out.extend(struct.pack("<I", len(value[1])))
        out.extend(b"\0" * 4 * len(value[1]))
        for index, entry in enumerate(value[1]):
            at = start + 4 + 4 * index
            _put(out, at, struct.pack("<I", _table(out, entry) - at))
    else:
        _put(out, place, struct.pack(f"<{kind}", value[1]))


def _tensor(shape, kind, scale, zero, buffer=0):
    quantization = {2: vector("f", [scale]), 3: vector("q", [zero])}
    return {
        0: vector("i", shape),
        1: ("b", kind),
        2: ("I", buffer),
        4: table(quantization),
    }


def _operator(code, inputs, outputs, options=None):
    fields = {0: ("I", code), 1: vector("i", inputs), 2: vector("i", outputs)}
    if options is not None:
        fields[4] = table(options)
    return fields


def loudness_model(
    threshold=6.0,
    steepness=4.0,
    slots=3,
    channels=40,
    input_scale=26 / 255,
    output_scale=1 / 256,
    output_kind=3,
    codes=(22, 9, 14, 114),
):
    size = slots * channels
    weight = steepness / size
    bias = round(-threshold * steepness / (input_scale * weight))
    buffers = [
        {},
        {0: vector("b", [1] * size)},
        {0: vector("B", list(struct.pack("<i", bias)))},
    ]
    graph = {
        0: tables(
            [
                _tensor([1, slots, channels], 9, input_scale, -128),
                _tensor([1, size], 9, input_scale, -128),
                _tensor([1, size], 9, weight, 0, 1),
                _tensor([1], 2, input_scale * weight, 0, 2),
                _tensor([1, 1], 9, 0.1, 0),
                _tensor([1, 1], 9, 1 / 256, -128),
                _tensor([1, 1], output_kind, output_scale, 0),
            ]
        ),
        1: vector("i", [0]),
        2: vector("i", [6]),
        3: tables(
            [
                _operator(0, [0], [1]),
                _operator(1, [1, 2, 3], [4], {0: ("b", 0)}),
                _operator(2, [4], [5]),
                _operator(3, [5], [6]),
            ]
        ),
    }
    root = {
        0: ("I", 3),
        1: tables([{0: ("b", min(code, 127)), 3: ("i", code)} for code in codes]),
        2: tables([graph]),
        4: tables(buffers),
    }
    out = bytearray(8)
    _put(out, 4, b"TFL3")
    _put(out, 0, struct.pack("<I", _table(out, root)))
    return bytes(out)


def noise(seconds, level, seed=1):
    source = random.Random(seed)
    count = round(seconds * RATE)
    values = [round(source.uniform(-level, level)) for _ in range(count)]
    return struct.pack(f"<{count}h", *values)


def silence(seconds):
    return bytes(2 * round(seconds * RATE))
