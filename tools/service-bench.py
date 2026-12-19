import json
import pathlib
import socket
import subprocess
import sys

ADDRESS = "192.0.2.10/24"
MAC = "02:00:00:00:00:01"


def run(command, timeout):
    try:
        done = subprocess.run(
            ["sh", "-c", command],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            timeout=timeout,
        )
    except subprocess.TimeoutExpired as late:
        return {"status": None, "output": (late.stdout or b"").decode(errors="replace")}
    return {"status": done.returncode, "output": done.stdout.decode(errors="replace")}


def main():
    path = pathlib.Path(sys.argv[1])
    for command in (
        f"ip link set lo up && ip link add wlan0 address {MAC} type veth",
        f"ip addr add {ADDRESS} brd + dev wlan0 && ip link set wlan0 up",
        "mkdir -p /run/wifi && : > /run/wifi/address-set",
        "syslogd -O /var/log/messages",
    ):
        result = run(command, 10)
        if result["status"]:
            raise SystemExit(f"{command}: {result}")
    server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    server.bind(str(path))
    server.listen()
    while True:
        client, _ = server.accept()
        with client, client.makefile("rw") as stream:
            request = json.loads(stream.readline())
            stream.write(json.dumps(run(request["command"], request["timeout"])) + "\n")


if __name__ == "__main__":
    main()
