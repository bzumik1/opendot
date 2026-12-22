#!/bin/sh
set -eu

root=$(dirname "$(dirname "$(realpath "$0")")")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
trap 'exit 1' HUP INT TERM

cat >"$work/check.py" <<'PYTHON'
import re
import sys
from pathlib import Path
from urllib.parse import unquote

GUIDES = ("getting-started", "architecture", "troubleshooting", "hardware-variants", "opendot-ctl")
SOURCES = "tools/opendot-ctl/src"
SNIPPET = "docs/opendot-ctl.md"
OTHER_BRANCH = {"docs/non-usb-update-plan.md"}
LINK = re.compile(r"\[[^\]]*\]\(<?([^)\s>]+)>?\)")
SPAN = re.compile(r"`[^`]*`")
KINDS = {"flowchart", "sequenceDiagram", "stateDiagram-v2"}
OPENERS = r"\[\[|\[\(|\(\[|\(\(|\{\{|\[|\(|\{"
NODE = re.compile(rf"\b([A-Za-z]\w*)({OPENERS})(?![\"\[({{])")
MAC = re.compile(r"(?<![0-9A-Fa-f:-])(?:[0-9A-Fa-f]{2}[:-]){5}[0-9A-Fa-f]{2}(?![0-9A-Fa-f:-])")
MACS = {"AA:BB:CC:DD:EE:FF"}
ADDRESS = re.compile(
    r"(?<![\d.])(?:10(?:\.\d{1,3}){3}|192\.168(?:\.\d{1,3}){2}|172\.(?:1[6-9]|2\d|3[01])(?:\.\d{1,3}){2}"
    r"|100\.(?:6[4-9]|[7-9]\d|1[01]\d|12[0-7])(?:\.\d{1,3}){2}|169\.254(?:\.\d{1,3}){2})(?![\d.])"
)


def split(text):
    prose, blocks, fence, block = [], [], None, None
    for number, line in enumerate(text.split("\n"), 1):
        mark = re.match(r"\s*(`{3,}|~{3,})\s*(\w*)\s*$", line)
        if fence:
            if mark and mark.group(1).startswith(fence) and not mark.group(2):
                fence = None
            else:
                block[2].append((number, line))
        elif mark:
            fence, block = mark.group(1), (mark.group(2), number, [])
            blocks.append(block)
        else:
            prose.append((number, line))
    return prose, blocks, fence is not None


def headings(text):
    seen, result = {}, {}
    for _, line in split(text)[0]:
        found = re.match(r"#{1,6}\s+(.*?)\s*#*\s*$", line)
        if not found:
            continue
        title = re.sub(r"\[([^\]]*)\]\([^)]*\)", r"\1", found.group(1)).replace("`", "")
        slug = re.sub(r"[^\w\- ]", "", title.lower()).replace(" ", "-")
        count = seen.get(slug, 0)
        seen[slug] = count + 1
        result[f"{slug}-{count}" if count else slug] = title
    return result


def check_link(root, base, target):
    if re.match(r"[a-z][a-z0-9+.-]*:", target):
        return None if target.startswith(("https://", "http://", "mailto:")) else "unknown link scheme"
    name, _, anchor = unquote(target).partition("#")
    path = (base.parent / name).resolve() if name else base
    if not path.is_relative_to(root.resolve()):
        return "link leaves the repository"
    if not path.exists():
        return "link points nowhere"
    if anchor and (path.suffix != ".md" or anchor not in headings(path.read_text())):
        return "no such heading"
    return None


def check_links(root, path, lines):
    for number, line in lines:
        for target in LINK.findall(SPAN.sub("", line)):
            problem = check_link(root, path, target)
            if problem:
                yield number, f"{problem}: {target}"


def check_mermaid(start, lines):
    body = [(n, line.strip()) for n, line in lines if line.strip()]
    if not body or body[0][1].split()[0] not in KINDS:
        yield start, "unknown Mermaid diagram type"
        return
    kind = body[0][1].split()[0]
    if kind == "flowchart" and not re.fullmatch(r"flowchart (TD|TB|LR|RL|BT)", body[0][1]):
        yield start, "flowchart without a direction"
    depth = 0
    for number, line in body[1:]:
        bare = re.sub(r'"[^"]*"', '""', line)
        word = bare.split()[0]
        if line.count('"') % 2:
            yield number, "odd number of quotes"
        if re.search(r"</?[A-Za-z][^>]*>|<!--", line):
            yield number, "HTML tag in a diagram"
        if word not in {"classDef", "style", "linkStyle"} and re.search(r"[;#]", line):
            yield number, "character that Mermaid treats as syntax"
        if re.search(r'"\s*(?:\d+[.)]|[-*+])\s', line):
            yield number, "label that Mermaid renders as a list"
        if line.startswith("%%"):
            yield number, "comment in a diagram"
        if kind == "flowchart":
            if NODE.search(bare):
                yield number, "node label without quotes"
            if re.search(r'\|(?!"")[^|]*\|', bare):
                yield number, "edge label without quotes"
            if word == "subgraph" and '""' not in bare:
                yield number, "subgraph title without quotes"
            if any(bare.count(a) != bare.count(b) for a, b in ("[]", "()", "{}")):
                yield number, "unbalanced brackets"
            if re.search(r"(?:^|[>|]\s*)end\b(?=\s*\S)", bare):
                yield number, "node named end"
        if kind == "sequenceDiagram":
            opens, closes = word in {"alt", "opt", "loop", "par", "critical", "rect", "box"}, word == "end"
        elif kind == "flowchart":
            opens, closes = word == "subgraph", word == "end"
        else:
            opens, closes = bare.endswith("{"), bare == "}"
        depth += opens - closes
        if depth < 0:
            yield number, "block closed twice"
            depth = 0
    if depth:
        yield start, "block left open"


def check_guide(root, path):
    text = path.read_text()
    prose, blocks, is_open = split(text)
    if is_open:
        yield 0, "code block left open"
    if len(re.findall(r"^# ", "\n".join(line for _, line in prose), re.M)) != 1:
        yield 0, "not exactly one title"
    yield from check_links(root, path, prose)
    for language, start, lines in blocks:
        if not language:
            yield start, "code block without a language"
        if language == "mermaid":
            yield from check_mermaid(start, lines)
    for number, line in enumerate(text.split("\n"), 1):
        if any(found.upper() not in MACS for found in MAC.findall(line)):
            yield number, "MAC address"
        if ADDRESS.search(line):
            yield number, "private IPv4 address"


def commands(text):
    for language, _, lines in split(text)[1]:
        if language != "sh":
            continue
        for number, line in lines:
            for part in re.split(r"\s\|\s|&&", line):
                found = re.match(r"\s*(?:\S*/)?opendot-ctl\s+(.*)", part)
                if found:
                    yield number, re.split(r"\s[<>]\s*", found.group(1))[0].split()


def check_commands(text, helps):
    for number, words in commands(text):
        if words[0].startswith("-"):
            continue
        if words[0] not in helps:
            yield number, f"opendot-ctl has no command {words[0]}"
            continue
        for option in (word for word in words if word.startswith("--")):
            if option not in {"--json", "--help"} and not re.search(
                rf"(?<![\w-]){re.escape(option)}(?![\w-])", helps[words[0]]
            ):
                yield number, f"{words[0]} has no option {option}"


def check_sources(root):
    for path in sorted((root / SOURCES).iterdir()):
        for number, line in enumerate(path.read_text().split("\n"), 1):
            if ADDRESS.search(line) or any(m.upper() not in MACS for m in MAC.findall(line)):
                yield path, number, "private address"
            for name, section in re.findall(r"(docs/[\w-]+\.md)(?:, section: ([^\"\\]+))?", line):
                if not (root / name).is_file():
                    if name in OTHER_BRANCH:
                        continue
                    yield path, number, f"names a missing guide: {name}"
                elif section and section not in headings((root / name).read_text()).values():
                    yield path, number, f"names a missing section: {section}"


def self_test(root):
    here = root / "docs/getting-started.md"
    links = {
        "[a](missing.md)": 1, "[a](architecture.md#missing)": 1, "[a](../../../x)": 1, "[a](file:///x)": 1,
        "[a](architecture.md)": 0, "[a](#missing)": 1, "`[a](missing.md)`": 0,
    }
    for line, expected in links.items():
        assert len(list(check_links(root, here, [(1, line)]))) == expected, line
    diagrams = {
        'flowchart TD\n A["x (y)"] -->|"z"| B{"q"}': 0,
        "flowchart TD\n A[x] --> B": 1,
        "flowchart TD\n A[(x)] --> B": 1,
        'flowchart TD\n A[("x")] --> B(["y"])\n classDef c fill:#eeeeee': 0,
        'flowchart TD\n A["x"] -->|z| B': 1,
        'flowchart TD\n A["x<br>y"]': 1,
        'flowchart TD\n A["1. x"]': 1,
        'flowchart TD\n A["- x"]': 1,
        'flowchart TD\n A["Step 1: x"] --> B["1.5 V"]': 0,
        'flowchart TD\n A["x"': 1,
        'flowchart TD\n subgraph S["x"]\n A': 1,
        "flowchart\n A --> B": 1,
        "graph TD\n A --> B": 1,
        "sequenceDiagram\n A->>B: x; y": 1,
        'sequenceDiagram\n alt "x"\n A->>B: y\n end': 0,
        "stateDiagram-v2\n state A {\n B --> C": 1,
        'stateDiagram-v2\n state "x: y" as A\n [*] --> A': 0,
    }
    for text, expected in diagrams.items():
        found = list(check_mermaid(1, list(enumerate(text.split("\n"), 1))))
        assert bool(found) == bool(expected), (text, found)
    shell = "```sh\nopendot-ctl nothing\nopendot-ctl doctor --nothing | x\nopendot-ctl doctor --json > y\n```"
    assert len(list(check_commands(shell, {"doctor": "--json"}))) == 2
    assert split("```sh\nx")[2]
    assert ADDRESS.search("at 192." + "168.1.2") and not ADDRESS.search("at 192.0.2.1")
    assert MAC.search("02:" * 5 + "02") and headings("# A `b`: c\n# A `b`: c").keys() == {"a-b-c", "a-b-c-1"}


def main():
    root, helps = Path(sys.argv[1]), Path(sys.argv[2])
    self_test(root)
    helps = {path.name: path.read_text() for path in helps.iterdir()}
    problems, diagrams = [], 0
    for name in GUIDES:
        path = root / f"docs/{name}.md"
        text = path.read_text()
        diagrams += sum(block[0] == "mermaid" for block in split(text)[1])
        for number, problem in (*check_guide(root, path), *check_commands(text, helps)):
            problems.append(f"docs/{name}.md:{number}: {problem}")
    snippets = [b for b in split((root / SNIPPET).read_text())[1] if b[0] == "markdown"]
    if len(snippets) != 1:
        problems.append(f"{SNIPPET}: not exactly one README snippet")
    for _, _, lines in snippets:
        linked = {target for _, line in lines for target in LINK.findall(line)}
        for name in GUIDES:
            if f"docs/{name}.md" not in linked:
                problems.append(f"{SNIPPET}: the README snippet does not link {name}")
        for number, problem in check_links(root, root / "README.md", lines):
            problems.append(f"{SNIPPET}:{number}: README snippet: {problem}")
    for path, number, problem in check_sources(root):
        problems.append(f"{path.relative_to(root)}:{number}: {problem}")
    print("\n".join(problems) or f"guides: {len(GUIDES)}, diagrams: {diagrams}, no problem")
    return bool(problems)


sys.exit(main())
PYTHON

if [ -n "${OPENDOT_CTL:-}" ]; then
	bin=$(realpath "$OPENDOT_CTL")
else
	(cd "$root/tools/opendot-ctl" && cargo build --quiet --locked --offline)
	bin=$(cd "$root/tools/opendot-ctl" && realpath "${CARGO_TARGET_DIR:-target}/debug/opendot-ctl")
fi

if unshare -rn true 2>/dev/null; then
	network="without a network"
	ctl() { unshare -rn "$bin" "$@"; }
else
	network="with the network of this computer"
	ctl() { "$bin" "$@"; }
fi

fail() {
	echo "test-onboarding-docs.sh: $1" >&2
	exit 1
}

mkdir "$work/help"
for command in doctor verify-package status diagnostics improv recovery-guide; do
	ctl "$command" --help >"$work/help/$command" || fail "$command --help failed"
	ctl help "$command" | cmp -s - "$work/help/$command" || fail "help $command differs from $command --help"
	grep -q '^Usage: opendot-ctl' "$work/help/$command" || fail "$command --help has no usage"
	ctl --help | grep -q "^  $command " || fail "--help does not list $command"
done

python3 -IB "$work/check.py" "$root" "$work/help"

json() {
	expected=$1
	shift
	status=0
	ctl "$@" --json >"$work/out.json" 2>"$work/err" </dev/null || status=$?
	case " $expected " in
	*" $status "*) ;;
	*) fail "$* --json: exit $status, expected $expected" ;;
	esac
	python3 -IB - "$work/out.json" "$status" <<'PYTHON' || fail "$* --json: wrong JSON"
import json
import sys

data = json.loads(open(sys.argv[1]).read())
status = int(sys.argv[2])
assert data["tool"] == "opendot-ctl" and data["schema"] == 1
assert data["ok"] is (status == 0)
assert ("error" in data) is (status > 1) and ("result" in data) is (status < 2)
PYTHON
}

report=$root/tools/opendot-ctl/tests/report.txt
printf 'invented password' >"$work/password"
json "0 1" doctor
json 0 doctor --udev-rules
json 0 status --file "$report"
json 0 diagnostics --file "$report"
json 0 status --print-probe
json 0 improv info
json 0 improv identify
json 0 improv parse state 02
json 0 improv wifi --ssid Home --password-file "$work/password"
hex=$(od -An -tx1 "$work/password" | tr -d ' \n')
cat "$work/out.json" "$work/err" | tr -d ' :\n' | grep -qi "$hex" && fail "improv wifi printed the password in hexadecimal"
grep -q 'invented' "$work/out.json" "$work/err" && fail "improv wifi printed the password"
json 0 recovery-guide
json 0 recovery-guide --list
for section in rules before session way-back flasher no-usb; do
	json 0 recovery-guide --section "$section"
done
json 3 verify-package "$work/missing"
json 3 status --file "$work/missing"
json 2 status
json 2 nothing

ctl status --print-probe | sh -n || fail "the probe is no valid shell script"

echo "opendot-ctl smoke run $network: passed"
