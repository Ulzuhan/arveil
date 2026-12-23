"""Exercise going back to an earlier schema 7 relay, and restoring a backup.

Both relays take turns on the same data directory: going back must need nothing
but the earlier binary. The clients are the published v0.2.0 CLI, with the
current one for activity notices.
"""
import argparse
from contextlib import contextmanager
from pathlib import Path
import socket
import sqlite3
import tempfile
import time

from test_relay_upgrade import field, require, run, running, schema

SECRETS = Path("server-secrets")


def state(realm):
    with sqlite3.connect((realm / "realm.db").as_uri() + "?mode=ro", uri=True) as db:
        numbering = dict(db.execute("SELECT mailbox_id, next_seq FROM mailboxes"))
    return {"keys": [(realm / SECRETS / name).read_bytes() for name in ("realm-signing.key", "realm-noise.key")],
            "endpoints": int((realm / SECRETS / "endpoint-sequence").read_text()),
            "numbering": numbering}


def compare(before, after, step):
    require(after["keys"] == before["keys"], f"{step}: the realm's keys changed")
    require(after["endpoints"] > before["endpoints"], f"{step}: the endpoint sequence did not grow")
    for mailbox, number in before["numbering"].items():
        require(after["numbering"].get(mailbox, 0) >= number, f"{step}: a mailbox went back in its numbering")


def exercise(previous, new, legacy, cli, scratch):
    realm, alice, bob = (scratch / name for name in ("realm", "alice", "bob"))
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]

    def send(profile, text):
        run(legacy, "chat", "send", "--data-dir", profile, bootstrap, text)

    def receive(profile, step, *texts):
        out = run(legacy, "chat", "sync", "--data-dir", profile, bootstrap)
        require(out.count("message: ") == len(texts) and all(f"message: {text}" in out for text in texts),
                f"{step}: expected {texts} and nothing else")
        require("endpoint list: refused" not in out, f"{step}: the relay's endpoint list was refused")
        return out

    @contextmanager
    def turn(binary, directory, before, step):
        with running(binary, directory, port, scratch) as started:
            require(started == bootstrap, f"{step}: the realm changed identity")
            require(schema(directory) == 7, f"{step}: the schema moved")
            compare(before, state(directory), step)
            yield

    with running(previous, realm, port, scratch) as bootstrap:
        require(schema(realm) == 7, "expected a schema 7 relay to go back to")
        for profile in (alice, bob):
            token = field(run(previous, "invite", "-data-dir", realm), "invite: ")
            enrolled = run(legacy, "enroll", "--data-dir", profile, bootstrap, token)
        run(legacy, "chat", "start", "--data-dir", alice, bootstrap, field(enrolled, "route: "))
        run(legacy, "chat", "sync", "--data-dir", bob, bootstrap)
        send(alice, "queued before the upgrade")

    step = "upgrade"
    with turn(new, realm, state(realm), step):
        receive(bob, step, "queued before the upgrade")
        send(alice, "queued before going back")

    step = "going back"
    with turn(previous, realm, state(realm), step):
        receive(bob, step, "queued before going back")
        send(bob, "from bob")
        receive(alice, step, "from bob")
        send(alice, "queued before returning")

    step = "second upgrade"
    backup, restored = scratch / "backup.tar.gz", scratch / "restored"
    with turn(new, realm, state(realm), step):
        out = run(cli, "watch", "--data-dir", bob, bootstrap, "1")
        require("watch: activity 1" in out, f"{step}: queued mail was not announced")
        receive(bob, step, "queued before returning")
        send(alice, "in the backup")
        run(new, "backup", "-data-dir", realm, "-out", backup)
        send(alice, "after the backup 1")
        send(alice, "after the backup 2")
        receive(bob, step, "in the backup", "after the backup 1", "after the backup 2")

    # Nothing is carried over from the lost realm: starting is enough. The
    # envelope that comes back with the backup is not delivered twice.
    step = "restore"
    run(new, "restore", "-data-dir", restored, "-in", backup)
    time.sleep(1)  # Numbering follows the clock in seconds, and this script restores within one.
    with turn(new, restored, state(realm), step):
        send(alice, "after the restore")
        out = receive(bob, step, "after the restore")
        require("endpoint list: sequence" in out, f"{step}: the new endpoint list was not taken")
    print("PASS: one data directory through both relays and back, queued messages, watch notice, restore")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("previous-relay", "new-relay", "old-cli", "new-cli"):
        parser.add_argument("--" + option, type=Path, required=True)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="arveil-relay-rollback-") as directory:
        exercise(args.previous_relay.resolve(), args.new_relay.resolve(), args.old_cli.resolve(),
                 args.new_cli.resolve(), Path(directory))
