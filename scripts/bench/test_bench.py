"""The bench itself: it provokes what it says, and it cannot pass by accident."""
import os
from pathlib import Path
import shutil
import socket
import struct
import subprocess
import sys
import time
import unittest
from unittest import mock

from pending import Scenario, pending
from proxy import TO_CLIENT, TO_RELAY, Proxy
from rig import RELAY, Rig, RigScenario


def outcome(test):
    """Run one marked scenario apart, and return what unittest makes of it."""
    class Marked(Scenario):
        test_it = pending("what is missing")(test)

    result = unittest.TestResult()
    Marked("test_it").run(result)
    return result


class PendingTest(unittest.TestCase):
    def assert_red(self, test, reason):
        result = outcome(test)
        self.assertFalse(result.wasSuccessful())
        self.assertEqual((result.expectedFailures, result.skipped), ([], []))
        self.assertIn(reason, result.errors[0][1])

    def test_only_the_final_check_is_an_expected_failure(self):
        result = outcome(lambda test: test.expect(False, "it did not arrive"))
        self.assertTrue(result.wasSuccessful())
        self.assertIn("it did not arrive (pending: what is missing)", result.expectedFailures[0][1])

    def test_a_marked_scenario_that_passes_is_an_error(self):
        result = outcome(lambda test: test.expect(True, ""))
        self.assertFalse(result.wasSuccessful())
        self.assertEqual(len(result.unexpectedSuccesses), 1)

    def test_a_marked_scenario_that_fails_before_its_final_check_is_an_error(self):
        self.assert_red(lambda test: test.assertEqual(1, 2), "1 != 2")
        self.assert_red(lambda test: test.skipTest("no relay here"), "no relay here")
        self.assert_red(lambda test: sys.exit("no relay here"), "no relay here")

    def test_a_marked_scenario_has_no_parts(self):
        def scenario(test):
            with test.subTest("a part"):
                test.skipTest("no relay here")
            test.expect(False, "never reached")

        self.assert_red(scenario, "leave subTest out")

    def test_a_relay_that_does_not_start_is_an_error_despite_the_mark(self):
        def scenario(test):
            Rig(relay=shutil.which("false"))
            test.expect(False, "never reached")

        self.assert_red(scenario, "the relay did not start")

    def test_a_missing_program_is_an_error_despite_the_mark(self):
        def scenario(test):
            Rig()
            test.expect(False, "never reached")

        for variable in ("ARVEIL_BENCH_RELAY", "ARVEIL_BENCH_CLI"):
            with self.subTest(variable), mock.patch.dict(os.environ, {variable: "/nowhere/arveil"}):
                self.assert_red(scenario, "/nowhere/arveil is missing")

    def test_the_mark_needs_a_reason(self):
        with self.assertRaises(TypeError):
            pending(lambda test: None)


class ProxyTest(unittest.TestCase):
    """The proxy between two plain sockets, to choose what each one sends."""

    def setUp(self):
        self.listener = socket.create_server(("127.0.0.1", 0))
        self.listener.settimeout(10)
        self.addCleanup(self.listener.close)
        self.proxy = Proxy()
        self.addCleanup(self.proxy.close)
        self.proxy.target = self.listener.getsockname()[1]
        self.client = socket.create_connection(("127.0.0.1", self.proxy.port), timeout=10)
        self.addCleanup(self.client.close)
        self.relay, _ = self.listener.accept()
        self.relay.settimeout(10)
        self.addCleanup(self.relay.close)
        self.cross(self.client, self.relay, b"GET /v1/channel HTTP/1.1\r\nUpgrade: websocket\r\n\r\n")
        self.cross(self.relay, self.client, b"HTTP/1.1 101 Switching Protocols\r\n\r\n")

    def cross(self, source, destination, *parts, arrives=None):
        """Send in as many packets as parts, and read it all on the other side."""
        for part in parts:
            source.sendall(part)
            time.sleep(0.02)  # so that the proxy reads each part apart
        expected = arrives or b"".join(parts)
        read = b""
        while len(read) < len(expected):
            chunk = destination.recv(len(expected) - len(read))
            self.assertTrue(chunk, f"the connection ended after {len(read)} bytes")
            read += chunk
        self.assertEqual(read, expected)

    @staticmethod
    def frame(content, opcode=2, last=True, masked=False):
        size = len(content)
        length = bytes([size]) if size < 126 else b"\x7e" + size.to_bytes(2, "big") if size < 65536 \
            else b"\x7f" + size.to_bytes(8, "big")
        if masked:
            length = bytes([length[0] | 0x80]) + length[1:] + b"\0\0\0\0"
        return bytes([opcode | (0x80 if last else 0)]) + length + content

    def test_a_message_split_over_several_reads_counts_once(self):
        for size in (5, 300, 70_000):
            with self.subTest(size=size):
                self.proxy.reset()
                data = self.frame(b"x" * size, masked=True)
                # In the middle of the length, of the mask and of the content.
                self.cross(self.client, self.relay, data[:1], data[1:7], data[7:9], data[9:])
                self.assertEqual((self.proxy.traffic.frames, self.proxy.traffic.bytes_to_relay), (1, size))

    def test_two_messages_in_one_read_count_twice(self):
        self.cross(self.client, self.relay, self.frame(b"one", masked=True) + self.frame(b"two", masked=True))
        self.assertEqual((self.proxy.traffic.frames, self.proxy.traffic.turns), (2, 1))

    def test_a_message_in_several_frames_counts_once_with_a_ping_in_between(self):
        start, end = self.frame(b"one", last=False, masked=True), self.frame(b"two", opcode=0, masked=True)
        ping = self.frame(b"", opcode=9, masked=True)
        # The ping does not wait for the rest of the message.
        self.cross(self.client, self.relay, start + ping, end, arrives=ping + start + end)
        self.assertEqual((self.proxy.traffic.frames, self.proxy.traffic.bytes_to_relay), (1, 6))

    def test_pings_and_the_closing_do_not_count(self):
        for opcode in (9, 10, 8):
            self.cross(self.client, self.relay, self.frame(b"", opcode=opcode, masked=True))
            self.cross(self.relay, self.client, self.frame(b"", opcode=opcode))
        self.assertEqual((self.proxy.traffic.frames, self.proxy.traffic.replies, self.proxy.traffic.turns), (0, 0, 0))

    def test_a_turn_is_speaking_after_having_listened(self):
        for _ in range(3):
            self.cross(self.client, self.relay, self.frame(b"question", masked=True))
            self.cross(self.relay, self.client, self.frame(b"answer"))
        traffic = self.proxy.traffic
        self.assertEqual((traffic.turns, traffic.frames, traffic.replies, traffic.bytes_to_client), (3, 3, 3, 18))

    def test_nothing_crosses_until_the_test_decides(self):
        self.proxy.hold()
        self.client.sendall(self.frame(b"one", masked=True) + self.frame(b"two", masked=True))
        first = self.proxy.next()
        self.relay.settimeout(0.2)
        with self.assertRaises(TimeoutError):
            self.relay.recv(1)
        self.relay.settimeout(10)
        self.assertEqual((first.direction, first.size), (TO_RELAY, 3))
        first.forward()
        self.assertEqual(self.relay.recv(100), self.frame(b"one", masked=True))
        self.proxy.release()
        self.assertEqual(self.relay.recv(100), self.frame(b"two", masked=True))

    def test_a_cut_network_refuses_everybody_until_it_is_restored(self):
        self.proxy.cut()
        self.assertEqual((self.client.recv(1), self.relay.recv(1)), (b"", b""))
        with socket.create_connection(("127.0.0.1", self.proxy.port), timeout=10) as refused:
            self.assertEqual(refused.recv(1), b"")
        self.proxy.restore()
        with socket.create_connection(("127.0.0.1", self.proxy.port), timeout=10) as accepted:
            arrived, _ = self.listener.accept()
            with arrived:
                self.cross(accepted, arrived, b"GET /v1/channel HTTP/1.1\r\n\r\n")

    def test_a_client_that_leaves_before_it_is_accepted_does_not_stop_the_others(self):
        with self.proxy.lock:  # nobody is connected to the relay meanwhile
            for _ in range(5):
                leaving = socket.create_connection(("127.0.0.1", self.proxy.port), timeout=10)
                leaving.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
                leaving.close()
        with socket.create_connection(("127.0.0.1", self.proxy.port), timeout=10) as client:
            client.sendall(b"GET /v1/channel HTTP/1.1\r\n\r\n")
            read = b""
            while not read:  # those that left may have reached the relay first
                arrived, _ = self.listener.accept()
                with arrived:
                    arrived.settimeout(10)
                    read = arrived.recv(100)
        self.assertTrue(read.startswith(b"GET "))

    def test_a_proxy_that_is_closed_leaves_nothing_behind(self):
        for _ in range(20):
            proxy = Proxy()
            proxy.close()
            self.assertFalse(proxy.acceptor.is_alive())
        with self.assertRaises(ConnectionRefusedError):
            socket.create_connection(("127.0.0.1", proxy.port), timeout=10)

    def test_each_direction_has_its_own_delay(self):
        self.proxy.delay[TO_CLIENT] = 0.3
        start = time.monotonic()
        self.cross(self.client, self.relay, self.frame(b"x", masked=True))
        self.assertLess(time.monotonic() - start, 0.25)
        start = time.monotonic()
        self.cross(self.relay, self.client, self.frame(b"x"))
        self.assertGreaterEqual(time.monotonic() - start, 0.3)


class RigTest(RigScenario):
    def pair(self):
        alice, bob = self.rig.enroll("alice", "bob")
        alice.start(bob)
        bob.sync()
        return alice, bob

    def unanswered(self, profile):
        return profile.query("SELECT COUNT(*) FROM outbox WHERE state = 'sealed'")[0][0]

    def test_a_cut_after_accepting_is_exact_every_time(self):
        alice, bob = self.pair()
        for number in range(10):
            text = f"message {number}"
            recipient, output = self.rig.cut_after_accept([bob], 1, alice, "chat", "send", RELAY, text)
            self.assertIs(recipient, bob)
            self.assertEqual((bob.waiting, self.unanswered(alice)), (1, 1), output.shown)
            # What it sends again is what the relay already has.
            alice.sync()
            self.assertEqual((bob.waiting, self.unanswered(alice)), (1, 0))
            self.assertEqual(bob.sync().messages, [text])

    def test_a_client_killed_at_that_point_goes_on_later(self):
        alice, bob = self.pair()
        _, output = self.rig.cut_after_accept([bob], 1, alice, "chat", "send", RELAY, "before", kill=True)
        self.assertFalse(output.ok)
        self.assertEqual((bob.waiting, self.unanswered(alice)), (1, 1))
        alice.send("after")
        self.assertEqual(bob.sync().messages, ["before", "after"])

    def test_a_cut_that_is_never_reached_is_an_error(self):
        alice, bob = self.pair()
        with self.assertRaisesRegex(RuntimeError, "ended before the cut"):
            self.rig.cut_after_accept([bob], 2, alice, "chat", "send", RELAY, "only one")
        # And the network works again.
        self.assertEqual(bob.sync().messages, ["only one"])

    def other_cli(self, *lines):
        """The CLI, and then something else."""
        path = self.rig.directory / "arveil-other"
        path.write_text("\n".join(["#!/bin/sh", f'"{self.rig.cli}" "$@"', *lines, ""]))
        path.chmod(0o755)
        return path

    def test_a_client_that_does_not_end_is_an_error(self):
        alice, bob = self.pair()
        alice.cli = self.other_cli("exec sleep 60")
        with mock.patch("rig.COMMAND_TIMEOUT", 1):
            with self.assertRaisesRegex(RuntimeError, "alice: 'chat send' did not end after the cut"):
                self.rig.cut_after_accept([bob], 1, alice, "chat", "send", RELAY, "a text longer than a word")
            with self.assertRaisesRegex(RuntimeError, "^alice: 'chat start' did not end:") as late:
                alice.run("chat", "start", RELAY, bob.route, ok=None)
        self.assertNotIn("arveil-", str(late.exception))
        self.assertTrue(late.exception.__suppress_context__)

    def test_what_goes_wrong_meanwhile_says_what_it_was(self):
        alice, bob = self.pair()
        sync = (bob, "chat", "sync", RELAY)
        with self.assertRaisesRegex(RuntimeError, "^bob: 'chat sync' ended before its time$"):
            self.rig.meanwhile(lambda _: False, self.fail, *sync)
        start = time.monotonic()
        with self.assertRaisesRegex(AssertionError, "this one"):
            self.rig.meanwhile(lambda _: True, lambda: self.fail("this one"), *sync)
        self.assertLess(time.monotonic() - start, 5)  # nobody waits for a message
        bob.cli = self.other_cli("exit 101")
        with self.assertRaisesRegex(RuntimeError, "^bob: 'chat sync' crashed"):
            self.rig.meanwhile(lambda _: True, lambda: None, *sync)
        # And the network works again.
        self.assertIn("published: 1 ", alice.send("hello").text)

    def test_a_client_that_crashes_is_an_error_where_a_refusal_is_not(self):
        alice, bob = self.pair()
        self.assertFalse(alice.run("chat", "start", RELAY, "not a route", ok=None).ok)
        for end in ("exit 101", "kill -SEGV $$"):
            alice.cli = self.other_cli(end)
            with self.subTest(end), self.assertRaisesRegex(RuntimeError, "^alice: 'chat sync' crashed"):
                alice.sync(ok=None)

    def test_a_conversation_is_paused_only_when_the_client_says_so(self):
        alice, bob = self.pair()
        with self.rig.relay.stopped(), self.assertRaisesRegex(AssertionError, "bob cannot read alice"):
            self.paused(alice, bob)
        self.assertEqual(self.paused(alice, bob), [])
        alice.cli = self.other_cli("exit 1")
        with self.assertRaisesRegex(AssertionError, "alice cannot write"):
            self.paused(alice, bob)

    def test_a_relay_that_ends_by_itself_is_an_error(self):
        relay = self.rig.relay
        relay.process.kill()
        relay.process.wait()
        with self.assertRaisesRegex(RuntimeError, "the relay ended by itself"):
            relay.stop()

    def test_an_interrupted_run_leaves_nothing_behind(self):
        # As Ctrl-C does: unittest passes it on without cleaning up.
        done = subprocess.run(
            [sys.executable, "-c", "import rig; r = rig.Rig(); print(r.relay.process.pid, r.directory, flush=True);"
                                   " raise KeyboardInterrupt"],
            cwd=Path(__file__).parent, capture_output=True, text=True, timeout=60)
        pid, directory = done.stdout.split(maxsplit=1)
        self.assertFalse(Path(directory.strip()).exists())
        with self.assertRaises(ProcessLookupError):
            os.kill(int(pid), 0)

    def test_a_relay_that_is_stopped_leaves_messages_waiting_in_the_client(self):
        alice, bob = self.pair()
        with self.rig.relay.stopped():
            self.assertIn("relay unreachable", alice.send("later").text)
        alice.sync()
        self.assertEqual(bob.sync().messages, ["later"])

    def test_a_restored_relay_never_repeats_the_second_it_started_in(self):
        # That second is where it begins to number its queues.
        self.rig.relay.save("empty")
        for _ in range(2):
            before = self.rig.relay.started
            self.rig.relay.go_back("empty")
            self.assertGreater(self.rig.relay.started, before)

    def test_a_slow_network_changes_the_time_and_not_the_traffic(self):
        _, bob = self.pair()
        bob.sync()
        self.rig.network.reset()
        bob.sync()
        fast = self.rig.network.traffic
        self.assertGreater(fast.turns, 1)
        self.rig.network.delay.update({TO_RELAY: 0.02, TO_CLIENT: 0.03})
        self.rig.network.reset()
        start = time.monotonic()
        bob.sync()
        self.assertGreaterEqual(time.monotonic() - start, 0.05 * fast.turns)
        self.assertEqual(self.rig.network.traffic, fast)

    def test_each_profile_may_use_another_version(self):
        other = self.rig.directory / "arveil-other"
        other.write_text(f'#!/bin/sh\necho "$1" >> "$0.calls"\nexec "{self.rig.cli}" "$@"\n')
        other.chmod(0o755)
        alice, bob = self.rig.enroll("alice"), self.rig.enroll("bob", cli=other)
        alice.start(bob)
        bob.sync()
        alice.send("hello")
        self.assertEqual(bob.sync().messages, ["hello"])
        self.assertEqual(Path(f"{other}.calls").read_text().split(), ["enroll", "chat", "chat"])

    def test_the_settings_of_whoever_runs_the_bench_do_not_reach_the_clients(self):
        with mock.patch.dict(os.environ, {"ARVEIL_DB_KEY": "not for the bench"}):
            alice = self.rig.enroll("alice")
        # With that key its data would be encrypted, and unreadable without it.
        self.assertTrue(alice.run("status").ok)

    def test_a_failure_shows_the_output_without_anything_private(self):
        alice, bob = self.rig.enroll("alice", "bob")
        link = alice.run("contact", "card").value("card")
        secrets = [alice.route, bob.route, link, self.rig.relay.bootstrap, self.rig.relay.invite(),
                   bob.mailbox.hex(), str(self.rig.directory), "123 456"]
        text = f"""route: {alice.route}
            wrong route {bob.route}, or link {link}
            bootstrap: {self.rig.relay.bootstrap}
            invite: {secrets[4]}
            verification code: 123 456
            the other device must show 123 456 before it applies it
            mailbox {bob.mailbox.hex()} in {self.rig.directory}/bob
            arveil: the reason"""
        shown = self.rig.output(1, text.encode()).shown
        for secret in [*secrets, "arveil-route", "arveil-bootstrap"]:
            self.assertNotIn(secret, shown)
        self.assertIn("arveil: the reason", shown)
        with self.assertRaises(RuntimeError) as failed:
            alice.run("chat", "start", RELAY, bob.route + "0")
        self.assertRegex(str(failed.exception), "^alice: 'chat start' failed:\narveil: ")
        self.assertNotIn(bob.route, str(failed.exception))


if __name__ == "__main__":
    unittest.main()
