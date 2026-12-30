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

    def requests(self, profile):
        """How many times a sync with nothing to read asks the relay."""
        profile.sync()
        self.rig.network.reset()
        profile.sync()
        return self.rig.network.traffic.frames

    def test_the_routes_of_nobody_make_no_work(self):
        alice, bob, carol = self.rig.enroll("alice", "bob", "carol")
        alice.start(bob)
        usual = self.requests(alice)
        # The profile also has routes of devices that are not in the conversation.
        for _ in range(30):
            alice.change("INSERT INTO peers SELECT group_id, randomblob(16), randomblob(32), randomblob(32), "
                         "root_public, randomblob(16), write_cap, hpke, 0 FROM peers WHERE mailbox = ?", bob.mailbox)
        now = self.requests(alice)
        self.expect(now == usual, f"a sync asks {now} times, and {usual} without them")

        file = self.rig.directory / "file.txt"
        file.write_text("a file")
        alice.send("one")
        alice.add(carol)
        alice.run("chat", "send-file", RELAY, file)
        [(others,)] = alice.query("SELECT COUNT(*) FROM outbox WHERE mailbox_id NOT IN (?, ?)", bob.mailbox, carol.mailbox)
        self.expect(others == 0, f"{others} envelopes for nobody")
        self.assertEqual(bob.sync().messages, ["one"])
        carol.sync(), bob.sync()
        paused = self.paused(alice, bob, carol)
        self.assertFalse(paused, paused)

    def test_nobody_is_added_if_a_member_cannot_be_told(self):
        alice, bob, carol, dave = self.rig.enroll("alice", "bob", "carol", "dave")
        alice.start(bob, carol)
        # Alice's route to Carol has a key of no use.
        key = "UPDATE peers SET hpke = ? WHERE device_id = ?"
        [(right,)] = alice.query("SELECT hpke FROM peers WHERE mailbox = ?", carol.mailbox)
        alice.change(key, bytes(32), bytes.fromhex(carol.device))
        output = alice.add(dave, ok=None)
        self.expect(not output.ok and carol.device[:8] in output.text, output.shown)
        alice.change(key, right, bytes.fromhex(carol.device))
        alice.send("to both")
        self.expect(carol.sync().messages == ["to both"], "carol was left behind")

        alice.add(dave)
        alice.send("to the three")
        for person in (bob, carol, dave):
            person.sync()
        histories = [person.history[-1:] for person in (bob, carol, dave)]
        self.assertEqual(histories, [["to the three"]] * 3)

    def test_nobody_is_added_without_the_route_of_a_member(self):
        alice, bob, carol, dave = self.rig.enroll("alice", "bob", "carol", "dave")
        alice.start(bob, carol)
        alice.change("DELETE FROM peers WHERE device_id = ?", bytes.fromhex(carol.device))
        output = alice.add(dave, ok=None)
        self.expect(not output.ok and carol.device[:8] in output.text, output.shown)
        alice.send("to bob")
        self.expect(bob.sync().messages == ["to bob"], "the conversation did not go on")

    def test_a_revoked_device_without_a_route_goes_out_before_anybody_comes_in(self):
        alice, bob, carol, dave = self.rig.enroll("alice", "bob", "carol", "dave")
        alice.start(bob, carol)
        # Whoever comes in has to know whose every device is.
        device = bytes.fromhex(carol.device)
        alice.change("UPDATE peers SET hpke = ? WHERE device_id = ?", bytes(32), device)
        self.rig.recover(carol, "carol again")
        alice.sync()
        output = alice.add(dave, ok=None)
        self.expect(not output.ok and carol.device[:8] in output.text, output.shown)
        alice.remove(carol)
        alice.add(dave)
        alice.send("to both")
        for person in (bob, dave):
            person.sync()
        self.assertEqual([person.history[-1:] for person in (bob, dave)], [["to both"]] * 2)

    def test_a_declined_conversation_makes_no_work(self):
        alice, bob, carol = self.rig.enroll("alice", "bob", "carol")
        usual = self.requests(alice)
        group = bob.start(alice, carol)
        self.assertGreater(self.requests(alice), usual)
        alice.run("chat", "decline", group)
        now = self.requests(alice)
        self.expect(now == usual, f"a sync asks {now} times, and {usual} without it")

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
