# SPDX-License-Identifier: MIT OR Apache-2.0
import math
import struct

from .common import Refused, require
from .contract import (
    CHANNELS,
    CONV_2D,
    DEPTHWISE_CONV_2D,
    FEATURE_SCALE,
    FULLY_CONNECTED,
    INT8,
    MODEL_LIMIT,
    STEPS_PER_SECOND,
    Table,
    _only,
    _pick,
)

INT32 = 2
LOGISTIC = 14
VERSIONS = {CONV_2D: 3, DEPTHWISE_CONV_2D: 3, FULLY_CONNECTED: 4, LOGISTIC: 2}
OPTIONS = {CONV_2D: 1, DEPTHWISE_CONV_2D: 2, FULLY_CONNECTED: 8}
VALID, NONE, RELU6 = 1, 0, 3
ROWS = 193
KERNELS = ((5, 2), (3, 2), 5, 7, 9, 11, 19)
WIDTHS = {
    "T": (32, 48, 64, 64, 80, 80, 96),
    "T-L": (64, 96, 128, 144, 160, 192, 192),
}
PARTS, LIST = 64, 512
TOP = 2**31 - 1
BYTES = {"T": 150_000, "T-L": MODEL_LIMIT}


def layers(widths):
    plan = []
    rows, depth = ROWS, CHANNELS
    for kernel, width in zip(KERNELS, widths, strict=True):
        if isinstance(kernel, tuple):
            size, stride = kernel
            rows = (rows - size) // stride + 1
            plan.append((CONV_2D, [width, size, 1, depth], stride, [1, rows, 1, width]))
        else:
            rows -= kernel - 1
            plan.append(
                (DEPTHWISE_CONV_2D, [1, kernel, 1, depth], 1, [1, rows, 1, depth])
            )
            plan.append((CONV_2D, [width, 1, 1, depth], 1, [1, rows, 1, width]))
        depth = width
    plan.append((FULLY_CONNECTED, [1, depth], 1, [1, 1]))
    return plan


def _all(table, index, form):
    start, count = table._vector(index, struct.calcsize(form), LIST)
    return list(struct.unpack_from(f"<{count}{form}", table.data, start))


class Tensor:
    def __init__(self, table, buffers):
        self.shape = table.numbers(0, "<i")
        self.kind = table.scalar(1, "<b")
        require(not table.scalar(5, "<b"), "the model has a variable")
        buffer = _pick(buffers, table.scalar(2, "<I"))
        require(
            not buffer.scalar(1, "<Q") and not buffer.scalar(2, "<Q"),
            "the model keeps its data outside",
        )
        start, count = buffer._vector(0, 1, MODEL_LIMIT)
        self.data = table.data[start : start + count]
        at = table.scalar(4, "<I", None)
        require(at is not None, "a tensor of the model is not quantized")
        grid = Table(table.data, table._field(4) + at)
        self.scales = _all(grid, 2, "f")
        self.zeros = _all(grid, 3, "q")
        self.axis = grid.scalar(6, "<i")
        require(
            self.scales
            and len(self.scales) == len(self.zeros)
            and all(math.isfinite(scale) and scale > 0 for scale in self.scales),
            "a tensor of the model has a wrong scale",
        )

    def grid(self):
        require(self.kind == INT8 and not self.data, "a layer does not give INT8")
        zero = _only(self.zeros, "zero points")
        require(-128 <= zero <= 127, "a zero point is out of range")
        return _only(self.scales, "scales"), zero


def _shift(value):
    part, shift = math.frexp(value)
    if math.floor(part * 2**31 + 0.5) == 2**31:
        shift += 1
    require(shift <= 30, "a scale is out of range")
    return max(shift, 0)


def _sums(source, weights, bias, output, depthwise):
    scale, zero = source.grid()
    out = output.grid()[0]
    starts = struct.unpack(f"<{len(bias.data) // 4}i", bias.data)
    count = len(starts)
    rows = len(weights.data) // count
    values = struct.unpack(f"{len(weights.data)}b", weights.data)
    for channel, start in enumerate(starts):
        if depthwise:
            own = values[channel::count]
        else:
            own = values[channel * rows : (channel + 1) * rows]
        reach = abs(start) + sum(map(abs, own)) * (128 + abs(zero))
        shift = _shift(scale * weights.scales[channel] / out)
        require(reach <= TOP >> shift, "a sum can overflow")


def _weights(code, source, weights, bias, shape):
    count = 1 if code == FULLY_CONNECTED else bias.shape[0]
    axis = 3 if code == DEPTHWISE_CONV_2D else 0
    require(
        weights.kind == INT8
        and weights.shape == shape
        and len(weights.data) == math.prod(shape)
        and len(weights.scales) == count
        and (count == 1 or weights.axis == axis)
        and not any(weights.zeros),
        "a layer has wrong weights",
    )
    require(128 not in weights.data, "a weight is -128")
    require(
        bias.kind == INT32
        and len(bias.data) == 4 * bias.shape[0]
        and len(bias.scales) == count
        and (count == 1 or bias.axis == 0)
        and not any(bias.zeros),
        "a layer has a wrong bias",
    )
    scale = source.grid()[0]
    require(
        all(
            math.isclose(have, scale * part, rel_tol=1e-6)
            for have, part in zip(bias.scales, weights.scales, strict=True)
        ),
        "a bias has another scale than its layer",
    )


def _options(code, operator, stride):
    require(
        operator.scalar(3, "<B") == OPTIONS[code], "a layer has options of another kind"
    )
    at = operator.scalar(4, "<I", None)
    require(at is not None, "a layer has no options")
    options = Table(operator.data, operator._field(4) + at)
    if code == FULLY_CONNECTED:
        found = [options.scalar(index, "<b") for index in range(4)]
        require(found == [NONE, 0, 0, 0], "the last layer has wrong options")
        return
    late = int(code == DEPTHWISE_CONV_2D)
    found = [
        options.scalar(0, "<b"),
        options.scalar(2, "<i"),
        options.scalar(3 + late, "<b"),
        options.scalar(5 + late, "<i", 1),
        options.scalar(4 + late, "<i", 1),
    ]
    require(
        found == [VALID, stride, RELU6, 1, 1]
        and options.scalar(1, "<i") in (1, stride)
        and (not late or options.scalar(3, "<i") == 1),
        "a convolution has wrong options",
    )


def _walk(data):
    root = Table(data, struct.unpack_from("<I", data)[0])
    require(root.scalar(0, "<I") == 3, "the model has another schema")
    codes = []
    for code in root.tables(1, PARTS):
        require(not code._vector(1, 1, PARTS)[1], "the model has a custom operator")
        number = max(code.scalar(0, "<b"), code.scalar(3, "<i"))
        codes.append((number, code.scalar(2, "<i", 1)))
    graph = _only(root.tables(2, PARTS), "graphs")
    buffers = root.tables(4, PARTS)
    tensors = [Tensor(table, buffers) for table in graph.tables(0, PARTS)]
    at = _only(graph.numbers(1, "<i"), "inputs")
    end = _only(graph.numbers(2, "<i"), "outputs")
    source = _pick(tensors, at)
    require(
        source.shape == [1, ROWS, 1, CHANNELS],
        f"the model input is {source.shape}, not {[1, ROWS, 1, CHANNELS]}",
    )
    scale, zero = source.grid()
    require(
        math.isclose(scale, FEATURE_SCALE, rel_tol=1e-6) and zero == -128,
        f"the model input is quantized with {scale} and {zero}, "
        f"not {FEATURE_SCALE:.6f} and -128",
    )
    operators = graph.tables(3, PARTS)
    first = _pick(operators, 0).numbers(1, "<i")
    width = _pick(tensors, _pick(first, 1)).shape[:1]
    names = [name for name, widths in WIDTHS.items() if [widths[0]] == width]
    name = _only(names, "matching designs")
    plan = layers(WIDTHS[name])
    require(len(operators) == len(plan) + 1, "the model has another number of layers")
    seen = {at}
    used = {end}
    cost = 0
    hop = 1
    *steps, last = operators
    for operator, (code, shape, stride, result) in zip(steps, plan, strict=True):
        require(
            _pick(codes, operator.scalar(0, "<I")) == (code, VERSIONS[code]),
            "a layer uses another operator",
        )
        inputs = operator.numbers(1, "<i")
        require(len(inputs) == 3 and inputs[0] == at, "the layers are not a chain")
        used.update(inputs)
        source, weights, bias = (_pick(tensors, index) for index in inputs)
        at = _only(operator.numbers(2, "<i"), "results of a layer")
        output = _pick(tensors, at)
        require(at not in seen, "the layers are not a chain")
        seen.add(at)
        require(output.shape == result, "a layer has another output")
        channels = 1 if code == FULLY_CONNECTED else result[3]
        require(bias.shape == [channels], "a layer has a wrong bias")
        _weights(code, source, weights, bias, shape)
        _options(code, operator, stride)
        _sums(source, weights, bias, output, code == DEPTHWISE_CONV_2D)
        hop *= stride
        rows = 1 if code == FULLY_CONNECTED else result[1]
        cost += math.prod(shape) * rows
    require(
        _pick(codes, last.scalar(0, "<I")) == (LOGISTIC, VERSIONS[LOGISTIC])
        and last.numbers(1, "<i") == [at]
        and last.numbers(2, "<i") == [end]
        and end not in seen,
        "the model does not end with a logistic",
    )
    used.add(at)
    require(used == set(range(len(tensors))), "the model has a tensor no layer uses")
    output = _pick(tensors, end)
    require(
        output.shape == [1, 1] and output.grid() == (1 / 256, -128),
        "the output is not one probability",
    )
    return name, hop, cost


def inspect(data):
    require(0 < len(data) <= MODEL_LIMIT, f"the model has {len(data)} bytes")
    require(data[4:8] == b"TFL3", "the model is not a TensorFlow Lite file")
    try:
        name, hop, cost = _walk(data)
    except (struct.error, RecursionError, OverflowError):
        raise Refused("the model is damaged") from None
    require(
        len(data) <= BYTES[name],
        f"a model of the design {name} has {len(data)} bytes, "
        f"not at most {BYTES[name]}",
    )
    return {
        "design": name,
        "bytes": len(data),
        "rows": ROWS,
        "steps_per_result": hop,
        "milliseconds_per_result": hop * 1000 // STEPS_PER_SECOND,
        "macs_per_window": cost,
    }
