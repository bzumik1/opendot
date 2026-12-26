# SPDX-License-Identifier: MIT OR Apache-2.0
import argparse
import os
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.dont_write_bytecode = True

from wwt import bundle, fetch, harness, manifest, recipe, verify
from wwt.common import Refused, dump_json, require


def load(arguments):
    corpora = manifest.load_manifest(arguments.corpora)
    trainer = manifest.load_trainer()
    return corpora, trainer, recipe.load_recipe(arguments.recipe, corpora)


def command_check(arguments):
    corpora, trainer, plan = load(arguments)
    size = sum(
        file["size"] for corpus in corpora["corpora"] for file in corpus["files"]
    )
    print(
        f"{len(corpora['corpora'])} corpora ({size / 1e9:.1f} GB), "
        f"{len(corpora['rejected'])} rejected sources, "
        f"{len(trainer['files'])} trainer files, "
        f"recipe for {plan['model']['phrase']!r}: all allowed"
    )


def command_fetch(arguments):
    corpora, trainer, _ = load(arguments)
    count = fetch.fetch_all(corpora, trainer, arguments.work, arguments.only)
    print(f"{count} files fetched, every file has its pinned SHA-256")


def command_prepare(arguments):
    from wwt import prepare

    corpora, _, plan = load(arguments)
    digest = prepare.run(corpora, plan, arguments.work, harness.build(), arguments.jobs)
    print(f"prepared data {digest}")


def command_train(arguments):
    corpora, trainer, plan = load(arguments)
    from wwt import train

    digest = train.run(corpora, trainer, plan, arguments.work)
    print(f"model {digest}")


def command_verify(arguments):
    _, _, plan = load(arguments)
    model = arguments.model or arguments.work / "model" / "model.tflite"
    output = arguments.report or arguments.work / "model" / "report.json"
    if arguments.model or arguments.cutoff is not None:
        require(arguments.report, "another model or a given cutoff needs --report")
    report = verify.run(
        plan,
        model,
        arguments.work / "prepared",
        harness.build(),
        arguments.jobs,
        arguments.cutoff,
    )
    verify.write_report(output, report)
    print(dump_json({name: report[name] for name in ("cutoff", "checks", "timing")}))
    require(report["passed"], "the model did not pass")


def command_bundle(arguments):
    corpora, trainer, plan = load(arguments)
    digest = bundle.make(arguments.work, arguments.output, corpora, trainer, plan)
    print(f"{arguments.output}: model {digest}")


def command_pack(arguments):
    digest = bundle.pack(arguments.source, arguments.output, manifest.load_trainer())
    print(f"{arguments.output}: model {digest}")


def command_install(arguments):
    model = bundle.install(
        arguments.bundle, arguments.directory, manifest.load_trainer()
    )
    print(f"{arguments.directory}: {model['name']} {model['sha256']}")


def parser():
    top = argparse.ArgumentParser(prog="run.py", allow_abbrev=False)
    commands = top.add_subparsers(dest="command", required=True)

    def command(name, action, work=True):
        sub = commands.add_parser(name, allow_abbrev=False)
        sub.set_defaults(action=action)
        if name not in ("install", "pack"):
            sub.add_argument("--corpora", type=Path, default=manifest.CORPORA)
            sub.add_argument("--recipe", type=Path, default=recipe.RECIPE)
        if work:
            sub.add_argument("--work", type=Path, required=True)
        return sub

    command("check", command_check, work=False)
    command("fetch", command_fetch).add_argument("only", nargs="*")
    command("prepare", command_prepare).add_argument("--jobs", type=int, default=4)
    command("train", command_train)
    sub = command("verify", command_verify)
    sub.add_argument("--jobs", type=int, default=4)
    sub.add_argument("--model", type=Path)
    sub.add_argument("--cutoff", type=int)
    sub.add_argument("--report", type=Path)
    command("bundle", command_bundle).add_argument("output", type=Path)
    sub = command("pack", command_pack, work=False)
    sub.add_argument("source", type=Path)
    sub.add_argument("output", type=Path)
    sub = command("install", command_install, work=False)
    sub.add_argument("bundle", type=Path)
    sub.add_argument("directory", type=Path)
    return top


def main():
    arguments = parser().parse_args()
    try:
        require(getattr(arguments, "jobs", 1) in range(1, 65), "--jobs is out of range")
        if hasattr(arguments, "work"):
            arguments.work = arguments.work.resolve()
            arguments.work.mkdir(parents=True, exist_ok=True)
        arguments.action(arguments)
    except Refused as error:
        print(f"wake-word-train: {error}", file=sys.stderr)
        return 1
    except BrokenPipeError:
        os._exit(1)
    return 0


if __name__ == "__main__":
    sys.exit(main())
