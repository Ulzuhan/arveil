"""Several people and one relay: the commands a scenario is written with.

The relay and the CLI are programs from outside: the bench only runs them, so
one scenario can mix published and new versions.
"""
import atexit
from contextlib import closing, suppress
from dataclasses import dataclass
import os
from pathlib import Path
import re
import shutil
import sqlite3
import subprocess
import tempfile
import threading

from pending import Scenario
from proxy import TO_CLIENT, Proxy
from relay import Relay, redact

ROOT = Path(__file__).resolve().parents[2]
COMMAND_TIMEOUT = 120
PANIC = 101  # how a Rust program ends when it panics


def program(variable, default):
    """The program a variable names, or the one this checkout builds. It has
    to be there: a scenario that did not run says nothing."""
    path = Path(os.environ.get(variable) or ROOT / default)
    if not path.is_file() or not os.access(path, os.X_OK):
        raise FileNotFoundError(f"{path} is missing. Build it (make bench does) or set {variable}.")
    return path


@dataclass
class Output:
    """What a command printed, and whether it succeeded."""
    ok: bool
    text: str
    shown: str  # without anything private, for a failure message

    def values(self, name):
        """What follows `name: ` in each line that starts so."""
        return re.findall(rf"^{re.escape(name)}: (.*)$", self.text, re.M)

    def value(self, name):
        found = self.values(name)
        if not found:
            raise RuntimeError(f"no line starts with '{name}: ' in:\n{self.shown}")
        return found[0]

    @property
    def messages(self):
        return self.values("message")

    @property
    def synced(self):
        """Envelopes read, new ones and those acknowledged."""
        counts = re.fullmatch(r"(\d+) envelope\(s\), (\d+) new, (\d+) acked", self.value("synced"))
        return tuple(int(n) for n in counts.groups())


class Profile:
    """One device: a profile of the CLI in a directory of its own."""

    def __init__(self, rig, name, cli):
        self.rig, self.name, self.cli = rig, name, cli
        self.directory = rig.directory / name
        self.route = None

    # A route is arveil-route:v1:identity:device:credential:root:mailbox:…
    @property
    def identity(self):
        return bytes.fromhex(self.route.split(":")[2])

    @property
    def device(self):
        return self.route.split(":")[3]

    @property
    def mailbox(self):
        return bytes.fromhex(self.route.split(":")[6])

    @property
    def waiting(self):
        """How many envelopes the relay holds for this device."""
        return self.rig.relay.queued(self.mailbox)

    def command(self, *words):
        """The arguments of a command. RELAY stands for the bootstrap."""
        words = [self.rig.relay.bootstrap if word is RELAY else str(word) for word in words]
        return [self.cli, *words, "--data-dir", self.directory]

    def run(self, *words, ok=True, env=None):
        """Run a command, which has to succeed unless `ok` is None. Then it
        may refuse, but not crash."""
        try:
            done = subprocess.run(self.command(*words), stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                  timeout=COMMAND_TIMEOUT, env=self.rig.environment(env))
        except subprocess.TimeoutExpired as late:  # it would show every argument
            output = self.rig.output(None, late.stdout or b"")
            raise RuntimeError(f"{self.name}: '{words_shown(words)}' did not end:\n{output.shown}") from None
        output = self.rig.output(done.returncode, done.stdout)
        if done.returncode < 0 or done.returncode == PANIC:
            raise RuntimeError(f"{self.name}: '{words_shown(words)}' crashed ({done.returncode}):\n{output.shown}")
        if ok and not output.ok:
            raise RuntimeError(f"{self.name}: '{words_shown(words)}' failed:\n{output.shown}")
        return output

    def start(self, *others, **options):
        """Start a conversation, and return its id."""
        before = set(self.conversations)
        self.run("chat", "start", RELAY, *(other.route for other in others), **options)
        return next(group for group in self.conversations if group not in before)

    def send(self, text, group=None, **options):
        return self.run("chat", "send", RELAY, text, *(("--group", group) if group else ()), **options)

    def sync(self, **options):
        return self.run("chat", "sync", RELAY, **options)

    def add(self, other, **options):
        return self.run("chat", "add", RELAY, other.route, **options)

    def remove(self, other, **options):
        """Take a retired device out of a conversation, by hand."""
        return self.run("chat", "remove", RELAY, other.device, **options)

    def revoke(self, other, **options):
        """Retire another device of the same person."""
        return self.run("device", "revoke", RELAY, other.device, **options)

    @property
    def conversations(self):
        return re.findall(r"^([0-9a-f]{16,}) \(", self.run("chat", "list").text, re.M)

    @property
    def history(self):
        """The texts of every conversation, sent and received, in order."""
        return re.findall(r"^  \[ *(?:sent|received)\] (.*)$", self.run("chat", "history").text, re.M)

    def query(self, sql, *values):
        """Read the database of this device, even while a command runs."""
        with closing(sqlite3.connect(f"file:{self.directory}/client.db?mode=ro", uri=True)) as db:
            return db.execute(sql, values).fetchall()

    def change(self, sql, *values):
        """Write in that database what another version could have left."""
        with closing(sqlite3.connect(self.directory / "client.db")) as db, db:
            db.execute(sql, values)


RELAY = object()


def words_shown(words):
    """A command without its long arguments, which are routes and texts."""
    return " ".join(str(word) for word in words if word is not RELAY and len(str(word)) <= 24)


class Rig:
    """A relay, the network in front of it, and the profiles of a scenario."""

    def __init__(self, relay=None, sweep="1h"):
        self.cli = program("ARVEIL_BENCH_CLI", "core/target/debug/arveil")
        binary = relay or program("ARVEIL_BENCH_RELAY", "relay/bin/arveil-relay")
        self.directory = Path(tempfile.mkdtemp(prefix="arveil-bench-"))
        atexit.register(self._interrupted)
        self.network = Proxy()
        self.relay = Relay(binary, self.directory, self.network, sweep)
        try:
            self.relay.start()
        except BaseException:
            self.close()
            raise

    def close(self):
        atexit.unregister(self._interrupted)
        self.network.close()
        try:
            self.relay.stop()
        finally:
            shutil.rmtree(self.directory)

    def _interrupted(self):
        """After Ctrl-C unittest cleans nothing up, and the relay may have
        received the signal too."""
        with suppress(RuntimeError):
            self.close()

    @property
    def tampering_cli(self):
        """The CLI that breaks a rule on purpose when `ARVEIL_TAMPER` says so."""
        return program("ARVEIL_BENCH_TAMPER_CLI", "core/target/tamper/debug/arveil")

    def environment(self, extra=None):
        # Settings of the person who runs the bench must not change a scenario.
        inherited = {name: value for name, value in os.environ.items() if not name.startswith("ARVEIL_")}
        return {**inherited, **(extra or {})}

    def output(self, code, printed):
        text = printed.decode(errors="replace")
        return Output(code == 0, text, redact(text, self.directory))

    def enroll(self, *names, cli=None):
        """New people, each with one device. With `cli`, they use another
        version of the program."""
        people = []
        for name in names:
            person = Profile(self, name, cli or self.cli)
            person.route = person.run("enroll", RELAY, self.relay.invite()).value("route")
            people.append(person)
        return people[0] if len(people) == 1 else people

    def link(self, owner, name, cli=None):
        """Another device of the same person."""
        device = Profile(self, name, cli or self.cli)
        request = device.run("device", "request").value("request")
        grant = owner.run("device", "authorize", RELAY, request).value("grant")
        device.route = device.run("device", "link", RELAY, grant).value("route")
        return device

    def recover(self, lost, name):
        """The person lost that device and comes back with the identity kit:
        a new device, and the old one is retired."""
        kit = self.directory / f"{name}.kit"
        secret = lost.run("kit", "export", kit).value("secret")
        device = Profile(self, name, lost.cli)
        device.route = device.run("kit", "restore", RELAY, kit, secret).value("route")
        return device

    def cut_when(self, reached, profile, *words, kill=False):
        """Run a command message by message, and break the network the first
        time `reached(message)` is true, without delivering that message. With
        `kill` the program ends there too, as in a power cut.

        There is nothing to time: whoever sent a message waits for the test,
        with everything that came before already saved."""
        self.network.hold()
        process = subprocess.Popen(profile.command(*words), stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                   env=self.environment())
        printed = []

        def follow():
            printed.append(process.stdout.read())
            process.wait()
            self.network.finish()

        follower = threading.Thread(target=follow, daemon=True)
        follower.start()
        cut = stuck = False
        try:
            while not cut and (message := self.network.next()):
                cut = reached(message)
                if not cut:
                    message.forward()
            if kill:
                process.kill()
            self.network.cut()
            follower.join(COMMAND_TIMEOUT)
            stuck = follower.is_alive()
        finally:
            process.kill()  # if it is still there
            follower.join()
            process.stdout.close()
            self.network.release()
            self.network.restore()
        output = self.output(process.returncode, printed[0])
        if not cut or stuck:
            what = "did not end after the cut" if stuck else "ended before the cut"
            raise RuntimeError(f"{profile.name}: '{words_shown(words)}' {what}:\n{output.shown}")
        return output

    def meanwhile(self, reached, act, profile, *words):
        """Run a command message by message, and do something else the first
        time `reached(message)` is true, before delivering that message. The
        rest of the command goes on by itself."""
        self.network.hold()
        done, failed = [], []

        def follow():
            try:
                done.append(profile.run(*words, ok=None))
            except Exception as error:
                failed.append(error)
            finally:
                self.network.finish()

        follower = threading.Thread(target=follow, daemon=True)
        follower.start()
        acted = False
        try:
            while not acted and (message := self.network.next()):
                try:
                    acted = reached(message)
                    if acted:
                        self.network.release()
                        act()
                finally:  # or the command would wait for it
                    message.forward()
        finally:
            if not acted:
                self.network.release()
            follower.join(COMMAND_TIMEOUT)
        if failed:
            raise failed[0]
        if not acted or not done:
            what = "did not end" if acted else "ended before its time"
            raise RuntimeError(f"{profile.name}: '{words_shown(words)}' {what}")
        return done[0]

    def cut_after_accept(self, recipients, count, profile, *words, kill=False):
        """Run a command and break the network when the relay has stored
        `count` more envelopes for one of the recipients, before the sender
        hears about it. Returns that recipient and what the command printed.

        The relay answers once the envelope is stored, so its answer is the
        moment to look."""
        before = {recipient: recipient.waiting for recipient in recipients}
        first = []

        def stored(message):
            if message.direction == TO_CLIENT:
                first.extend(r for r in recipients if r.waiting >= before[r] + count)
            return bool(first)

        output = self.cut_when(stored, profile, *words, kill=kill)
        return first[0], output


class RigScenario(Scenario):
    """A scenario with a relay of its own, `self.rig`."""

    def setUp(self):
        self.rig = Rig()
        self.addCleanup(self.rig.close)

    def paused(self, *people, group=None):
        """Whose conversation is paused once everybody has read, and why: empty
        when it works. A member that has to act for the others does it in the
        first round. `group` says which conversation, when somebody has several.

        No other refusal is accepted, and what does get written has to be read
        by all. If it is not, the group was split or the relay is gone, and no
        mark expects that."""
        for person in people:
            person.sync(ok=None)
        sent = {person: person.send(f"from {person.name}", group, ok=None) for person in people}
        for person in people:
            person.sync(ok=None)
        for writer, output in sent.items():
            if not output.ok:
                self.assertIn("paused: ", output.text, f"{writer.name} cannot write")
                continue
            for reader in people:
                self.assertIn(f"from {writer.name}", reader.history, f"{reader.name} cannot read {writer.name}")
        return [f"{writer.name}: {output.shown}" for writer, output in sent.items() if not output.ok]
