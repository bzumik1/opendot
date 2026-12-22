# SPDX-License-Identifier: MIT OR Apache-2.0
import random
import struct
import time
import unittest

from tests import fixture
from wwt import contract
from wwt.common import Refused


def shared(graphs, operators, listed, inputs="shape"):
    data = bytearray(struct.pack("<I4s", 0, b"TFL3"))
    places, links = {}, [(0, "root")]

    def link(name):
        links.append((len(data), name))
        data.extend(bytes(4))

    def table(name, *fields):
        head = 4 + 2 * len(fields)
        used = [4 + 4 * at if field else 0 for at, field in enumerate(fields)]
        start = len(data)
        data.extend(struct.pack(f"<{2 + len(fields)}H", head, 4, *used))
        data.extend(bytes(-len(data) % 4))
        places[name] = len(data)
        data.extend(struct.pack("<i", len(data) - start))
        for field in fields:
            link(field or name)

    def vector(name, target, count):
        places[name] = len(data)
        data.extend(struct.pack("<I", count))
        for _ in range(count):
            link(target)

    def numbers(name, *values):
        places[name] = len(data)
        data.extend(struct.pack(f"<I{len(values)}i", len(values), *values))

    table("root", None, "codes", "graphs")
    vector("codes", "code", 1)
    vector("graphs", "graph", graphs)
    table("graph", "tensors", inputs, inputs, "operators")
    vector("tensors", "tensor", 2)
    vector("operators", "operator", operators)
    table("operator", None, "ones", "ones")
    table("tensor", "shape")
    table("code", None, None, None, "nine")
    data.extend(bytes(4))
    numbers("shape", *[1] * listed)
    numbers("ones", 1, 1)
    numbers("one", 1)
    numbers("nine")
    for at, name in links:
        if name in places and places[name] > at:
            struct.pack_into("<I", data, at, places[name] - at)
    struct.pack_into("<i", data, places["code"] + 16, contract.FULLY_CONNECTED)
    return bytes(data)


class Contract(unittest.TestCase):
    def refused(self, reason, **changes):
        with self.assertRaisesRegex(Refused, reason):
            contract.inspect(fixture.loudness_model(**changes))

    def test_facts(self):
        self.assertEqual(
            contract.inspect(fixture.loudness_model()),
            {
                "bytes": len(fixture.loudness_model()),
                "steps_per_inference": 3,
                "macs_per_inference": 120,
                "macs_per_second": 4000,
                "operators": ["FULLY_CONNECTED", "LOGISTIC", "QUANTIZE", "RESHAPE"],
            },
        )

    def test_an_input_of_another_shape(self):
        self.refused("the model input is", channels=39)
        self.refused("the model input is", slots=11)

    def test_an_input_of_another_scale(self):
        self.refused("quantized with", input_scale=0.2)

    def test_an_output_of_another_type(self):
        self.refused("not one UINT8", output_kind=9)
        self.refused("not 1/256", output_scale=1 / 255)

    def test_an_operator_the_runner_does_not_have(self):
        self.refused("uses the operator 25", codes=(22, 9, 25, 114))

    def test_files_that_are_not_models(self):
        for data in (b"", b"x" * 100, b"\0" * (contract.MODEL_LIMIT + 1)):
            with self.subTest(len(data)), self.assertRaises(Refused):
                contract.inspect(data)

    def test_a_model_with_long_lists(self):
        for sizes in ((5, 1, 4), (1, 1025, 4), (1, 1, 17)):
            refused = self.assertRaisesRegex(Refused, f"a list of {max(sizes)} parts")
            with self.subTest(sizes), refused:
                contract.inspect(shared(*sizes, inputs="one"))
        began = time.monotonic()
        with self.assertRaisesRegex(Refused, "the model has 16 inputs, not 1"):
            contract.inspect(shared(4, 1024, 16))
        with self.assertRaisesRegex(Refused, "not quantized"):
            contract.inspect(shared(4, 1024, 16, inputs="one"))
        self.assertLess(time.monotonic() - began, 10)

    def test_a_cut_model(self):
        model = fixture.loudness_model()
        for size in range(len(model)):
            try:
                contract.inspect(model[:size])
            except Refused:
                continue

    def test_a_damaged_model(self):
        model = fixture.loudness_model()
        source = random.Random(5)
        for _ in range(5000):
            damaged = bytearray(model)
            for _ in range(source.randint(1, 4)):
                damaged[source.randrange(len(damaged))] = source.randrange(256)
            try:
                contract.inspect(bytes(damaged))
            except Refused:
                continue
