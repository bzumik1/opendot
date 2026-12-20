import json
from pathlib import Path
import sys

(directory,) = {
    Path(filename).parent
    for message in map(json.loads, sys.stdin)
    if message.get("target", {}).get("name") == "libc"
    for filename in message["filenames"]
    if filename.endswith(".rlib")
}
print(directory)
