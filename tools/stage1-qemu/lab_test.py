import json
import os
import shutil
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import lab

DOCKER_FUNCTION = """
docker() {
	echo "$*" >> "$DOCKER_CALLS_LOG"
	if [ "$1" = info ]; then
		echo "${DOCKER_INFO_OUTPUT-[name=seccomp name=rootless]}"
		return "${DOCKER_INFO_STATUS-0}"
	fi
	return 1
}
"""
VERDICT_DOCKER = """
docker() {
	case ${1:-} in
	info) echo "[name=seccomp name=rootless]"; return 0 ;;
	version) echo 1.0; return 0 ;;
	image)
		[ "${3:-}" != --format ] || echo sha256:fake
		return 0 ;;
	run) shift ;;
	*) return 1 ;;
	esac
	fake_mount= fake_script= fake_target= fake_only= fake_harness_only=
	while [ $# -gt 0 ]; do
		case $1 in
		-v) case ${2:-} in *:/out) fake_mount=${2%:/out} ;; esac ;;
		--out) fake_target=${2:-} ;;
		--only) fake_only=${2:-} ;;
		--harness-only) fake_harness_only=1 ;;
		/harness/*.py) fake_script=${1#/harness/} ;;
		esac
		shift
	done
	case $fake_script in
	build_flash.py) : > "$fake_mount/${fake_target#/out/}" ;;
	check_log_test.py) echo "0 checker self-test failures" ;;
	lab_test.py) echo "0 harness test failures" ;;
	check_log.py)
		if [ -n "$fake_harness_only" ]; then
			echo "$VERDICT_RECHECK"
			return 0
		fi
		if [ -n "$fake_only" ]; then
			echo "PASS $fake_only (fake)"
			echo "1 of 1 selected scenarios passed, 9 not selected"
			echo "PARTIAL: only $fake_only was checked, this does not verify the matrix"
		else
			echo "10 of 10 scenarios passed"
		fi
		return "$VERDICT_STATUS" ;;
	esac
	return 0
}
"""
SYSTEM_PATH = "/usr/bin:/bin"
DOCKER_CALLS_BEFORE_IMAGE_CHECK = ["info --format {{.SecurityOptions}}", "image inspect none"]
ACCEPTED = "accepted"
REJECTED = "rejected"
SHOWN_FAILURES = 3
BAD_NUMBERS = ("0", "-1", "abc", "1.5", "007", "", "1 2", "9999999999", "1e3", "+5")
BAD_PATHS = ("a:b", "a,b", 'a"b', "a'b", "a b", "a;b", "a$b", "a\\b", "a\nb")
RECHECK_SUFFIX = " files match the hashes recorded when the inputs were verified"
RECHECK_LINE = "PASS harness: 7" + RECHECK_SUFFIX
ROOTLESS_CASES = (
    ("rootless among other options", "[name=seccomp name=rootless]", "0", True),
    ("rootless after an option with a profile", "[name=seccomp,profile=builtin name=rootless name=cgroupns]", "0", True),
    ("rootless as the only option", "[name=rootless]", "0", True),
    ("failing status with rootless output", "[name=seccomp name=rootless]", "1", False),
    ("rootless absent", "[name=seccomp name=cgroupns]", "0", False),
    ("no options", "[]", "0", False),
    ("empty output", "", "0", False),
    ("rootless as a prefix of another option", "[name=seccomp name=rootlessx]", "0", False),
    ("rootless as a suffix of another option", "[name=seccomp xname=rootless]", "0", False),
    ("rootless inside an option value", "[name=seccomp,profile=name=rootless]", "0", False),
    ("rootless without the list brackets", "name=rootless", "0", False),
)
RECHECK_CASES = (
    ("a count of one", "PASS harness: 1" + RECHECK_SUFFIX + "\n", True),
    ("a count of twelve", "PASS harness: 12" + RECHECK_SUFFIX + "\n", True),
    ("no final newline", RECHECK_LINE, True),
    ("a count of zero", "PASS harness: 0" + RECHECK_SUFFIX + "\n", False),
    ("a count with a leading zero", "PASS harness: 007" + RECHECK_SUFFIX + "\n", False),
    ("junk after the digits", "PASS harness: 7x" + RECHECK_SUFFIX + "\n", False),
    ("extra words after the count", "PASS harness: 7 junk" + RECHECK_SUFFIX + "\n", False),
    ("a negative count", "PASS harness: -7" + RECHECK_SUFFIX + "\n", False),
    ("a fractional count", "PASS harness: 7.5" + RECHECK_SUFFIX + "\n", False),
    ("no count", "PASS harness:" + RECHECK_SUFFIX + "\n", False),
    ("text after the line", RECHECK_LINE + " extra\n", False),
    ("text before the line", "x " + RECHECK_LINE + "\n", False),
    ("CRLF line ending", RECHECK_LINE + "\r\n", False),
    ("the line twice", (RECHECK_LINE + "\n") * 2, False),
    ("a blank line after", RECHECK_LINE + "\n\n", False),
    ("an empty file", "", False),
    ("a failure line", "FAIL harness: check_log.py changed\n", False),
)
VERDICT_MARKERS = {0: "RESULT: PASS", 1: "RESULT: FAIL", 3: "RESULT: PARTIAL"}
VERDICT_CASES = (
    ("full run with status 0", False, "0", RECHECK_LINE, 0),
    ("full run with unexpected status 3", False, "3", RECHECK_LINE, 1),
    ("full run with status 1", False, "1", RECHECK_LINE, 1),
    ("full run with a recheck count of zero", False, "0", "PASS harness: 0" + RECHECK_SUFFIX, 1),
    ("full run with junk in the recheck count", False, "0", "PASS harness: 7x" + RECHECK_SUFFIX, 1),
    ("partial run with status 3", True, "3", RECHECK_LINE, 3),
    ("partial run with unexpected status 0", True, "0", RECHECK_LINE, 1),
    ("partial run with status 1", True, "1", RECHECK_LINE, 1),
)


def render(header, rows):
    return header + "".join("\t".join(row) + "\n" for row in rows)


def field_group(index, new):
    if new == "":
        return "malformed field"
    return {0: "name changed", len(lab.FIELDS) - 1: "expectation changed"}.get(index, "selection changed")


def table_cases(lines):
    header, rows = lines[0], [line.rstrip("\n").split("\t") for line in lines[1:]]
    names = header.rstrip("\n").split("\t")
    first = rows[0]
    yield "unmodified table", "the intended table", "".join(lines), ACCEPTED
    yield "header and shape", "header only", header, REJECTED
    yield "header and shape", "empty file", "", REJECTED
    yield "header and shape", "header without a column", "\t".join(names[:-1]) + "\n" + "".join(lines[1:]), REJECTED
    yield "header and shape", "header columns swapped", "\t".join(names[::-1]) + "\n" + "".join(lines[1:]), REJECTED
    yield "header and shape", "CRLF line endings", "".join(lines).replace("\n", "\r\n"), REJECTED
    yield "header and shape", "trailing blank line", "".join(lines) + "\n", REJECTED
    yield "malformed field", "a row missing its last field", render(header, [first[:-1]] + rows[1:]), REJECTED
    yield "malformed field", "a row with an extra field", render(header, [first + ["x"]] + rows[1:]), REJECTED
    yield "malformed field", "a row with an empty field", render(header, [first[:3] + [""] + first[4:]] + rows[1:]), REJECTED
    yield "malformed field", "a row with a quoted flash", render(header, [[first[0], '"' + first[1] + '"'] + first[2:]] + rows[1:]), REJECTED
    for i, row in enumerate(rows):
        name = row[0]
        yield "row removed", name, render(header, rows[:i] + rows[i + 1:]), REJECTED
        yield "row duplicated", name, render(header, rows[:i + 1] + rows[i:]), REJECTED
        yield "row disabled", f"{name} commented out", "".join(lines[:i + 1] + ["#" + lines[i + 1]] + lines[i + 2:]), REJECTED
        yield "row disabled", f"{name} blanked", "".join(lines[:i + 1] + ["\n"] + lines[i + 2:]), REJECTED
        column = i % len(lab.FIELDS)
        changed = row[:column] + [row[column] + "x"] + row[column + 1:]
        yield field_group(column, row[column] + "x"), f"{name} {lab.FIELDS[column]} extended", render(header, rows[:i] + [changed] + rows[i + 1:]), REJECTED


def table_outcome(text, directory):
    path = os.path.join(directory, "scenarios.tsv")
    write(path, text)
    try:
        lab.load_scenarios(path)
    except ValueError:
        return REJECTED
    except Exception as error:
        return f"crashed with {type(error).__name__}"
    return ACCEPTED


def run(command, *args, cwd=None, env=None):
    result = subprocess.run(command + list(args), capture_output=True, text=True, stdin=subprocess.DEVNULL, timeout=120, cwd=cwd, env=env)
    return result.returncode, result.stdout, result.stderr


def run_script(root, script, *args):
    return run([sys.executable, "-I", os.path.join(root, script)], *args)


def read(path):
    with open(path, newline="") as handle:
        return handle.read()


def write(path, text):
    with open(path, "w", newline="") as handle:
        handle.write(text)


def copy_harness(destination):
    os.makedirs(destination)
    for name in os.listdir(HERE):
        if name.endswith(lab.HARNESS_SUFFIXES) and os.path.isfile(os.path.join(HERE, name)):
            shutil.copy2(os.path.join(HERE, name), os.path.join(destination, name))
    return destination


def make_scratch(root, table):
    harness = copy_harness(os.path.join(root, "harness"))
    write(os.path.join(harness, "scenarios.tsv"), table)
    for name in ("runs", "inputs", "flash", "dtb"):
        os.mkdir(os.path.join(root, name))
    for label in ("default", "observer"):
        write(os.path.join(root, "inputs", f"{label}.json"), json.dumps({"label": label}))
    provenance = {"lab_kernel": {"sha256": "0" * 64, "bytes": 0}, "harness": lab.harness_hashes(harness)}
    write(os.path.join(root, "inputs", "provenance.json"), json.dumps(provenance))
    write(os.path.join(root, "nonces.tsv"), "")
    return harness


def cli_cases(lines, root):
    header, rows = lines[0], [line.rstrip("\n").split("\t") for line in lines[1:]]
    full = "".join(lines)
    reduced = {
        "without the bitflip case": render(header, [row for row in rows if "bitflip" not in row[1]]),
        "without the writable MTD case": render(header, [row for row in rows if row[6] != "rw"]),
        "header only": header,
    }
    first = rows[0][0]
    count = len(rows)
    for index, (label, table) in enumerate([("the full matrix", full)] + list(reduced.items())):
        scratch = os.path.join(root, f"cli-{index}")
        os.mkdir(scratch)
        harness = make_scratch(scratch, table)

        def check_log(*extra):
            return run_script(harness, "check_log.py", "--scenarios", os.path.join(harness, "scenarios.tsv"),
                              "--runs", os.path.join(scratch, "runs"), "--inputs", os.path.join(scratch, "inputs"),
                              "--nonces", os.path.join(scratch, "nonces.tsv"), "--flash", os.path.join(scratch, "flash"),
                              "--dtb", os.path.join(scratch, "dtb"), "--not-before", "0", *extra)

        def verify():
            return run_script(harness, "verify_inputs.py", "--snapshot", "default=/nonexistent", "--kernel-image", "/nonexistent",
                              "--harness", harness, "--out", os.path.join(scratch, "out"))

        if table == full:
            code, out, err = check_log("--only", first)
            yield "--only on the full matrix", label, code == lab.EXIT_FAIL and f"0 of 1 selected scenarios passed, {count - 1} not selected" in out and lab.PIN_REFUSAL not in err
            code, out, err = check_log("--only", "no-such-scenario")
            yield "--only on the full matrix", "unknown name still reported", code == lab.EXIT_FAIL and "no scenario named" in err
            code, out, err = check_log()
            yield "no --only on the full matrix", label, code == lab.EXIT_FAIL and f"0 of {count} scenarios passed" in out
            code, out, err = check_log("--harness-only")
            yield "harness recheck", "unmodified copy", code == lab.EXIT_PASS and "PASS harness" in out
            code, out, err = verify()
            yield "inputs check, full matrix", label, code == lab.EXIT_FAIL and "PASS scenario table" in out and lab.PIN_REFUSAL not in err
            with open(os.path.join(harness, "check_log.py"), "a") as handle:
                handle.write("\n")
            for extra in (("--only", first), (), ("--harness-only",)):
                code, out, err = check_log(*extra)
                yield "harness recheck", f"edited copy with {' '.join(extra) or 'no extra option'}", code == lab.EXIT_FAIL and "FAIL harness: check_log.py changed" in out and "scenarios passed" not in out
        else:
            code, out, err = check_log("--only", first)
            yield "--only on a reduced matrix", label, code != lab.EXIT_PASS and lab.PIN_REFUSAL in err and "scenarios passed" not in out
            code, out, err = check_log()
            yield "no --only on a reduced matrix", label, code != lab.EXIT_PASS and lab.PIN_REFUSAL in err and "scenarios passed" not in out
            code, out, err = verify()
            yield "inputs check, reduced matrix", label, code == lab.EXIT_FAIL and lab.PIN_REFUSAL in err and "PASS" not in out
            try:
                lab.find_scenario(os.path.join(harness, "scenarios.tsv"), first)
            except ValueError as error:
                yield "single-scenario lookup on a reduced matrix", label, lab.PIN_REFUSAL in str(error)
            else:
                yield "single-scenario lookup on a reduced matrix", label, False
    scratch = os.path.join(root, "cli-0")
    harness = os.path.join(scratch, "harness")
    for label, content in (("not JSON", "{"), ("without the harness hashes", "{}")):
        write(os.path.join(scratch, "inputs", "provenance.json"), content)
        code, out, err = run_script(harness, "check_log.py", "--scenarios", os.path.join(harness, "scenarios.tsv"),
                                    "--runs", os.path.join(scratch, "runs"), "--inputs", os.path.join(scratch, "inputs"),
                                    "--nonces", os.path.join(scratch, "nonces.tsv"), "--flash", os.path.join(scratch, "flash"),
                                    "--dtb", os.path.join(scratch, "dtb"), "--not-before", "0")
        yield "unusable provenance", label, code == lab.EXIT_FAIL and err.startswith("FAIL") and "Traceback" not in err
    code, out, err = run_script(harness, "vm.py", "--scenarios", os.path.join(harness, "scenarios.tsv"), "--name", "no-such-scenario",
                                "--nonce", "0", "--timeout", "5", "--kernel", "k", "--initramfs", "i", "--flash", "f",
                                "--base-dts", "b", "--work", scratch, "--out", scratch)
    yield "vm.py", "unknown scenario name", code == 1 and "no scenario named" in err and "Traceback" not in err
    for timeout in ("0", "-3", "abc"):
        code, out, err = run_script(harness, "vm.py", "--scenarios", "s", "--name", first, "--nonce", "0", "--timeout", timeout,
                                    "--kernel", "k", "--initramfs", "i", "--flash", "f", "--base-dts", "b", "--work", scratch, "--out", scratch)
        yield "vm.py", f"timeout {timeout}", code == 2 and "Traceback" not in err


def shell_cases(root, first_scenario):
    harness = copy_harness(os.path.join(root, "shell-harness"))
    lib = os.path.join(harness, "lib.sh")
    real_lib = os.path.join(HERE, "lib.sh")
    real_text = read(real_lib)
    with open(lib, "a", newline="") as handle:
        handle.write(DOCKER_FUNCTION)
    calls = os.path.join(root, "docker-calls")
    write(calls, "")
    env = {"PATH": SYSTEM_PATH, "DOCKER_CALLS_LOG": calls}

    def docker_calls():
        with open(calls) as handle:
            return handle.read().splitlines()

    def shell(command, *args, extra_env=None):
        write(calls, "")
        return run(command, *args, env={**env, **(extra_env or {})})

    def lib_call(function, name, value):
        return shell(["sh", "-c", '. "$1"; "$2" "$3" "$4"', "sh", lib, function, name, value])

    independent = not os.path.islink(lib) and not os.path.samefile(lib, real_lib) and os.stat(lib).st_nlink == 1
    yield "docker function", "the harness lib.sh is an independent copy", independent
    yield "docker function", "the real lib.sh is unchanged", read(real_lib) == real_text and read(lib) == real_text + DOCKER_FUNCTION
    code, out, err = shell(["sh", "-c", '. "$1"; command -V docker', "sh", lib])
    yield "docker function", "docker resolves to the function, not an installed docker", code == 0 and "function" in out and not docker_calls()
    code, out, err = shell(["sh", "-c", '. "$1"; docker info --format "{{.SecurityOptions}}"', "sh", lib])
    yield "docker function", "info reports a rootless daemon", code == 0 and "name=rootless" in out and docker_calls() == DOCKER_CALLS_BEFORE_IMAGE_CHECK[:1]
    code, out, err = shell(["sh", "-euc", '. "$1"; status=0; docker image inspect none || status=$?; echo "status $status"', "sh", lib])
    yield "docker function", "image inspect fails without ending the shell", code == 0 and out.strip() == "status 1" and docker_calls() == DOCKER_CALLS_BEFORE_IMAGE_CHECK[1:]

    for label, output, status, accepted in ROOTLESS_CASES:
        code, out, err = shell(["sh", "-c", '. "$1"; require_rootless_docker', "sh", lib],
                               extra_env={"DOCKER_INFO_OUTPUT": output, "DOCKER_INFO_STATUS": status})
        refused = code == 1 and "rootless docker is required" in err
        yield "rootless check", label, (code == 0 if accepted else refused) and docker_calls() == DOCKER_CALLS_BEFORE_IMAGE_CHECK[:1]
    for index, (label, text, accepted) in enumerate(RECHECK_CASES):
        path = os.path.join(root, f"recheck-{index}.txt")
        write(path, text)
        code, out, err = shell(["sh", "-c", '. "$1"; harness_recheck_passed "$2"', "sh", lib, path])
        yield "harness recheck line", label, code == (0 if accepted else 1)

    for value in BAD_NUMBERS:
        code, out, err = lib_call("require_positive_int", "--timeout", value)
        yield "number check", f"{value!r} refused", code == 1 and ("must be a positive whole number" in err or "too large" in err)
    for value in ("1", "120", "750", "999999999"):
        code, out, err = lib_call("require_positive_int", "--timeout", value)
        yield "number check", f"{value!r} accepted", code == 0
    for value in ["/tmp/" + path for path in BAD_PATHS] + ["relative/path", ""]:
        code, out, err = lib_call("require_bind_safe", "--out", value)
        yield "bind path check", f"{value!r} refused", code == 1 and err.startswith("stage1-qemu:")
    code, out, err = lib_call("require_bind_safe", "--out", "/srv/lab/out_1")
    yield "bind path check", "an ordinary absolute path accepted", code == 0

    base = os.path.join(root, "shell-inputs")
    for name in ("snap-d", "snap-o"):
        os.makedirs(os.path.join(base, name))
    write(os.path.join(base, "Image"), "")

    def matrix(*overrides, snapshot_default="snap-d", kernel="Image", out="result", tail=(), runner=None, extra_env=None):
        arguments = {"--snapshot-default": os.path.join(base, snapshot_default), "--snapshot-observer": os.path.join(base, "snap-o"),
                     "--kernel-image": os.path.join(base, kernel), "--tools-image": "none", "--out": os.path.join(base, out)}
        arguments.update(dict(zip(overrides[::2], overrides[1::2])))
        flat = [item for pair in arguments.items() for item in pair] + list(tail)
        return shell(["sh", os.path.join(runner or harness, "run-matrix.sh")] + flat, extra_env=extra_env)

    code, out, err = matrix()
    yield "run-matrix.sh", "valid options get as far as the image check", code == 1 and "is not present locally" in err and docker_calls() == DOCKER_CALLS_BEFORE_IMAGE_CHECK
    for value in BAD_NUMBERS:
        for option in ("--timeout", "--max-mb"):
            code, out, err = matrix(option, value)
            yield "run-matrix.sh", f"{option} {value!r} refused", code == 1 and option in err and not docker_calls()
    for unsafe in BAD_PATHS:
        os.makedirs(os.path.join(base, unsafe))
        write(os.path.join(base, unsafe + "-file"), "")
        code, out, err = matrix(snapshot_default=unsafe)
        yield "run-matrix.sh", f"snapshot directory {unsafe!r} refused", code == 1 and "--snapshot-default" in err and not docker_calls()
        code, out, err = matrix(kernel=unsafe + "-file")
        yield "run-matrix.sh", f"kernel file {unsafe!r} refused", code == 1 and "--kernel-image" in err and not docker_calls()
        code, out, err = matrix(out=unsafe + "-out")
        yield "run-matrix.sh", f"output directory {unsafe!r} refused", code == 1 and "--out" in err and not docker_calls()
    code, out, err = matrix("--unknown", "x")
    yield "run-matrix.sh", "an unknown option shows the usage", code == 2 and "usage:" in err and "exit status" in err and not docker_calls()
    code, out, err = matrix("--only", "")
    yield "run-matrix.sh", "an empty --only refused", code == 1 and "missing option --only" in err and not docker_calls()
    code, out, err = matrix(tail=("--only",))
    yield "run-matrix.sh", "--only without a value shows the usage", code == 2 and "usage:" in err and not docker_calls()

    verdict = copy_harness(os.path.join(root, "verdict-harness"))
    with open(os.path.join(verdict, "lib.sh"), "a", newline="") as handle:
        handle.write(VERDICT_DOCKER)

    def verdict_matrix(index, only, status, recheck=RECHECK_LINE):
        return matrix("--max-mb", "1", out=f"verdict-{index}", tail=("--only", only) if only else (), runner=verdict,
                      extra_env={"VERDICT_STATUS": status, "VERDICT_RECHECK": recheck})

    for index, (label, partial, status, recheck, expected) in enumerate(VERDICT_CASES):
        code, out, err = verdict_matrix(index, first_scenario if partial else "", status, recheck)
        yield "verdict status", label, code == expected and VERDICT_MARKERS[expected] in out + err
    code, out, err = verdict_matrix(len(VERDICT_CASES), "no-such-scenario", "3")
    yield "verdict status", "an unknown --only name refused", code == 1 and "no scenario matches --only no-such-scenario" in err
    code, out, err = shell(["sh", os.path.join(harness, "build-kernel.sh"), "--tree", base, "--build-image", "none", "--out", os.path.join(base, "kernel"),
                            "--max-mb", "0"])
    yield "build-kernel.sh", "--max-mb 0 refused", code == 1 and "--max-mb" in err and not docker_calls()
    for unsafe in BAD_PATHS[:3]:
        code, out, err = shell(["sh", os.path.join(harness, "build-kernel.sh"), "--tree", os.path.join(base, unsafe), "--build-image", "none",
                                "--out", os.path.join(base, "kernel")])
        yield "build-kernel.sh", f"source tree {unsafe!r} refused", code == 1 and "--tree" in err and not docker_calls()


def main():
    with open(os.path.join(HERE, "scenarios.tsv"), newline="") as handle:
        lines = handle.read().splitlines(keepends=True)
    groups = {}

    def record(group, label, good):
        entry = groups.setdefault(group, [0, []])
        entry[0] += 1
        if not good:
            entry[1].append(label)

    with tempfile.TemporaryDirectory() as work:
        for group, label, text, expected in table_cases(lines):
            outcome = table_outcome(text, work)
            record(group, label if outcome == expected else f"{label} was {outcome}", outcome == expected)
    with tempfile.TemporaryDirectory() as root:
        for group, label, good in cli_cases(lines, root):
            record(group, label, good)
        for group, label, good in shell_cases(root, lines[1].split("\t")[0]):
            record(group, label, good)
    failures = 0
    for group, (total, bad) in groups.items():
        failures += len(bad)
        if bad:
            shown = "; ".join(bad[:SHOWN_FAILURES]) + (" ..." if len(bad) > SHOWN_FAILURES else "")
            print(f"FAIL {group}: {len(bad)} of {total} wrong: {shown}")
        else:
            print(f"PASS {group}: {total} of {total}")
    print(f"{failures} harness test failures")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
