import json
from pathlib import Path
import re
import subprocess
import sys
import time

from freeze import checked, sha

SITE = "https://groups.inf.ed.ac.uk/ami/"


def catalog(root):
    folder = root / "dl/astra"
    ami = checked(
        folder / "ami-dir", "42d6716d58cc72e56a24fcef7853cfb8d996dd4b5c73cf807e000cef1bc70957"
    )
    icsi = checked(
        folder / "icsi", "4d3d3a5cd03f6385ca67411b43c4ae96c06e7784571e3d87cfb5e12ad3def2d1"
    )
    vox = json.loads(
        checked(folder / "vox", "e477f920e84f2e129d86659addab8398b508dd1d5c210558d95a84e73fa3a23b")
    )
    for source, keys, target in [
        ("icsi", re.findall(r"option value='([A-Za-z]{3}[0-9]{3})'", icsi.decode()), 56),
        ("ami", re.findall(r'href="([A-Z]{2}[0-9]{4}[a-z]?)/"', ami.decode()), 85),
    ]:
        hours = 0
        path = folder / (source + ".jsonl")
        known = (
            {r["id"]: r for r in map(json.loads, path.read_text().splitlines())}
            if path.exists()
            else {}
        )
        for key in sorted(set(keys), key=lambda k: sha(k.encode())):
            if hours >= target:
                break
            url = SITE + (
                f"AMICorpusMirror/amicorpus/{key}/audio/{key}.Array1-01.wav"
                if source == "ami"
                else f"ICSIsignals/NXT/{key}.interaction.wav"
            )
            if key not in known:
                subprocess.run([root / "bin/guard.sh", "1"], check=True, stdout=subprocess.DEVNULL)
                time.sleep(3)
                response = subprocess.run(
                    ["curl", "-q", "-sSI", "--retry", "1", "--max-time", "25", url],
                    capture_output=True,
                    check=True,
                    text=True,
                )
                lines = response.stdout.strip().split("\n\n")[-1].splitlines()
                status = int(lines[0].split()[1])
                headers = {
                    k.lower(): v.strip() for k, _, v in (s.partition(":") for s in lines[1:])
                }
                if status not in (200, 404, 503):
                    raise ValueError(status)
                size = int(headers["content-length"]) if status == 200 else 0
                known[key] = dict(
                    id=key, url=url, status=status, size=size, etag=headers.get("etag")
                )
                with path.open("a") as out:
                    print(json.dumps(known[key], sort_keys=True), file=out)
            hours += max(0, known[key]["size"] - 44) / 32000 / 3600
        print(source, len(known), hours, sha(path.read_bytes()), flush=True)
    records = [
        dict(path=r["rfilename"], size=r["size"], sha256=r["lfs"]["sha256"])
        for r in vox["siblings"]
        if r["rfilename"].startswith("cs/")
    ]
    (folder / "vox.json").write_text(
        json.dumps(dict(revision=vox["sha"], files=records), indent=2) + "\n"
    )


if __name__ == "__main__":
    catalog(Path(sys.argv[1]))
