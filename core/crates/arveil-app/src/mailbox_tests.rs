//! What one sync does with each envelope it finds: from the relay to the
//! history, and what stays waiting.
use super::*;
use crate::receive::tests::GIVES_UP;
use arveil_core::delivery::{OUT_OF_SYNC, received_event_id};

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
    let newcomer = somebody();
    let identity = newcomer.identity_id().unwrap().unwrap();
    let list = newcomer.latest_manifest().unwrap().unwrap();
    f.contact_sends(&relay, "manifest", &list);
    f.sync(&relay);
    assert_eq!(waiting(&relay), 1);

    let device = newcomer.device().unwrap().unwrap();
    let route = OwnMailbox {
        mailbox_id: vec![13; 16],
        read_capability: vec![14; 32],
        write_capability: vec![15; 32],
    };
    let route = route_string(&newcomer, &device, &route).unwrap();
    f.contact_sends(&relay, "roster", route.as_bytes());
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
    let me = open_client(&f.config).unwrap();
    me.conversation_save(&Conversation {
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

#[test]
fn a_change_waits_for_the_list_that_explains_it() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    // Another device of the contact starts a conversation with them and me.
    let laptop = Client::open(SharedConn::open_in_memory().unwrap()).unwrap();
    let keys = laptop.device_pending_new().unwrap().keys.public();
    let (credential, list) = f
        .contact
        .device_authorize(&keys, onboarding::now())
        .unwrap();
    let root = f.contact.root_public().unwrap().unwrap();
    laptop
        .device_link_complete(&credential, &list, root.as_bytes(), onboarding::now())
        .unwrap();
    let theirs = f
        .contact
        .mls_engine(f.contact.device().unwrap().unwrap().mls_identity());
    let engine = laptop.mls_engine(laptop.device().unwrap().unwrap().mls_identity());
    let mut started = engine.create_group().unwrap();
    let invitation = started
        .commit_builder()
        .add_member(theirs.key_package().unwrap())
        .unwrap()
        .add_member(package(&me))
        .unwrap()
        .build()
        .unwrap()
        .welcome_messages
        .remove(0);
    theirs
        .join(&invitation)
        .unwrap()
        .write_to_storage()
        .unwrap();
    f.deliver(&relay, &invitation.to_bytes().unwrap());
    f.sync(&relay);
    let group = f
        .app
        .conversations()
        .unwrap()
        .into_iter()
        .map(|c| c.group_id);
    let group = group.into_iter().find(|id| *id != f.group).unwrap();
    knows(&f, &group, &[&laptop, &f.contact]);
    let identity = f.contact.identity_id().unwrap().unwrap();
    me.peer_manifest_accept(&identity, &list).unwrap();

    // It is lost, and they take it out of the conversation.
    let (list, _) = f.contact.device_revoke(&keys.device_id).unwrap();
    let mut going_on = theirs.load_group(&group).unwrap();
    let removal = going_on.commit_builder().remove_member(0).unwrap();
    let removal = removal.build().unwrap().commit_message;
    going_on.apply_pending_commit().unwrap();
    going_on.write_to_storage().unwrap();
    f.deliver(&relay, &removal.to_bytes().unwrap());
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
