#!/usr/bin/env python3
import http.server
import os
import ssl
import subprocess
import sys
import time

root, state = sys.argv[1:3]
cert = sys.argv[3] if len(sys.argv) > 3 else None


def take_fault():
    path = os.path.join(state, "faults")
    with open(path) as f:
        faults = f.read().split()
    if not faults:
        return "ok"
    with open(path, "w") as f:
        f.write(" ".join(faults[1:]))
    return faults[0]


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def serve(self):
        body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
        path, _, query = self.path.partition("?")
        with open(os.path.join(state, "requests"), "a") as f:
            f.write(f"{self.command} {path}\n")
        fault = take_fault()
        if fault == "drop":
            self.close_connection = True
            self.connection.close()
            return
        if fault == "hang":
            time.sleep(30)
            return
        if fault.isdigit():
            self.send_response(int(fault))
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        env = dict(
            os.environ,
            GIT_PROJECT_ROOT=root,
            GIT_HTTP_EXPORT_ALL="1",
            PATH_INFO=path,
            QUERY_STRING=query,
            REQUEST_METHOD=self.command,
            CONTENT_TYPE=self.headers.get("Content-Type", ""),
            CONTENT_LENGTH=str(len(body)),
            HTTP_CONTENT_ENCODING=self.headers.get("Content-Encoding", ""),
            GIT_PROTOCOL=self.headers.get("Git-Protocol", ""),
        )
        reply = subprocess.run(["git", "http-backend"], input=body, env=env, stdout=subprocess.PIPE).stdout
        head, _, data = reply.partition(b"\r\n\r\n")
        fields = [line.split(": ", 1) for line in head.decode().split("\r\n")]
        status = next((int(v.split()[0]) for k, v in fields if k == "Status"), 200)
        self.send_response(status)
        for key, value in fields:
            if key != "Status":
                self.send_header(key, value)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    do_GET = do_POST = serve


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
server.daemon_threads = True
if cert:
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(cert, cert + ".key")
    server.socket = context.wrap_socket(server.socket, server_side=True)
with open(os.path.join(state, "port.new"), "w") as f:
    f.write(str(server.server_port))
os.rename(os.path.join(state, "port.new"), os.path.join(state, "port"))
server.serve_forever()
