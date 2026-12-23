# SPDX-License-Identifier: MIT OR Apache-2.0
import math
import struct

from .common import Refused, require

INT8 = 9
UINT8 = 3
CHANNELS = 40
STEPS_PER_SECOND = 100
MAX_SLOTS = 10
MODEL_LIMIT = 256 * 1024
FEATURE_SCALE = 26.0 / 255
CONV_2D, DEPTHWISE_CONV_2D, FULLY_CONNECTED = 3, 4, 9
OPERATORS = {
    2: "CONCATENATION",
    CONV_2D: "CONV_2D",
    DEPTHWISE_CONV_2D: "DEPTHWISE_CONV_2D",
    FULLY_CONNECTED: "FULLY_CONNECTED",
    14: "LOGISTIC",
    22: "RESHAPE",
    45: "STRIDED_SLICE",
    102: "SPLIT_V",
    114: "QUANTIZE",
    129: "CALL_ONCE",
    142: "VAR_HANDLE",
    143: "READ_VARIABLE",
    144: "ASSIGN_VARIABLE",
}
LISTED = 16
CODES, GRAPHS, TENSORS, OPERATIONS = 64, 4, 1024, 1024


class Table:
    def __init__(self, data, at):
        self.data = data
        self.at = at
        self.fields = at - self._read("<i", at)
        self.size = self._read("<H", self.fields)

    def _read(self, form, at):
        require(
            0 <= at <= len(self.data) - struct.calcsize(form), "the model is cut off"
        )
        return struct.unpack_from(form, self.data, at)[0]

    def _field(self, index):
        place = 4 + 2 * index
        if place + 2 > self.size:
            return None
        offset = self._read("<H", self.fields + place)
        return self.at + offset if offset else None

    def scalar(self, index, form, default=0):
        at = self._field(index)
        return default if at is None else self._read(form, at)

    def _vector(self, index, width, limit):
        at = self._field(index)
        if at is None:
            return 0, 0
        start = at + self._read("<I", at)
        count = self._read("<I", start)
        require(count <= limit, f"the model has a list of {count} parts")
        require(count * width <= len(self.data) - start - 4, "the model is cut off")
        return start + 4, count

    def numbers(self, index, form):
        width = struct.calcsize(form)
        start, count = self._vector(index, width, LISTED)
        return [self._read(form, start + i * width) for i in range(count)]

    def tables(self, index, limit):
        start, count = self._vector(index, 4, limit)
        return [
            Table(self.data, at + self._read("<I", at))
            for at in range(start, start + 4 * count, 4)
        ]


def _pick(values, index):
    require(0 <= index < len(values), "the model names a missing part")
    return values[index]


def _only(values, what):
    require(len(values) == 1, f"the model has {len(values)} {what}, not 1")
    return values[0]


def _quantization(tensor):
    tables = tensor.scalar(4, "<I", None)
    require(tables is not None, "a tensor of the model is not quantized")
    at = tensor._field(4)
    quantization = Table(tensor.data, at + tables)
    return (
        _only(quantization.numbers(2, "<f"), "scales"),
        _only(quantization.numbers(3, "<q"), "zero points"),
    )


def _operations(graph, codes, tensors):
    used = set()
    total = 0
    for operator in graph.tables(3, OPERATIONS):
        code = _pick(codes, operator.scalar(0, "<I"))
        require(code in OPERATORS, f"the model uses the operator {code}")
        used.add(OPERATORS[code])
        if code not in (CONV_2D, DEPTHWISE_CONV_2D, FULLY_CONNECTED):
            continue
        weights = _pick(tensors, _pick(operator.numbers(1, "<i"), 1))
        output = _pick(tensors, _pick(operator.numbers(2, "<i"), 0))
        count = math.prod(weights.numbers(0, "<i"))
        if code != FULLY_CONNECTED:
            shape = output.numbers(0, "<i")
            require(len(shape) == 4, "a convolution has no image as its output")
            count *= shape[1] * shape[2]
        require(count > 0, "the model has an empty weight")
        total += count
    return used, total


def inspect(data):
    require(0 < len(data) <= MODEL_LIMIT, f"the model has {len(data)} bytes")
    require(data[4:8] == b"TFL3", "the model is not a TensorFlow Lite file")
    try:
        root = Table(data, struct.unpack_from("<I", data)[0])
        codes = [
            max(code.scalar(0, "<b"), code.scalar(3, "<i"))
            for code in root.tables(1, CODES)
        ]
        graphs = root.tables(2, GRAPHS)
        require(graphs, "the model has no graph")
        main = graphs[0]
        tensors = main.tables(0, TENSORS)
        source = _pick(tensors, _only(main.numbers(1, "<i"), "inputs"))
        output = _pick(tensors, _only(main.numbers(2, "<i"), "outputs"))
        used, operations = set(), 0
        for index, graph in enumerate(graphs):
            found, count = _operations(graph, codes, graph.tables(0, TENSORS))
            used |= found
            if index == 0:
                operations = count
        shape = source.numbers(0, "<i")
        input_type, output_type = source.scalar(1, "<b"), output.scalar(1, "<b")
        input_scale, input_zero = _quantization(source)
        output_scale, output_zero = _quantization(output)
        output_size = math.prod(output.numbers(0, "<i"))
    except (struct.error, RecursionError, OverflowError):
        raise Refused("the model is damaged") from None
    require(input_type == INT8, "the model input is not INT8")
    require(
        len(shape) == 3
        and shape[0] == 1
        and 1 <= shape[1] <= MAX_SLOTS
        and shape[2] == CHANNELS,
        f"the model input is {shape}, not [1, 1 to {MAX_SLOTS}, {CHANNELS}]",
    )
    require(
        math.isclose(input_scale, FEATURE_SCALE, rel_tol=1e-3) and input_zero == -128,
        f"the model input is quantized with {input_scale} and {input_zero}, "
        f"not {FEATURE_SCALE:.6f} and -128",
    )
    require(output_type == UINT8 and output_size == 1, "the output is not one UINT8")
    require(
        output_scale == 1 / 256 and output_zero == 0,
        f"the output is quantized with {output_scale} and {output_zero}, "
        "not 1/256 and 0",
    )
    return {
        "bytes": len(data),
        "steps_per_inference": shape[1],
        "macs_per_inference": operations,
        "macs_per_second": operations * STEPS_PER_SECOND // shape[1],
        "operators": sorted(used),
    }
