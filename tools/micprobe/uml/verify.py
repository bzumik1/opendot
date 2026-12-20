import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
MODELS = ("cpld45575", "cpld45165")
COMMON = {"isolation", "kernel-log-and-lock-checking"}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def reference():
    lines = (HERE / "evidence.txt").read_text().splitlines()
    names = [line.split(": ", 1)[0][3:] for line in lines if line.startswith("ok ")]
    tests = set(names)
    per_model = {name.split("[")[0] for name in tests - COMMON}
    paired = {f"{name}[{model}]" for model in MODELS for name in per_model}
    require(len(names) == len(tests) == 110 and tests == paired | COMMON,
            "expected 54 distinct checks per CPLD and two common checks")
    return tests


def mutations(tests):
    folder = HERE / "mutants"
    expected = {}
    for line in (folder / "expected").read_text().splitlines():
        name, *cases = line.split()
        failures = {f"{case}[{model}]" for model in MODELS for case in cases}
        require(name not in expected and failures and failures <= tests,
                f"{name}: duplicate driver or missing check")
        expected[name] = failures
    require(set(expected) == {path.stem for path in folder.glob("*.patch")},
            "modified drivers and expected failures disagree")
    return expected


def verify(lines, tests, required):
    seen = set()
    failed = set()
    for line in lines[:-2]:
        outcome, _, message = line.partition(" ")
        name, separator, _ = message.partition(": ")
        require(outcome in ("ok", "FAIL") and separator and name in tests and name not in seen,
                f"unexpected or repeated check: {line}")
        seen.add(name)
        if outcome == "FAIL":
            failed.add(name)
    require(seen == tests, f"missing checks: {sorted(tests - seen)}")
    require(lines[-2:] == [f"result: {len(seen)} checks, {len(failed)} failed", "reboot: Power down"],
            "inconsistent result or incomplete shutdown")
    require(not failed & COMMON, "isolation or kernel health failed")
    if required:
        require(required <= failed, f"missed failures: {sorted(required - failed)}")
    else:
        require(not failed, f"driver failures: {sorted(failed)}")


def main(logs):
    tests = reference()
    expected = mutations(tests)
    for name, required in {"driver": set(), **expected}.items():
        try:
            verify((logs / f"{name}.txt").read_text().splitlines(), tests, required)
        except (OSError, ValueError) as error:
            raise SystemExit(f"{name}: {error}") from error
    print(f"Verified {len(tests)} checks per boot and {len(expected)} modified drivers on both CPLDs")


if __name__ == "__main__":
    main(Path(sys.argv[1]))
