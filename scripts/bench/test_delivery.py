"""What is sent arrives, whatever happens to the rest of the mailbox."""
import unittest

from rig import RELAY, RigScenario


class DeliveryTest(RigScenario):
    def test_a_message_sent_after_restoring_the_relay_arrives(self):
        alice, bob = self.rig.enroll("alice", "bob")
        alice.start(bob)
        bob.sync()
        self.rig.relay.save("monday")
        for text in ("one", "two", "three"):
            alice.send(text)
        self.assertEqual(bob.sync().messages, ["one", "two", "three"])
        alice.send("not in the copy")

        self.rig.relay.go_back("monday")
        self.assertEqual(bob.waiting, 0, "the relay did not go back")
        alice.send("after the copy")
        self.expect(bob.sync().messages == ["after the copy"], "the message did not arrive")

    def test_long_texts_arrive_in_one_sync(self):
        alice, bob = self.rig.enroll("alice", "bob")
        alice.start(bob)
        bob.sync()
        # Each one fills an envelope of 64 KiB: together they exceed the
        # largest reply of the relay.
        texts = [f"{number:02}" + "x" * 40_000 for number in range(16)]
        for text in texts:
            alice.send(text)
        received = bob.sync().messages
        self.expect(received == texts, f"{len(received)} of {len(texts)} texts arrived")

    def test_a_message_sent_again_after_it_was_read_does_not_stay_at_the_relay(self):
        alice, bob = self.rig.enroll("alice", "bob")
        alice.start(bob)
        bob.sync()
        # Alice never hears that it was accepted, so she sends it once more.
        self.rig.cut_after_accept([bob], 1, alice, "chat", "send", RELAY, "once")
        self.assertEqual(bob.sync().messages, ["once"])
        alice.sync()
        self.assertEqual(bob.waiting, 1)
        self.assertEqual(bob.sync().messages, [])
        self.expect(bob.waiting == 0, "it waits there until it expires")

    def test_a_hundred_and_twenty_pending_messages_arrive_in_one_sync(self):
        alice, bob = self.rig.enroll("alice", "bob")
        alice.start(bob)
        bob.sync()
        texts = [f"message {number}" for number in range(120)]
        for text in texts:
            alice.send(text)
        out = bob.sync()
        self.expect(out.messages == texts, f"{len(out.messages)} of {len(texts)} arrived")
        self.assertEqual((out.synced, bob.waiting), ((120, 120, 120), 0))

    def test_a_full_mailbox_does_not_stop_the_messages_of_the_others(self):
        alice, bob, carol = self.rig.enroll("alice", "bob", "carol")
        alice.start(bob, carol)
        bob.sync(), carol.sync()
        carol.send("from carol")
        self.rig.relay.fill(bob.mailbox)
        full = bob.waiting

        # Who is written to first changes at random. By the second message,
        # what bob could not get is ahead of everything else.
        for text in ("one", "two"):
            alice.send(text)
        alice.sync()
        self.assertEqual(bob.waiting, full, "bob's mailbox was not full")
        self.expect(carol.sync().messages == ["one", "two"] and "from carol" in alice.history,
                    "carol and alice stopped hearing from each other")

        # Bob reads his mail at last, and gets everything in its order.
        while bob.waiting:
            bob.sync()
        alice.sync()
        carol.send("three")
        messages = bob.sync().messages
        self.expect(messages == ["one", "two", "three"], f"bob got {messages}")

    def test_a_relay_that_cannot_store_still_gives_what_it_has(self):
        alice, bob = self.rig.enroll("alice", "bob")
        alice.start(bob)
        bob.sync()
        bob.send("from bob")
        with self.rig.relay.edit() as db:
            db.execute("CREATE TRIGGER no_room BEFORE INSERT ON queued_envelopes"
                       " BEGIN SELECT RAISE(ABORT, 'no room'); END")
        alice.send("from alice")
        output = alice.sync(ok=None)
        self.expect(output.messages == ["from bob"], output.shown)
        self.expect(not output.ok and output.values("incomplete"), "alice was not told")

        with self.rig.relay.edit() as db:
            db.execute("DROP TRIGGER no_room")
        alice.sync()
        self.expect(bob.sync().messages == ["from alice"], "the message did not go out again")

    def test_an_expired_invitation_does_not_stop_the_other_conversations(self):
        alice, bob, dave = self.rig.enroll("alice", "bob", "dave")
        dave.start(bob)
        bob.sync()
        alice.start(bob)
        self.rig.relay.expire(bob.mailbox)

        alice.send("to a conversation bob never joined")
        dave.send("from dave")
        messages = bob.sync().messages
        self.assertNotIn("to a conversation bob never joined", messages, "the invitation did not expire")
        self.expect(messages == ["from dave"], "bob did not get what dave wrote")

    def test_a_group_change_that_never_arrives_does_not_stop_the_other_conversations(self):
        alice, bob, carol, dave = self.rig.enroll("alice", "bob", "carol", "dave")
        dave.start(bob)
        alice.start(bob)
        bob.sync()
        alice.add(carol)
        self.rig.relay.expire(bob.mailbox)

        alice.send("after a change bob does not know")
        dave.send("from dave")
        messages = bob.sync().messages
        self.assertNotIn("after a change bob does not know", messages, "the change did not expire")
        self.expect(messages == ["from dave"], "bob did not get what dave wrote")

    def test_a_message_that_arrives_before_its_group_change_is_read_later(self):
        alice, bob, carol, eve = self.rig.enroll("alice", "bob", "carol", "eve")
        alice.start(bob, carol)
        for person in (bob, carol, alice):
            person.sync()

        # The change reaches one of the two, who writes before the other gets it.
        first, _ = self.rig.cut_after_accept([bob, carol], 1, alice, "chat", "add", RELAY, eve.route)
        other = carol if first is bob else bob
        first.sync()
        first.send("ahead of the change")
        self.assertEqual(other.sync().messages, [])
        self.assertTrue(other.waiting, "the message did not wait at the relay")

        alice.sync()
        other.sync()
        self.expect("ahead of the change" in other.history, "the message was never read")


if __name__ == "__main__":
    unittest.main()
