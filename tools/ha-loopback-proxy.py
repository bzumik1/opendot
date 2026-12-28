import json
import os
import socket
import sys
import threading

failures = []


def thread_failed(arguments):
    failures.append(arguments.exc_type)
    threading.__excepthook__(arguments)
    os._exit(1)


class Proxy:
    def __init__(self, target):
        self.target = target
        self.flowing = threading.Event()
        self.flowing.set()
        self.accepting = True
        self.accepted = 0
        self.pairs = []
        self.listener = socket.create_server(("127.0.0.1", 0))
        self.port = self.listener.getsockname()[1]
        threading.Thread(target=self.serve, daemon=True).start()

    def serve(self):
        while True:
            client, _ = self.listener.accept()
            if not self.accepting:
                client.close()
                continue
            agent = socket.socket()
            agent.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 2048)
            try:
                agent.connect(("127.0.0.1", self.target))
            except OSError:
                client.close()
                continue
            for end in (client, agent):
                end.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            self.accepted += 1
            self.pairs.append((client, agent))
            for source, sink in ((client, agent), (agent, client)):
                threading.Thread(target=self.pump, args=(source, sink), daemon=True).start()

    def pump(self, source, sink):
        try:
            while True:
                self.flowing.wait()
                data = source.recv(2048)
                self.flowing.wait()
                if not data:
                    break
                sink.sendall(data)
        except OSError:
            pass
        for end in (source, sink):
            self.shut(end)

    @staticmethod
    def shut(end):
        try:
            end.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass

    def cut(self):
        for pair in self.pairs:
            for end in pair:
                self.shut(end)
        self.pairs.clear()

    def accept(self, accepting):
        self.accepting = accepting

    def answer(self, command):
        return {
            "port": lambda: self.port,
            "accepted": lambda: self.accepted,
            "accept": lambda: self.accept(True),
            "refuse": lambda: self.accept(False),
            "flow": self.flowing.set,
            "pause": self.flowing.clear,
            "cut": self.cut,
        }[command]()


if __name__ == "__main__":
    threading.excepthook = thread_failed
    proxy = Proxy(int(sys.argv[1]))
    for line in sys.stdin:
        print(json.dumps(proxy.answer(line.strip())), flush=True)
    sys.exit(1 if failures else 0)
