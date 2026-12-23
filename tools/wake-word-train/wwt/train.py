# SPDX-License-Identifier: MIT OR Apache-2.0
import importlib.abc
import importlib.util
import os
import shutil
import sys
import types
from contextlib import redirect_stdout
from pathlib import Path

import numpy as np

from . import contract
from . import manifest as manifests
from .audio import generator
from .bank import Bank
from .common import (
    Refused,
    dump_json,
    load_json,
    pinned_packages,
    require,
    sha256,
    write_atomic,
)
from .fetch import read_trainer, say
from .recipe import NEGATIVES

PACKAGE = "microwakeword"
SCALE = 0.0390625
CHANNELS = 40
SAMPLES = 500


class Pinned(importlib.abc.MetaPathFinder, importlib.abc.Loader):
    def __init__(self, trainer, work):
        self.sources = {
            file["name"]: read_trainer(trainer, work, file["name"])
            for file in trainer["files"]
        }

    def place(self, name):
        path = name.replace(".", "/")
        if f"{path}.py" in self.sources:
            return f"{path}.py", False
        return f"{path}/__init__.py", True

    def find_spec(self, name, path=None, target=None):
        if name.split(".")[0] != PACKAGE:
            return None
        source, package = self.place(name)
        folder = f"{name.replace('.', '/')}/"
        if source not in self.sources and not any(
            known.startswith(folder) for known in self.sources
        ):
            raise Refused(f"the trainer asks for {name}, which is not pinned")
        return importlib.util.spec_from_loader(name, self, is_package=package)

    def exec_module(self, module):
        source, _ = self.place(module.__name__)
        code = compile(self.sources.get(source, b""), f"<pinned {source}>", "exec")
        exec(code, module.__dict__)


def load_trainer_code(trainer, work):
    require(
        not any(name.split(".")[0] == PACKAGE for name in sys.modules),
        "another copy of the trainer is loaded",
    )
    finder = Pinned(trainer, work)
    sys.meta_path.insert(0, finder)
    names = ("mixednet", "utils", "layers.modes")
    loaded = [importlib.import_module(f"{PACKAGE}.{name}") for name in names]
    return types.SimpleNamespace(
        mixednet=loaded[0], utils=loaded[1], modes=loaded[2].Modes, layers=loaded[2]
    )


def pin():
    number = min(os.sched_getaffinity(0))
    os.sched_setaffinity(0, {number})
    return processor(number)


def processor(number, cpuinfo="/proc/cpuinfo", devices="/sys/devices/system/cpu"):
    facts = {"model": "unknown", "caches": {}}
    for block in Path(cpuinfo).read_text().split("\n\n"):
        lines = [line.partition(":") for line in block.splitlines()]
        entry = {name.strip(): value.strip() for name, _, value in lines}
        if entry.get("processor") == str(number):
            facts["model"] = entry.get("model name", "unknown")
    for cache in sorted(Path(devices, f"cpu{number}", "cache").glob("index*")):
        try:
            level, kind, size = (
                (cache / name).read_text().strip() for name in ("level", "type", "size")
            )
        except OSError:
            continue
        facts["caches"][f"L{level} {kind}"] = size
    return facts


def load_tensorflow(seed):
    require("tensorflow" not in sys.modules, "TensorFlow is already loaded")
    os.environ["TF_ENABLE_ONEDNN_OPTS"] = "0"
    os.environ["TF_CPP_MIN_LOG_LEVEL"] = "2"
    os.environ["CUDA_VISIBLE_DEVICES"] = ""
    import tensorflow

    tensorflow.config.threading.set_intra_op_parallelism_threads(1)
    tensorflow.config.threading.set_inter_op_parallelism_threads(1)
    tensorflow.config.experimental.enable_op_determinism()
    tensorflow.config.optimizer.set_experimental_options(
        {"disable_meta_optimizer": True}
    )
    tensorflow.keras.utils.set_random_seed(seed)
    return tensorflow


def flags_of(architecture):
    def listed(values):
        return ",".join(str(value) for value in values)

    return types.SimpleNamespace(
        pointwise_filters=listed(architecture["pointwise_filters"]),
        residual_connection=listed(architecture["residual_connection"]),
        repeat_in_block=listed(architecture["repeat_in_block"]),
        mixconv_kernel_sizes=listed(architecture["mixconv_kernel_sizes"]),
        max_pool=0,
        first_conv_filters=architecture["first_conv_filters"],
        first_conv_kernel_size=architecture["first_conv_kernel_size"],
        spatial_attention=0,
        pooled=0,
        stride=architecture["stride"],
    )


class Windows:
    def __init__(self, directory, kind, rows, jitter):
        with Bank(directory, f"features-{kind}") as bank:
            require(bank.width == CHANNELS * 2, f"{kind} does not hold features")
            self.sha256 = bank.sha256
            starts = np.array(bank.starts[:-1], dtype=np.int64)
            lengths = np.array([item["length"] for item in bank.items], dtype=np.int64)
            self.ends = None
            if all("end" in item for item in bank.items):
                self.ends = np.array([item["end"] for item in bank.items], np.int64)
        self.kind = kind
        self.rows = rows
        self.jitter = jitter
        long = lengths >= rows
        if self.ends is not None:
            long &= self.ends >= rows
            self.ends = self.ends[long]
        self.starts, self.lengths = starts[long], lengths[long]
        require(len(self.starts), f"no window of {kind} is long enough")
        self.data = np.memmap(directory / f"features-{kind}.bin", "<u2", "r").reshape(
            -1, CHANNELS
        )
        self.share = (self.lengths - rows + 1).cumsum()

    def take(self, rng, count):
        if self.ends is None:
            at = rng.integers(self.share[-1], size=count)
            item = np.searchsorted(self.share, at, side="right")
            before = np.where(item > 0, self.share[item - 1], 0)
            first = self.starts[item] + at - before
        else:
            item = rng.integers(len(self.starts), size=count)
            end = self.ends[item] + rng.integers(self.jitter + 1, size=count)
            end = np.minimum(end, self.lengths[item])
            first = self.starts[item] + end - self.rows
        return np.stack([self.data[at : at + self.rows] for at in first])


class Sampler:
    def __init__(self, directory, plan, rows):
        names = [name for name, share in plan["mix"].items() if share > 0]
        self.names = sorted(names)
        share = np.array([plan["mix"][name] for name in self.names], dtype=float)
        self.share = share / share.sum()
        jitter = plan["end_jitter_frames"]
        self.windows = {
            name: Windows(directory, name, rows, jitter) for name in self.names
        }
        self.weight = plan["negative_weight"]

    def batch(self, rng, size):
        counts = np.floor(self.share * size).astype(int)
        order = np.argsort(counts - self.share * size, kind="stable")
        counts[order[: size - counts.sum()]] += 1
        parts, labels = [], []
        for name, count in zip(self.names, counts, strict=True):
            if count:
                parts.append(self.windows[name].take(rng, int(count)))
                labels += [float(name not in NEGATIVES)] * int(count)
        labels = np.array(labels, dtype=np.float32)
        weights = np.where(labels > 0, 1.0, self.weight).astype(np.float32)
        samples = np.concatenate(parts).astype(np.float32) * SCALE
        return samples, labels, weights / weights.mean()


def fit(tensorflow, model, sampler, plan, seed):
    optimizer = tensorflow.keras.optimizers.Adam()
    optimizer.build(model.trainable_variables)
    average = [variable.numpy().astype(np.float64) for variable in model.variables]
    kept = plan["average"]

    @tensorflow.function(reduce_retracing=True)
    def step(samples, labels, weights):
        with tensorflow.GradientTape() as tape:
            guess = tensorflow.reshape(model(samples, training=True), [-1])
            guess = tensorflow.clip_by_value(guess, 1e-6, 1 - 1e-6)
            loss = -tensorflow.reduce_mean(
                weights
                * (
                    labels * tensorflow.math.log(guess)
                    + (1 - labels) * tensorflow.math.log(1 - guess)
                )
            )
        slopes = tape.gradient(loss, model.trainable_variables)
        optimizer.apply_gradients(zip(slopes, model.trainable_variables, strict=True))
        return loss

    log, losses, count = [], [], 0
    rng = generator(seed, "training")
    for phase in plan["phases"]:
        optimizer.learning_rate.assign(phase["rate"])
        for _ in range(phase["steps"]):
            samples, labels, weights = sampler.batch(rng, plan["batch"])
            losses.append(float(step(samples, labels, weights)))
            count += 1
            decay = min(kept, count / (count + 10))
            for mean, variable in zip(average, model.variables, strict=True):
                mean += (variable.numpy() - mean) * (1 - decay)
            if count % plan["check_every"] == 0:
                loss = float(np.mean(losses))
                require(np.isfinite(loss), "the training diverged")
                say(f"step {count}: loss {loss:.4f}")
                log.append([count, round(loss, 6)])
                losses = []
    for mean, variable in zip(average, model.variables, strict=True):
        variable.assign(mean.astype(variable.dtype))
    return log


class Representative:
    def __init__(self, sampler, seed, stride):
        self.sampler = sampler
        self.seed = seed
        self.stride = stride

    def get_data(self, mode, batch_size, features_length):
        require(mode == "training", "the export asks for another data set")
        rng = generator(self.seed, "representative")
        samples, labels, weights = self.sampler.batch(rng, batch_size)
        rows = features_length - features_length % self.stride
        return [sample[-rows:].copy() for sample in samples], labels, weights


def export(code, model, config, sampler, seed, folder):
    code.utils.convert_model_saved(
        model, config, "streaming", code.modes.STREAM_INTERNAL_STATE_INFERENCE
    )
    code.utils.convert_saved_model_to_tflite(
        config,
        Representative(sampler, seed, config["stride"]),
        str(folder / "streaming"),
        str(folder / "quantized"),
        "model.tflite",
        quantize=True,
    )
    return (folder / "quantized" / "model.tflite").read_bytes()


def run(manifest, trainer, recipe, work):
    seed, plan = recipe["seed"], recipe["training"]
    prepared = load_json(work / "prepared" / "prepared.json", 16 * 1024 * 1024)
    require(
        prepared["manifest"] == manifests.digest(manifest),
        "the manifest changed after the preparation",
    )
    requirements = pinned_packages("train.txt")
    host = pin()
    tensorflow = load_tensorflow(seed)
    code = load_trainer_code(trainer, work)
    architecture = recipe["architecture"]
    flags = flags_of(architecture)
    stride = architecture["stride"]
    final = 1 + int((16 * architecture["clip_ms"] - 480) / (stride * 160))
    rows = final + code.mixednet.spectrogram_slices_dropped(flags)
    output = work / "model"
    folder = output / "export"
    if folder.is_dir() and not folder.is_symlink():
        shutil.rmtree(folder)
    folder.mkdir(parents=True)
    config = {
        "train_dir": str(folder),
        "stride": stride,
        "spectrogram_length": rows,
    }
    shape = code.layers.get_input_data_shape(config, code.modes.TRAINING)
    config["training_input_shape"] = shape
    sampler = Sampler(work / "prepared", plan, rows)
    for name, windows in sampler.windows.items():
        require(
            prepared["banks"].get(f"features-{name}", {}).get("sha256")
            == windows.sha256,
            f"features-{name} is not the one of the prepared data",
        )
        say(f"{name}: {len(windows.starts)} items")
    model = code.mixednet.model(flags, shape, plan["batch"])
    log = fit(tensorflow, model, sampler, plan, seed)
    with redirect_stdout(sys.stderr):
        data = export(code, model, config, sampler, seed, folder)
    facts = contract.inspect(data)
    digest = sha256(data)
    training = {
        "schema": 1,
        "model_sha256": digest,
        "manifest": manifests.digest(manifest),
        "recipe": manifests.digest(recipe),
        "trainer": manifests.digest(trainer),
        "prepared": prepared["digest"],
        "requirements": requirements,
        "processor": host,
        "rows": rows,
        "contract": facts,
        "loss": log,
    }
    write_atomic(output / "model.tflite", data)
    write_atomic(output / "training.json", dump_json(training))
    return digest
