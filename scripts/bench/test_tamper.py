"""What the others do when a member breaks a rule. It needs the CLI built with
the `tamper` feature; see core/crates/arveil-app/src/tamper.rs."""
import unittest

from rig import RELAY, RigScenario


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

    def test_retiring_a_device_changes_no_conversation_of_somebody_else(self):
        alice, bob = self.rig.enroll("alice", "bob")
        laptop = self.rig.link(bob, "laptop")
        group = alice.start(bob, laptop)
        bob.sync(), laptop.sync()
        # Mallory has a second device, and names it with the id of Alice's in
        # a conversation of their own with Bob, where she is not. Then they
        # retire it.
        mallory = self.rig.enroll("mallory", cli=self.rig.tampering_cli)
        spare = self.rig.link(mallory, "spare")
        line = spare.route.split(":")
        line[3] = alice.device
        mallory.start(bob, env={"ARVEIL_TAMPER": "roster=" + ":".join(line)})

        def owners():
            """Whose that device is for Bob, and whether it is retired."""
            rows = bob.query("SELECT peer_identity, revoked FROM peers WHERE device_id = ?", bytes.fromhex(alice.device))
            return {(name, revoked) for name, person in (("alice", alice), ("mallory", mallory))
                    for identity, revoked in rows if identity == person.identity}

        bob.sync()
        self.assertEqual(owners(), {("alice", 0)})
        mallory.revoke(spare)
        bob.sync()
        self.assertEqual(owners(), {("alice", 0)})
        # Alice still coordinates her conversation with Bob: he retires a
        # device of his own without taking her place.
        output = bob.revoke(laptop, ok=None)
        self.expect(output.ok, output.shown)
        alice.sync()
        alice.remove(laptop)
        paused = self.paused(alice, bob, group=group)
        self.expect(not paused, paused)
        # Alice comes to the other one, and Bob knows who she is.
        [other] = mallory.conversations
        mallory.add(alice)
        bob.sync(), alice.sync()
        self.assertEqual(owners(), {("alice", 0)})
        paused = self.paused(mallory, bob, alice, group=other)
        self.expect(not paused, paused)

    def test_a_message_goes_out_while_one_of_the_known_routes_works(self):
        alice, bob = self.rig.enroll("alice", "bob")
        mallory = self.rig.enroll("mallory", cli=self.rig.tampering_cli)
        # An older conversation of Bob's gives another route to Alice's mailbox.
        line = alice.route.split(":")
        line[7] = "00" * 32
        mallory.start(bob, alice, env={"ARVEIL_TAMPER": "roster=" + ":".join(line)})
        bob.sync(), alice.sync()
        # Conversations are kept with the second in which they start.
        bob.change("UPDATE conversations SET created_at = created_at - 60")
        group = alice.start(bob)
        bob.sync()
        routes = bob.query("SELECT DISTINCT write_cap FROM peers WHERE mailbox = ?", alice.mailbox)
        self.assertEqual(len(routes), 2)

        for text in ("one", "two"):
            bob.send(text, group)
        self.expect(alice.sync().messages == ["one", "two"], "alice did not get what bob wrote")

    def test_a_message_is_kept_whatever_the_id_of_its_delivery(self):
        alice, bob = self.pair(self.rig.tampering_cli)
        bob.sync()
        bob.send("mine")
        [[kept]] = bob.query("SELECT event_id FROM events WHERE kind = 'sent'")
        alice.send("yours", env={"ARVEIL_TAMPER": f"delivery={kept.hex()}"})
        self.assertTrue(alice.query("SELECT 1 FROM outbox WHERE delivery_id = ?", kept), "it had another id")
        output = bob.sync()
        self.expect(output.messages == ["yours"] and bob.waiting == 0, output.shown)
        self.expect(bob.history == ["once", "mine", "yours"], "something is missing in the history")

    def test_an_unreadable_envelope_does_not_stop_the_rest(self):
        alice, bob = self.rig.enroll("alice", "bob")
        eve = self.rig.enroll("eve", cli=self.rig.tampering_cli)
        alice.start(bob)
        eve.start(bob)
        bob.sync()
        for size in (0, 200):
            eve.send("x", env={"ARVEIL_TAMPER": f"unreadable={size}"})
        alice.send("from alice")
        output = bob.sync()
        self.expect(output.messages == ["from alice"] and bob.waiting == 0, output.shown)

    def test_a_proposal_of_a_member_changes_nothing_and_stops_nobody(self):
        alice, bob, carol = self.rig.enroll("alice", "bob", "carol")
        eve = self.rig.enroll("eve", cli=self.rig.tampering_cli)
        group = alice.start(bob, eve)
        bob.sync(), eve.sync()
        eve.send("x", env={"ARVEIL_TAMPER": f"propose={bob.device}"})
        for person in (alice, bob):
            self.assertEqual(person.waiting, 1, "nothing was proposed")
            output = person.sync()
            self.expect(output.values("rejected") and person.waiting == 0, output.shown)
        paused = self.paused(alice, bob, eve)
        self.expect(not paused, paused)
        # Alice coordinates the conversation: only what she decides changes.
        alice.add(carol)
        paused = self.paused(alice, bob, eve, carol)
        self.expect(not paused, paused)
        self.expect(alice.conversations == [group], "it is not the same conversation")

    def test_an_invitation_with_the_id_of_a_conversation_does_not_replace_it(self):
        alice, bob = self.rig.enroll("alice", "bob")
        eve = self.rig.enroll("eve", cli=self.rig.tampering_cli)
        group = alice.start(bob)
        bob.sync()
        self.start(eve, bob, group=group)
        output = bob.sync()
        self.expect(bob.waiting == 0, output.shown)
        paused = self.paused(alice, bob, group=group)
        self.expect(not paused, paused)

    def test_an_invitation_with_an_id_of_another_length_leaves_no_conversation(self):
        bob = self.rig.enroll("bob")
        eve = self.rig.enroll("eve", cli=self.rig.tampering_cli)
        for size in (0, 1, 33):
            self.start(eve, bob, group="ab" * size)
        output = bob.sync()
        listed = bob.run("chat", "list")
        self.expect("none yet" in listed.text and bob.waiting == 0, output.shown + listed.shown)

    def start(self, person, other, group):
        """Like `Profile.start`, with an id for the conversation, which the
        list of conversations may not be able to show."""
        person.run("chat", "start", RELAY, other.route, env={"ARVEIL_TAMPER": f"group={group}"})

    def test_the_real_client_ignores_the_variable(self):
        alice, bob = self.pair()
        self.assertEqual(bob.sync().messages, ["once"])
        for value in ("repeat=1", "nothing we know"):
            alice.sync(env={"ARVEIL_TAMPER": value})
        self.expect(bob.waiting == 0, "the real client sent something again")

    def test_a_request_that_is_not_understood_is_an_error(self):
        alice, _ = self.pair(self.rig.tampering_cli)
        for value in ("repeat", "repeat=all", "delivery=id", "unreadable=some", "group=id", "propose=id",
                      "nothing we know"):
            answer = alice.sync(ok=None, env={"ARVEIL_TAMPER": value})
            self.expect(not answer.ok and "is not an operation" in answer.text, answer.shown)


if __name__ == "__main__":
    unittest.main()
