"""What the others do when a member breaks a rule. It needs the CLI built with
the `tamper` feature; see core/crates/arveil-app/src/tamper.rs."""
import unittest

from rig import RigScenario


class TamperTest(RigScenario):
    def pair(self, cli=None):
        alice, bob = self.rig.enroll("alice", cli=cli), self.rig.enroll("bob")
        alice.start(bob)
        bob.sync()
        alice.send("once")
        return alice, bob

    def test_a_message_sent_again_after_it_was_read_appears_once(self):
        alice, bob = self.pair(self.rig.tampering_cli)
        self.assertEqual(bob.sync().messages, ["once"])
        self.assertEqual(bob.waiting, 0)

        alice.sync(env={"ARVEIL_TAMPER": "repeat=1"})
        self.assertEqual(bob.waiting, 1, "it was not sent again")
        alice.send("next")
        again = bob.sync()
        self.expect(again.values("duplicate") and again.messages == ["next"], again.shown)
        self.expect(bob.history == ["once", "next"], "it appears twice")

    def test_a_message_sent_again_before_it_is_read_waits_once(self):
        alice, bob = self.pair(self.rig.tampering_cli)
        published = alice.sync(env={"ARVEIL_TAMPER": "repeat=1"}).value("published")
        self.assertTrue(published.startswith("1 "), published)
        self.expect(bob.waiting == 1 and bob.sync().messages == ["once"], "the relay stored it twice")

    def test_the_real_client_ignores_the_variable(self):
        alice, bob = self.pair()
        self.assertEqual(bob.sync().messages, ["once"])
        for value in ("repeat=1", "nothing we know"):
            alice.sync(env={"ARVEIL_TAMPER": value})
        self.expect(bob.waiting == 0, "the real client sent something again")

    def test_a_request_that_is_not_understood_is_an_error(self):
        alice, _ = self.pair(self.rig.tampering_cli)
        for value in ("repeat", "repeat=all", "nothing we know"):
            answer = alice.sync(ok=None, env={"ARVEIL_TAMPER": value})
            self.expect(not answer.ok and "is not an operation" in answer.text, answer.shown)


if __name__ == "__main__":
    unittest.main()
