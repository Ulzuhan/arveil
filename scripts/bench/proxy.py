"""The network between the clients and the relay, under the test's control.

A TCP proxy that understands just enough WebSocket to handle whole messages:
it counts them, delays them, or holds them until the test decides. What they
say is encrypted and stays so.
"""
from contextlib import suppress
from dataclasses import dataclass
import queue
import socket
import threading
import time

TO_RELAY, TO_CLIENT = "to the relay", "to the client"
BINARY = 2
PATIENCE = 60  # seconds before a test that waits for nothing gives up


@dataclass
class Traffic:
    """What crossed since the last reset. Only binary messages count: the
    handshake of WebSocket, its pings and its closing are not the client's."""
    frames: int = 0  # sent by clients
    replies: int = 0  # sent by the relay
    bytes_to_relay: int = 0
    bytes_to_client: int = 0
    turns: int = 0  # times a client spoke after listening


@dataclass
class Message:
    """One whole WebSocket message, or whatever else crossed the wire."""
    link: "Link"
    direction: str
    data: bytes  # exactly as it was read; empty when that side finished
    binary: bool = False
    size: int = 0

    def forward(self):
        self.link.send(self)


class Reader:
    """Splits one side of a connection into messages, however it was cut into
    packets on the way."""

    def __init__(self, sock):
        self.sock = sock
        self.buffer = b""

    def _need(self, size):
        while len(self.buffer) < size:
            read = self.sock.recv(1 << 18)
            if not read:
                raise EOFError
            self.buffer += read

    def _take(self, size):
        taken, self.buffer = self.buffer[:size], self.buffer[size:]
        return taken

    def headers(self):
        """The HTTP request or response that opens a WebSocket."""
        while b"\r\n\r\n" not in self.buffer:
            self._need(len(self.buffer) + 1)
        return self._take(self.buffer.index(b"\r\n\r\n") + 4)

    def anything(self):
        """Whatever has been read, without looking for messages in it."""
        self._need(1)
        return self._take(len(self.buffer))

    def _frame(self):
        self._need(2)
        first, second = self.buffer[0], self.buffer[1]
        size, start = second & 0x7F, 2
        if size >= 126:
            start += 2 if size == 126 else 8
            self._need(start)
            size = int.from_bytes(self.buffer[2:start], "big")
        start += 4 if second & 0x80 else 0  # the mask of a client
        self._need(start + size)
        return first & 0x0F, bool(first & 0x80), size, self._take(start + size)

    def messages(self):
        """Yield (is binary, bytes of content, raw bytes) for each message. One
        may take several frames, with a ping in between."""
        raw, content, kind = b"", 0, None
        while True:
            opcode, last, size, data = self._frame()
            if opcode >= 8:
                yield False, size, data
                continue
            kind = opcode or kind
            raw, content = raw + data, content + size
            if last:
                yield kind == BINARY, content, raw
                raw, content, kind = b"", 0, None


class Link:
    """One connection of a client, and the one the proxy opened for it."""

    def __init__(self, proxy, client, relay):
        self.proxy = proxy
        self.sockets = {TO_RELAY: relay, TO_CLIENT: client}
        self.outgoing = {TO_RELAY: queue.Queue(), TO_CLIENT: queue.Queue()}
        for sock in (client, relay):
            sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        for direction, source in ((TO_RELAY, client), (TO_CLIENT, relay)):
            threading.Thread(target=self._read, args=(direction, source), daemon=True).start()
        threading.Thread(target=self._write_both, daemon=True).start()

    def send(self, message):
        due = time.monotonic() + self.proxy.delay[message.direction]
        self.outgoing[message.direction].put((due, message.data))

    def cut(self):
        for sock in self.sockets.values():
            with suppress(OSError):
                sock.shutdown(socket.SHUT_RDWR)

    def _read(self, direction, source):
        reader = Reader(source)
        try:
            opening = reader.headers()
            self.proxy.arrived(Message(self, direction, opening))
            if direction == TO_CLIENT and b" 101 " not in opening.split(b"\r\n")[0]:
                while True:  # not a WebSocket after all: hand over the answer
                    self.proxy.arrived(Message(self, direction, reader.anything()))
            for binary, size, raw in reader.messages():
                self.proxy.arrived(Message(self, direction, raw, binary, size))
        except (EOFError, OSError):
            self.proxy.arrived(Message(self, direction, b""))

    def _write_both(self):
        other = threading.Thread(target=self._write, args=(TO_CLIENT,), daemon=True)
        other.start()
        self._write(TO_RELAY)
        other.join()
        for sock in self.sockets.values():
            sock.close()

    def _write(self, direction):
        sock = self.sockets[direction]
        while True:
            due, data = self.outgoing[direction].get()
            time.sleep(max(0, due - time.monotonic()))
            try:
                if not data:
                    sock.shutdown(socket.SHUT_WR)
                    return
                sock.sendall(data)
            except OSError:
                if not data:
                    return


class Proxy:
    """`port` is the only address of the relay that clients are given."""

    def __init__(self):
        self.target = None  # the port of the relay, which changes when it restarts
        self.delay = {TO_RELAY: 0.0, TO_CLIENT: 0.0}  # seconds
        self.traffic = Traffic()
        self.listening = True  # whether the last one to speak was the relay
        self.held = None  # a queue while the test decides message by message
        self.down = self.closed = False
        self.links = []
        self.lock = threading.Lock()
        self.server = socket.create_server(("127.0.0.1", 0), backlog=64)
        self.server.settimeout(0.05)  # how long it takes to see that it was closed
        self.port = self.server.getsockname()[1]
        self.acceptor = threading.Thread(target=self._accept, daemon=True)
        self.acceptor.start()

    def reset(self):
        """Start counting again."""
        with self.lock:
            self.traffic, self.listening = Traffic(), True

    def cut(self):
        """Break every connection and refuse new ones until `restore`. What
        is being held is never delivered."""
        with self.lock:
            self.down, links, self.links = True, self.links, []
        for link in links:
            link.cut()

    def restore(self):
        with self.lock:
            self.down = False

    def hold(self):
        """From now on nothing crosses until the test asks for it with `next`
        and calls `forward`."""
        with self.lock:
            self.held = queue.Queue()

    def next(self):
        """The next binary message in either direction, still undelivered, or
        None when the command being followed has ended (see `finish`). The
        rest (handshake, pings, the end of a connection) goes through."""
        while True:
            try:
                message = self.held.get(timeout=PATIENCE)
            except queue.Empty:
                raise TimeoutError(f"nothing crossed the network in {PATIENCE} seconds") from None
            if message is None or message.binary:
                return message
            message.forward()

    def finish(self):
        with self.lock:
            if self.held is not None:
                self.held.put(None)

    def release(self):
        """Stop holding, and deliver what nobody decided about."""
        with self.lock:
            held, self.held = self.held, None
            while not held.empty():
                message = held.get()
                if message is not None:
                    message.forward()

    def close(self):
        self.cut()
        # Closing a socket does not wake the thread that waits in its accept,
        # and on macOS may wait for it for ever. So the thread ends first.
        self.closed = True
        self.acceptor.join(PATIENCE)
        self.server.close()

    def _accept(self):
        while not self.closed:
            try:
                client, _ = self.server.accept()
            except (TimeoutError, ConnectionError):  # nobody, or somebody who left
                continue
            with self.lock:
                relay = None
                try:
                    if self.down or self.target is None:
                        raise ConnectionRefusedError
                    relay = socket.create_connection(("127.0.0.1", self.target))
                    self.links.append(Link(self, client, relay))
                except OSError:  # the client finds nobody there, or has left
                    for sock in (client, relay):
                        if sock is not None:
                            sock.close()

    def arrived(self, message):
        with self.lock:
            if message.binary:
                self._count(message)
            if self.held is None:
                message.forward()
            else:
                self.held.put(message)

    def _count(self, message):
        count = self.traffic
        if message.direction == TO_RELAY:
            count.frames += 1
            count.bytes_to_relay += message.size
            count.turns += self.listening
        else:
            count.replies += 1
            count.bytes_to_client += message.size
        self.listening = message.direction == TO_CLIENT
