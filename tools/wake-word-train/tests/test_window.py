# SPDX-License-Identifier: MIT OR Apache-2.0
import math
import random
import struct
import unittest

from tests import fixture
from tests.fixture import table, tables, vector
from wwt import harness, window
from wwt.common import Refused

FEATURE = 26 / 255
WEIGHT = 1 / 512
LAYER = 6 / 255


def tensor(shape, kind, scales, buffer=0, zero=0, axis=0):
    grid = {2: vector("f", scales), 3: vector("q", [zero] * len(scales))}
    grid[6] = ("i", axis)
    return {
        0: vector("i", shape),
        1: ("b", kind),
        2: ("I", buffer),
        4: table(grid),
    }


class Model:
    def __init__(self, name="T"):
        source = random.Random(3)
        self.codes = [(3, 3), (4, 3), (9, 4), (14, 2)]
        self.buffers = [{}]
        self.tensors = [tensor([1, 193, 1, 40], 9, [FEATURE], zero=-128)]
        self.operators = []
        scale = FEATURE
        for code, shape, stride, result in window.layers(window.WIDTHS[name]):
            count = 1 if code == 9 else result[3]
            size = math.prod(shape)
            weights = [source.randint(-127, 127) for _ in range(size)]
            self.buffers.append({0: vector("b", weights)})
            self.buffers.append({0: vector("b", [0] * 4 * count)})
            axis = 3 if code == 4 else 0
            at = len(self.tensors)
            data = len(self.buffers)
            parts = [WEIGHT * (1 + i / 100) for i in range(count)]
            product = [scale * part for part in parts]
            scale = LAYER
            self.tensors += [
                tensor(shape, 9, parts, data - 2, axis=axis),
                tensor([count], 2, product, data - 1),
                tensor(result, 9, [scale], zero=-128),
            ]
            options = {
                3: {0: 1, 1: stride, 2: stride, 3: 3, 4: 1, 5: 1},
                4: {0: 1, 1: 1, 2: 1, 3: 1, 4: 3, 5: 1, 6: 1},
                9: {0: 0},
            }[code]
            small = {3: (0, 3), 4: (0, 4), 9: (0,)}[code]
            self.operators.append(
                {
                    0: ("I", {3: 0, 4: 1, 9: 2}[code]),
                    1: vector("i", [at - 1, at, at + 1]),
                    2: vector("i", [at + 2]),
                    3: ("B", {3: 1, 4: 2, 9: 8}[code]),
                    4: table(
                        {
                            place: ("b" if place in small else "i", value)
                            for place, value in options.items()
                        }
                    ),
                }
            )
        end = len(self.tensors)
        self.tensors.append(tensor([1, 1], 9, [1 / 256], zero=-128))
        self.operators.append(
            {0: ("I", 3), 1: vector("i", [end - 1]), 2: vector("i", [end])}
        )
        self.inputs, self.outputs = [0], [end]
        self.graphs, self.schema = 1, 3

    def encode(self):
        graph = {
            0: tables(self.tensors),
            1: vector("i", self.inputs),
            2: vector("i", self.outputs),
            3: tables(self.operators),
        }
        codes = [
            {0: ("b", code), 2: ("i", version), 3: ("i", code)}
            for code, version in self.codes
        ]
        root = {
            0: ("I", self.schema),
            1: tables(codes),
            2: tables([graph] * self.graphs),
            4: tables(self.buffers),
        }
        out = bytearray(8)
        fixture._put(out, 4, b"TFL3")
        fixture._put(out, 0, struct.pack("<I", fixture._table(out, root)))
        return bytes(out)

    def grid(self, index):
        return self.tensors[index][4][1]

    def options(self, index):
        return self.operators[index][4][1]


def zero_over(model):
    model.grid(3)[3] = vector("q", [128])


def zero_under(model):
    model.grid(3)[3] = vector("q", [-129])


def zero_far(model):
    model.grid(3)[3] = vector("q", [2**32 - 128])


def zero_most(model):
    model.grid(3)[3] = vector("q", [127])


def bias_most(model):
    model.buffers[2][0][2][:4] = [-1, -1, -1, 127]


def bias_least(model):
    model.buffers[2][0][2][:4] = [0, 0, 0, -128]


def bias_large(model):
    model.buffers[2][0][2][:4] = [0, 0, 0, 64]


def _coarse(model, scale):
    model.grid(3)[2] = vector("f", [scale])
    parts = model.grid(4)[2][2]
    model.grid(5)[2] = vector("f", [scale * part for part in parts])


def scale_small(model):
    _coarse(model, 1e-8)


def scale_tiny(model):
    _coarse(model, 1e-15)


def scale_large(model):
    _coarse(model, 1e3)


def rows_kept(model):
    model.options(12)[2] = ("b", 1)


def version_far(model):
    model.codes[0] = (3, 999)


def bias_scale(model):
    model.grid(5)[2][2][9] *= 1.0001


def bias_axis(model):
    model.grid(5)[6] = ("i", 3)


def bias_axis_unused(model):
    model.grid(-3)[6] = ("i", 3)


def _share(model, layer, other, place):
    inputs = model.operators[layer][1][2]
    left = inputs[place]
    inputs[place] = model.operators[other][1][2][place]
    return left


def _drop(model, left):
    del model.tensors[left]
    for operator in model.operators:
        for key in (1, 2):
            places = operator[key][2]
            operator[key] = vector("i", [at - (at > left) for at in places])
    model.outputs = [at - (at > left) for at in model.outputs]


def bias_shared(model):
    _drop(model, _share(model, 3, 4, 2))


def bias_left(model):
    left = _share(model, 3, 4, 2)
    model.tensors[left][0] = vector("i", [63])


def bias_foreign(model):
    _drop(model, _share(model, 2, 4, 2))


def weights_foreign(model):
    _drop(model, _share(model, 4, 2, 1))


def nothing(_):
    pass


ACCEPTED = (
    nothing,
    zero_most,
    bias_large,
    scale_large,
    bias_shared,
    bias_axis_unused,
)
REFUSED = (
    (zero_over, "a zero point is out of range"),
    (zero_under, "a zero point is out of range"),
    (zero_far, "a zero point is out of range"),
    (bias_most, "a sum can overflow"),
    (bias_least, "a sum can overflow"),
    (scale_small, "a sum can overflow"),
    (scale_tiny, "a scale is out of range"),
    (rows_kept, "wrong options|is not supported"),
    (version_far, "another operator|has another version"),
    (bias_scale, "another scale than its layer"),
    (bias_axis, "wrong bias|along another axis"),
    (bias_left, "a tensor no layer uses|a constant has a wrong length"),
    (bias_foreign, "wrong bias|wrong size|another scale"),
    (weights_foreign, "wrong weights|another scale"),
)


class Loader(unittest.TestCase):
    def test_both_sides_agree(self):
        binary = fixture.binary()
        models = []
        for name in window.WIDTHS:
            for change in (*ACCEPTED, *(change for change, _ in REFUSED)):
                model = Model(name)
                change(model)
                models.append(model.encode())
        reasons = [None] * len(ACCEPTED) + [reason for _, reason in REFUSED]
        answers = harness.load(binary, models)
        for data, answer, reason in zip(models, answers, reasons * 2, strict=True):
            with self.subTest(reason=reason, answer=answer):
                if reason is None:
                    self.assertEqual(answer, "loaded")
                    window.inspect(data)
                else:
                    self.assertRegex(answer, reason)
                    with self.assertRaisesRegex(Refused, reason):
                        window.inspect(data)

    def test_what_is_packed_loads(self):
        binary = fixture.binary()
        source = random.Random(26)
        data = Model().encode()
        size = len(data)
        heads = [at for at in range(size) if at < 4000 or at > size - 6000]
        passed = []
        for _ in range(4000):
            damaged = bytearray(data)
            for _ in range(source.randint(1, 2)):
                damaged[source.choice(heads)] = source.randrange(256)
            try:
                window.inspect(bytes(damaged))
            except Refused:
                continue
            if damaged != data:
                passed.append(bytes(damaged))
        self.assertGreater(len(passed), 100)
        self.assertEqual(set(harness.load(binary, passed)), {"loaded"})


class Window(unittest.TestCase):
    def refused(self, reason, change, name="T"):
        model = Model(name)
        change(model)
        with self.assertRaisesRegex(Refused, reason):
            window.inspect(model.encode())

    def test_both_designs(self):
        for name, cost in (("T", 1447920), ("T-L", 4710032)):
            data = Model(name).encode()
            facts = {
                "design": name,
                "bytes": len(data),
                "rows": 193,
                "steps_per_result": 4,
                "milliseconds_per_result": 40,
                "macs_per_window": cost,
            }
            with self.subTest(name):
                self.assertEqual(window.inspect(data), facts)

    def test_another_input_or_output(self):
        def shape(model):
            model.tensors[0][0] = vector("i", [1, 193, 40, 1])

        def scale(model):
            model.grid(0)[2] = vector("f", [0.1])

        def zero(model):
            model.grid(0)[3] = vector("q", [-127])

        def result(model):
            model.grid(-1)[2] = vector("f", [1 / 255])

        def kind(model):
            model.tensors[-1][1] = ("b", 3)

        self.refused("the model input is", shape)
        self.refused("is quantized with", scale)
        self.refused("is quantized with", zero)
        self.refused("not one probability", result)
        self.refused("does not give INT8", kind)

    def test_another_operator_or_version(self):
        for at in range(4):
            for change in ((0, 1), (0, -1), (1, 0)):

                def other(model, at=at, change=change):
                    code, version = model.codes[at]
                    model.codes[at] = (code + change[0], version + change[1])

                with self.subTest(at=at, change=change):
                    self.refused("another operator|end with a logistic", other)

        def custom(model):
            model.schema = 4

        self.refused("another schema", custom)

    def test_another_graph(self):
        def twice(model):
            model.graphs = 2

        def missing(model):
            del model.operators[3]

        def spare(model):
            model.tensors.append(model.tensors[-1])

        def loop(model):
            model.operators[4][1] = vector("i", [0, *model.operators[4][1][2][1:]])

        def swapped(model):
            model.operators[2], model.operators[4] = (
                model.operators[4],
                model.operators[2],
            )

        def early(model):
            model.outputs = [3]

        def width(model):
            model.tensors[1][0] = vector("i", [33, 5, 1, 40])

        self.refused("2 graphs", twice)
        self.refused("another number of layers", missing)
        self.refused("a tensor no layer uses", spare)
        self.refused("not a chain", loop)
        self.refused("not a chain", swapped)
        self.refused("end with a logistic", early)
        self.refused("0 matching designs", width)

    def test_other_weights(self):
        def least(model):
            model.buffers[3][0][2][7] = -128

        def short(model):
            model.buffers[3][0][2].pop()

        def absent(model):
            model.buffers[3] = {}

        def outside(model):
            model.buffers[3][1] = ("Q", 64)

        def zero(model):
            model.grid(4)[3] = vector("q", [1] * 48)

        def axis(model):
            model.grid(7)[6] = ("i", 0)

        def whole(model):
            model.grid(4)[2] = vector("f", [WEIGHT])
            model.grid(4)[3] = vector("q", [0])

        def bad(model):
            model.grid(4)[2] = vector("f", [float("nan")] * 48)

        self.refused("a weight is -128", least)
        self.refused("wrong weights", short)
        self.refused("wrong weights", absent)
        self.refused("outside", outside)
        self.refused("wrong weights", zero)
        self.refused("wrong weights", axis)
        self.refused("wrong weights", whole)
        self.refused("wrong scale", bad)

    def test_numbers_that_cannot_be_computed(self):
        for change in ACCEPTED:
            model = Model()
            change(model)
            with self.subTest(change.__name__):
                window.inspect(model.encode())
        for change, reason in REFUSED:
            with self.subTest(change.__name__):
                self.refused(reason, change)

    def test_the_size_of_each_design(self):
        for name, most in (("T", 150_000), ("T-L", 262_144)):
            data = Model(name).encode()
            self.assertLess(len(data), most)
            window.inspect(data + bytes(most - len(data)))
            with (
                self.subTest(name),
                self.assertRaisesRegex(Refused, f"has {most + 1} bytes"),
            ):
                window.inspect(data + bytes(most + 1 - len(data)))

    def test_another_bias(self):
        def scale(model):
            values = model.grid(5)[2][2]
            values[9] *= 1.0001

        def short(model):
            model.buffers[4][0][2].pop()

        def zero(model):
            model.grid(5)[3] = vector("q", [1] * 48)

        def kind(model):
            model.tensors[5][1] = ("b", 4)

        self.refused("another scale than its layer", scale)
        self.refused("wrong bias", short)
        self.refused("wrong bias", zero)
        self.refused("wrong bias", kind)

    def test_other_options(self):
        cases = [
            (0, 0, ("b", 0)),
            (0, 1, ("i", 3)),
            (0, 2, ("i", 1)),
            (0, 3, ("b", 1)),
            (0, 4, ("i", 2)),
            (0, 5, ("i", 2)),
            (2, 0, ("b", 0)),
            (2, 2, ("i", 2)),
            (2, 3, ("i", 2)),
            (2, 4, ("b", 0)),
            (2, 5, ("i", 2)),
            (2, 6, ("i", 2)),
            (12, 0, ("b", 3)),
            (12, 1, ("b", 1)),
            (12, 2, ("b", 1)),
            (12, 3, ("b", 1)),
        ]
        for layer, place, value in cases:

            def other(model, layer=layer, place=place, value=value):
                model.options(layer)[place] = value

            with self.subTest(layer=layer, place=place):
                self.refused("wrong options", other)

        def kind(model):
            model.operators[0][3] = ("B", 2)

        def none(model):
            del model.operators[0][4]

        self.refused("options of another kind", kind)
        self.refused("no options", none)

    def test_a_cut_or_damaged_model(self):
        data = Model().encode()
        source = random.Random(5)
        for size in [*range(0, 4000, 7), *range(4000, len(data), 997)]:
            with self.assertRaises(Refused):
                window.inspect(data[:size])
        heads = [at for at in range(len(data)) if at < 4000 or at % 13 == 0]
        for _ in range(3000):
            damaged = bytearray(data)
            for _ in range(source.randint(1, 4)):
                damaged[source.choice(heads)] = source.randrange(256)
            try:
                window.inspect(bytes(damaged))
            except Refused:
                continue
