import collections
import concurrent.futures
import os
import pathlib
import subprocess
import sys
import time

SCRIPT = pathlib.Path(sys.argv[1]).read_text()
WORKERS = int(sys.argv[2])
WORK = pathlib.Path("/run/damage")
HEAD = "network id / ssid / bssid / flags"
WITH_KNOWN_LINES = b"""ctrl_interface=DIR=@CTRL@
update_config=0
country=CZ
network={
\tssid="home"
\tpsk="correct horse"
\tkey_mgmt=WPA-PSK SAE
\tpairwise=CCMP TKIP
\tproto=RSN
}
network={
\tssid=6f6666
\tdisabled=1
\tkey_mgmt=NONE
\tpriority=-1
\tscan_ssid=1
\tieee80211w=1
\tmode=0
}
"""
WITH_A_CREDENTIAL = b"""ctrl_interface=@CTRL@
network={
ssid="home"
key_mgmt=NONE
}
cred={
username="u"
}
network={
ssid="off"
disabled=1
key_mgmt=NONE
}
"""
ORIGINAL = [("home", False), ("off", True)]
NAMES = {b'ssid="home"': "home", b"ssid=6f6666": "off", b'ssid="off"': "off"}


def damaged(text):
    yield text
    lines = text.splitlines(keepends=True)
    for i, line in enumerate(lines):
        before, after = b"".join(lines[:i]), b"".join(lines[i + 1 :])
        yield before + after
        yield before + line + line + after
        yield before + b"cred={\n" + line + after
        for j in range(len(line) - 1):
            yield before + line[:j] + b"\n" + after
    for i in range(len(text)):
        yield text[:i]
        yield text[:i] + text[i + 1 :]
        for byte in b'\0"#\n}':
            yield text[:i] + bytes([byte]) + text[i + 1 :]


def listing(networks):
    rows = [f"{i}\t{name}\tany\t{'[DISABLED]' if off else ''}" for i, (name, off) in enumerate(networks)]
    return "\n".join([HEAD, *rows]) + "\n"


def loaded(config, ctrl, pidfile):
    started = subprocess.run(
        ["/wpa", "-B", "-i", "lo", "-D", "none", "-P", pidfile, "-c", config], stdout=subprocess.DEVNULL
    )
    if started.returncode:
        return None
    deadline = time.monotonic() + 10
    while not (pidfile.exists() and pidfile.read_text().endswith("\n")):
        assert time.monotonic() < deadline
        time.sleep(0.001)
    networks = None
    if (ctrl / "lo").exists():
        reply = subprocess.run(["wpa_cli", "-p", ctrl, "-i", "lo", "list_networks"], capture_output=True, text=True)
        rows = [row.split("\t") for row in reply.stdout.splitlines()[1:]]
        if reply.returncode == 0:
            networks = [(row[1], "[DISABLED]" in row[3]) for row in rows]
    pid = int(pidfile.read_text())
    os.kill(pid, 9)
    while pathlib.Path(f"/proc/{pid}").exists():
        time.sleep(0.001)
    pidfile.unlink()
    for left in ctrl.glob("*"):
        left.unlink()
    return networks


def work(number, texts):
    ctrl = WORK / f"ctrl-{number:03}"
    folder = WORK / f"files-{number:03}"
    folder.mkdir(parents=True)
    cases = []
    for i, text in enumerate(texts):
        config = folder / f"{i}.conf"
        config.write_bytes(text.replace(b"@CTRL@", bytes(ctrl)))
        real = loaded(config, ctrl, folder / "pid")
        lists = [ORIGINAL, ORIGINAL[:1], ORIGINAL[1:], ORIGINAL[::-1], []]
        if real is not None and real not in lists:
            lists.append(real)
        for j, networks in enumerate(lists):
            (folder / f"{i}.{j}").write_text(listing(networks))
            cases.append((text, real, networks, f"{i}.conf {i}.{j}\n"))
    environment = {
        **os.environ,
        "OPENDOT_WIFI_RUN": str(folder),
        "OPENDOT_WIFI_CTRL": str(ctrl),
        "OPENDOT_PROC": str(folder),
    }
    answers = subprocess.run(
        ["sh", WORK / "compare"],
        cwd=folder,
        env=environment,
        input="".join(case[3] for case in cases),
        stdout=subprocess.PIPE,
        text=True,
        check=True,
    ).stdout.split()
    assert len(answers) == len(cases)
    return [(*case[:3], int(answer)) for case, answer in zip(cases, answers)]


def fault(text, real, networks, answer):
    named = {NAMES[line.strip()] for line in text.split(b"\n") if line.strip() in NAMES}
    if answer == 0 and real != networks:
        return "a match, but the supplicant refuses the file or loads other networks"
    if named - {name for name, _ in networks}:
        return None if answer == 1 else "no difference, but a readable name is missing in memory"
    if answer == 1 and real == networks and b"\0" not in text:
        return "a difference, but the supplicant loads the same networks"
    return None


WORK.mkdir()
commands = SCRIPT.index('\ncase "$1" in\n')
(WORK / "compare").write_text(
    SCRIPT[:commands]
    + '\nwpa() { cat "$list"; }\nwhile read -r config list; do RUN_CONF=$config; runtime_matches_file; echo $?; done\n'
)
results = []
with concurrent.futures.ThreadPoolExecutor(WORKERS) as pool:
    texts = list(dict.fromkeys([*damaged(WITH_KNOWN_LINES), *damaged(WITH_A_CREDENTIAL)]))
    parts = [texts[i :: WORKERS * 8] for i in range(WORKERS * 8)]
    for part in pool.map(work, range(len(parts)), parts):
        results += part
count = collections.Counter(answer for *_, answer in results)
faults = [(problem, result) for result in results if (problem := fault(*result))]
for problem, (text, real, networks, answer) in faults[:20]:
    print(f"{problem}: {text!r}, loaded {real}, in memory {networks}, answer {answer}")
accepted = len({text for text, real, *_ in results if real is not None})
print(f"{len(texts)} damaged files, {accepted} accepted, {len(results)} comparisons {dict(count)}, {len(faults)} wrong")
sys.exit(bool(faults) or count[0] < 20 or accepted < 20)
