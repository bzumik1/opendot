import json
import os
import shutil
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import lab
import verify_inputs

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
			echo "1 of 1 selected scenarios passed, @REST@ not selected"
			echo "PARTIAL: only $fake_only was checked, this does not verify the matrix"
		else
			echo "@TOTAL@ of @TOTAL@ scenarios passed"
		fi
		return "$VERDICT_STATUS" ;;
	esac
	return 0
}
"""
with open(os.path.join(HERE, "scenarios.tsv")) as _handle:
    SCENARIO_COUNT = len(_handle.read().splitlines()) - 1
VERDICT_DOCKER = VERDICT_DOCKER.replace("@TOTAL@", str(SCENARIO_COUNT)).replace("@REST@", str(SCENARIO_COUNT - 1))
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
    kernels = {variant: {"sha256": "0" * 64, "bytes": 0} for variant in lab.KERNEL_VARIANTS}
    provenance = {"lab_kernels": kernels, "harness": lab.harness_hashes(harness)}
    write(os.path.join(root, "inputs", "provenance.json"), json.dumps(provenance))
    write(os.path.join(root, "nonces.tsv"), "")
    return harness


def cli_cases(lines, root):
    header, rows = lines[0], [line.rstrip("\n").split("\t") for line in lines[1:]]
    full = "".join(lines)
    column = {name: lab.FIELDS.index(name) for name in lab.FIELDS}
    reduced = {
        "without the bitflip case": render(header, [row for row in rows if "bitflip" not in row[column["flash"]]]),
        "without the unguarded kernel case": render(header, [row for row in rows if row[column["kernel"]] != "unguarded"]),
        "without the read-only ubi0 case": render(header, [row for row in rows if row[column["ubi"]] != "ro"]),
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
                              "--kernel-image-unguarded", "/nonexistent", "--harness", harness, "--out", os.path.join(scratch, "out"))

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
    write(os.path.join(base, "Image-unguarded"), "")

    def matrix(*overrides, snapshot_default="snap-d", kernel="Image", kernel_unguarded="Image-unguarded", out="result", tail=(),
               runner=None, extra_env=None, drop=()):
        arguments = {"--snapshot-default": os.path.join(base, snapshot_default), "--snapshot-observer": os.path.join(base, "snap-o"),
                     "--kernel-image": os.path.join(base, kernel), "--kernel-image-unguarded": os.path.join(base, kernel_unguarded),
                     "--tools-image": "none", "--out": os.path.join(base, out)}
        arguments.update(dict(zip(overrides[::2], overrides[1::2])))
        for option in drop:
            del arguments[option]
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
        code, out, err = matrix(kernel_unguarded=unsafe + "-file")
        yield "run-matrix.sh", f"unguarded kernel file {unsafe!r} refused", code == 1 and "--kernel-image-unguarded" in err and not docker_calls()
        code, out, err = matrix(out=unsafe + "-out")
        yield "run-matrix.sh", f"output directory {unsafe!r} refused", code == 1 and "--out" in err and not docker_calls()
    code, out, err = matrix(drop=("--kernel-image-unguarded",))
    yield "run-matrix.sh", "a missing --kernel-image-unguarded refused", code == 1 and "missing option --kernel-image-unguarded" in err and not docker_calls()
    code, out, err = matrix(drop=("--kernel-image",))
    yield "run-matrix.sh", "a missing --kernel-image refused", code == 1 and "missing option --kernel-image" in err and not docker_calls()
    code, out, err = matrix(kernel_unguarded="Image")
    yield "run-matrix.sh", "one file for both kernels refused", code == 1 and "name the same file" in err and not docker_calls()
    code, out, err = matrix(kernel_unguarded="no-such-file")
    yield "run-matrix.sh", "a missing unguarded kernel file refused", code == 1 and "not a file" in err and not docker_calls()
    yield "run-matrix.sh", "EXPECTED_SCENARIOS in lib.sh is the number of table rows", f"EXPECTED_SCENARIOS={SCENARIO_COUNT}\n" in real_text
    for value in ("", "2", "yes"):
        code, out, err = matrix("--guard-userdata", value)
        yield "run-matrix.sh", f"--guard-userdata {value!r} refused", code == 1 and "--guard-userdata must be 0 or 1" in err and not docker_calls()
    code, out, err = matrix("--guard-userdata", "1")
    yield "run-matrix.sh", "--guard-userdata 1 gets as far as the image check", code == 1 and "is not present locally" in err and docker_calls() == DOCKER_CALLS_BEFORE_IMAGE_CHECK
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
    build = ["sh", os.path.join(harness, "build-kernel.sh"), "--build-image", "none", "--out", os.path.join(base, "kernel")]
    code, out, err = shell(build + ["--tree", base, "--no-guard", "--max-mb", "0"])
    yield "build-kernel.sh", "--max-mb 0 refused", code == 1 and "--max-mb" in err and not docker_calls()
    for unsafe in BAD_PATHS[:3]:
        code, out, err = shell(build + ["--tree", os.path.join(base, unsafe), "--no-guard"])
        yield "build-kernel.sh", f"source tree {unsafe!r} refused", code == 1 and "--tree" in err and not docker_calls()
    code, out, err = shell(build + ["--tree", base])
    yield "build-kernel.sh", "neither --guard-patch nor --no-guard refused", code == 1 and "--guard-patch FILE or --no-guard" in err and not docker_calls()
    code, out, err = shell(build + ["--tree", base, "--no-guard", "--guard-patch", os.path.join(base, "Image")])
    yield "build-kernel.sh", "both --guard-patch and --no-guard refused", code == 1 and "exclude each other" in err and not docker_calls()
    code, out, err = shell(build + ["--tree", base, "--no-guard", "--guard-userdata"])
    yield "build-kernel.sh", "--guard-userdata with --no-guard refused", code == 1 and "--guard-userdata needs --guard-patch" in err and not docker_calls()
    code, out, err = shell(build + ["--tree", base, "--guard-patch"])
    yield "build-kernel.sh", "--guard-patch without a value shows the usage", code == 2 and "usage:" in err and not docker_calls()
    code, out, err = shell(build + ["--tree", base, "--guard-patch", os.path.join(base, "no-such.patch")])
    yield "build-kernel.sh", "a missing patch file refused", code == 1 and "not a file" in err and not docker_calls()
    for unsafe in BAD_PATHS[:3]:
        write(os.path.join(base, unsafe + ".patch"), "")
        code, out, err = shell(build + ["--tree", base, "--guard-patch", os.path.join(base, unsafe + ".patch")])
        yield "build-kernel.sh", f"patch file {unsafe!r} refused", code == 1 and "--guard-patch" in err and not docker_calls()
    code, out, err = shell(build + ["--tree", base, "--unknown"])
    yield "build-kernel.sh", "an unknown option shows the usage", code == 2 and "usage:" in err and not docker_calls()


BASE_DTS = "/ {\n\tchosen {\n\t\tbootargs = \"x\";\n\t};\n\tflash@0 {\n\t\treg = <0 1>;\n\t};\n};\n"
ARM64_HEAD = b"\0" * 56 + b"ARMd"
BANNER = b"Linux version 6.12.120-stage1lab (lab@lab) "


def fake_kernel(guard, banner=BANNER, magic=ARM64_HEAD):
    return magic + b"\0" * 4 + banner + (lab.GUARD_MARK if guard else b"") + b"\0"


def kernel_cases(root):
    import mkdtb

    def kernels(guarded, unguarded):
        paths = []
        for name, data in (("guarded", guarded), ("unguarded", unguarded)):
            path = os.path.join(root, f"kernel-{len(os.listdir(root))}-{name}")
            with open(path, "wb") as handle:
                handle.write(data)
            paths.append(path)
        try:
            verify_inputs.check_lab_kernels(*paths)
        except verify_inputs.Refused as error:
            return str(error)
        return None

    yield "kernel check", "a guarded and an unguarded kernel accepted", kernels(fake_kernel(True), fake_kernel(False)) is None
    yield "kernel check", "two identical kernels refused", "same file content" in (kernels(fake_kernel(False), fake_kernel(False)) or "")
    yield "kernel check", "two identical guarded kernels refused", "same file content" in (kernels(fake_kernel(True), fake_kernel(True)) or "")
    yield "kernel check", "a guarded kernel without the guard string refused", "does not contain" in (kernels(fake_kernel(False) + b"x", fake_kernel(False)) or "")
    yield "kernel check", "the kernels swapped refused", kernels(fake_kernel(False), fake_kernel(True)) is not None
    yield "kernel check", "an unguarded kernel with the guard string refused", "contains" in (kernels(fake_kernel(True), fake_kernel(True) + b"x") or "")
    yield "kernel check", "a wrong banner refused", kernels(fake_kernel(True, banner=b"Linux version 6.12.120 "), fake_kernel(False)) is not None
    yield "kernel check", "a wrong banner of the unguarded kernel refused", kernels(fake_kernel(True), fake_kernel(False, banner=b"Linux version 6.12.120 ")) is not None
    yield "kernel check", "no arm64 magic refused", kernels(fake_kernel(True), fake_kernel(False, magic=b"\0" * 60)) is not None

    def chosen(slot, trial, reason, rw=True):
        return mkdtb.patch(BASE_DTS, slot, trial, reason, rw)

    text = chosen("a", "0", "normal")
    yield "device tree", "slot, trial and reason emitted", 'opendot,slot = "a";' in text and "opendot,trial = <0x00>;" in text and 'opendot,boot-reason = "normal";' in text
    yield "device tree", "reason none emits no property", "boot-reason" not in chosen("a", "0", "none")
    yield "device tree", "slot none emits no slot or trial", "opendot,slot" not in chosen("none", "0", "none") and "opendot,trial" not in chosen("none", "1", "none")
    yield "device tree", "reason without a slot is kept", 'opendot,boot-reason = "trial"' in chosen("none", "0", "trial")
    yield "device tree", "ubi0 read-only only without rw", "read-only;" in chosen("a", "0", "normal", False).split("ubi0")[1] and "read-only;" not in text.split("ubi0")[1]
    for slot, trial, reason, policy in (
        ("a", "0", "normal", "cache boot_b system_b"), ("b", "0", "normal", "cache boot_a system_a"),
        ("a", "0", "trial-failed", "cache boot_b system_b"), ("b", "0", "trial-load-failed", "cache boot_a system_a"),
        ("a", "1", "trial", "cache"), ("a", "1", "normal", "cache"), ("a", "0", "trial", "cache"), ("a", "0", "fallback", "cache"),
        ("b", "0", "none", "cache"), ("none", "0", "normal", "none"), ("none", "1", "none", "none"),
    ):
        scenario = lab.Scenario(*("x", "flashA", "default", slot, trial, reason, "_a", "rw", "guarded", "-", "boot"))
        yield "guard policy", f"slot {slot} trial {trial} reason {reason} gives '{policy}'", lab.kernel_policy(scenario) == policy
        wide = policy + " userdata" if "system_" in policy else policy
        yield "guard policy", f"slot {slot} trial {trial} reason {reason} gives '{wide}' with writable userdata", lab.kernel_policy(lab.with_userdata(scenario)) == wide
    table = os.path.join(HERE, "scenarios.tsv")
    for plain, wide in zip(lab.load_scenarios(table), lab.load_scenarios(table, True), strict=True):
        guard = plain.guard + " userdata" if "system_" in plain.guard else plain.guard
        yield "guard policy", f"{plain.name} expects '{guard}' with writable userdata", wide == plain._replace(guard=guard, committed_suffix=" userdata")


def snapshot_cases(root):
    sums = {name: "0" * 64 for name in verify_inputs.SUMMED}

    def render_sums(table):
        return "".join(f"{digest}  {name}\n" for name, digest in table.items())

    def refused(text):
        try:
            verify_inputs.parse_sums(text)
        except verify_inputs.Refused:
            return True
        return False

    yield "snapshot sums", "the RAM device tree is one of five summed files", len(sums) == 5 and "mt8519-amazon-cannoli-ram.dtb" in sums
    yield "snapshot sums", "five files accepted", not refused(render_sums(sums))
    for name in sums:
        yield "snapshot sums", f"{name} missing refused", refused(render_sums({key: value for key, value in sums.items() if key != name}))
    yield "snapshot sums", "an extra file refused", refused(render_sums({**sums, "extra": "0" * 64}))
    yield "snapshot sums", "the old four-file list refused", refused(render_sums({key: value for key, value in sums.items() if "ram" not in key}))
    yield "snapshot sums", "a repeated file refused", refused(render_sums(sums) + render_sums({"mt8519-amazon-cannoli-ram.dtb": "1" * 64}))

    def snapshot(mutate):
        directory = os.path.join(root, f"snapshot-{len(os.listdir(root))}")
        images = os.path.join(directory, verify_inputs.IMAGES)
        os.makedirs(images)
        files = {name: name.encode() for name in verify_inputs.SUMMED}
        mutate(files)
        for name, data in files.items():
            with open(os.path.join(images, name), "wb") as handle:
                handle.write(data)
        with open(os.path.join(images, "SHA256SUMS"), "w") as handle:
            handle.write("".join(f"{verify_inputs.sha256(name.encode())}  {name}\n" for name in verify_inputs.SUMMED))
        try:
            verify_inputs.check_snapshot("default", directory)
        except verify_inputs.Refused as error:
            return str(error)
        except OSError:
            return "oserror"
        return ""

    def corrupt(files):
        files["mt8519-amazon-cannoli-ram.dtb"] = b"changed"

    def drop(files):
        del files["mt8519-amazon-cannoli-ram.dtb"]

    yield "snapshot sums", "a RAM device tree that differs from SHA256SUMS refused", "mt8519-amazon-cannoli-ram.dtb does not match SHA256SUMS" in snapshot(corrupt)
    yield "snapshot sums", "a missing RAM device tree file refused", snapshot(drop) == "oserror"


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
        os.mkdir(os.path.join(root, "snapshots"))
        for group, label, good in snapshot_cases(os.path.join(root, "snapshots")):
            record(group, label, good)
        os.mkdir(os.path.join(root, "kernels"))
        for group, label, good in kernel_cases(os.path.join(root, "kernels")):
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
