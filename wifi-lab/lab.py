import json, os, pathlib, queue, random, re, signal, statistics, subprocess, sys, threading, time

VARIANTS, GROUP, RUNS, WORKERS = sys.argv[1].split(","), sys.argv[2], int(sys.argv[3]), int(sys.argv[4])
HERE = pathlib.Path(__file__).resolve().parent
OUT = pathlib.Path("/opt/out")
import secrets
KEY = secrets.token_hex(16)
COUNTRY = os.environ.get("COUNTRY", "CZ")
CLI = "/opt/kit/wpa_cli -p /run/wpa_supplicant -i wlan0"
now = time.time
sys.path.insert(0, str(HERE))
import cases


def sh(command, check=True):
    r = subprocess.run(command, shell=True, capture_output=True, text=True)
    if check and r.returncode:
        raise RuntimeError(f"{command}\n{r.stdout[-500:]}{r.stderr[-500:]}")
    return r.stdout


def radios():
    found = []
    base = "/sys/class/ieee80211"
    for phy in sorted(os.listdir(base), key=lambda s: int(s[3:])):
        if "mac80211_hwsim" in os.path.realpath(f"{base}/{phy}/device"):
            found.append((phy, os.listdir(f"{base}/{phy}/device/net")[0]))
    return found


class Space:
    def __init__(self, script=""):
        setup = "ip link set lo up; mount -t tmpfs -o mode=755 tmpfs /run; " + script
        self.proc = subprocess.Popen(["unshare", "-n", "-m", "--propagation", "private", "sh", "-c", setup + "echo up; exec sleep infinity"],
                                     stdout=subprocess.PIPE, text=True)
        assert self.proc.stdout.readline() == "up\n"
        self.pid = self.proc.pid

    def radio(self, phy, dev, name):
        index = open(f"/sys/class/ieee80211/{phy}/index").read().strip()
        sh(f"iw phy#{index} set netns {self.pid}")
        self.sh(f"ip link set {dev} down; ip link set {dev} name {name}")

    def cmd(self, command):
        return ["nsenter", "-t", str(self.pid), "-n", "-m", "sh", "-c", command]

    def sh(self, command, check=True):
        r = subprocess.run(self.cmd(command), capture_output=True, text=True)
        if check and r.returncode:
            raise RuntimeError(f"{command}\n{r.stdout[-500:]}{r.stderr[-500:]}")
        return r.stdout

    def start(self, command, **more):
        more = dict(stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) | more
        return subprocess.Popen(self.cmd("exec " + command), **more)


def end(proc):
    proc.terminate()
    try:
        proc.wait(5)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait()


class Worker:
    def __init__(self, number, four):
        self.number = number
        self.count = 0
        self.four = four
        self.e = Space("mount -t sysfs sysfs /sys; mkdir -p /usr/share/udhcpc; mount --bind /opt/script /usr/share/udhcpc; "
                       "mount -t tmpfs tmpfs /etc/wpa_supplicant; echo > /run/resolv; f=$(/usr/bin/readlink -m /etc/resolv.conf); "
                       "mkdir -p $(dirname $f); [ -e $f ] || : > $f; mount --bind /run/resolv $f; "
                       "mount --bind /opt/kit/busybox $(readlink -f /bin/sh); ")
        self.a = Space()
        for phy, _ in four:
            with open(f"/sys/kernel/debug/ieee80211/{phy}/hwsim/group", "w") as group:
                group.write(str(1 << number))
        self.e.radio(*four[0], "wlan0")
        for radio, name in zip(four[1:], ("apA", "apB", "apC")):
            self.a.radio(*radio, name)
        self.station = self.echo("cat /sys/class/net/wlan0/address").strip()
        self.a.sh("echo 1 > /proc/sys/net/ipv4/conf/all/arp_ignore; echo 1 > /proc/sys/net/ipv4/conf/default/arp_ignore")
        self.a.sh("ip link add br0 type bridge forward_delay 0 mcast_snooping 0; ip link set br0 up")

    def router(self):
        if self.spec.get("split"):
            self.a.sh("ip addr add 192.0.2.150/24 brd + dev br0")
        self.a.sh("ip addr add 192.0.2.1/24 brd + dev br0")
        self.dnsmasq = self.a.start(
            "dnsmasq --keep-in-foreground --conf-file=/dev/null --port=0 --user=root --no-ping --dhcp-authoritative "
            "--log-facility=/run/dhcp.log --log-dhcp --interface=br0 --bind-dynamic --dhcp-range=192.0.2.50,192.0.2.150,1h --dhcp-option=3,192.0.2.1 "
            "--dhcp-leasefile=/run/leases --pid-file=/run/dnsmasq.pid")
        self.procs.append(self.dnsmasq)

    def echo(self, command, check=True):
        return self.e.sh("export PATH=/opt/box:$PATH; " + command, check)

    def follow(self, space, command, sink):
        proc = space.start(command, stdout=subprocess.PIPE, text=True)

        def read():
            for line in proc.stdout:
                sink.append((now(), line.strip()))

        threading.Thread(target=read, daemon=True).start()
        self.procs.append(proc)
        return proc

    def ap(self, dev):
        spec = self.spec["aps"][dev]
        channel = spec.get("channel", 6)
        mode = "a" if channel > 14 else "g"
        extra = "ieee80211d=1\nieee80211h=1\n" if channel > 14 else ""
        text = (f"interface={dev}\nbridge=br0\ndriver=nl80211\nssid={self.ssids[spec['name']]}\nbssid={self.bssids[dev]}\n"
                f"ctrl_interface=/run/hostapd-{dev}\ncountry_code={COUNTRY}\n{extra}hw_mode={mode}\nchannel={channel}\nignore_broadcast_ssid={int(spec.get('hidden', False))}\n"
                f"ieee80211n=1\nwmm_enabled=1\nwpa=2\nwpa_key_mgmt=WPA-PSK\nrsn_pairwise=CCMP\nwpa_passphrase={spec.get('key', KEY)}\n")
        if spec.get("sae"):
            text = text.replace("wpa_key_mgmt=WPA-PSK", "wpa_key_mgmt=SAE\nieee80211w=2")
        if spec.get("subnet"):
            text = text.replace("bridge=br0\n", "")
        self.a.sh(f"cat > /run/{dev}.conf <<'X'\n{text}X\n")
        with open(f"/sys/kernel/debug/ieee80211/{self.four['ABC'.index(dev[-1]) + 1][0]}/hwsim/rx_rssi", "w") as level:
            level.write(str(2 ** 64 + spec.get("rssi", -50)))
        log = open(OUT / f"hostapd-{self.number}.log", "a")
        self.aps[dev] = self.a.start(f"/opt/kit/hostapd -t /run/{dev}.conf", stdout=log, stderr=log)
        if spec.get("subnet"):
            self.ap_up(dev)
            self.a.sh(f"ip link set {dev} up; ip addr replace 198.51.100.1/24 brd + dev {dev}")
            if self.spec.get("absent"):
                return
            self.procs.append(self.a.start(
                f"dnsmasq --keep-in-foreground --conf-file=/dev/null --port=0 --user=root --no-ping {'' if spec.get('quiet') else '--dhcp-authoritative'} "
                f"--interface={dev} --bind-dynamic --except-interface=br0 --dhcp-range=198.51.100.50,198.51.100.150,1h --dhcp-option=3,198.51.100.1 "
                f"--dhcp-leasefile=/run/leases2 --pid-file=/run/dnsmasq2.pid"))

    def ap_up(self, dev, limit=90):
        until = now() + limit
        radar = 52 <= self.spec["aps"][dev].get("channel", 6) <= 144
        while now() < until:
            if "state=ENABLED" in self.a.sh(f"/opt/kit/hostapd_cli -p /run/hostapd-{dev} -i {dev} status", False) or \
                    not radar and "type AP" in self.a.sh(f"iw dev {dev} info", False) and "channel" in self.a.sh(f"iw dev {dev} info", False):
                return
            time.sleep(.2)
        raise RuntimeError(f"{dev} did not start")

    def ap_off(self, dev):
        end(self.aps.pop(dev))
        self.a.sh(f"ip link set {dev} down", False)

    def block(self, network):
        name, opts = network["name"], network.get("lines", [])
        ssid = f'"{self.ssids[name]}"'
        key = f'"{network.get("key", KEY)}"'
        if network.get("stored"):
            ssid = self.ssids[name].encode().hex()
            import hashlib
            key = hashlib.pbkdf2_hmac("sha1", network.get("key", KEY).encode(), self.ssids[name].encode(), 4096, 32).hex()
            return f"network={{\nssid={ssid}\nkey_mgmt=WPA-PSK\nproto=RSN\npsk={key}\n}}\n"
        body = "".join(f"\t{line}\n" for line in [f"ssid={ssid}", f"psk={key}", *opts])
        return "network={\n" + body + "}\n"

    def write(self, path, text):
        self.echo(f"cat > {path} <<'X'\n{text}X\n")

    def status(self):
        return dict(line.split("=", 1) for line in self.echo(f"{CLI} status", False).splitlines() if "=" in line)

    def start_supplicant(self):
        self.echo("wpa_supplicant -B -i wlan0 -D nl80211 -c /run/wifi/wpa_supplicant.conf -P /run/wifi/wpa_supplicant.pid "
                  "-f /run/wifi/wpa_supplicant.log")

    def lines(self, sink, pattern, since):
        return [(at, line) for at, line in list(sink) if at >= since and re.search(pattern, line)]

    def wait(self, look, limit):
        until = now() + limit
        while now() < until:
            found = look()
            if found:
                return found
            time.sleep(.05)

    def log(self):
        return self.echo("cat /run/wifi/wpa_supplicant.log 2>/dev/null", False)

    def stamped(self, pattern, since):
        found = []
        for line in self.log().splitlines():
            m = re.match(r"(\d+\.\d+): (.*)", line)
            if m and float(m[1]) >= since and re.search(pattern, m[2]):
                found.append((float(m[1]), m[2]))
        return found

    def connected(self, since):
        found = self.stamped("CTRL-EVENT-CONNECTED", since)
        return found[0] if found else None

    def on(self, address):
        for dev, bssid in self.bssids.items():
            if bssid == address:
                return dev[-1]

    def observe(self):
        self.write("/run/wpa_cli", r"""#!/bin/sh
if [ "$0" = /run/record-kill ]; then
    kill "$@"
    rc=$?
    echo "$(/usr/bin/date +%s.%N) ${1#-} $rc" >> /run/wifi/trace
    exit "$rc"
fi
[ "$5" = status ] || exec /opt/kit/wpa_cli "$@"
reply=$(/opt/kit/wpa_cli "$@")
rc=$?
printf '%s\n' "$reply" | awk -F= -v at="$(/usr/bin/date +%s.%N)" '
    /^wpa_state=/ { state=$2 }
    /^id=/ { id=$2 }
    END { printf "%s %s %s\n", at, (state ? state : "unknown"), (id != "" ? id : "-") }
' >> /run/wifi/trace
printf '%s\n' "$reply"
exit "$rc"
""")
        self.echo("chmod 755 /run/wpa_cli && ln -sf /run/wpa_cli /run/record-kill")
        return "PATH=/run:$PATH OPENDOT_KILL=/run/record-kill "

    def roam(self, result, addresses):
        spec = self.spec
        root = pathlib.Path(f"/proc/{self.e.pid}/root/run/wifi")

        def read(name):
            path = root / name
            return path.read_text() if path.exists() else ""

        def state():
            return dict(row.split("=", 1) for row in read("recover.state").splitlines())

        def beat(previous=""):
            stamp = read("recover.beat")
            return stamp and stamp != previous and state().get("cls") == "associated" and stamp

        def check_a():
            status = self.status()
            assert status.get("wpa_state") == "COMPLETED" and self.on(status.get("bssid")) == "A"
            assert state()["watchdog"] == "ok" and state()["assoc"] == "1"
            return status["id"]

        def leases():
            return pathlib.Path(f"/proc/{self.a.pid}/root/run/dhcp.log").read_text().count("DHCPACK(")

        def trace():
            return [(float(at), kind, value) for at, kind, value in
                    (line.split() for line in read("trace").splitlines())]

        def ping(dev, address, sink):
            return self.follow(self.a, f"stdbuf -oL ping -D -n -I {dev} -i 0.2 -W 1 {address}", sink)

        def replies(sink, since):
            return [at for at, line in list(sink) if at >= since and "bytes from" in line]

        stamp = self.wait(beat, 110)
        assert stamp and state()["lease_since"] == "-1" and leases() >= 1
        assert self.echo("command -v arping").strip()
        assert not self.echo('grep -q S41wifi /proc/$(cat /run/wifi/connect.pid)/cmdline 2>/dev/null && echo active', False)
        initial = check_a()
        assert trace()[-1][1:] == ("COMPLETED", initial)
        old = re.search(r"inet (192[.]0[.]2[.]\d+)/", self.echo("ip -4 addr show dev wlan0"))[1]
        a, b = [], []
        ping("192.0.2.150" if spec["split"] else "br0", old, a)
        assert self.wait(lambda: replies(a, 0), 5)
        assert not spec["split"] or old != "192.0.2.150"
        if spec["backoff"]:
            self.a.sh("ip addr del 192.0.2.1/24 dev br0")
            for flag, limit in [("renew_done", 110), ("rebind_done", 160)]:
                count = leases()
                assert self.wait(lambda: state().get(flag) == "1", limit)
                assert self.wait(lambda: leases() > count, 25)
            time.sleep(34)
        if not spec["stay"]:
            self.ap("apB")
            self.ap_up("apB")
        read_before = read("recover.beat")
        stamp = self.wait(lambda: beat(read_before), 35)
        assert stamp and check_a() == initial and replies(a, now() - 2)
        assert self.dnsmasq.poll() is None
        assert "default via 192.0.2.1" in self.e.sh("ip -4 route show")
        assert not any("Deleted" in line and f"inet {old}/" in line for _, line in list(addresses))
        assert "asking for a new address" not in read("wifi.log")
        assert not any(k != "COMPLETED" or v != initial for _, k, v in trace() if k != "USR1")
        new = spec["aps"]["apB"].get("subnet", False)
        if new and not spec["absent"]:
            assert self.procs[-1].poll() is None and self.a.sh("cat /run/dnsmasq2.pid").strip().isdigit()
        if spec["absent"] and not new:
            end(self.dnsmasq)
        if spec["split"] and not spec["backoff"]:
            self.a.sh("ip addr del 192.0.2.1/24 dev br0")
        before = state()
        result["acks_a"] = leases()
        if spec["backoff"]:
            result["retry_due_ms"] = round(1000 * (int(before["next_dhcp"]) - float(pathlib.Path("/proc/uptime").read_text().split()[0])))
        print("ready", result["case"], result["acks_a"], result.get("retry_due_ms"), flush=True)
        start = now()
        if not spec["stay"]:
            self.ap_off("apA")
            joined = self.wait(lambda: self.connected(start), 14)
            assert joined and self.on(self.status().get("bssid")) == "B"
            moved = joined[0]
        else:
            moved = start

        def ms(t):
            return round(1000 * (t - start))

        target = b if new else a
        deadline = start + (1870 if spec["backoff"] and new else 115)
        while now() < deadline:
            if new and "new_address_ms" not in result:
                found = [(t, line) for t, line in self.lines(addresses, r"inet 198[.]51[.]100[.]", moved) if "Deleted" not in line]
                if found:
                    addr = re.search(r"inet (198[.]51[.]100[.]\d+)/", found[0][1])[1]
                    result["new_address_ms"] = ms(found[0][0])
                    ping("apB", addr, b)
            if new and replies(b, moved) and now() >= replies(b, moved)[0] + 20:
                break
            time.sleep(.2)
        stop = now()
        sample = [(t, k, v) for t, k, v in trace() if k != "USR1"]
        pre = [(k, v) for t, k, v in sample if t < start]
        post = [(t, k, v) for t, k, v in sample if t >= start]
        signals = [(ms(t), rc) for t, k, rc in trace() if k == "USR1"]
        result["signals_ms_rc"] = signals
        result["recovery_ids"] = [pre[-1][1], post[0][2]]
        result["sample_ms"] = ms(post[0][0])
        result["before_sample_ms"] = ms(max(t for t, _, _ in sample if t < start))
        result["join_ms"] = ms(moved)
        result["window_ms"] = ms(stop)
        final = self.status()
        result["final_on"] = self.on(final.get("bssid"))
        result["old_deleted_ms"] = [ms(t) for t, line in list(addresses) if t >= start and "Deleted" in line and f"inet {old}/" in line]
        ok = replies(target, moved)
        result["reply_ms"] = ms(ok[0]) if ok else None
        result["after_join_ms"] = ms(ok[0]) - ms(moved) if ok else None
        result["last_reply_ms"] = ms(ok[-1]) if ok else None
        times = [start, *ok, stop]
        result["largest_gap_ms"] = round(1000 * max(y - x for x, y in zip(times, times[1:])))
        result["old_working_before_usr1"] = any(0 <= t - ms(at) < 1000 for t, _ in signals if t >= 0 for at in replies(a, moved))
        result["first_usr1_after_sample_ms"] = next((t - result["sample_ms"] for t, _ in signals if t >= 0), None)
        result["post_samples"] = len(post)
        result["retained_old"] = f"inet {old}/" in self.echo("ip -4 addr show dev wlan0")
        result["last_sample_ms"] = ms(post[-1][0])
        control = spec["stay"] or not new and not spec["split"]
        result["valid"] = (pre[-1] == ("COMPLETED", initial) and post[0][0] >= moved
                           and result["sample_ms"] - result["before_sample_ms"] < 30000
                           and all(k == "COMPLETED" and v == final["id"] for _, k, v in post)
                           and stop - post[-1][0] < 30 and post[0][0] - start < 25
                           and all(y[0] - x[0] < 30 for x, y in zip(post, post[1:]))
                           and "could not send USR1" not in read("recover.log")
                           and read("recover.log").count("sent USR1") == len(signals)
                           and (post[0][2] == initial) == spec["stay"]
                           and result["final_on"] == ("A" if spec["stay"] else "B")
                           and all(rc == "0" for _, rc in signals)
                           and sum(t < 0 for t, _ in signals) == (2 if spec["backoff"] else 0)
                           and (not spec["backoff"] or before["rebind_done"] == "1")
                           and (not control or result["retained_old"] and not result["old_deleted_ms"]
                                and not any(t >= 0 for t, _ in signals) and bool(ok) and stop - ok[-1] < 2)
                           and (result["case"] != "shared-outage" or result["old_working_before_usr1"])
                           and (spec["absent"] or bool(ok) and stop - ok[-1] < 2)
                           and (not spec["absent"] or not new or "new_address_ms" not in result))
        return result

    def run(self, name, variant):
        self.count += 1
        spec = self.spec = cases.CASES[name]
        tag = f"{self.number}x{self.count}"
        self.ssids = {n: f"{n}-{tag}" for n in ("home", "other", "old", "o1", "o2", "o3", "o4")}
        self.bssids = {dev: f"02:{self.number:02x}:{self.count % 256:02x}:{i}0:00:{random.randrange(256):02x}"
                       for i, dev in enumerate(("apA", "apB", "apC"), 1)}
        self.aps, self.procs, addresses, events, pings = {}, [], [], [], []
        self.router()
        for dev, ap in spec["aps"].items():
            if ap.get("at") is None:
                self.ap(dev)
        for dev in list(self.aps):
            self.ap_up(dev)
        time.sleep(.5)
        self.echo("rm -rf /run/wifi /run/wpa_supplicant; rm -f /etc/wpa_supplicant/*; ip addr flush dev wlan0; ip link set wlan0 down; "
                  "umount /etc/init.d/S41wifi 2>/dev/null; true")
        self.echo(f"mount --bind /opt/kit/S41-{variant} /etc/init.d/S41wifi")
        country = f"country={COUNTRY}\n"
        self.write("/etc/wpa_supplicant/wpa_supplicant.conf", country + "".join(self.block(n) for n in spec["networks"]))
        if spec.get("fallback") is not None:
            self.write("/etc/wpa_supplicant/fallback.conf", country + "".join(self.block(n) for n in spec["fallback"]))
        self.follow(self.e, "ip -o -4 monitor address", addresses)
        time.sleep(.3)
        self.echo("rm -f /run/refuse /run/refused")
        if spec.get("refuse"):
            threading.Timer(7.9, lambda: self.echo("touch /run/refuse")).start()
        stalled = spec.get("stall")
        if stalled:
            self.aps["apB"].send_signal(signal.SIGSTOP)
        begin = now()
        self.echo("sh /etc/init.d/S41wifi start </dev/null >/dev/null 2>&1")
        observer = self.observe() if spec.get("roam") else ""
        self.echo("/opt/kit/opendot-watchdog -c 'while :; do /usr/bin/sleep 100; done' </dev/null >/dev/null 2>&1 & echo $! > /run/wifi/wdog.pid; "
                  f"{observer}/opt/box/sh /opt/kit/recover-{variant}.sh run </dev/null >/dev/null 2>&1 & echo $! > /run/wifi/recover.pid")
        limit = 40
        address = self.wait(lambda: self.lines(addresses, "inet (192[.]0[.]2|198[.]51[.]100)[.]", begin) and self.connected(begin), limit)
        result = dict(case=name, variant=variant)
        got = self.lines(addresses, "inet (192[.]0[.]2|198[.]51[.]100)[.]", begin)
        joined = self.connected(begin)
        result["joined_ms"] = joined and round((joined[0] - begin) * 1000)
        result["address_ms"] = got[0][0] and round((got[0][0] - begin) * 1000) if got else None
        status = self.status()
        result["first_on"] = self.on(status.get("bssid"))
        assert address and result["first_on"] == "A"
        return self.roam(result, addresses)

    def close(self):
        self.echo("sh /etc/init.d/S41wifi stop; for p in /run/wifi/*.pid; do kill $(cat $p) 2>/dev/null; done; sleep 0.3; "
                  "for p in /run/wifi/wpa_supplicant.pid /run/wifi/udhcpc.pid; do [ ! -f $p ] || kill -9 $(cat $p) 2>/dev/null; done; true", False)
        for proc in self.procs + list(self.aps.values()):
            end(proc)
        self.procs, self.aps = [], {}
        self.a.sh("set -e; for d in apA apB apC; do ip link set $d down; done; "
                  "ip -4 addr flush dev br0; ip -4 addr flush dev apB; rm -f /run/leases /run/leases2 /run/dhcp.log /run/dnsmasq2.pid")


found = radios()
workers = [Worker(i, found[4 * i:4 * i + 4]) for i in range(WORKERS)]
listing = sh(f"nsenter -t {workers[0].e.pid} -n iw phy")
usable = [line for line in listing.splitlines() if re.match(r"\s*\* [0-9.]+ MHz", line) and "disabled" not in line]
print("domain:", sh(f"nsenter -t {workers[0].e.pid} -n iw reg get").split("\n")[:2],
      "channels a station may use:", len(usable), "without sending first:", sum("no IR" in line for line in usable), flush=True)
work = [(case, variant) for _ in range(RUNS) for case in cases.GROUPS[GROUP] for variant in VARIANTS]
assert GROUP == "roam"
jobs, results, lock = queue.Queue(), [], threading.Lock()
for item in work:
    jobs.put(item)


def trace_line(error):
    tb = error.__traceback__
    while tb.tb_next:
        tb = tb.tb_next
    return tb.tb_lineno


def loop(worker):
    while True:
        try:
            case, variant = jobs.get_nowait()
        except queue.Empty:
            return
        try:
            result = worker.run(case, variant)
        except Exception as error:
            result = dict(case=case, variant=variant, error=type(error).__name__, line=trace_line(error))
        try:
            worker.close()
        except Exception as error:
            result["close_error"] = type(error).__name__
        with lock:
            results.append(result)
            print(json.dumps(result), flush=True)


threads = [threading.Thread(target=loop, args=(w,)) for w in workers]
[t.start() for t in threads]
[t.join() for t in threads]
for worker in workers:
    worker.e.proc.kill()
    worker.a.proc.kill()
(OUT / "results.json").write_text(json.dumps(results, indent=1))


def span(rows, key):
    values = [r[key] for r in rows if r.get(key) is not None]
    text = f"{round(statistics.median(values))} / {max(values)}" if values else "-"
    return text if len(values) == len(rows) else f"{text} [{len(values)}/{len(rows)}]"


def seen(rows, key):
    return "".join(str(r.get(key) if r.get(key) is not None else "-") for r in rows)


keys = ["joined_ms", "address_ms", "named", "air_named", "named_first_ms", "home_address_ms", "disconnects", "failed", "gap_ms", "stall_ms", "again_ms", "rejoin_ms", "moved", "held_60", "move_ms", "back_ms", "restarted_ms", "renew_left", "address", "lock_share_permille", "lock_holds"]
print("\n| case | variant | n | " + " | ".join(keys) + " | first on | final on | net | provoked | state at 8 s |")
print("|" + "---|" * (len(keys) + 7))
for case in cases.GROUPS[GROUP]:
    for variant in VARIANTS:
        rows = [r for r in results if r["case"] == case and r["variant"] == variant and "error" not in r]
        print(f"| {case} | {variant} | {len(rows)} | " + " | ".join(span(rows, k) for k in keys)
              + f" | {seen(rows, 'first_on')} | {seen(rows, 'final_on')} | {seen(rows, 'net')} | {seen(rows, 'provoked')} | {seen(rows, 'state_at_8s')} |")
print()
for case in cases.GROUPS[GROUP]:
    for variant in VARIANTS:
        rows = [r for r in results if r["case"] == case and r["variant"] == variant]
        for key in sorted({k for r in rows for k in r if k.startswith(("flags_", "record", "heard_"))}):
            if key.startswith("heard_"):
                names = sorted({n for r in rows for n in r.get(key, {})})
                text = ", ".join(f"{n} {'/'.join(str(r.get(key, {}).get(n, 0)) for r in rows)}" for n in names) or "none"
            else:
                text = " ".join(str(r.get(key, "-")).replace(" ", "+") or "-" for r in rows)
            print(f"{case} {variant} {key}: {text}")
print("errors:", sum("error" in r or "close_error" in r for r in results))
for r in results:
    if "error" in r or "close_error" in r:
        print(r)

assert len(results) == len(work) and all(r.get("valid") and "close_error" not in r for r in results)
