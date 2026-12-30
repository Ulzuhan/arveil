//! What one sync does with each envelope it finds: from the relay to the
//! history, and what stays waiting.
use super::*;
use crate::receive::tests::GIVES_UP;
use arveil_core::client::{CardUse, InvitationHello, InvitationOperation, RequestStatus};
use arveil_core::delivery::{OUT_OF_SYNC, received_event_id};

#[path = "removal_tests.rs"]
mod removal_tests;

/// The mailbox of the profile under test.
const MINE: [u8; 16] = [3; 16];

/// A device that adds others to a conversation, which it starts if it has
/// none. Returns the conversation, the change and the invitation.
fn adds(who: &Client, group: Option<&[u8]>, package: MlsMessage) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let engine = who.mls_engine(who.device().unwrap().unwrap().mls_identity());
    let mut group = match group {
        Some(id) => engine.load_group(id).unwrap(),
        None => engine.create_group().unwrap(),
    };
    let commit = group.commit_builder().add_member(package).unwrap();
    let mut commit = commit.build().unwrap();
    group.apply_pending_commit().unwrap();
    group.write_to_storage().unwrap();
    (
        group.group_id().to_vec(),
        commit.commit_message.to_bytes().unwrap(),
        commit.welcome_messages.remove(0).to_bytes().unwrap(),
    )
}

fn joins(who: &Client, invitation: &[u8]) {
    let engine = who.mls_engine(who.device().unwrap().unwrap().mls_identity());
    let invitation = MlsMessage::from_bytes(invitation).unwrap();
    let mut group = engine.join(&invitation).unwrap();
    group.write_to_storage().unwrap();
}

fn package(who: &Client) -> MlsMessage {
    let engine = who.mls_engine(who.device().unwrap().unwrap().mls_identity());
    engine.key_package().unwrap()
}

/// A device takes others out of a conversation, by their leaves.
fn removes(who: &Client, group: &[u8], leaves: &[u32]) -> Vec<u8> {
    let engine = who.mls_engine(who.device().unwrap().unwrap().mls_identity());
    let mut group = engine.load_group(group).unwrap();
    let mut commit = group.commit_builder();
    for leaf in leaves {
        commit = commit.remove_member(*leaf).unwrap();
    }
    let commit = commit.build().unwrap().commit_message;
    group.apply_pending_commit().unwrap();
    group.write_to_storage().unwrap();
    commit.to_bytes().unwrap()
}

/// A device gives the leaf of somebody to somebody else, in one change.
fn replaces(who: &Client, group: &[u8], leaf: u32, newcomer: &Client) -> Vec<u8> {
    let engine = who.mls_engine(who.device().unwrap().unwrap().mls_identity());
    let mut group = engine.load_group(group).unwrap();
    let commit = group.commit_builder().remove_member(leaf).unwrap();
    let commit = commit.add_member(package(newcomer)).unwrap();
    let commit = commit.build().unwrap().commit_message;
    group.apply_pending_commit().unwrap();
    group.write_to_storage().unwrap();
    commit.to_bytes().unwrap()
}

/// A device reads what somebody else wrote or changed.
fn follows(who: &Client, group: &[u8], message: &[u8]) {
    let engine = who.mls_engine(who.device().unwrap().unwrap().mls_identity());
    let mut group = engine.load_group(group).unwrap();
    let message = MlsMessage::from_bytes(message).unwrap();
    group.process_incoming_message(message).unwrap();
    group.write_to_storage().unwrap();
}

/// The same with a change that it had read before knowing that the device that
/// made it was revoked.
fn had_followed(who: &Client, group: &[u8], change: &[u8]) {
    let engine = who.mls_engine(who.device().unwrap().unwrap().mls_identity());
    let mut group = engine.load_group_before_revocations(group).unwrap();
    let change = MlsMessage::from_bytes(change).unwrap();
    group.process_incoming_message(change).unwrap();
    group.write_to_storage().unwrap();
}

/// How many times a conversation has changed for a device.
fn epoch_of(who: &Client, group: &[u8]) -> u64 {
    let engine = who.mls_engine(who.device().unwrap().unwrap().mls_identity());
    engine.load_group(group).unwrap().current_epoch()
}

/// Somebody new, with one device.
fn somebody() -> Client {
    let client = Client::open(SharedConn::open_in_memory().unwrap()).unwrap();
    client.identity_new().unwrap();
    client.device_new(onboarding::now()).unwrap();
    client
}

impl Fixture {
    fn deliver(&self, relay: &Relay, message: &[u8]) {
        self.deliver_as(relay, random_delivery_id().unwrap(), message);
    }

    /// A message for this profile that the relay does not have yet.
    fn sealed(&self, message: &[u8]) -> (Vec<u8>, envelope::Sealed) {
        let device = open_client(&self.config).unwrap().device();
        let key = device.unwrap().unwrap().keys.envelope_hpke.public;
        let id = random_delivery_id().unwrap();
        let context = EnvelopeContext::new(&[7; 32], &MINE, &id);
        let sealed = envelope::seal(&key, &context, KIND_MLS, message).unwrap();
        (id.to_vec(), sealed)
    }

    /// The contact starts another conversation with this profile, which
    /// joins it in the next sync.
    fn contact_starts(&self, relay: &Relay) -> Vec<u8> {
        let me = open_client(&self.config).unwrap();
        let (group, _, invitation) = adds(&self.contact, None, package(&me));
        self.deliver(relay, &invitation);
        group
    }

    fn texts(&self) -> Vec<String> {
        let texts = self.events("received").into_iter();
        texts.map(|text| String::from_utf8(text).unwrap()).collect()
    }

    fn sync(&self, relay: &Relay) -> OperationResult {
        self.app.sync(&relay.bootstrap()).unwrap()
    }

    fn store(&self) -> SharedConn {
        let path = self.config.dir.join("client.db");
        SharedConn::open_file_keyed(&path, self.config.key()).unwrap()
    }
}

/// How many envelopes a sync refused.
fn refused(result: &OperationResult) -> usize {
    let changes = result.changes.iter();
    changes
        .filter(|change| matches!(change, StateChange::DeliveryRejected { .. }))
        .count()
}

/// How many envelopes stay at the relay.
fn waiting(relay: &Relay) -> usize {
    let queues = relay.probe.queues.lock().unwrap();
    queues.get(&MINE.to_vec()).map_or(0, Vec::len)
}

#[test]
fn an_envelope_that_cannot_be_used_does_not_stop_the_next_one() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let group = f.contact_starts(&relay);
    f.sync(&relay);

    f.deliver(&relay, &[0xff; 200]);
    // From a conversation this profile was never invited to.
    let other = somebody();
    let (unknown, ..) = adds(&other, None, package(&somebody()));
    f.deliver(
        &relay,
        &writes(&other, &unknown, "text", b"for somebody else"),
    );
    f.contact_sends(&relay, "text", b"it arrives");
    f.sync(&relay);
    assert_eq!(f.texts(), ["it arrives"]);
    // Only what may still be explained waits for it.
    assert_eq!(waiting(&relay), 1);
    f.sync(&relay);
    assert_eq!(waiting(&relay), 1);

    f.deliver(&relay, &writes(&f.contact, &group, "text", b"so does this"));
    f.sync(&relay);
    assert_eq!(f.texts(), ["it arrives", "so does this"]);
}

#[test]
fn a_message_with_something_unreadable_in_it_does_not_stop_the_next_one() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    f.contact_sends(&relay, "file", b"not a descriptor");
    f.contact_sends(&relay, "hello", b"\xff");
    f.contact_sends(&relay, "manifest", b"not a list");
    f.contact_sends(&relay, "text", b"it arrives");
    assert_eq!(refused(&f.sync(&relay)), 3);
    assert_eq!((f.texts(), waiting(&relay)), (vec!["it arrives".into()], 0));
}

#[test]
fn a_message_that_mls_cannot_finish_is_refused_and_leaves_nothing() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let (group, _, invitation) = adds(&f.contact, None, package(&me));
    let text = writes(&f.contact, &f.group, "text", b"one");
    for message in [&invitation, &text] {
        let id = random_delivery_id().unwrap();
        let event = received_event_id(&MINE, &id);
        GIVES_UP.lock().unwrap().push(event);
        f.deliver_as(&relay, id, message);
    }
    f.contact_sends(&relay, "text", b"two");
    assert_eq!(refused(&f.sync(&relay)), 2);
    assert_eq!((f.texts(), waiting(&relay)), (vec!["two".into()], 0));

    // Neither the invitation nor the key of the message was used up.
    f.deliver(&relay, &invitation);
    f.deliver(&relay, &text);
    f.deliver(&relay, &writes(&f.contact, &group, "text", b"three"));
    assert_eq!(refused(&f.sync(&relay)), 0);
    assert_eq!(f.texts(), ["two", "one", "three"]);
}

#[test]
fn what_was_refused_is_not_counted_again() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    f.deliver(&relay, &[0xff; 200]);
    let copy = relay.probe.queues.lock().unwrap().clone();
    assert_eq!(refused(&f.sync(&relay)), 1);
    assert_eq!(waiting(&relay), 0);
    // The relay starts again from a copy that still has it.
    *relay.probe.queues.lock().unwrap() = copy;
    let again = f.sync(&relay);
    assert_eq!((refused(&again), waiting(&relay)), (0, 0));
    assert_eq!(totals(again), (1, 0, 1, false));
}

#[test]
fn a_message_of_a_conversation_that_nobody_can_join_is_refused() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let other = somebody();
    let (unknown, ..) = adds(&other, None, package(&somebody()));
    let mut text = writes(&other, &unknown, "text", b"for nobody");
    // Its identifier, after the version and the format.
    text.splice(4..5 + unknown.len(), [1, 7]);
    f.deliver(&relay, &text);
    assert_eq!((refused(&f.sync(&relay)), waiting(&relay)), (1, 0));
}

#[test]
fn a_conversation_is_loaded_once_for_all_that_waits_for_it() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let group = f.contact_starts(&relay);
    f.sync(&relay);
    adds(&f.contact, Some(&group), package(&somebody()));
    for text in written(&f.contact, &group, 2) {
        f.deliver(&relay, &text);
    }
    // While the second one is read, the conversation cannot be loaded.
    f.store()
        .lock()
        .execute_batch(
            "CREATE TRIGGER gone AFTER INSERT ON inbox WHEN NEW.seq = 3
             BEGIN DELETE FROM mls_group_state; END;",
        )
        .unwrap();
    let result = f.sync(&relay);
    let changes = result.changes.iter();
    let waits = changes.filter(|change| {
        matches!(change, StateChange::DeliveryDeferred { reason, .. } if reason.contains("epoch 2"))
    });
    assert_eq!(waits.count(), 2);
}

#[test]
fn only_a_message_of_a_later_epoch_waits_for_it() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let group = f.contact_starts(&relay);
    f.sync(&relay);
    adds(&f.contact, Some(&group), package(&somebody()));
    f.deliver(&relay, &writes(&f.contact, &group, "text", b"later"));
    let device = f.contact.device().unwrap().unwrap();
    let engine = f.contact.mls_engine(device.mls_identity());
    let theirs = engine.load_group(&group).unwrap();
    let info = theirs.group_info_message(true).unwrap();
    f.deliver(&relay, &info.to_bytes().unwrap());
    assert_eq!((refused(&f.sync(&relay)), waiting(&relay)), (1, 1));
}

#[test]
fn a_change_that_this_device_makes_between_two_pages_counts() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let device = f.contact.device().unwrap().unwrap();
    let theirs = f.contact.mls_engine(device.mls_identity());
    let state = || -> Vec<u8> {
        let sql = "SELECT data FROM mls_group_state WHERE group_id = ?1";
        let conn = f.store();
        let state = conn.lock().query_row(sql, [&f.group], |row| row.get(0));
        state.unwrap()
    };
    // The contact follows two changes and writes after each one.
    let mut states = vec![state()];
    let texts = [b"one change", b"two change"].map(|text| {
        let (_, change, _) = adds(&me, Some(&f.group), package(&somebody()));
        states.push(state());
        let mut group = theirs.load_group(&f.group).unwrap();
        let change = MlsMessage::from_bytes(&change).unwrap();
        group.process_incoming_message(change).unwrap();
        group.write_to_storage().unwrap();
        writes(&f.contact, &f.group, "text", text)
    });
    let store = f.store();
    let group = f.group.clone();
    let go_to = move |state: &[u8]| {
        let sql = "UPDATE mls_group_state SET data = ?1 WHERE group_id = ?2";
        store.lock().execute(sql, (state, &group)).unwrap();
    };
    go_to(&states[0]);
    f.deliver(&relay, &texts[1]);
    // The first page only has the text after the second change. This device
    // makes the first one while the relay gives the other text.
    f.deliver(&relay, &texts[0]);
    let last = |queues: &mut HashMap<Vec<u8>, Vec<EnvelopeItem>>| {
        let queue = queues.get_mut(&MINE.to_vec()).unwrap();
        queue.pop().unwrap()
    };
    let next = last(&mut relay.probe.queues.lock().unwrap());
    let probe = relay.probe.clone();
    *relay.probe.during_fetch.lock().unwrap() = Some(Box::new(move || {
        let mut queues = probe.queues.lock().unwrap();
        queues.get_mut(&MINE.to_vec()).unwrap().push(next);
        let first = states[1].clone();
        *probe.during_fetch.lock().unwrap() = Some(Box::new(move || go_to(&first)));
    }));
    f.sync(&relay);
    assert_eq!((f.texts(), waiting(&relay)), (vec!["one change".into()], 1));
}

#[test]
fn a_conversation_that_this_device_is_not_in_has_little_room() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let other = somebody();
    let (unknown, ..) = adds(&other, None, package(&somebody()));
    for text in written(&other, &unknown, 70) {
        f.deliver(&relay, &text);
    }
    let result = f.sync(&relay);
    assert_eq!((refused(&result), waiting(&relay)), (6, 64));
    let waits = |change: &&StateChange| matches!(change, StateChange::DeliveryDeferred { .. });
    let mut waits = result.changes.iter().filter(waits);
    assert!(
        waits.all(|change| matches!(change, StateChange::DeliveryDeferred { group_id: None, .. }))
    );
}

#[test]
fn a_message_ahead_of_its_group_change_is_read_when_the_change_arrives() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let group = f.contact_starts(&relay);
    f.sync(&relay);

    // The change comes in a later sync.
    let (_, change, _) = adds(&f.contact, Some(&group), package(&somebody()));
    f.deliver(&relay, &writes(&f.contact, &group, "text", b"one"));
    f.contact_sends(&relay, "text", b"elsewhere");
    f.sync(&relay);
    assert_eq!(f.texts(), ["elsewhere"]);
    assert_eq!(waiting(&relay), 1);
    f.deliver(&relay, &change);
    f.deliver(&relay, &writes(&f.contact, &group, "text", b"two"));
    f.sync(&relay);
    // In the order in which they were sent, not in that of the changes.
    assert_eq!(f.texts(), ["elsewhere", "one", "two"]);
    assert_eq!(waiting(&relay), 0);

    // It comes in the same sync, after what it explains.
    let (_, change, _) = adds(&f.contact, Some(&group), package(&somebody()));
    f.deliver(&relay, &writes(&f.contact, &group, "text", b"three"));
    f.deliver(&relay, &change);
    f.deliver(&relay, &writes(&f.contact, &group, "text", b"four"));
    f.sync(&relay);
    assert_eq!(f.texts()[3..], ["three", "four"]);
    assert_eq!(waiting(&relay), 0);
}

#[test]
fn a_conversation_is_read_when_its_invitation_arrives_late() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let group = f.contact_starts(&relay);
    let invitation = relay.probe.queues.lock().unwrap().remove(&MINE.to_vec());
    f.deliver(&relay, &writes(&f.contact, &group, "text", b"before it"));
    f.sync(&relay);
    assert_eq!((f.texts().len(), waiting(&relay)), (0, 1));
    let mut invitation = invitation.unwrap().remove(0);
    invitation.seq = relay.probe.last_seq.fetch_add(1, Ordering::SeqCst) + 1;
    let mut queues = relay.probe.queues.lock().unwrap();
    queues.get_mut(&MINE.to_vec()).unwrap().push(invitation);
    drop(queues);
    f.sync(&relay);
    assert_eq!((f.texts(), waiting(&relay)), (vec!["before it".into()], 0));
}

#[test]
fn a_device_list_waits_whole_for_the_route_of_its_identity() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let group = f.contact_starts(&relay);
    let newcomer = somebody();
    let identity = newcomer.identity_id().unwrap().unwrap();
    let (_, change, _) = adds(&f.contact, Some(&group), package(&newcomer));
    f.deliver(&relay, &change);
    let list = newcomer.latest_manifest().unwrap().unwrap();
    f.deliver(&relay, &writes(&f.contact, &group, "manifest", &list));
    f.sync(&relay);
    assert_eq!(waiting(&relay), 1);

    let route = route_of(&newcomer);
    f.deliver(
        &relay,
        &writes(&f.contact, &group, "roster", route.as_bytes()),
    );
    // It was opened once already, and can be opened again.
    assert_eq!(refused(&f.sync(&relay)), 0);
    assert_eq!(waiting(&relay), 0);
    let me = open_client(&f.config).unwrap();
    assert!(me.peer_manifest_state(&identity).unwrap().is_some());
}

#[test]
fn an_invitation_never_replaces_a_conversation() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let group = f.contact_starts(&relay);
    f.sync(&relay);
    let me = open_client(&f.config).unwrap();
    let engine = me.mls_engine(me.device().unwrap().unwrap().mls_identity());
    let before = engine.load_group(&group).unwrap();

    // The contact takes this device out for themselves and invites it again,
    // to a conversation that now has the same identifier.
    let device = f.contact.device().unwrap().unwrap();
    let theirs = f.contact.mls_engine(device.mls_identity());
    let mut out = theirs.load_group(&group).unwrap();
    let removal = out
        .commit_builder()
        .remove_member(before.current_member_index());
    removal.unwrap().build().unwrap();
    out.apply_pending_commit().unwrap();
    let again = out.commit_builder().add_member(package(&me)).unwrap();
    let mut again = again.build().unwrap();
    let invitation = again.welcome_messages.remove(0).to_bytes().unwrap();
    f.deliver(&relay, &invitation);
    f.sync(&relay);
    assert_eq!(waiting(&relay), 0);
    let after = engine.load_group(&group).unwrap();
    assert_eq!(after.current_epoch(), before.current_epoch());

    // It goes on in both directions.
    f.deliver(&relay, &writes(&f.contact, &group, "text", b"still here"));
    f.sync(&relay);
    assert_eq!(f.texts(), ["still here"]);
    let mine = MlsMessage::from_bytes(&writes(&me, &group, "text", b"so am I")).unwrap();
    let mut theirs = theirs.load_group(&group).unwrap();
    assert!(theirs.process_incoming_message(mine).is_ok());
}

/// What a device writes, without sending it yet.
fn written(who: &Client, group: &[u8], count: usize) -> Vec<Vec<u8>> {
    let engine = who.mls_engine(who.device().unwrap().unwrap().mls_identity());
    let mut group = engine.load_group(group).unwrap();
    let texts = (0..count).map(|n| {
        let event = encode_event("text", format!("{n}").as_bytes()).unwrap();
        let text = group.encrypt_application_message(&event, Default::default());
        text.unwrap().to_bytes().unwrap()
    });
    let texts = texts.collect();
    group.write_to_storage().unwrap();
    texts
}

#[test]
fn up_to_a_thousand_messages_may_arrive_late() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let mut texts = written(&f.contact, &f.group, 1001);
    f.deliver(&relay, &texts.pop().unwrap());
    f.sync(&relay);
    assert_eq!(f.texts(), ["1000"]);
    texts.iter().for_each(|text| f.deliver(&relay, text));
    while f.sync(&relay).more() {}
    assert_eq!((f.texts().len(), waiting(&relay)), (1001, 0));
    assert!(f.events(OUT_OF_SYNC).is_empty());
}

#[test]
fn too_many_lost_messages_stop_only_what_the_same_person_writes_there() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let group = f.contact_starts(&relay);
    let another = somebody();
    let (_, change, invitation) = adds(&f.contact, Some(&group), package(&another));
    joins(&another, &invitation);
    f.deliver(&relay, &change);
    let texts = written(&f.contact, &group, 1102);
    f.deliver(&relay, &texts[1100]);
    f.deliver(&relay, &texts[1101]);
    f.deliver(&relay, &writes(&another, &group, "text", b"from another"));
    f.contact_sends(&relay, "text", b"elsewhere");
    f.sync(&relay);
    assert_eq!(f.texts(), ["from another", "elsewhere"]);
    assert_eq!(waiting(&relay), 0);
    // Said once, whatever is lost of the same epoch.
    assert_eq!(f.events(OUT_OF_SYNC).len(), 1);
}

/// Everybody of a conversation, as this device knows them.
fn knows(f: &Fixture, group: &[u8], devices: &[&Client]) {
    meets(&open_client(&f.config).unwrap(), group, devices);
}

/// The others of a conversation, as one of its devices knows them.
fn meets(who: &Client, group: &[u8], devices: &[&Client]) {
    let peers = devices.iter().map(|who| {
        let device = who.device().unwrap().unwrap();
        Peer {
            identity: who.identity_id().unwrap().unwrap(),
            device_id: device.keys.device_id.to_vec(),
            credential_hash: device.credential_hash,
            root_public: who.root_public().unwrap().unwrap().as_bytes().to_vec(),
            mailbox: Some(device.keys.device_id[..16].to_vec()),
            write_cap: Some(vec![6; 32]),
            hpke: Some(device.keys.envelope_hpke.public),
            revoked: false,
        }
    });
    who.conversation_save(&Conversation {
        group_id: group.to_vec(),
        creator: false,
        peers: peers.collect(),
    })
    .unwrap();
}

#[test]
fn a_loss_names_who_wrote_only_if_it_can_be_nobody_else() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let alone = f.contact_starts(&relay);
    f.sync(&relay);
    knows(&f, &alone, &[&f.contact]);
    for group in [&alone, &f.group] {
        f.deliver(&relay, &written(&f.contact, group, 1102)[1101]);
    }
    f.sync(&relay);
    let page = |group: &Vec<u8>| f.app.history_page(group, None, 10).unwrap();
    let notice = page(&alone).events.pop().unwrap();
    assert_eq!(notice.notice, Some(Notice::OutOfSync));
    assert_eq!(notice.sender_identity, f.contact.identity_id().unwrap());
    let nobody = |group: &Vec<u8>| {
        let notice = page(group).events.pop().unwrap();
        assert_eq!(notice.notice, Some(Notice::OutOfSync));
        assert_eq!(notice.sender_identity, None);
    };
    nobody(&f.group);

    // Somebody whose route has not arrived may have written it.
    let another = somebody();
    let (_, change, invitation) = adds(&f.contact, Some(&alone), package(&another));
    joins(&another, &invitation);
    f.deliver(&relay, &change);
    f.deliver(&relay, &written(&another, &alone, 1102)[1101]);
    f.sync(&relay);
    nobody(&alone);

    // Of an epoch gone, somebody who was there then may have written it.
    let (_, change, _) = adds(&f.contact, Some(&alone), package(&somebody()));
    let late = written(&f.contact, &alone, 1102).pop().unwrap();
    let (_, next, _) = adds(&f.contact, Some(&alone), package(&somebody()));
    for message in [change, next, late] {
        f.deliver(&relay, &message);
    }
    f.sync(&relay);
    assert_eq!(f.events(OUT_OF_SYNC).len(), 4);
    nobody(&alone);
}

/// The contact changes the group in place of this device, which only the
/// lowest leaf may do: they believe that the devices before theirs were revoked.
fn contact_goes_first(f: &Fixture) -> Vec<u8> {
    let me = open_client(&f.config).unwrap();
    let conversation = me.conversation(&f.group).unwrap().unwrap();
    let mut peers = conversation.peers;
    peers.retain(|peer| peer.device_id == f.target);
    let mut mine = peers[0].clone();
    mine.device_id = me.device().unwrap().unwrap().keys.device_id.to_vec();
    peers.push(mine);
    peers.iter_mut().for_each(|peer| peer.revoked = true);
    f.contact
        .conversation_save(&Conversation {
            group_id: f.group.clone(),
            creator: false,
            peers,
        })
        .unwrap();
    let device = f.contact.device().unwrap().unwrap();
    let engine = f.contact.mls_engine(device.mls_identity());
    let mut group = engine.load_group(&f.group).unwrap();
    let removal = group.commit_builder().remove_member(0).unwrap();
    let removal = removal.remove_member(1).unwrap().build().unwrap();
    removal.commit_message.to_bytes().unwrap()
}

fn is_forbidden(change: &StateChange) -> bool {
    matches!(change, StateChange::DeliveryRejected { reason, .. }
        if reason.contains("only the lowest active leaf may commit"))
}

#[test]
fn a_change_that_nobody_may_make_is_refused_when_no_list_is_missing() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let mine = me.mls_engine(me.device().unwrap().unwrap().mls_identity());
    let epoch = mine.load_group(&f.group).unwrap().current_epoch();
    f.deliver(&relay, &contact_goes_first(&f));

    // The relay does not say whether the contact has a newer list: of that
    // one, or of any.
    let contact = f.contact.identity_id().unwrap().unwrap();
    for code in [500, 429] {
        let contact = contact.clone();
        relay.refuses(move |request| match request {
            Payload::ManifestGet { identity_id } => (*identity_id == contact).then_some(code),
            _ => None,
        });
        f.sync(&relay);
        assert_eq!(waiting(&relay), 1);
    }
    relay.refuses_nothing();
    assert!(f.sync(&relay).changes.iter().any(is_forbidden));
    assert_eq!(waiting(&relay), 0);
    let after = mine.load_group(&f.group).unwrap();
    assert_eq!(after.current_epoch(), epoch);
}

/// Proposals of a member of a conversation, each one on its own: to add
/// somebody, and to take out its second device.
fn proposes(who: &Client, group: &[u8]) -> [MlsMessage; 2] {
    let engine = who.mls_engine(who.device().unwrap().unwrap().mls_identity());
    let mut group = engine.load_group(group).unwrap();
    let newcomer = package(&somebody());
    [
        group.propose_add(newcomer, Vec::new()).unwrap(),
        group.propose_remove(1, Vec::new()).unwrap(),
    ]
}

#[test]
fn a_proposal_changes_nothing_and_keeps_nobody_from_writing() {
    // An earlier version kept them with the group.
    for kept in [false, true] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        let mine = me.mls_engine(me.device().unwrap().unwrap().mls_identity());
        let proposals = proposes(&f.contact, &f.group);
        if kept {
            let mut group = mine.load_group(&f.group).unwrap();
            for proposal in proposals {
                group.process_incoming_message(proposal).unwrap();
            }
            group.write_to_storage().unwrap();
        } else {
            for proposal in proposals {
                f.deliver(&relay, &proposal.to_bytes().unwrap());
            }
            let result = f.sync(&relay);
            assert_eq!((refused(&result), waiting(&relay)), (2, 0));
        }
        let sent = f.app.send_message(&relay.bootstrap(), "still here", None);
        assert!(sent.is_ok(), "{sent:?}");

        // This device changes the group: only as it decides.
        let target = hex::encode(&f.target);
        f.app.revoke_device(&relay.bootstrap(), &target).unwrap();
        let members = roster_device_ids(&mine.load_group(&f.group).unwrap());
        let device = |who: &Client| who.device().unwrap().unwrap().keys.device_id.to_vec();
        assert_eq!(members, [device(&me), device(&f.contact)]);
    }
}

#[test]
fn a_proposal_is_refused_without_waiting_for_its_conversation_or_its_epoch() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let group = f.contact_starts(&relay);
    f.sync(&relay);
    let other = somebody();
    let (unknown, ..) = adds(&other, None, package(&somebody()));
    adds(&f.contact, Some(&group), package(&somebody()));
    for (who, group) in [(&other, &unknown), (&f.contact, &group)] {
        for proposal in proposes(who, group) {
            f.deliver(&relay, &proposal.to_bytes().unwrap());
        }
    }
    assert_eq!((refused(&f.sync(&relay)), waiting(&relay)), (4, 0));
}

#[test]
fn a_list_that_the_relay_gives_says_whether_one_is_missing() {
    for (case, refused) in [("newest", true), ("older", true), ("damaged", false)] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        let mut list = f.contact.latest_manifest().unwrap().unwrap();
        if case == "older" {
            let laptop = Client::open(SharedConn::open_in_memory().unwrap()).unwrap();
            let keys = laptop.device_pending_new().unwrap().keys.public();
            let now = onboarding::now();
            let (_, newer) = f.contact.device_authorize(&keys, now).unwrap();
            let identity = f.contact.identity_id().unwrap().unwrap();
            me.peer_manifest_accept(&identity, &newer).unwrap();
        } else if case == "damaged" {
            *list.last_mut().unwrap() ^= 1;
        }
        relay.probe.manifests.lock().unwrap().push(list);
        f.deliver(&relay, &contact_goes_first(&f));
        let result = f.sync(&relay);
        let forbidden = result.changes.iter().any(is_forbidden);
        let found = (forbidden, waiting(&relay));
        let expected = (refused, usize::from(!refused));
        assert_eq!(found, expected, "{case}: {:?}", result.changes);
    }
}

/// Whose device lists a sync asks the relay for, in order.
fn asks(f: &Fixture, relay: &Relay) -> Vec<Vec<u8>> {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let all = asked.clone();
    relay.refuses(move |request| {
        if let Payload::ManifestGet { identity_id } = request {
            all.lock().unwrap().push(identity_id.clone());
        }
        None
    });
    f.sync(relay);
    relay.refuses_nothing();
    let asked = asked.lock().unwrap();
    asked.clone()
}

/// The identities of this profile and of others, in order.
fn owners(f: &Fixture, others: &[&Client]) -> Vec<Vec<u8>> {
    let me = open_client(&f.config).unwrap();
    let everybody = [&[&me], others].concat();
    let everybody = everybody.into_iter();
    everybody
        .map(|who| who.identity_id().unwrap().unwrap())
        .collect()
}

#[test]
fn a_sync_asks_only_for_the_lists_of_who_is_in_a_conversation() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let group = starts(&f, &relay, &f.contact, &[&me]);
    // The profile also has routes of devices that are in none.
    let named: Vec<_> = (0..20).map(|_| somebody()).collect();
    let everybody: Vec<_> = named.iter().collect();
    knows(&f, &group, &everybody);
    knows(&f, &f.group, &everybody);
    assert_eq!(asks(&f, &relay), owners(&f, &[&f.contact]));

    // One of them joins: the change after that needs that list, and no other.
    for newcomer in [&named[7], &somebody()] {
        let (_, change, _) = adds(&f.contact, Some(&group), package(newcomer));
        f.deliver(&relay, &change);
    }
    let expected = owners(&f, &[&f.contact, &named[7]]);
    assert_eq!(asks(&f, &relay), expected);
    assert_eq!((epoch_of(&me, &group), waiting(&relay)), (3, 0));
    let mut now = asks(&f, &relay);
    now.sort();
    let mut expected = expected;
    expected.sort();
    assert_eq!(now, expected);
}

#[test]
fn a_declined_conversation_asks_for_nothing() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let [stranger, other] = [(); 2].map(|()| somebody());
    let group = starts(&f, &relay, &stranger, &[&me, &other]);
    assert_eq!(asks(&f, &relay).len(), 4);
    f.app.answer_request(&group, false).unwrap();
    let (_, change, _) = adds(&stranger, Some(&group), package(&somebody()));
    f.deliver(&relay, &change);
    assert_eq!(asks(&f, &relay), owners(&f, &[&f.contact]));
    assert_eq!((epoch_of(&me, &group), waiting(&relay)), (1, 0));
}

#[test]
fn a_declined_conversation_asks_nothing_about_an_invitation() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let stranger = somebody();
    let group = starts(&f, &relay, &stranger, &[&me]);
    // It gave an invitation of this person, which the relay says nothing of.
    let now = onboarding::now() as i64;
    me.invitation_operation_save(&InvitationOperation {
        id: vec![1; 32],
        direction: "outgoing".into(),
        link: "link".into(),
        request_key: vec![],
        claim_key: vec![],
        secret: vec![2; 16],
        state: "pending".into(),
        created_at: now,
        expires_at: now + 1000,
        claimant: vec![],
        group_id: vec![],
        key_package: vec![],
        checked_at: 0,
    })
    .unwrap();
    me.invitation_hello_save(&InvitationHello {
        group_id: group.clone(),
        invitation_id: vec![1; 32],
        sender: stranger.identity_id().unwrap().unwrap(),
        name: None,
    })
    .unwrap();
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    relay.refuses(move |request| {
        let asks = matches!(request, Payload::InviteGet { .. });
        count.fetch_add(asks.into(), Ordering::SeqCst);
        asks.then_some(503)
    });
    f.sync(&relay);
    assert_eq!(asked.swap(0, Ordering::SeqCst), 1);
    f.app.answer_request(&group, false).unwrap();
    f.sync(&relay);
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    assert!(me.invitation_hellos().unwrap().is_empty());
}

#[test]
fn a_code_verifies_nobody_who_was_declined() {
    for declined in ["never", "before", "meanwhile"] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        let stranger = somebody();
        let group = starts(&f, &relay, &stranger, &[&me]);
        // It used the code that this person showed, and the relay has not said
        // yet whose it is.
        let who = stranger.identity_id().unwrap().unwrap();
        me.request_set_from(&group, &who).unwrap();
        me.request_set_card(&group, &CardUse::InPersonPending, None)
            .unwrap();
        let list = stranger.latest_manifest().unwrap().unwrap();
        relay.probe.manifests.lock().unwrap().push(list);
        let credential = stranger.device().unwrap().unwrap().credential;
        *relay.probe.credential.lock().unwrap() = credential;
        if declined == "before" {
            f.app.answer_request(&group, false).unwrap();
        }
        let asked = Arc::new(AtomicUsize::new(0));
        let count = asked.clone();
        let (store, there) = (f.store(), group.clone());
        relay.refuses(move |request| {
            if matches!(request, Payload::CredentialGet { .. }) {
                count.fetch_add(1, Ordering::SeqCst);
                if declined == "meanwhile" {
                    let declines = "UPDATE conversations SET request = 2 WHERE group_id = ?1";
                    store.lock().execute(declines, [&there]).unwrap();
                }
            }
            None
        });
        f.sync(&relay);
        f.sync(&relay);
        let asks = usize::from(declined != "before");
        assert_eq!(asked.load(Ordering::SeqCst), asks, "{declined}");
        let accepted = me.contact_is_accepted(&who).unwrap();
        assert_eq!(accepted, declined == "never", "{declined}");
        let request = me.request(&group).unwrap().map(|request| request.status);
        let expected = (declined != "never").then_some(RequestStatus::Declined);
        assert_eq!(request, expected, "{declined}");
    }
}

#[test]
fn a_conversation_that_waits_for_an_answer_goes_after_the_others() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let [stranger, other] = [(); 2].map(|()| somebody());
    let group = starts(&f, &relay, &stranger, &[&me, &other]);
    // It is the oldest, and gives the mailbox of the contact as that of
    // somebody else, with another capability.
    let contact = vec![11; 16];
    let id = id_of(&stranger);
    {
        let store = f.store();
        let store = store.lock();
        let oldest = "UPDATE conversations SET created_at = 0 WHERE group_id = ?1";
        assert_eq!(store.execute(oldest, [&group]).unwrap(), 1);
        let route = "UPDATE peers SET mailbox = ?1 WHERE device_id = ?2";
        assert_eq!(store.execute(route, [&contact, &id]).unwrap(), 1);
    }
    let tried = Arc::new(Mutex::new(Vec::new()));
    let full = Arc::new(AtomicBool::new(false));
    let (all, now) = (tried.clone(), full.clone());
    relay.refuses(move |request| match request {
        Payload::EnvelopePut {
            write_capability, ..
        } => {
            all.lock().unwrap().push(write_capability[0]);
            let wrong = (write_capability[0] == 6).then_some(403);
            now.load(Ordering::SeqCst).then_some(429).or(wrong)
        }
        _ => None,
    });
    let queues = |mailbox: &[u8], id: u8| {
        let (s, _) = session(&f.config).unwrap();
        let bytes = [id; 16];
        s.delivery
            .enqueue(mailbox, &bytes, None, &bytes, &bytes)
            .unwrap();
    };
    queues(&contact, 1);
    f.sync(&relay);
    assert_eq!(*tried.lock().unwrap(), [12]);

    // It says whose a full mailbox is only if no other conversation does.
    full.store(true, Ordering::SeqCst);
    queues(&contact, 2);
    queues(&id_of(&other), 3);
    let result = f.sync(&relay);
    let mut named = Vec::new();
    for change in &result.changes {
        if let StateChange::MailboxBlocked { devices, .. } = change {
            named.extend(devices.iter().map(|device| device.device_id.clone()));
        }
    }
    named.sort();
    let mut expected = vec![id_of(&f.contact), id_of(&other)];
    expected.sort();
    assert_eq!(named, expected);
}

#[test]
fn a_sync_knows_which_devices_of_those_it_meets_were_revoked() {
    for declined in [false, true] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        let phone = somebody();
        let laptop = device_of(&phone);
        if declined {
            let first = starts(&f, &relay, &phone, &[&me, &laptop]);
            f.app.answer_request(&first, false).unwrap();
        }
        let (group, invitation) = invites(&laptop, &[&me, &phone]);
        let routes = [&laptop, &phone].map(route_of).join("\n");
        f.deliver(&relay, &invitation);
        f.deliver(
            &relay,
            &writes(&laptop, &group, "roster", routes.as_bytes()),
        );
        let (list, _) = phone.device_revoke(&id_of(&laptop)).unwrap();
        relay.probe.manifests.lock().unwrap().push(list);
        f.sync(&relay);
        let revoked = |who| me.leaf_revoked(&group, &id_of(who)).unwrap();
        assert_eq!(
            (revoked(&laptop), revoked(&phone)),
            (true, false),
            "declined: {declined}"
        );
    }
}

#[test]
fn a_sync_does_not_read_again_without_end() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    // Every time that this device asks about whoever it has met, somebody else
    // starts a conversation with it.
    let count = MAX_AGAIN + 3;
    let mut started: Vec<_> = (0..count)
        .map(|_| {
            let who = somebody();
            let (group, invitation) = invites(&who, &[&me]);
            let roster = writes(&who, &group, "roster", route_of(&who).as_bytes());
            [invitation, roster].map(|message| f.sealed(&message))
        })
        .collect();
    let probe = relay.probe.clone();
    let mut start = move || {
        for (id, sealed) in started.pop().into_iter().flatten() {
            probe.enqueue(&MINE, id, sealed);
        }
    };
    start();
    let mut read = false;
    relay.refuses(move |request| {
        read |= matches!(request, Payload::EnvelopeFetch { .. });
        if read && matches!(request, Payload::ManifestGet { .. }) {
            start();
        }
        None
    });
    let (_, _, _, more) = totals(f.sync(&relay));
    assert!(more);
    let conversations = || me.conversations().unwrap().len();
    assert_eq!(conversations(), 1 + MAX_AGAIN + 1);
    // The next one goes on from there.
    let (_, _, _, more) = totals(f.sync(&relay));
    assert_eq!((conversations(), more), (1 + count, false));
}

#[test]
fn a_sync_that_ends_after_reading_does_not_hide_a_revocation() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let phone = somebody();
    let (group, invitation) = invites(&phone, &[&me]);
    f.deliver(&relay, &invitation);
    f.deliver(
        &relay,
        &writes(&phone, &group, "roster", route_of(&phone).as_bytes()),
    );
    me.device_revoke(&f.target).unwrap();
    let theirs = phone.identity_id().unwrap().unwrap();
    relay.refuses(move |request| match request {
        Payload::ManifestGet { identity_id } => (*identity_id == theirs).then_some(401),
        _ => None,
    });
    let stopped = f.app.sync(&relay.bootstrap()).unwrap_err();
    let mut changes = stopped.partial_result().changes.iter();
    assert!(changes.any(|change| matches!(change, StateChange::ConversationManifestSent { .. })));
}

/// Another device of the contact, which this profile knows of.
fn another_device(f: &Fixture) -> Client {
    let device = device_of(&f.contact);
    let me = open_client(&f.config).unwrap();
    let identity = f.contact.identity_id().unwrap().unwrap();
    let list = f.contact.latest_manifest().unwrap().unwrap();
    me.peer_manifest_accept(&identity, &list).unwrap();
    device
}

/// Another device of somebody.
fn device_of(who: &Client) -> Client {
    let device = Client::open(SharedConn::open_in_memory().unwrap()).unwrap();
    let keys = device.device_pending_new().unwrap().keys.public();
    let now = onboarding::now();
    let (credential, list) = who.device_authorize(&keys, now).unwrap();
    let root = who.root_public().unwrap().unwrap();
    device
        .device_link_complete(&credential, &list, root.as_bytes(), now)
        .unwrap();
    device
}

fn id_of(who: &Client) -> Vec<u8> {
    who.device().unwrap().unwrap().keys.device_id.to_vec()
}

/// A device starts a conversation with these, one of them this profile, and
/// each takes the next leaf.
fn starts(f: &Fixture, relay: &Relay, who: &Client, others: &[&Client]) -> Vec<u8> {
    let (group, invitation) = invites(who, others);
    let me = id_of(&open_client(&f.config).unwrap());
    let mut members = vec![who];
    members.extend(others.iter().filter(|other| id_of(other) != me));
    for other in &members[1..] {
        joins(other, &invitation);
    }
    f.deliver(relay, &invitation);
    f.sync(relay);
    knows(f, &group, &members);
    group
}

/// A new conversation, and the invitation to it.
fn invites(who: &Client, others: &[&Client]) -> (Vec<u8>, Vec<u8>) {
    let engine = who.mls_engine(who.device().unwrap().unwrap().mls_identity());
    let mut started = engine.create_group().unwrap();
    let mut commit = started.commit_builder();
    for other in others {
        commit = commit.add_member(package(other)).unwrap();
    }
    let mut commit = commit.build().unwrap();
    started.apply_pending_commit().unwrap();
    started.write_to_storage().unwrap();
    let invitation = commit.welcome_messages.remove(0).to_bytes().unwrap();
    (started.group_id().to_vec(), invitation)
}

/// Where to write to a device, for a list of routes.
fn route_of(who: &Client) -> String {
    let route = OwnMailbox {
        mailbox_id: vec![13; 16],
        read_capability: vec![14; 32],
        write_capability: vec![15; 32],
    };
    route_string(who, &who.device().unwrap().unwrap(), &route).unwrap()
}

/// The contact revokes one of their devices, and the relay has the list that
/// says so.
fn revokes(f: &Fixture, relay: &Relay, device: &Client) {
    let (list, _) = f.contact.device_revoke(&id_of(device)).unwrap();
    relay.probe.manifests.lock().unwrap().push(list);
}

#[test]
fn the_removal_of_a_revoked_device_goes_before_its_own_changes() {
    // Read in the same sync as the removal, or in an earlier one.
    for (earlier, wrote) in [(false, true), (true, true), (true, false)] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        let laptop = another_device(&f);
        let group = starts(&f, &relay, &laptop, &[&f.contact, &me]);
        revokes(&f, &relay, &laptop);
        let newcomer = somebody();
        let (_, change, invitation) = adds(&laptop, Some(&group), package(&newcomer));
        joins(&newcomer, &invitation);
        f.deliver(&relay, &change);
        // Neither the word of who made the change nor that of who came in.
        let texts = if wrote {
            vec![&laptop, &newcomer]
        } else {
            vec![]
        };
        for who in &texts {
            f.deliver(&relay, &writes(who, &group, "text", b"elsewhere"));
        }
        if earlier {
            f.sync(&relay);
            let expected = (1, 1 + texts.len());
            assert_eq!((epoch_of(&me, &group), waiting(&relay)), expected);
        }
        f.deliver(&relay, &removes(&f.contact, &group, &[0]));
        f.deliver(&relay, &writes(&f.contact, &group, "text", b"still here"));
        assert_eq!(refused(&f.sync(&relay)), 1 + texts.len());
        assert_eq!((f.texts(), waiting(&relay)), (vec!["still here".into()], 0));
        // Only messages can have been lost with that change.
        assert_eq!(f.events(OUT_OF_SYNC).len(), usize::from(wrote));
        // It goes on in both directions.
        let answer = writes(&me, &group, "text", b"so am I");
        follows(&f.contact, &group, &answer);
    }
}

#[test]
fn a_change_made_before_its_device_was_revoked_is_applied() {
    // The next device to change the conversation went on after both changes:
    // it wrote there, or took out the device that made them.
    for wrote in [false, true] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        let laptop = another_device(&f);
        let group = starts(&f, &relay, &laptop, &[&f.contact, &me]);
        // All of it while this device is off.
        f.deliver(&relay, &writes(&laptop, &group, "text", b"one"));
        for _ in 0..2 {
            let (_, change, _) = adds(&laptop, Some(&group), package(&somebody()));
            follows(&f.contact, &group, &change);
            f.deliver(&relay, &change);
        }
        f.deliver(&relay, &writes(&laptop, &group, "text", b"two"));
        if wrote {
            let text = writes(&f.contact, &group, "text", b"three");
            f.deliver(&relay, &text);
        }
        revokes(&f, &relay, &laptop);
        if !wrote {
            f.deliver(&relay, &removes(&f.contact, &group, &[0]));
            let text = writes(&f.contact, &group, "text", b"three");
            f.deliver(&relay, &text);
        }
        assert_eq!(refused(&f.sync(&relay)), 0);
        assert_eq!(f.texts(), ["one", "two", "three"]);
        assert_eq!(waiting(&relay), 0);
        assert_eq!(epoch_of(&me, &group), epoch_of(&f.contact, &group));
    }
}

#[test]
fn copies_of_a_change_do_not_hide_what_was_written_after_it() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let laptop = another_device(&f);
    let group = starts(&f, &relay, &laptop, &[&f.contact, &me]);
    for _ in 0..4 {
        let change = removes(&laptop, &group, &[]);
        follows(&f.contact, &group, &change);
        for _ in 0..8 {
            f.deliver(&relay, &change);
        }
    }
    revokes(&f, &relay, &laptop);
    f.deliver(&relay, &writes(&f.contact, &group, "text", b"one"));
    f.sync(&relay);
    assert_eq!((f.texts(), waiting(&relay)), (vec!["one".into()], 0));
    assert_eq!(epoch_of(&me, &group), 5);
}

#[test]
fn whoever_changes_the_conversation_next_says_if_a_change_came_first() {
    for read_it in [false, true] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        let another = somebody();
        let laptop = another_device(&f);
        let group = starts(&f, &relay, &laptop, &[&f.contact, &another, &me]);
        let (_, change, _) = adds(&laptop, Some(&group), package(&somebody()));
        follows(&another, &group, &change);
        if read_it {
            follows(&f.contact, &group, &change);
        }
        revokes(&f, &relay, &laptop);
        f.deliver(&relay, &change);
        f.deliver(&relay, &writes(&another, &group, "text", b"one"));
        // The contact comes next, and has not said anything.
        f.sync(&relay);
        assert_eq!((epoch_of(&me, &group), waiting(&relay)), (1, 2));

        f.deliver(&relay, &removes(&f.contact, &group, &[0]));
        f.deliver(&relay, &writes(&f.contact, &group, "text", b"two"));
        f.sync(&relay);
        let texts = if read_it {
            vec!["one", "two"]
        } else {
            vec!["two"]
        };
        assert_eq!(
            (f.texts(), waiting(&relay)),
            (texts.into_iter().map(String::from).collect(), 0)
        );
        assert_eq!(epoch_of(&me, &group), epoch_of(&f.contact, &group));
        // What the other one wrote was lost.
        assert_eq!(f.events(OUT_OF_SYNC).len(), usize::from(!read_it));
    }
}

#[test]
fn the_next_device_to_change_a_conversation_hears_it_from_another_member() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let another = somebody();
    let laptop = another_device(&f);
    let group = starts(&f, &relay, &laptop, &[&me, &f.contact, &another]);
    let newcomer = somebody();
    let (_, change, invitation) = adds(&laptop, Some(&group), package(&newcomer));
    joins(&newcomer, &invitation);
    follows(&another, &group, &change);
    revokes(&f, &relay, &laptop);
    f.deliver(&relay, &change);
    // Neither the one that made the change nor those it brought.
    for who in [&laptop, &newcomer] {
        f.deliver(&relay, &writes(who, &group, "text", b"one"));
    }
    f.sync(&relay);
    assert_eq!((epoch_of(&me, &group), waiting(&relay)), (1, 3));

    f.deliver(&relay, &writes(&another, &group, "text", b"two"));
    f.sync(&relay);
    assert_eq!((epoch_of(&me, &group), waiting(&relay)), (2, 0));
    assert_eq!(f.texts(), ["one", "one", "two"]);
}

#[test]
fn only_what_was_written_after_a_change_says_that_it_came_first() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let laptop = another_device(&f);
    let group = starts(&f, &relay, &laptop, &[&f.contact, &me]);
    // It waits for a route, and is from before the change.
    let other = Client::open(SharedConn::open_in_memory().unwrap()).unwrap();
    let keys = other.device_pending_new().unwrap().keys.public();
    let list = somebody().device_authorize(&keys, onboarding::now());
    let list = list.unwrap().1;
    f.deliver(&relay, &writes(&f.contact, &group, "manifest", &list));
    f.sync(&relay);
    assert_eq!(waiting(&relay), 1);

    let (_, change, _) = adds(&laptop, Some(&group), package(&somebody()));
    follows(&f.contact, &group, &change);
    revokes(&f, &relay, &laptop);
    f.deliver(&relay, &change);
    f.sync(&relay);
    assert_eq!((epoch_of(&me, &group), waiting(&relay)), (1, 2));
    f.deliver(&relay, &writes(&f.contact, &group, "text", b"one"));
    f.sync(&relay);
    assert_eq!((epoch_of(&me, &group), waiting(&relay)), (2, 1));
}

#[test]
fn a_change_cannot_choose_who_comes_next() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let laptop = another_device(&f);
    let group = starts(&f, &relay, &laptop, &[&f.contact, &me]);
    let known = me.conversation(&group).unwrap().unwrap();
    revokes(&f, &relay, &laptop);
    f.sync(&relay);

    // It takes out the contact and gives somebody else their place, who
    // makes the change that takes the laptop out.
    let newcomer = somebody();
    let engine = laptop.mls_engine(laptop.device().unwrap().unwrap().mls_identity());
    let mut theirs = engine.load_group(&group).unwrap();
    let change = theirs.commit_builder().remove_member(1).unwrap();
    let change = change.add_member(package(&newcomer)).unwrap();
    let change = change.build().unwrap();
    f.deliver(&relay, &change.commit_message.to_bytes().unwrap());
    joins(&newcomer, &change.welcome_messages[0].to_bytes().unwrap());
    let mut known_there = known;
    known_there
        .peers
        .iter_mut()
        .for_each(|peer| peer.revoked = true);
    newcomer.conversation_save(&known_there).unwrap();
    f.deliver(&relay, &removes(&newcomer, &group, &[0]));
    f.deliver(&relay, &writes(&newcomer, &group, "text", b"elsewhere"));
    f.sync(&relay);
    assert_eq!((epoch_of(&me, &group), waiting(&relay)), (1, 3));

    f.deliver(&relay, &removes(&f.contact, &group, &[0]));
    f.deliver(&relay, &writes(&f.contact, &group, "text", b"still here"));
    f.sync(&relay);
    // Only what is of a still later epoch waits for it.
    assert_eq!((f.texts(), waiting(&relay)), (vec!["still here".into()], 1));
    assert_eq!(epoch_of(&me, &group), epoch_of(&f.contact, &group));
}

#[test]
fn a_revoked_device_takes_out_nobody_else() {
    // Whether this device is the next one that can change the conversation, or
    // goes where that one went before it knew of the revocation.
    for (next, replaced) in [(true, false), (true, true), (false, false)] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        let laptop = another_device(&f);
        let [another, last] = [(); 2].map(|()| somebody());
        let others = match next {
            true => [&me, &another, &last],
            false => [&another, &me, &last],
        };
        let group = starts(&f, &relay, &laptop, &others);
        let change = match replaced {
            true => replaces(&laptop, &group, 3, &somebody()),
            false => removes(&laptop, &group, &[3]),
        };
        follows(&another, &group, &change);
        revokes(&f, &relay, &laptop);
        f.deliver(&relay, &change);
        f.deliver(&relay, &writes(&another, &group, "text", b"one"));
        f.sync(&relay);
        let expected = match next {
            true => (1, 2),
            false => (2, 0),
        };
        assert_eq!((epoch_of(&me, &group), waiting(&relay)), expected);
    }
}

#[test]
fn a_new_member_asks_for_the_lists_before_applying_a_change() {
    // Of somebody new, or of a new device of somebody known.
    for (known, refused) in [(false, false), (true, false), (false, true), (true, true)] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        let new = somebody();
        let host = if known { &f.contact } else { &new };
        let laptop = device_of(host);
        // All of it while this device was away.
        let (group, invitation) = invites(&laptop, &[host, &me]);
        joins(host, &invitation);
        f.deliver(&relay, &invitation);
        let routes = [route_of(&laptop), route_of(host)].join("\n");
        let routes = writes(&laptop, &group, "roster", routes.as_bytes());
        f.deliver(&relay, &routes);
        let (_, change, _) = adds(&laptop, Some(&group), package(&somebody()));
        f.deliver(&relay, &change);
        let (list, _) = host.device_revoke(&id_of(&laptop)).unwrap();
        relay.probe.manifests.lock().unwrap().push(list);
        f.deliver(&relay, &removes(host, &group, &[0]));
        // Without an answer, it goes on with what it knows.
        if refused {
            relay.refuses(|request| matches!(request, Payload::ManifestGet { .. }).then_some(429));
        }
        f.sync(&relay);
        assert_eq!((epoch_of(&me, &group), waiting(&relay)), (2, 0));
        let engine = me.mls_engine(me.device().unwrap().unwrap().mls_identity());
        let members = engine.load_group(&group).unwrap().roster().members().len();
        assert_eq!(members, if refused { 4 } else { 2 });
    }
}

#[test]
fn nobody_is_believed_before_their_device_is_looked_up_in_a_list() {
    // The change is tried again after each list of routes, up to its limit.
    for before in [0, 16] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        let [laptop, tablet] = [(); 2].map(|()| another_device(&f));
        let (group, invitation) = invites(&laptop, &[&me, &tablet, &f.contact]);
        joins(&tablet, &invitation);
        joins(&f.contact, &invitation);
        f.deliver(&relay, &invitation);
        f.sync(&relay);
        // This device has not heard of the tablet, which is revoked too.
        knows(&f, &group, &[&laptop, &f.contact]);
        revokes(&f, &relay, &laptop);
        revokes(&f, &relay, &tablet);
        let (_, change, _) = adds(&laptop, Some(&group), package(&somebody()));
        f.deliver(&relay, &change);
        let known = route_of(&f.contact);
        for _ in 0..before {
            f.deliver(
                &relay,
                &writes(&f.contact, &group, "roster", known.as_bytes()),
            );
        }
        let new = route_of(&tablet);
        f.deliver(
            &relay,
            &writes(&f.contact, &group, "roster", new.as_bytes()),
        );
        had_followed(&tablet, &group, &change);
        f.deliver(&relay, &writes(&tablet, &group, "text", b"one"));
        for _ in 0..2 {
            f.sync(&relay);
            assert_eq!((epoch_of(&me, &group), waiting(&relay)), (1, 2), "{before}");
        }
    }
}

#[test]
fn nobody_is_believed_if_no_list_can_say_that_they_are_revoked() {
    // Whether this device is the next one that can change the conversation, or
    // it would be the tablet; and whether the relay refuses the list when this
    // device hears of the tablet, or it never hears of it.
    for (next, heard) in [(true, true), (true, false), (false, true), (false, false)] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        let [laptop, tablet] = [(); 2].map(|()| another_device(&f));
        let others = match next {
            true => [&me, &tablet, &f.contact],
            false => [&tablet, &me, &f.contact],
        };
        let (group, invitation) = invites(&laptop, &others);
        joins(&tablet, &invitation);
        joins(&f.contact, &invitation);
        f.deliver(&relay, &invitation);
        f.sync(&relay);
        knows(&f, &group, &[&laptop, &f.contact]);
        revokes(&f, &relay, &laptop);
        revokes(&f, &relay, &tablet);
        let (_, change, _) = adds(&laptop, Some(&group), package(&somebody()));
        f.deliver(&relay, &change);
        if heard {
            let route = route_of(&tablet);
            f.deliver(
                &relay,
                &writes(&f.contact, &group, "roster", route.as_bytes()),
            );
            let who = f.contact.identity_id().unwrap().unwrap();
            let mut answered = false;
            relay.refuses(move |request| match request {
                Payload::ManifestGet { identity_id } if *identity_id == who => {
                    std::mem::replace(&mut answered, true).then_some(429)
                }
                _ => None,
            });
        }
        had_followed(&tablet, &group, &change);
        f.deliver(&relay, &writes(&tablet, &group, "text", b"one"));
        f.sync(&relay);
        let found = (epoch_of(&me, &group), waiting(&relay));
        assert_eq!(found, (1, 2), "{next} {heard}");
    }
}

#[test]
fn asking_for_the_lists_changes_nothing_else() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let [host, another] = [(); 2].map(|()| somebody());
    let (group, invitation) = invites(&host, &[&another, &me]);
    joins(&another, &invitation);
    f.deliver(&relay, &invitation);
    let routes = [route_of(&host), route_of(&another)].join("\n");
    f.deliver(&relay, &writes(&host, &group, "roster", routes.as_bytes()));
    let (_, change, _) = adds(&host, Some(&group), package(&somebody()));
    f.deliver(&relay, &change);
    f.deliver(&relay, &writes(&host, &group, "text", b"one"));
    // From before the change, which it did not see.
    f.deliver(&relay, &writes(&another, &group, "text", b"two"));
    // Many other conversations in the same page.
    for _ in 0..20 {
        let (other, invitation) = invites(&f.contact, &[&me]);
        f.deliver(&relay, &invitation);
        let route = route_of(&f.contact);
        f.deliver(
            &relay,
            &writes(&f.contact, &other, "roster", route.as_bytes()),
        );
    }
    let who = host.identity_id().unwrap().unwrap();
    let asked = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&asked);
    relay.refuses(move |request| {
        let of_host =
            matches!(request, Payload::ManifestGet { identity_id } if *identity_id == who);
        count.fetch_add(usize::from(of_host), Ordering::SeqCst);
        None
    });
    f.sync(&relay);
    assert_eq!(f.texts(), ["one", "two"]);
    assert_eq!((epoch_of(&me, &group), waiting(&relay)), (2, 0));
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

#[test]
fn a_revoked_device_does_not_fill_the_place_of_its_removal() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let laptop = another_device(&f);
    let group = starts(&f, &relay, &laptop, &[&f.contact, &me]);
    revokes(&f, &relay, &laptop);
    let engine = laptop.mls_engine(laptop.device().unwrap().unwrap().mls_identity());
    for _ in 0..64 {
        let mut twin = engine.load_group(&group).unwrap();
        let change = twin.commit_builder().build().unwrap().commit_message;
        f.deliver(&relay, &change.to_bytes().unwrap());
    }
    // Of somebody that this device does not know.
    let route = route_of(&somebody());
    f.deliver(&relay, &writes(&laptop, &group, "roster", route.as_bytes()));
    f.deliver(&relay, &removes(&f.contact, &group, &[0]));
    f.deliver(&relay, &writes(&f.contact, &group, "text", b"still here"));
    f.sync(&relay);
    assert_eq!(f.texts(), ["still here"]);
    assert_eq!((epoch_of(&me, &group), waiting(&relay)), (2, 0));
}

#[test]
fn what_was_written_between_two_changes_is_read_before_the_second() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let [laptop, phone] = [(); 2].map(|()| another_device(&f));
    let another = somebody();
    let group = starts(&f, &relay, &laptop, &[&phone, &me, &another]);
    let (_, first, _) = adds(&laptop, Some(&group), package(&somebody()));
    let text = writes(&laptop, &group, "text", b"one");
    // The phone retires the laptop, and is lost while this device is off.
    revokes(&f, &relay, &laptop);
    f.sync(&relay);
    let known = me.conversation(&group).unwrap().unwrap();
    for who in [&phone, &another] {
        who.conversation_save(&known).unwrap();
        had_followed(who, &group, &first);
    }
    let second = removes(&phone, &group, &[0]);
    follows(&another, &group, &second);
    revokes(&f, &relay, &phone);
    for message in [first, text, second] {
        f.deliver(&relay, &message);
    }
    f.deliver(&relay, &writes(&another, &group, "text", b"two"));
    f.sync(&relay);
    assert_eq!(f.texts(), ["one", "two"]);
    assert_eq!((epoch_of(&me, &group), waiting(&relay)), (3, 0));
}

#[test]
fn a_change_that_only_takes_out_revoked_devices_needs_nobody_to_write() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let [laptop, tablet, watch] = [(); 3].map(|()| another_device(&f));
    let group = starts(&f, &relay, &laptop, &[&tablet, &watch, &me]);
    // While this device is off, the laptop goes on alone, and then is lost.
    for (device, leaf) in [(&tablet, 1), (&watch, 2)] {
        revokes(&f, &relay, device);
        f.deliver(&relay, &removes(&laptop, &group, &[leaf]));
        f.deliver(&relay, &writes(&laptop, &group, "text", b"still here"));
    }
    revokes(&f, &relay, &laptop);
    // One that does nothing is of no use to anybody.
    f.deliver(&relay, &removes(&laptop, &group, &[]));
    f.sync(&relay);
    assert_eq!(f.texts(), ["still here", "still here"]);
    assert_eq!((epoch_of(&me, &group), waiting(&relay)), (3, 1));
}

#[test]
fn a_change_that_also_lets_somebody_in_needs_another_member_to_write() {
    for at_once in [false, true] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        let [laptop, tablet] = [(); 2].map(|()| another_device(&f));
        let group = starts(&f, &relay, &laptop, &[&tablet, &me]);
        revokes(&f, &relay, &tablet);
        if at_once {
            f.deliver(&relay, &replaces(&laptop, &group, 1, &somebody()));
        } else {
            let (_, change, _) = adds(&laptop, Some(&group), package(&somebody()));
            f.deliver(&relay, &change);
            f.deliver(&relay, &removes(&laptop, &group, &[1]));
        }
        let sent = waiting(&relay);
        revokes(&f, &relay, &laptop);
        f.sync(&relay);
        assert_eq!((epoch_of(&me, &group), waiting(&relay)), (1, sent));
    }
}

#[test]
fn a_change_that_only_takes_out_revoked_devices_waits_for_the_next_one_too() {
    for followed in [false, true] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        let [laptop, tablet] = [(); 2].map(|()| another_device(&f));
        let group = starts(&f, &relay, &laptop, &[&tablet, &f.contact, &me]);
        revokes(&f, &relay, &tablet);
        let change = removes(&laptop, &group, &[1]);
        revokes(&f, &relay, &laptop);
        f.deliver(&relay, &change);
        f.sync(&relay);
        // The contact has not said if they follow it.
        assert_eq!((epoch_of(&me, &group), waiting(&relay)), (1, 1));

        let removal = match followed {
            true => {
                had_followed(&f.contact, &group, &change);
                removes(&f.contact, &group, &[0])
            }
            false => removes(&f.contact, &group, &[0, 1]),
        };
        f.deliver(&relay, &removal);
        f.deliver(&relay, &writes(&f.contact, &group, "text", b"still here"));
        f.sync(&relay);
        assert_eq!((f.texts(), waiting(&relay)), (vec!["still here".into()], 0));
        assert_eq!(epoch_of(&me, &group), epoch_of(&f.contact, &group));
        assert_eq!(f.events(OUT_OF_SYNC).len(), 0);
    }
}

#[test]
fn a_change_does_not_count_until_the_lists_are_checked() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let laptop = another_device(&f);
    let group = starts(&f, &relay, &laptop, &[&f.contact, &me]);
    let (_, change, _) = adds(&laptop, Some(&group), package(&somebody()));
    follows(&f.contact, &group, &change);
    revokes(&f, &relay, &laptop);
    f.sync(&relay);
    f.deliver(&relay, &change);
    f.deliver(&relay, &writes(&f.contact, &group, "text", b"one"));
    // Whoever wrote it may be revoked too.
    relay.refuses(|request| matches!(request, Payload::ManifestGet { .. }).then_some(429));
    f.sync(&relay);
    assert_eq!((epoch_of(&me, &group), waiting(&relay)), (1, 2));
    relay.refuses_nothing();
    f.sync(&relay);
    assert_eq!((f.texts(), waiting(&relay)), (vec!["one".into()], 0));
}

#[test]
fn a_change_that_comes_too_late_to_be_followed_is_told() {
    // The change that this device followed took out the contact too, or not.
    for took_out in [&[][..], &[1]] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        let laptop = another_device(&f);
        let group = starts(&f, &relay, &laptop, &[&f.contact, &me]);
        // This device reads the last change of the laptop before it knows of
        // the revocation. The contact takes it out without having read it.
        f.deliver(&relay, &removes(&laptop, &group, took_out));
        f.sync(&relay);
        revokes(&f, &relay, &laptop);
        let removal = removes(&f.contact, &group, &[0]);
        for _ in 0..2 {
            f.deliver(&relay, &removal);
            assert_eq!((refused(&f.sync(&relay)), waiting(&relay)), (1, 0));
        }
        assert_eq!(epoch_of(&me, &group), 2);
        assert_eq!(f.events(OUT_OF_SYNC).len(), 1);
        let page = f.app.history_page(&group, None, 10).unwrap();
        let notice = page.events.last().unwrap();
        assert_eq!(notice.notice, Some(Notice::OutOfSync));
        assert_eq!(notice.sender_identity, None);
    }
}

#[test]
fn a_late_change_says_which_branch_it_is_from_by_who_made_it() {
    // Of the contact, before this device knows that the laptop was revoked, or
    // of the laptop itself, which had made another one.
    for of_the_contact in [true, false] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        let laptop = another_device(&f);
        let group = starts(&f, &relay, &laptop, &[&f.contact, &me]);
        let engine = laptop.mls_engine(laptop.device().unwrap().unwrap().mls_identity());
        let mut twin = engine.load_group(&group).unwrap();
        let other = twin.commit_builder().build().unwrap().commit_message;
        f.deliver(&relay, &removes(&laptop, &group, &[]));
        f.sync(&relay);
        revokes(&f, &relay, &laptop);
        if of_the_contact {
            f.deliver(&relay, &removes(&f.contact, &group, &[0]));
            relay.refuses(|request| matches!(request, Payload::ManifestGet { .. }).then_some(429));
        } else {
            f.deliver(&relay, &other.to_bytes().unwrap());
        }
        f.sync(&relay);
        assert_eq!((epoch_of(&me, &group), waiting(&relay)), (2, 0));
        assert_eq!(f.events(OUT_OF_SYNC).len(), usize::from(of_the_contact));
    }
}

#[test]
fn what_comes_from_another_branch_of_the_conversation_is_told() {
    for changed in [false, true] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        let [laptop, tablet] = [(); 2].map(|()| another_device(&f));
        let group = starts(&f, &relay, &laptop, &[&tablet, &f.contact, &me]);
        // The contact goes on after a change that nobody else gets.
        let (_, change, _) = adds(&laptop, Some(&group), package(&somebody()));
        follows(&f.contact, &group, &change);
        revokes(&f, &relay, &laptop);
        f.sync(&relay);
        let known = me.conversation(&group).unwrap().unwrap();
        tablet.conversation_save(&known).unwrap();
        f.deliver(&relay, &removes(&tablet, &group, &[0]));
        f.sync(&relay);
        assert_eq!(epoch_of(&me, &group), epoch_of(&f.contact, &group));

        // Both are at an epoch with the same number, which is not the same.
        revokes(&f, &relay, &tablet);
        let message = match changed {
            true => removes(&f.contact, &group, &[0, 1]),
            false => writes(&f.contact, &group, "text", b"elsewhere"),
        };
        f.deliver(&relay, &message);
        assert_eq!((refused(&f.sync(&relay)), waiting(&relay)), (1, 0));
        assert_eq!(f.events(OUT_OF_SYNC).len(), 1);
    }
}

#[test]
fn a_change_waits_for_the_list_that_explains_it() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    // Another device of the contact starts a conversation with them and me.
    let laptop = another_device(&f);
    let group = starts(&f, &relay, &laptop, &[&f.contact, &me]);

    // It is lost, and they take it out of the conversation.
    let (list, _) = f.contact.device_revoke(&id_of(&laptop)).unwrap();
    f.deliver(&relay, &removes(&f.contact, &group, &[0]));
    // One more than may wait together with the change.
    for text in written(&f.contact, &group, 500) {
        f.deliver(&relay, &text);
    }
    let result = f.sync(&relay);
    assert_eq!((f.texts().len(), waiting(&relay)), (0, 500));
    let still = result.changes.iter().filter(|change| {
        matches!(change, StateChange::DeliveryDeferred { group_id, .. }
            if group_id.as_ref() == Some(&group))
    });
    assert_eq!(still.count(), 500);
    // This device did not open what was too much: it cannot say whose it was.
    let mut page = f.app.history_page(&group, None, 10).unwrap();
    let notice = page.events.pop().unwrap();
    assert_eq!(notice.notice, Some(Notice::OutOfSync));
    assert_eq!(notice.sender_identity, None);

    // The relay has the list, and does not give it the first time.
    relay.probe.manifests.lock().unwrap().push(list);
    relay.refuses(|request| matches!(request, Payload::ManifestGet { .. }).then_some(429));
    f.sync(&relay);
    assert_eq!((f.texts().len(), waiting(&relay)), (0, 500));
    relay.refuses_nothing();
    while f.sync(&relay).more() {}
    let texts: Vec<_> = (1..500).map(|n| n.to_string()).collect();
    assert!(f.texts() == texts, "a text is missing or out of place");
    assert_eq!(waiting(&relay), 0);
    assert_eq!(f.events(OUT_OF_SYNC).len(), 1);
}

#[test]
fn what_this_device_cannot_store_stays_at_the_relay() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    f.deliver(&relay, &[0xff; 200]);
    for text in [b"one", b"two", b"six"] {
        f.contact_sends(&relay, "text", text);
    }
    let conn = f.store();
    conn.lock()
        .execute_batch(
            "CREATE TRIGGER fail_second BEFORE INSERT ON events WHEN NEW.body = CAST('two' AS BLOB)
             BEGIN SELECT RAISE(ABORT, 'injected'); END;",
        )
        .unwrap();
    let error = f.app.sync(&relay.bootstrap()).unwrap_err();
    assert!(
        matches!(error, ApplicationError::Storage { .. }),
        "{error:?}"
    );
    // The next sync does not say again what this one refused.
    assert_eq!(refused(error.partial_result()), 1);
    assert_eq!((f.texts(), waiting(&relay)), (vec!["one".into()], 4));
    conn.lock()
        .execute_batch("DROP TRIGGER fail_second")
        .unwrap();
    f.sync(&relay);
    assert_eq!(f.texts(), ["one", "two", "six"]);
    assert_eq!(waiting(&relay), 0);
}

#[test]
fn a_conversation_that_this_device_cannot_read_stays_at_the_relay() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    f.contact_sends(&relay, "text", b"one");
    let conn = f.store();
    let rename = |from: &str, to: &str| {
        let sql = format!("ALTER TABLE {from} RENAME TO {to}");
        conn.lock().execute_batch(&sql).unwrap();
    };
    rename("mls_group_state", "unreadable");
    let error = f.app.sync(&relay.bootstrap()).unwrap_err();
    assert!(
        matches!(error, ApplicationError::Storage { .. }),
        "{error:?}"
    );
    assert_eq!(waiting(&relay), 1);
    rename("unreadable", "mls_group_state");
    f.sync(&relay);
    assert_eq!((f.texts(), waiting(&relay)), (vec!["one".into()], 0));
}

#[test]
fn a_relay_that_starts_again_from_a_copy_is_read_whole() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    for text in [b"one", b"two"] {
        f.contact_sends(&relay, "text", text);
    }
    let copy = relay.probe.queues.lock().unwrap().clone();
    f.contact_sends(&relay, "text", b"three");
    f.sync(&relay);
    *relay.probe.queues.lock().unwrap() = copy;
    relay.probe.last_seq.store(2, Ordering::SeqCst);
    f.contact_sends(&relay, "text", b"four");
    let result = f.sync(&relay);
    assert_eq!(totals(result), (3, 1, 3, false));
    assert_eq!(f.texts(), ["one", "two", "three", "four"]);
    assert_eq!(waiting(&relay), 0);
}

/// Damage one page of the file: one with nothing but the state of a
/// conversation.
fn damages(f: &Fixture, group: &[u8]) {
    use std::io::{Seek, SeekFrom, Write};
    let page: u32 = {
        let conn = f.store();
        let conn = conn.lock();
        // Long enough to have pages that nothing else is in.
        let long = "UPDATE mls_group_state SET data = zeroblob(30000) WHERE group_id = ?1";
        assert_eq!(conn.execute(long, [group]).unwrap(), 1);
        let page =
            "SELECT pageno FROM dbstat WHERE name = 'mls_group_state' AND path LIKE '%+000005'";
        let page = conn.query_row(page, [], |row| row.get(0)).unwrap();
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .unwrap();
        page
    };
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(f.config.dir.join("client.db"));
    let mut file = file.unwrap();
    file.seek(SeekFrom::Start(u64::from(page - 1) * 4096 + 100))
        .unwrap();
    file.write_all(&[0xff; 16]).unwrap();
    let state = "SELECT data FROM mls_group_state WHERE group_id = ?1";
    let read = f
        .store()
        .lock()
        .query_row(state, [group], |row| row.get::<_, Vec<u8>>(0));
    let code = read.unwrap_err().sqlite_error_code();
    assert_eq!(code, Some(rusqlite::ErrorCode::DatabaseCorrupt));
}

#[test]
fn a_damaged_conversation_does_not_stop_the_others() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let group = f.contact_starts(&relay);
    f.sync(&relay);
    knows(&f, &group, &[&f.contact]);
    damages(&f, &f.group);
    let sends = |text| {
        let group = hex::encode(&group);
        let sent = f.app.send_message(&relay.bootstrap(), text, Some(&group));
        sent.map_err(|error| format!("{error:?}"))
    };
    let mailbox = id_of(&f.contact)[..16].to_vec();
    let arrived = || {
        let queues = relay.probe.queues.lock().unwrap();
        queues.get(&mailbox).map_or(0, Vec::len)
    };
    sends("to the other one").unwrap();
    assert_eq!(arrived(), 1);
    f.deliver(
        &relay,
        &writes(&f.contact, &group, "text", b"in the other one"),
    );
    f.sync(&relay);
    assert_eq!(
        (f.texts(), waiting(&relay)),
        (vec!["in the other one".into()], 0)
    );

    // The same with two ways to write in a mailbox, and with a full one.
    let me = open_client(&f.config).unwrap();
    let mut damaged = me.conversation(&f.group).unwrap().unwrap();
    damaged.peers[0].mailbox = Some(mailbox.clone());
    me.conversation_save(&damaged).unwrap();
    sends("again").unwrap();
    assert_eq!(arrived(), 2);
    let full = mailbox.clone();
    relay.refuses(move |request| match request {
        Payload::EnvelopePut { mailbox_id, .. } => (*mailbox_id == full).then_some(429),
        _ => None,
    });
    let result = sends("to a full one").unwrap();
    let mut changes = result.changes.iter();
    let named = changes.find_map(|change| match change {
        StateChange::MailboxBlocked { devices, .. } => Some(devices.len()),
        _ => None,
    });
    assert_eq!(named, Some(1));
}
