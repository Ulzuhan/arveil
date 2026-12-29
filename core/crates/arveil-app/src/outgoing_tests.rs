//! What one operation does with each envelope that waits here: to which
//! mailboxes it goes, in what order, and what the rest of a sync does when
//! the relay refuses part of it.
use super::*;

/// Another device of this profile, and somebody else's.
const LINKED: [u8; 16] = [9; 16];
const CONTACT: [u8; 16] = [11; 16];

/// Refuse with `code` what goes to a mailbox, counting how often it is asked.
fn mailbox_refuses(relay: &Relay, mailbox: [u8; 16], code: u16) -> Arc<AtomicUsize> {
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    relay.refuses(move |request| match request {
        Payload::EnvelopePut { mailbox_id, .. } if *mailbox_id == mailbox => {
            count.fetch_add(1, Ordering::SeqCst);
            Some(code)
        }
        _ => None,
    });
    asked
}

fn times(asked: &AtomicUsize) -> usize {
    asked.swap(0, Ordering::SeqCst)
}

impl Fixture {
    fn sends(&self, relay: &Relay, text: &str) -> OperationResult {
        let group = hex::encode(&self.group);
        self.app
            .send_message(&relay.bootstrap(), text, Some(&group))
            .unwrap()
    }

    /// The other device of this profile, as a full mailbox names it.
    fn linked_device(&self) -> BlockedDevice {
        let me = open_client(&self.config).unwrap();
        BlockedDevice {
            group_id: self.group.clone(),
            identity_id: me.identity_id().unwrap().unwrap(),
            device_id: self.target.clone(),
            own: true,
        }
    }

    /// Leave an envelope for a mailbox in the outbox of this profile.
    fn queues(&self, mailbox: [u8; 16], delivery_id: u8) {
        let (s, _) = session(&self.config).unwrap();
        let bytes = [delivery_id; 16];
        s.delivery
            .enqueue(&mailbox, &bytes, None, &bytes, &bytes)
            .unwrap();
    }

    /// What waits here for a mailbox, in the order in which it will go out.
    fn outbox(&self, mailbox: [u8; 16]) -> Vec<Vec<u8>> {
        let (s, _) = session(&self.config).unwrap();
        let rows = s.delivery.pending().unwrap().into_iter();
        rows.filter(|row| row.mailbox_id == mailbox)
            .map(|row| row.delivery_id)
            .collect()
    }

    /// Write in the store of this profile.
    fn changes(&self, sql: &str, of: &[u8]) {
        let store = self.config.dir.join("client.db");
        let store = SharedConn::open_file_keyed(&store, self.config.key()).unwrap();
        assert_eq!(store.lock().execute(sql, [of]).unwrap(), 1);
    }

    /// How the copy for a mailbox of the last text written here stands.
    fn copy(&self, mailbox: [u8; 16]) -> String {
        let page = self.app.history_page(&self.group, None, 10).unwrap();
        let sent = page.events.into_iter().rfind(|event| event.kind == "sent");
        let mut copies = sent.unwrap().delivery_states.into_iter();
        copies
            .find(|copy| copy.mailbox_id == mailbox)
            .unwrap()
            .state
    }
}

/// The deliveries that a mailbox holds at the relay.
fn at_relay(relay: &Relay, mailbox: [u8; 16]) -> Vec<Vec<u8>> {
    let items = relay.probe.page(&mailbox, 0, u16::MAX).into_iter();
    items.map(|item| item.delivery_id).collect()
}

/// The mailboxes that took nothing: which, whether full, and whose.
fn blocked(result: &OperationResult) -> Vec<(Vec<u8>, bool, Vec<BlockedDevice>)> {
    let changes = result.changes.iter();
    changes
        .filter_map(|change| match change {
            StateChange::MailboxBlocked {
                mailbox_id,
                full,
                devices,
                ..
            } => Some((mailbox_id.clone(), *full, devices.clone())),
            _ => None,
        })
        .collect()
}

/// The parts of a sync that the relay refused.
fn failed(result: &OperationResult) -> Vec<SyncStep> {
    let changes = result.changes.iter();
    changes
        .filter_map(|change| match change {
            StateChange::SyncStepFailed { step, .. } => Some(*step),
            _ => None,
        })
        .collect()
}

#[test]
fn a_full_mailbox_stops_neither_the_others_nor_the_reading() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let asked = mailbox_refuses(&relay, CONTACT, 429);
    let contact = BlockedDevice {
        group_id: f.group.clone(),
        identity_id: f.contact.identity_id().unwrap().unwrap(),
        device_id: f.contact.device().unwrap().unwrap().keys.device_id.to_vec(),
        own: false,
    };
    for sent in 1..=3 {
        let result = f.sends(&relay, "one more");
        let expected = (CONTACT.to_vec(), true, vec![contact.clone()]);
        assert_eq!(blocked(&result), [expected]);
        assert_eq!(times(&asked), 1);
        assert_eq!(at_relay(&relay, LINKED).len(), sent);
    }

    // Three pages, and what waits is sent after each one.
    for n in 0..120 {
        f.contact_sends(&relay, "text", &[n]);
    }
    let result = f.app.sync(&relay.bootstrap()).unwrap();
    assert_eq!(f.events("received").len(), 120);
    assert_eq!((blocked(&result).len(), times(&asked)), (1, 1));
    assert!(failed(&result).is_empty());

    let waiting = f.outbox(CONTACT);
    assert_eq!(waiting.len(), 3);
    relay.refuses_nothing();
    let result = f.app.sync(&relay.bootstrap()).unwrap();
    assert!(blocked(&result).is_empty());
    assert_eq!(at_relay(&relay, CONTACT), waiting);
    assert_eq!(f.outbox(CONTACT), Vec::<Vec<u8>>::new());
}

#[test]
fn nothing_goes_ahead_of_an_envelope_that_waits() {
    for code in [429, 500, 503, 400] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        (1..=3).for_each(|id| f.queues(CONTACT, id));
        // Only the first request is refused, whichever it is.
        let mut first = true;
        relay.refuses(move |request| {
            let refused = matches!(request, Payload::EnvelopePut { .. }) && first;
            first &= !refused;
            refused.then_some(code)
        });
        let result = f.app.sync(&relay.bootstrap()).unwrap();
        assert_eq!(at_relay(&relay, CONTACT), Vec::<Vec<u8>>::new(), "{code}");
        // Everybody writes to a relay that fails; a full mailbox is of one.
        let refused = if code == 429 {
            vec![]
        } else {
            vec![SyncStep::Messages]
        };
        assert_eq!(failed(&result), refused, "{code}");
        assert_eq!(blocked(&result)[0].1, code == 429);
        f.app.sync(&relay.bootstrap()).unwrap();
        let sent: Vec<_> = (1..=3).map(|id| vec![id; 16]).collect();
        assert_eq!(at_relay(&relay, CONTACT), sent, "{code}");
    }
}

#[test]
fn an_envelope_refused_for_good_does_not_stop_the_next_one() {
    for code in [409, 410, 413] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        relay.refuses(move |request| match request {
            Payload::EnvelopePut { delivery_id, .. } => (**delivery_id == [1; 16]).then_some(code),
            _ => None,
        });
        (1..=3).for_each(|id| f.queues(CONTACT, id));
        let result = f.app.sync(&relay.bootstrap()).unwrap();
        assert!(blocked(&result).is_empty() && failed(&result).is_empty());
        let given_up = result.changes.iter().filter(|change| {
            matches!(change, StateChange::DeliveryChanged { delivery_id, state, .. }
                if *delivery_id == [1; 16] && matches!(state, DeliveryStatus::Undeliverable { .. }))
        });
        assert_eq!(given_up.count(), 1, "{code}");
        let sent: Vec<_> = (2..=3).map(|id| vec![id; 16]).collect();
        assert_eq!(at_relay(&relay, CONTACT), sent, "{code}");
        assert!(f.outbox(CONTACT).is_empty());
    }
}

#[test]
fn every_route_known_for_a_mailbox_is_tried() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    // This device is no longer in another conversation, which gives a route
    // that does not work.
    let conversation = me.conversation(&f.group).unwrap().unwrap();
    let mut wrong = conversation.peers;
    wrong.retain(|peer| peer.mailbox == Some(CONTACT.to_vec()));
    wrong[0].write_cap = Some(vec![13; 32]);
    let earlier = Conversation {
        group_id: vec![40; 32],
        creator: false,
        peers: wrong,
    };
    me.conversation_save(&earlier).unwrap();
    let first = "UPDATE conversations SET created_at = 0 WHERE group_id = ?1";
    f.changes(first, &earlier.group_id);

    let works = Arc::new(AtomicBool::new(true));
    let asked = Arc::new(Mutex::new(Vec::new()));
    let (still, capabilities) = (works.clone(), asked.clone());
    relay.refuses(move |request| match request {
        Payload::EnvelopePut {
            mailbox_id,
            write_capability,
            ..
        } if *mailbox_id == CONTACT => {
            capabilities.lock().unwrap().push(write_capability[0]);
            let valid = write_capability[0] == 12 && still.load(Ordering::SeqCst);
            (!valid).then_some(403)
        }
        _ => None,
    });
    (1..=3).for_each(|id| f.queues(CONTACT, id));
    f.app.sync(&relay.bootstrap()).unwrap();
    assert_eq!(at_relay(&relay, CONTACT).len(), 3);
    assert_eq!(*asked.lock().unwrap(), [12, 12, 12]);

    // The relay takes none of them: it is not asked about each envelope.
    works.store(false, Ordering::SeqCst);
    asked.lock().unwrap().clear();
    (4..=6).for_each(|id| f.queues(CONTACT, id));
    f.sends(&relay, "to a device that is gone");
    assert_eq!(*asked.lock().unwrap(), [12, 13]);
    assert_eq!(at_relay(&relay, CONTACT).len(), 3);
    assert!(f.outbox(CONTACT).is_empty());
    assert!(f.copy(LINKED).starts_with("accepted"));
    assert_eq!(f.copy(CONTACT), "undeliverable (mailbox refused)");
}

#[test]
fn a_message_goes_only_to_who_is_in_the_conversation() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    // The profile also has routes of devices that are not in it, one of them
    // with the mailbox of a member.
    let mut conversation = me.conversation(&f.group).unwrap().unwrap();
    let real = conversation.peers.clone();
    for (n, mailbox) in [CONTACT, [21; 16], [22; 16]].into_iter().enumerate() {
        let mut named = real[0].clone();
        named.identity = vec![n as u8; 32];
        named.device_id = vec![50 + n as u8; 16];
        named.root_public = vec![];
        named.mailbox = Some(mailbox.to_vec());
        conversation.peers.push(named);
    }
    me.conversation_save(&conversation).unwrap();
    let result = f.sends(&relay, "to everybody");
    let accepted = &result.messages[0].local_acceptance;
    let LocalAcceptance::PersistedToOutbox { envelopes, .. } = accepted;
    assert_eq!(*envelopes, 2);
    let held = [CONTACT, LINKED, [21; 16], [22; 16]].map(|mailbox| at_relay(&relay, mailbox).len());
    assert_eq!(held, [1, 1, 0, 0]);

    // A full mailbox is that of the member.
    mailbox_refuses(&relay, CONTACT, 429);
    let [(_, true, devices)] = &blocked(&f.sends(&relay, "again"))[..] else {
        panic!("one mailbox is full");
    };
    let device = f.contact.device().unwrap().unwrap().keys.device_id;
    let devices: Vec<_> = devices.iter().map(|named| &named.device_id[..]).collect();
    assert_eq!(devices, [&device[..]]);
}

#[test]
fn a_key_of_no_use_stops_only_the_copy_for_its_device() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let key = "UPDATE peers SET hpke = zeroblob(32) WHERE mailbox = ?1";
    f.changes(key, &CONTACT);
    let result = f.sends(&relay, "to everybody");
    let expected = LocalAcceptance::PersistedToOutbox {
        envelopes: 1,
        peers_without_route: 1,
        revoked_devices: 0,
    };
    assert_eq!(result.messages[0].local_acceptance, expected);
    assert_eq!(at_relay(&relay, LINKED).len(), 1);
}

#[test]
fn an_envelope_without_a_route_waits_for_one() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let newcomer = [15; 16];
    f.queues(newcomer, 1);
    f.contact_sends(&relay, "text", b"it arrives");
    let result = f.app.sync(&relay.bootstrap()).unwrap();
    assert_eq!(blocked(&result), [(newcomer.to_vec(), false, vec![])]);
    assert!(failed(&result).is_empty());
    assert_eq!(f.events("received"), [b"it arrives"]);
    assert_eq!(blocked(&f.sends(&relay, "to the others")).len(), 1);
    assert_eq!(at_relay(&relay, CONTACT).len(), 1);

    // It comes while the mailbox is read, and the same sync uses it.
    let me = open_client(&f.config).unwrap();
    let mut conversation = me.conversation(&f.group).unwrap().unwrap();
    let mut peer = conversation.peers[1].clone();
    peer.device_id = vec![16; 16];
    peer.mailbox = Some(newcomer.to_vec());
    conversation.peers.push(peer);
    *relay.probe.during_fetch.lock().unwrap() = Some(Box::new(move || {
        me.conversation_save(&conversation).unwrap();
    }));
    assert!(blocked(&f.app.sync(&relay.bootstrap()).unwrap()).is_empty());
    assert_eq!(at_relay(&relay, newcomer), [[1; 16]]);
}

#[test]
fn a_sync_reads_the_mailbox_whatever_else_the_relay_refuses() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    // A revocation that the relay does not know yet.
    let target = hex::encode(&f.target);
    relay.refuses(|request| matches!(request, Payload::ManifestPut { .. }).then_some(500));
    assert!(f.app.revoke_device(&relay.bootstrap(), &target).is_err());
    let part = |request: &Payload| match request {
        Payload::ManifestPut { .. } => Some(SyncStep::Revocations),
        Payload::EnvelopePut { .. } => Some(SyncStep::Messages),
        Payload::ManifestGet { .. } => Some(SyncStep::DeviceLists),
        Payload::KeyPackagesStatus => Some(SyncStep::KeyPackages),
        _ => None,
    };
    let steps = [
        SyncStep::Revocations,
        SyncStep::Messages,
        SyncStep::DeviceLists,
        SyncStep::KeyPackages,
    ];
    for (n, step) in steps.into_iter().enumerate() {
        relay.refuses(move |request| (part(request) == Some(step)).then_some(500));
        f.queues(CONTACT, n as u8);
        f.contact_sends(&relay, "text", &[n as u8]);
        let result = f.app.sync(&relay.bootstrap()).unwrap();
        assert_eq!(failed(&result), [step]);
        assert_eq!(f.events("received").len(), n + 1, "{step:?}");
    }
    relay.refuses_nothing();
    let result = f.app.sync(&relay.bootstrap()).unwrap();
    assert!(failed(&result).is_empty());
    assert!(f.progress().relay_published);
    assert!(f.outbox(CONTACT).is_empty());
}

#[test]
fn nothing_more_is_asked_of_a_relay_that_does_not_know_this_device() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    // To see what follows, only the sending is refused.
    relay.refuses(move |request| {
        let sends = matches!(request, Payload::EnvelopePut { .. });
        sends.then(|| {
            count.fetch_add(1, Ordering::SeqCst);
            401
        })
    });
    let group = hex::encode(&f.group);
    let bootstrap = relay.bootstrap();
    let sent = f.app.send_message(&bootstrap, "to everybody", Some(&group));
    assert!(sent.is_err());
    assert_eq!(times(&asked), 1);
    let error = f.app.sync(&bootstrap).unwrap_err();
    assert!(failed(error.partial_result()).is_empty());
    assert_eq!(times(&asked), 1);
    assert_eq!((f.outbox(LINKED).len(), f.outbox(CONTACT).len()), (1, 1));
}

#[test]
fn what_another_operation_sent_does_not_wait() {
    for code in [429, 500] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        f.queues(CONTACT, 1);
        mailbox_refuses(&relay, CONTACT, code);
        let (other, _) = session(&f.config).unwrap();
        *relay.probe.during_fetch.lock().unwrap() = Some(Box::new(move || {
            for row in other.delivery.pending().unwrap() {
                other.delivery.mark_accepted(row.id, None).unwrap();
            }
        }));
        let result = f.app.sync(&relay.bootstrap()).unwrap();
        assert!(f.outbox(CONTACT).is_empty());
        assert!(blocked(&result).is_empty(), "{code}");
        assert!(failed(&result).is_empty(), "{code}");
    }
}

#[test]
fn a_revoked_device_receives_nothing_more() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    mailbox_refuses(&relay, LINKED, 429);
    f.sends(&relay, "before");
    // The relay cannot learn of it yet, and would take what it is given.
    relay.refuses(|request| matches!(request, Payload::ManifestPut { .. }).then_some(500));
    let target = hex::encode(&f.target);
    assert!(f.app.revoke_device(&relay.bootstrap(), &target).is_err());
    let result = f.app.sync(&relay.bootstrap()).unwrap();
    assert_eq!(failed(&result), [SyncStep::Revocations]);
    f.sends(&relay, "after");
    assert!(at_relay(&relay, LINKED).is_empty() && f.outbox(LINKED).is_empty());
    assert!(f.copy(CONTACT).starts_with("accepted"));
}

#[test]
fn a_device_is_ones_own_only_if_the_list_of_this_person_has_it() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let mut conversation = me.conversation(&f.group).unwrap().unwrap();
    let of_linked = Some(LINKED.to_vec());
    conversation.peers.retain(|peer| peer.mailbox == of_linked);
    let real = conversation.peers.remove(0);
    let mut unlisted = real.clone();
    unlisted.credential_hash = vec![41; 32];
    // The credential of one device, with the id of another.
    let mut renamed = real;
    renamed.device_id = vec![42; 16];
    for (group, peer) in [(43, unlisted), (44, renamed)] {
        conversation.group_id = vec![group; 32];
        conversation.peers = vec![peer];
        me.conversation_save(&conversation).unwrap();
    }
    mailbox_refuses(&relay, LINKED, 429);
    let named = blocked(&f.sends(&relay, "to everybody"));
    assert_eq!(named, [(LINKED.to_vec(), true, vec![f.linked_device()])]);
}

#[test]
fn a_copy_says_when_its_device_was_revoked_or_is_ones_own() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    mailbox_refuses(&relay, LINKED, 429);
    let result = f.sends(&relay, "to everybody");
    let own = f.linked_device();
    assert_eq!(blocked(&result), [(LINKED.to_vec(), true, vec![own])]);
    assert_eq!(f.copy(LINKED), "queued (own device)");
    assert!(f.copy(CONTACT).starts_with("accepted"));

    // Once revoked, nobody waits for it, before and after the relay says so.
    let target = hex::encode(&f.target);
    let result = f.app.revoke_device(&relay.bootstrap(), &target).unwrap();
    assert!(blocked(&result).is_empty() && f.outbox(LINKED).is_empty());
    assert_eq!(f.copy(LINKED), "undeliverable (device revoked)");
    assert!(f.copy(CONTACT).starts_with("accepted"));
}

#[test]
fn a_copy_for_ones_own_device_says_so_when_another_did_not_arrive() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    f.sends(&relay, "to everybody");
    assert!(!f.copy(LINKED).ends_with("(own device)"));
    // The contact replaced its device meanwhile.
    mailbox_refuses(&relay, CONTACT, 403);
    f.sends(&relay, "to a device that is gone");
    assert_eq!(f.copy(CONTACT), "undeliverable (mailbox refused)");
    f.changes("UPDATE peers SET revoked = 1 WHERE mailbox = ?1", &CONTACT);
    assert_eq!(f.copy(CONTACT), "undeliverable (device revoked)");
    let own = f.copy(LINKED);
    assert!(own.starts_with("accepted") && own.ends_with(" (own device)"));
}

#[test]
fn a_copy_is_explained_only_if_every_route_agrees() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let mut conversation = me.conversation(&f.group).unwrap().unwrap();
    // Somebody writes these two mailboxes as those of devices of another
    // person, which are revoked. Peers are read by identity: first and last.
    let real = conversation.peers.clone();
    for (n, identity) in [0, 255].into_iter().enumerate() {
        for (m, mailbox) in [LINKED, CONTACT].into_iter().enumerate() {
            let mut wrong = real[0].clone();
            wrong.identity = vec![identity; 32];
            wrong.device_id = vec![50 + (2 * n + m) as u8; 16];
            wrong.credential_hash = vec![60; 32];
            wrong.root_public = vec![];
            wrong.mailbox = Some(mailbox.to_vec());
            wrong.revoked = true;
            conversation.peers.push(wrong);
        }
    }
    relay.refuses(|request| matches!(request, Payload::EnvelopePut { .. }).then_some(429));
    f.sends(&relay, "to everybody");
    assert_eq!(f.copy(LINKED), "queued (own device)");
    me.conversation_save(&conversation).unwrap();
    assert_eq!((&*f.copy(LINKED), &*f.copy(CONTACT)), ("queued", "queued"));
}
