"""Losing or retiring a device does not break the conversations it was in."""
import unittest

from pending import pending
from rig import RELAY, RigScenario

PAUSED = "a conversation waits for its creator to remove the retired device by hand"


class DevicesTest(RigScenario):
    def test_the_others_hear_from_somebody_who_retired_two_devices(self):
        phone, bob = self.rig.enroll("phone", "bob")
        laptop, tablet, watch = (self.rig.link(phone, name) for name in ("laptop", "tablet", "watch"))
        phone.start(bob, watch)
        bob.sync(), watch.sync()
        # Bob and the watch are away meanwhile. They will learn the last list
        # from the relay first, and then find both in the conversation.
        phone.revoke(laptop)
        phone.revoke(tablet)
        phone.send("still here")
        for away in (bob, watch):
            self.expect(away.sync().messages == ["still here"], f"{away.name} did not get the message")

    @pending(PAUSED)
    def test_a_conversation_of_two_goes_on_after_one_retires_a_device(self):
        phone, bob = self.rig.enroll("phone", "bob")
        laptop = self.rig.link(phone, "laptop")
        bob.start(phone, laptop)
        phone.sync(), laptop.sync()
        phone.revoke(laptop)
        paused = self.paused(bob, phone)
        self.expect(not paused, paused)

    @pending(PAUSED)
    def test_a_conversation_of_three_goes_on_after_its_creator_is_retired(self):
        phone, bob, carol = self.rig.enroll("phone", "bob", "carol")
        laptop = self.rig.link(phone, "laptop")
        laptop.start(bob, carol, phone)
        for person in (bob, carol, phone):
            person.sync()
        phone.revoke(laptop)
        paused = self.paused(bob, carol, phone)
        self.expect(not paused, paused)

    def lose_two_devices(self, between):
        """Bob, who created the conversation, loses his device, and then the
        phone retires the laptop. The phone is next to make changes, and one
        change has to remove both."""
        phone, bob, carol = self.rig.enroll("phone", "bob", "carol")
        laptop = self.rig.link(phone, "laptop")
        bob.start(phone, laptop, carol)
        for person in (phone, laptop, carol):
            person.sync()
        self.rig.recover(bob, "bob-again")
        between(phone)
        phone.revoke(laptop, ok=None)
        paused = self.paused(phone, carol)
        self.expect(not paused, paused)
        self.expect(not laptop.sync(ok=None).ok, "the relay still serves the retired device")

    @pending("a group change removes only one of the retired devices")
    def test_losing_two_devices_does_not_stop_the_rest(self):
        self.lose_two_devices(between=lambda phone: phone.sync())

    @pending("a group change removes only one of the retired devices")
    def test_losing_two_devices_at_once_does_not_stop_the_rest(self):
        # The phone learns that bob lost his when it has to remove the laptop.
        self.lose_two_devices(between=lambda phone: None)

    def change_before_retiring(self, *names, away):
        """The laptop, which made the conversation, adds dave to it. Everybody
        but one goes on there, and then the phone retires the laptop. Whoever
        was away learns that first, and only later finds the change."""
        phone, dave, *others = self.rig.enroll("phone", "dave", *names)
        laptop = self.rig.link(phone, "laptop")
        laptop.start(*others, phone)
        for person in (phone, *others):
            person.sync()
        laptop.add(dave)
        for person in (phone, dave, *others):
            if person.name != away:
                person.sync()
        next(person for person in others if person.name != away).send("welcome")
        phone.revoke(laptop)
        late = next(person for person in others if person.name == away)
        self.expect(late.sync().messages == ["welcome"], f"{away} did not follow the change")
        # The others come next to the laptop in the order of their names.
        others[0].sync()
        others[0].remove(laptop)
        paused = self.paused(phone, dave, *others)
        self.expect(not paused, paused)

    def test_whoever_was_away_follows_what_a_device_did_before_it_was_retired(self):
        self.change_before_retiring("bob", "carol", away="carol")

    def test_whoever_comes_next_follows_what_a_device_did_before_it_was_retired(self):
        self.change_before_retiring("bob", "carol", away="bob")

    def test_whoever_was_away_reads_what_a_lost_phone_wrote_after_retiring_a_laptop(self):
        # Nobody else is left who can say when the phone did it.
        phone, bob = self.rig.enroll("phone", "bob")
        laptop = self.rig.link(phone, "laptop")
        phone.start(laptop, bob)
        bob.sync()
        phone.revoke(laptop)
        phone.send("only from here now")
        self.rig.recover(phone, "new")
        self.expect(bob.sync().messages == ["only from here now"], "bob did not follow the phone")
        bob.remove(phone)
        paused = self.paused(bob)
        self.expect(not paused, paused)

    def test_somebody_invited_by_a_retired_laptop_joins_what_the_others_have(self):
        phone, bob, carol, dave = self.rig.enroll("phone", "bob", "carol", "dave")
        laptop = self.rig.link(phone, "laptop")
        laptop.start(phone, bob, carol)
        for person in (phone, bob):
            person.sync()
        # Carol has not read the invitation yet. The phone takes the laptop out.
        laptop.add(dave)
        phone.revoke(laptop)
        paused = self.paused(phone, bob, carol)
        self.expect(not paused, paused)

    def retire_and_lose(self, *names):
        """The laptop adds dave and writes, the phone retires the laptop, and
        whoever is not bob goes on there. Then the phone is lost, and bob, who
        was away for all of it, comes next to change the conversation."""
        phone, bob, dave, *others = self.rig.enroll("phone", "bob", "dave", *names)
        laptop = self.rig.link(phone, "laptop")
        laptop.start(phone, bob, *others)
        for person in (phone, bob, *others):
            person.sync()
        laptop.add(dave)
        laptop.send("from the laptop")
        for person in (dave, phone, *others):
            person.sync()
        phone.revoke(laptop)
        for person in others:
            person.sync()
            person.send(f"from {person.name}")
        self.rig.recover(phone, "new")
        bob.sync()
        return phone, bob, dave, *others

    def test_whoever_was_away_reads_what_was_written_between_two_changes(self):
        phone, bob, dave, carol = self.retire_and_lose("carol")
        self.expect(bob.history == ["from the laptop", "from carol"], bob.history)
        bob.remove(phone)
        paused = self.paused(bob, dave, carol)
        self.expect(not paused, paused)

    @pending("a group change removes only one of the retired devices")
    def test_whoever_was_away_is_not_stuck_when_nobody_else_is_left(self):
        phone, bob, dave = self.retire_and_lose()
        bob.remove(phone, ok=None)
        paused = self.paused(bob)
        self.expect(not paused, paused)

    @pending(PAUSED)
    def test_a_cut_before_reading_the_mailbox_does_not_split_the_group(self):
        laptop, bob, carol, dave = self.rig.enroll("laptop", "bob", "carol", "dave")
        phone = self.rig.link(laptop, "phone")
        phone.start(bob, carol)
        for person in (bob, carol, phone):
            person.sync()
        # The last change made by the phone is still unread by bob, who is
        # next to make changes, when its owner retires it.
        phone.add(dave)
        carol.sync()
        carol.send("welcome")
        laptop.revoke(phone)

        def list_learned(_):
            return bob.query("SELECT 1 FROM peers WHERE device_id = ? AND revoked = 1", bytes.fromhex(phone.device))

        waiting = bob.waiting
        self.rig.cut_when(list_learned, bob, "chat", "sync", RELAY)
        self.assertEqual(bob.waiting, waiting, "bob read his mailbox before the cut")
        for person in (bob, carol, dave):
            person.sync()
        paused = self.paused(bob, carol, dave)
        self.expect(not paused, paused)

    def test_a_wrong_mark_goes_away_with_the_next_sync(self):
        alice, phone = self.rig.enroll("alice", "phone")
        laptop = self.rig.link(phone, "laptop")
        alice.start(phone, laptop)
        phone.sync()
        # The phone takes Alice's device, which coordinates, for a retired one.
        phone.change("UPDATE peers SET revoked = 1 WHERE device_id = ?", bytes.fromhex(alice.device))
        refused = phone.revoke(laptop, ok=None)
        self.assertIn("revoked leaf 0", refused.text)
        output = phone.sync(ok=None)
        self.expect(output.ok, output.shown)
        self.expect(not laptop.sync(ok=None).ok, "the relay still serves the retired device")
        alice.sync()
        alice.remove(laptop)
        paused = self.paused(alice, phone)
        self.expect(not paused, paused)

    def test_a_device_that_is_never_turned_on_stops_nobody(self):
        alice, bob = self.rig.enroll("alice", "bob")
        laptop = self.rig.link(alice, "laptop")
        group = alice.start(bob, laptop)
        bob.sync()
        self.rig.relay.fill(laptop.mailbox)
        for text in ("one", "two"):
            alice.send(text)
            bob.send(f"{text} too")
        self.expect(bob.sync().messages == ["one", "two"], "bob did not hear from alice")
        self.expect(alice.sync().messages == ["one too", "two too"], "alice did not hear from bob")

        # Once it is retired, nothing waits for it any more.
        alice.revoke(laptop)
        for person in (alice, bob):
            person.sync()
            waiting = person.query("SELECT count(*) FROM outbox WHERE state = 'sealed'")
            self.assertEqual(waiting, [(0,)])
        paused = self.paused(alice, bob, group=group)
        self.expect(not paused, paused)

    @pending("sending does not explain that nobody is left")
    def test_writing_to_somebody_who_lost_their_only_device_explains_it(self):
        alice, bob = self.rig.enroll("alice", "bob")
        alice.start(bob)
        bob.sync()
        self.rig.recover(bob, "bob-again")
        alice.sync()
        answer = alice.send("hello", ok=None)
        self.expect(not answer.ok and "nobody" in answer.text, answer.shown)


if __name__ == "__main__":
    unittest.main()
