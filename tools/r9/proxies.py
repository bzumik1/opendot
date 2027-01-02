import asyncio
import os
import pathlib
import subprocess
import sys

from lab import CORE, Lab, WORK, now, prepare, sh, spread, until

HOST = "http://198.18.0.1:9000"
SERVICES = []
FOLDER = WORK / "certs"
SITES = {
    "nginx": "198.18.0.11", "rsa": "198.18.0.11", "cross": "198.18.0.11", "port": "198.18.0.11", "loop": "198.18.0.11", "other": "198.18.0.11",
    "npm": "198.18.0.12", "caddy": "198.18.0.13", "haproxy": "198.18.0.14", "apache": "198.18.0.15",
}
HEAD = "proxy_set_header Host $http_host; proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for; proxy_set_header X-Forwarded-Proto $scheme;"


def name(site):
    return f"{site}.home.test"


def leaf(target, key, parent, text, subject):
    (FOLDER / f"{target}.cnf").write_text(text)
    sh("openssl", "req", "-new", *key, "-nodes", "-keyout", FOLDER / f"{target}.key", "-out", FOLDER / f"{target}.csr", "-subj", f"/CN={subject}")
    sh("openssl", "x509", "-req", "-in", FOLDER / f"{target}.csr", "-CA", FOLDER / f"{parent}.pem", "-CAkey", FOLDER / f"{parent}.key", "-CAcreateserial", "-days", "30", "-extfile", FOLDER / f"{target}.cnf", "-out", FOLDER / f"{target}.pem")


def authority(target, key, parent=None):
    text = "basicConstraints=critical,CA:true\nkeyUsage=critical,keyCertSign,cRLSign\nsubjectKeyIdentifier=hash\n"
    if parent:
        return leaf(target, key, parent, text + "authorityKeyIdentifier=keyid\n", target)
    (FOLDER / "root.cnf").write_text(f"[req]\ndistinguished_name=dn\nx509_extensions=v3\nprompt=no\n[dn]\nCN={target}\n[v3]\n{text}")
    sh("openssl", "req", "-x509", *key, "-nodes", "-days", "30", "-keyout", FOLDER / f"{target}.key", "-out", FOLDER / f"{target}.pem", "-config", FOLDER / "root.cnf")


def certificates():
    FOLDER.mkdir()
    rsa = lambda bits: ["-newkey", f"rsa:{bits}"]
    curve = lambda kind: ["-newkey", "ec", "-pkeyopt", f"ec_paramgen_curve:{kind}"]
    authority("rootrsa", rsa(4096))
    authority("rootec", curve("secp384r1"))
    authority("middlersa", rsa(2048), "rootrsa")
    authority("middleec", curve("secp384r1"), "rootec")
    authority("middlenext", curve("secp384r1"), "rootec")
    authority("young", curve("secp384r1"), "rootrsa")
    authority("middleyoung", curve("secp384r1"), "young")
    server = lambda site: f"basicConstraints=critical,CA:false\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=serverAuth,clientAuth\nsubjectAltName=DNS:{name(site)}\nsubjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid\n"
    for site in SITES:
        parent = {"rsa": "middlersa", "cross": "middleyoung"}.get(site, "middleec")
        leaf(site, rsa(2048) if site == "rsa" else curve("prime256v1"), parent, server(site), name(site))
        chain = [site, parent] + (["young"] if site == "cross" else [])
        (FOLDER / f"{site}.full").write_text("".join((FOLDER / f"{part}.pem").read_text() for part in chain))
        (FOLDER / f"{site}.both").write_text((FOLDER / f"{site}.full").read_text() + (FOLDER / f"{site}.key").read_text())
    (FOLDER / "roots.pem").write_text((FOLDER / "rootrsa.pem").read_text() + (FOLDER / "rootec.pem").read_text())
    for target in ("roots.pem", "nginx.full"):
        (FOLDER / target).chmod(0o644)


def nginx(label, servers, options=""):
    config = FOLDER / f"nginx-{label}.conf"
    config.write_text(
        f"user root;\ndaemon off;\npid {FOLDER}/nginx-{label}.pid;\nerror_log {WORK}/out/nginx-{label}.log info;\nevents {{ }}\n"
        f"http {{\naccess_log {WORK}/out/nginx-{label}-access.log;\nproxy_temp_path {FOLDER}/temp-{label};\nclient_body_temp_path {FOLDER}/body-{label};\n{options}\n" + "\n".join(servers) + "\n}\n"
    )
    print(sh("nginx", "-t", "-c", config, check=False), flush=True)
    SERVICES.append(subprocess.Popen(["nginx", "-c", str(config)], stderr=open(WORK / f"out/nginx-{label}-start.log", "w")))


def proxies():
    sh("systemctl", "stop", "nginx", "caddy", "haproxy", "apache2", check=False)
    for address in sorted(set(SITES.values())):
        sh("ip", "addr", "add", f"{address}/16", "dev", "jbr")
    sh("iptables", "-I", "FORWARD", "-d", "192.0.2.0/24", "-j", "DROP")
    back = f"http://{CORE}:8123"
    app = lambda site, listen: (
        f"server {{ server_name {name(site)}; listen {listen} ssl; http2 on; ssl_certificate {FOLDER}/{site}.full; ssl_certificate_key {FOLDER}/{site}.key; "
        f"ssl_session_timeout 1d; ssl_session_cache shared:MozSSL:10m; ssl_session_tickets off; ssl_protocols TLSv1.2 TLSv1.3; proxy_buffering off; "
        f'add_header Strict-Transport-Security "max-age=31536000; includeSubDomains" always; '
        f'location / {{ proxy_pass {back}; {HEAD} proxy_redirect http:// https://; proxy_http_version 1.1; proxy_set_header Upgrade $http_upgrade; proxy_set_header Connection $connection_upgrade; }} }}'
    )
    upgrade = "map_hash_bucket_size 128; server_tokens off; server_names_hash_bucket_size 128;\nmap $http_upgrade $connection_upgrade { default upgrade; '' close; }"
    first = SITES["nginx"]
    version = subprocess.run(["nginx", "-v"], capture_output=True, text=True).stderr
    print(version, flush=True)
    servers = [app(site, f"{first}:{8443 if site == 'port' else 443}") for site, address in SITES.items() if address == first]
    servers.append(f"server {{ server_name {name('nginx')}; listen {first}:80; return 301 https://$host$request_uri; }}")
    buffered = (
        f"server {{ server_name {name('npm')}; listen {SITES['npm']}:443 ssl; http2 on; ssl_certificate {FOLDER}/npm.full; ssl_certificate_key {FOLDER}/npm.key; "
        f"location / {{ proxy_pass {back}$request_uri; {HEAD} proxy_set_header X-Real-IP $remote_addr; }} }}"
    )
    if "1.24" in version:
        servers = [server.replace("ssl; http2 on;", "ssl http2;") for server in servers]
        buffered = buffered.replace("ssl; http2 on;", "ssl http2;")
    nginx("app", servers, upgrade)
    nginx("npm", [buffered], "sendfile on; tcp_nopush on; tcp_nodelay on; keepalive_timeout 90s; proxy_connect_timeout 90s; proxy_send_timeout 90s; proxy_read_timeout 90s; gzip on; proxy_http_version 1.1; proxy_set_header Accept-Encoding \"\"; proxy_cache off;")
    (FOLDER / "Caddyfile").write_text(f"{{\n admin off\n auto_https disable_redirects\n}}\nhttps://{name('caddy')} {{\n bind {SITES['caddy']}\n tls {FOLDER}/caddy.full {FOLDER}/caddy.key\n reverse_proxy {CORE}:8123\n}}\n")
    SERVICES.append(subprocess.Popen(["caddy", "run", "--config", str(FOLDER / "Caddyfile"), "--adapter", "caddyfile"], env={**os.environ, "HOME": "/root"}, stderr=open(WORK / "out/caddy.log", "w")))
    (FOLDER / "haproxy.cfg").write_text(
        "global\n log stdout format raw daemon\ndefaults\n log global\n mode http\n option httplog\n option forwardfor\n timeout connect 5000\n timeout client 50000\n timeout server 50000\n"
        f"frontend home\n bind {SITES['haproxy']}:443 ssl crt {FOLDER}/haproxy.both alpn h2,http/1.1\n http-request set-header X-Forwarded-Proto https\n default_backend core\nbackend core\n server core {CORE}:8123\n"
    )
    SERVICES.append(subprocess.Popen(["haproxy", "-db", "-f", str(FOLDER / "haproxy.cfg")], stdout=open(WORK / "out/haproxy.log", "w"), stderr=subprocess.STDOUT))
    modules = "".join(f"LoadModule {module}_module /usr/lib/apache2/modules/mod_{module}.so\n" for module in ("mpm_event", "authz_core", "proxy", "proxy_http", "proxy_wstunnel", "ssl", "socache_shmcb", "headers"))
    (FOLDER / "apache.conf").write_text(
        f"ServerRoot /etc/apache2\nServerName {name('apache')}\nPidFile {FOLDER}/apache.pid\nErrorLog {WORK}/out/apache.log\nTimeout 300\nKeepAlive On\n{modules}Listen {SITES['apache']}:443\n"
        f"<VirtualHost {SITES['apache']}:443>\nServerName {name('apache')}\nSSLEngine on\nSSLCertificateFile {FOLDER}/apache.full\nSSLCertificateKeyFile {FOLDER}/apache.key\n"
        f"ProxyPreserveHost On\nProxyPass / {back}/\nProxyPassReverse / {back}/\n</VirtualHost>\n"
    )
    SERVICES.append(subprocess.Popen(["apache2", "-X", "-f", str(FOLDER / "apache.conf")], stderr=open(WORK / "out/apache-start.log", "w")))
    SERVICES.append(subprocess.Popen([sys.executable, str(pathlib.Path(__file__).with_name("sources.py")), str(WORK / "media")]))


class Home(Lab):
    def network(self):
        super().network()
        proxies()

    async def url(self, internal, external=None):
        await self.core(f"await hass.config.async_update(internal_url={internal!r}, external_url={external!r})")


def ms(end, begin):
    return None if end is None or begin is None else (end - begin) * 1000


def first(echo, since, low, high, end=1e18):
    return next((max(at, since) for at, tone, _, span in echo.waves(since, end) if at + 0.001 >= since and low <= tone <= high), None)


def heard(echo, since, end, low, high):
    return sum(span for _, tone, _, span in echo.waves(since, end) if low <= tone <= high)


def gap(echo, since, end):
    waves = [wave for wave in echo.waves(since, end) if wave[0] >= since]
    return max((after[0] - before[0] - before[3] for before, after in zip(waves, waves[1:])), default=None)


def notes(echo, since, *words):
    words = words or ("ended (", "refused", "failed", "approved", "asking again", "is back", "not played", "going on", "silent")
    return [line for at, line in list(echo.lines) if at >= since and not line.startswith("lab: w") and any(word in line for word in words)]


def sources(*sites):
    words = []
    for site in sites:
        port = ":8443" if site == "port" else ""
        words += ["--announce-source", f"https://{name(site)}{port}/api/tts_proxy/", "--announce-source", f"https://{name(site)}{port}/api/esphome/ffmpeg_proxy/"]
        words += ["--announce-address", f"{name(site)}={SITES[site]}"]
    return words


async def opened(label, count, binary="agent", voice="synthetic", sites=(), extra=None):
    certificates()
    lab = Home(label)
    lab.http = "  use_x_forwarded_for: true\n  trusted_proxies: [198.18.0.0/16]\n"
    lab.hosts = [f"{name(site)}:{'192.0.2.1' if site == 'loop' else address}" for site, address in SITES.items()]
    lab.extra = ["--announce-ca", str(FOLDER / "roots.pem"), *sources(*sites)]
    await lab.open(count, binary=binary, voice=voice)
    await lab.page()
    for echo in lab.echoes:
        await lab.call("media_player", "volume_set", echo.player, volume_level=0.5)
    return lab


def play(lab, echo, url, **data):
    return lab.call("media_player", "play_media", echo.player, media_content_id=url, media_content_type="music", **data)


async def pauses(kind, binary, lengths):
    shapes = ["http, no proxy", "nginx", "npm", "caddy", "haproxy", "apache"]
    lab = await opened(f"pauses-{kind}-{binary}", 5 * len(shapes), binary, sites=shapes[1:])
    groups = {shape: lab.echoes[5 * index:5 * index + 5] for index, shape in enumerate(shapes)}
    table = {}
    for turn, length in enumerate(lengths):
        begun = now()
        for shape, echoes in groups.items():
            await lab.url("http://127.0.0.1:8123" if shape.startswith("http,") else f"https://{name(shape)}")
            since = now()
            for echo in echoes:
                await play(lab, echo, f"{HOST}/chirp.mp3" if kind == "file" else f"{HOST}/station.mp3?id={turn}-{echo.number}&drop=99999&away=0&how=close")
            for echo in echoes:
                if await until(lambda: first(echo, since, 380, 2300), 20, f"{echo.space} {shape}: sound") is None:
                    print(notes(echo, since), flush=True)
        await asyncio.sleep(8)
        stop = now()
        for echo in lab.echoes:
            await lab.call("media_player", "media_pause", echo.player)
        await asyncio.sleep(max(0, stop + length - now()))
        for echo in lab.echoes:
            echo.resumed = now()
            await lab.call("media_player", "media_play", echo.player)
        await asyncio.sleep(40)
        for shape, echoes in groups.items():
            rows = []
            for echo in echoes:
                end = echo.resumed + 38
                row = {
                    "on": heard(echo, end - 3, end, 380, 2300) > 2, "sound": ms(first(echo, echo.resumed, 380, 2300), echo.resumed),
                    "heard": heard(echo, echo.resumed, end, 380, 2300), "gap": gap(echo, echo.resumed, end), "notes": notes(echo, stop),
                    "state": next((state["state"] for _, entity, state in reversed(lab.pushed) if entity == echo.player and state), None),
                }
                lab.result("pause", kind=kind, binary=binary, shape=shape, length=length, echo=echo.number, **row)
                rows.append(row)
            line = (
                f"{kind}, {binary}, pause {length} s, {shape:14} goes on {sum(row['on'] for row in rows)}/{len(rows)} | play to sound ms {spread([row['sound'] for row in rows])} | "
                f"heard of 38 s {spread([row['heard'] for row in rows])} | longest gap s {spread([row['gap'] for row in rows])} | {[row['state'] for row in rows]} {rows[0]['notes'][-3:]}"
            )
            table[length, shape] = line
            print(line, flush=True)
        for echo in lab.echoes:
            await lab.call("media_player", "media_stop", echo.player)
        print(f"round of {length} s took {now() - begun:.0f} s", flush=True)
        await asyncio.sleep(2)
    print("\n== all\n" + "\n".join(table.values()), flush=True)
    await lab.close()


async def urls():
    lab = await opened("urls", 6, voice="simulated-ul9", sites=("nginx", "rsa", "cross", "port", "loop", "npm", "caddy"))
    for echo in lab.echoes:
        await echo.until("signalling verified")
    await lab.core("""
from homeassistant.components.assist_pipeline import async_get_pipelines
from homeassistant.components.assist_pipeline.const import DOMAIN
store = hass.data[DOMAIN].pipeline_store
[item] = [item for item in store.async_items() if item.tts_engine == "tts.opendot_test_tts"]
store.async_set_preferred_item(item.id)
""")
    await lab.core('hass.data["journey_tts"] = {"seconds": 1}')
    await asyncio.sleep(2)
    full = lambda site: f"https://{name(site)}"
    cases = {
        "neither set": (None, None, None),
        "internal = http and the address": (f"http://{CORE}:8123", None, None),
        "control: http on this machine": ("http://127.0.0.1:8123", None, None),
        "nginx app, ECDSA with intermediate": (full("nginx"), full("nginx"), None),
        "nginx app, RSA with intermediate": (full("rsa"), None, None),
        "nginx app, chain of 4, new root signed by the old": (full("cross"), None, None),
        "nginx as in Nginx Proxy Manager, buffering": (full("npm"), None, None),
        "Caddy": (full("caddy"), None, None),
        "nginx app, port 8443": (full("port") + ":8443", None, None),
        ":443 and a capital letter in the URL": ("https://Nginx.home.test:443/", None, None),
        "only the external URL set": (None, full("nginx"), None),
        "internal http name that redirects to https": (f"http://{name('nginx')}", None, None),
        "Core cannot reach its own name": (full("loop"), None, None),
        "URL changed to a name not approved": (full("other"), None, None),
        "URL changed back": (full("nginx"), None, None),
    }
    serial = 0
    for title, (internal, external, _) in cases.items():
        await lab.url(internal, external)
        shown = await lab.core("from homeassistant.helpers.network import get_url\nreturn get_url(hass)")
        print(f"\n== {title}: Core gives {shown}", flush=True)
        for action in ("announce with chime", "announce without chime", "tts.speak", "media", "voice"):
            serial += 1

            async def one(echo):
                text = f"hz3000 {serial} {echo.number}"
                since = now()
                wait = 12 if "cannot reach" in title else 5
                if action == "voice":
                    echo.say("panel tap action")
                    if not await echo.until("streaming", since, 5):
                        return {"ok": False, "sound": None, "answer": None, "error": "no run", "notes": notes(echo, since)}
                    await asyncio.sleep(0.4)
                    echo.say("say 1")
                    mark = await echo.until("event tts-end", since, 12)
                    await until(lambda: True if notes(echo, since, "answer reported", "ended (", "refused") else None, 12, f"{echo.space} answer")
                    await asyncio.sleep(1.2)
                    return {"ok": heard(echo, since, now(), 2900, 3100) > 0.8, "sound": ms(first(echo, since, 2900, 3100), mark), "answer": None, "error": None, "notes": notes(echo, since)}
                if action.startswith("announce"):
                    task = asyncio.create_task(lab.call("assist_satellite", "announce", echo.assist, message=text, preannounce="with " in action))
                elif action == "media":
                    task = asyncio.create_task(play(lab, echo, f"{HOST}/tone3.mp3"))
                else:
                    task = asyncio.create_task(lab.ask(type="call_service", domain="tts", service="speak", target={"entity_id": "tts.opendot_test_tts"}, service_data={"media_player_entity_id": echo.player, "message": text}))
                sound = await until(lambda: first(echo, since, 2900, 3100), wait, f"{echo.space} {title}, {action}")
                await asyncio.sleep(2.2 if sound else 0)
                done, _ = await asyncio.wait([task], timeout=8)
                answer = task.result() if done else None
                row = {"ok": heard(echo, since, now(), 2900, 3100) > 0.8, "sound": ms(sound, since), "answer": ms(answer[0], since) if answer else None, "error": (answer[1].get("error") or {}).get("message") if answer else "no answer", "notes": notes(echo, since)}
                if action == "media":
                    await lab.call("media_player", "media_stop", echo.player)
                return row

            rows = await asyncio.gather(*(one(echo) for echo in lab.echoes))
            for echo, row in zip(lab.echoes, rows):
                lab.result("url", title=title, action=action, echo=echo.number, **row)
            print(f"{title:50} {action:24} heard {sum(row['ok'] for row in rows)}/{len(rows)} | to sound ms {spread([row['sound'] for row in rows])} | service answers ms {spread([row['answer'] for row in rows])} | {rows[0]['error']} | {sorted({line for row in rows for line in row['notes']})[:4]}", flush=True)
            await asyncio.sleep(0.5)
    await lab.close()


JOBS = {
    "urls": urls,
    "file": lambda binary: pauses("file", binary, (45, 75, 150)),
    "radio": lambda binary: pauses("radio", binary, (75, 150, 300)),
}

if __name__ == "__main__":
    prepare()
    try:
        asyncio.run(JOBS[sys.argv[1]](*sys.argv[2:]))
    finally:
        for process in SERVICES:
            process.kill()
