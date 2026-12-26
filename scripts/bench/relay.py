"""A real relay in a temporary directory, which a test can stop and restore."""
from contextlib import closing, contextmanager
from pathlib import Path
import re
import shutil
import sqlite3
import subprocess
import threading
import time

START_TIMEOUT = 30
STOP_TIMEOUT = 30


class Relay:
    def __init__(self, binary, directory, proxy, sweep="1h"):
        self.binary, self.directory, self.proxy, self.sweep = binary, Path(directory), proxy, sweep
        self.data = self.directory / "relay"
        self.process = None
        self.bootstrap = None
        self.log = []

    def start(self):
        """Start it with the data it has. Clients only learn the address of the
        proxy, so everything they do goes through it."""
        self.log = []
        ready = threading.Event()
        # Port 0: the relay takes a free one and says which.
        self.process = subprocess.Popen(
            [self.binary, "-data-dir", self.data, "-listen", "127.0.0.1:0", "-sweep-interval", self.sweep,
             "-advertise", f"lan=ws://127.0.0.1:{self.proxy.port}/v1/channel"],
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace")
        self.reader = threading.Thread(target=self._read, args=(self.process, ready), daemon=True)
        self.reader.start()
        if not ready.wait(START_TIMEOUT) or self.proxy.target is None:
            self._end()
            raise RuntimeError(f"the relay did not start; it said:\n{self._last_words()}")
        self.started = int(time.time())

    def _read(self, process, ready):
        for line in process.stdout:
            self.log.append(line)
            if line.startswith("bootstrap: "):
                self.bootstrap = line.removeprefix("bootstrap: ").strip()
            if address := re.search(r"\blistening on 127\.0\.0\.1:(\d+)", line):
                self.proxy.target = int(address[1])
                ready.set()
        ready.set()  # it ended

    def _last_words(self):
        return redact("".join(self.log), self.directory)

    def stop(self):
        """Stop it. It has to be there: a relay that ended by itself is an
        error of its own, whatever the scenario was about."""
        if self.process is None:
            return
        alone = self.process.poll()
        self._end()
        if alone is not None:
            raise RuntimeError(f"the relay ended by itself ({alone}); it said:\n{self._last_words()}")

    def _end(self):
        process, self.process = self.process, None
        self.proxy.target = None
        process.terminate()
        try:
            process.wait(STOP_TIMEOUT)
        finally:
            process.kill()
            process.wait()
            self.reader.join()
            process.stdout.close()

    @contextmanager
    def stopped(self):
        self.stop()
        yield
        self.start()

    def save(self, name):
        """Copy its data, as an operator who makes a backup."""
        with self.stopped():
            shutil.copytree(self.data, self.directory / f"copy-{name}")

    def go_back(self, name):
        """Return to a copy: the relay forgets everything since."""
        with self.stopped():
            # A relay numbers its queues from the second it starts in, so that
            # a copy never repeats a number. No real restoration fits in the
            # second of the previous start; a test does.
            while int(time.time()) <= self.started:
                time.sleep(0.05)
            shutil.rmtree(self.data)
            shutil.copytree(self.directory / f"copy-{name}", self.data)

    @contextmanager
    def edit(self):
        """Its database, with the relay stopped: to fill a mailbox, or to let
        time pass by changing the dates. No clock is moved."""
        with self.stopped(), closing(sqlite3.connect(self.data / "realm.db")) as db:
            with db:
                yield db

    def queued(self, mailbox):
        """How many envelopes wait in a mailbox, without those that expired."""
        with closing(sqlite3.connect(f"file:{self.data}/realm.db?mode=ro", uri=True)) as db:
            return db.execute("SELECT COUNT(*) FROM queued_envelopes WHERE mailbox_id = ? AND expires_at > ?",
                              (mailbox, time.time())).fetchone()[0]

    def expire(self, mailbox):
        """What waits in a mailbox reaches its end before anybody reads it."""
        with self.edit() as db:
            if not db.execute("UPDATE queued_envelopes SET expires_at = 1 WHERE mailbox_id = ?",
                              (mailbox,)).rowcount:
                raise RuntimeError("nothing was waiting in that mailbox")

    def fill(self, mailbox, envelopes=4000):
        """Leave a mailbox as a device that is never turned on does. The
        default is the most that any relay so far accepts in one."""
        with self.edit() as db:
            first = db.execute("SELECT next_seq FROM mailboxes WHERE mailbox_id = ?", (mailbox,)).fetchone()[0]
            db.executemany(
                "INSERT INTO queued_envelopes (row_id, mailbox_id, seq, delivery_id, body_hash, hpke_enc, ciphertext,"
                " expires_at) VALUES (abs(random()), ?, ?, randomblob(16), x'00', x'00', x'00', 4102444800)",
                ((mailbox, first + i) for i in range(envelopes)))
            db.execute("UPDATE mailboxes SET next_seq = ? WHERE mailbox_id = ?", (first + envelopes, mailbox))

    def invite(self):
        result = subprocess.run([self.binary, "invite", "-data-dir", self.data],
                                capture_output=True, text=True, timeout=START_TIMEOUT)
        if result.returncode:
            raise RuntimeError("the relay gave no invitation: " + redact(result.stderr, self.directory))
        return re.search(r"^invite: (\S+)$", result.stdout, re.M)[1]


def redact(output, directory):
    """The last lines of a command, without anything that opens a door: its
    output may hold invitations, links, codes and paths."""
    for pattern, mark in (
        (re.escape(str(directory)), "<directory>"),
        (r"\barveil-[a-z-]+:\S+", "<connection data>"),
        (r"\b(?:https?|wss?)://\S+", "<address>"),
        (r"(?im)^(.*\b(?:invite|secret|code|number|request|grant|route|card|link):\s*).+$", r"\1<hidden>"),
        (r"\b[0-9a-fA-F]{16,}\b", "<id>"),
        (r"\b\d{3} \d{3}\b", "<number>"),
    ):
        output = re.sub(pattern, mark, output)
    return "\n".join(output.strip().splitlines()[-12:])
