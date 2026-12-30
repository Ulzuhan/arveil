//! What happens in each conversation once a device is revoked: who says so,
//! and when one change takes it out.
use super::*;

/// What this profile sent to a device about a conversation, in order: the kind
/// and the body of each event, or a change. The device keeps up with it.
fn gets(relay: &Relay, who: &Client, group: &[u8]) -> Vec<(String, Vec<u8>)> {
    let device = who.device().unwrap().unwrap();
    let engine = who.mls_engine(device.mls_identity());
    let mailbox = &device.keys.device_id[..16];
    let items = relay.probe.page(mailbox, 0, u16::MAX);
    let mut got = Vec::new();
    for item in items {
        let sealed = envelope::Sealed {
            enc: item.hpke_enc,
            ciphertext: item.ciphertext,
        };
        let context = EnvelopeContext::new(&[7; 32], mailbox, &item.delivery_id);
        let inner = envelope::open(&device.keys.envelope_hpke.private, &context, &sealed);
        let message = MlsMessage::from_bytes(&inner.unwrap().payload).unwrap();
        if message.group_id() != Some(group) {
            continue;
        }
        let mut theirs = engine.load_group(group).unwrap();
        got.push(match theirs.process_incoming_message(message).unwrap() {
            ReceivedMessage::ApplicationMessage(message) => {
                let event = decode_event(message.data()).unwrap();
                if event.kind == "manifest" {
                    let owner = manifest_identity_unverified(&event.body).unwrap();
                    who.peer_manifest_accept(&owner, &event.body).unwrap();
                }
                (event.kind, event.body)
            }
            _ => ("change".into(), Vec::new()),
        });
        theirs.write_to_storage().unwrap();
        let read = serde_bytes::ByteBuf::from(item.delivery_id);
        relay.probe.acknowledge(mailbox, &[read]);
    }
    got
}

fn kinds(got: &[(String, Vec<u8>)]) -> Vec<&str> {
    got.iter().map(|(kind, _)| &**kind).collect()
}

/// Who is in a conversation, by its leaves.
fn members(who: &Client, group: &[u8]) -> Vec<Vec<u8>> {
    let engine = who.mls_engine(who.device().unwrap().unwrap().mls_identity());
    roster_device_ids(&engine.load_group(group).unwrap())
}

/// The conversations that an operation has to try again.
fn skipped(result: &OperationResult) -> Vec<&[u8]> {
    let changes = result.changes.iter();
    changes
        .filter_map(|change| match change {
            StateChange::ConversationSkipped { group_id, .. } => Some(&**group_id),
            _ => None,
        })
        .collect()
}

/// The conversations where a removal waits for whoever revoked the device.
fn waits(result: &OperationResult) -> Vec<&[u8]> {
    let changes = result.changes.iter();
    changes
        .filter_map(|change| match change {
            StateChange::RemovalWaits { group_id } => Some(&**group_id),
            _ => None,
        })
        .collect()
}

/// The next sync stops at its second page.
fn cut_second_page(relay: &Relay) {
    let mut pages = 0;
    relay.refuses(move |request| {
        pages += u32::from(matches!(request, Payload::EnvelopeFetch { .. }));
        (pages == 2).then_some(500)
    });
}

/// The relay does not give the device list of a person.
fn refuses_the_list_of(relay: &Relay, who: &Client, code: u16) {
    let who = who.identity_id().unwrap().unwrap();
    relay.refuses(move |request| match request {
        Payload::ManifestGet { identity_id } => (*identity_id == who).then_some(code),
        _ => None,
    });
}

impl Fixture {
    /// Take a device out of one conversation, by hand.
    fn takes_out(
        &self,
        relay: &Relay,
        group: &[u8],
        device: &[u8],
    ) -> Result<OperationResult, ApplicationError> {
        let (device, group) = (hex::encode(device), hex::encode(group));
        self.app
            .remove_device(&relay.bootstrap(), &device, Some(&group))
    }

    /// Revoke the other device of this profile.
    fn revoke_linked(&self, relay: &Relay) -> OperationResult {
        self.try_to_revoke_linked(relay).unwrap()
    }

    fn try_to_revoke_linked(&self, relay: &Relay) -> Result<OperationResult, ApplicationError> {
        let target = hex::encode(&self.target);
        self.app.revoke_device(&relay.bootstrap(), &target)
    }

    /// Somebody starts a conversation with this profile, its other device and
    /// the contact, who knows whose each one is.
    fn conversation_from(&self, relay: &Relay, who: &Client) -> Vec<u8> {
        let me = open_client(&self.config).unwrap();
        let mut others = vec![&me, &self.linked, &self.contact];
        others.retain(|other| id_of(other) != id_of(who));
        let group = starts(self, relay, who, &others);
        meets(&self.contact, &group, &[&me, &self.linked]);
        group
    }

    /// Another device of this person revokes the linked one. Returns the list
    /// that says so, which the relay has.
    fn linked_is_revoked_elsewhere(&self, relay: &Relay) -> Vec<u8> {
        let me = open_client(&self.config).unwrap();
        let (list, _) = me.device_revoke(&self.target).unwrap();
        let forget = "DELETE FROM device_revocations WHERE device_id = ?1";
        let forgotten = self.store().lock().execute(forget, [&self.target]);
        assert_eq!(forgotten.unwrap(), 1);
        relay.probe.manifests.lock().unwrap().push(list.clone());
        list
    }
}

/// The routes of some devices, as they are sent.
fn routes(devices: &[&Client]) -> Vec<u8> {
    let routes: Vec<_> = devices.iter().map(|who| route_of(who)).collect();
    routes.join("\n").into_bytes()
}

#[test]
fn one_change_takes_out_every_revoked_device() {
    // The contact lost the device that started the conversation. This one had
    // heard of it before it revokes one of its own, hears of it then, or has
    // already revoked its own and only syncs.
    for heard in ["before", "then", "after"] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        let laptop = another_device(&f);
        let group = f.conversation_from(&relay, &laptop);
        if heard == "after" {
            f.revoke_linked(&relay);
            assert_eq!(epoch_of(&me, &group), 1);
        }
        revokes(&f, &relay, &laptop);
        if heard != "then" {
            f.sync(&relay);
        }
        if heard != "after" {
            f.revoke_linked(&relay);
        }
        assert!(f.progress().relay_published, "{heard}");
        assert_eq!(f.progress().groups_waiting, 0, "{heard}");
        assert_eq!(members(&me, &group), [id_of(&me), id_of(&f.contact)]);

        // Who is who goes first, for whoever has not heard of a device yet.
        let got = gets(&relay, &f.contact, &group);
        let expected: &[_] = match heard {
            "after" => &["roster", "manifest", "roster", "change"],
            _ => &["roster", "manifest", "change"],
        };
        assert_eq!(kinds(&got), expected, "{heard}");
        assert_eq!(
            (epoch_of(&me, &group), epoch_of(&f.contact, &group)),
            (2, 2)
        );
        let sent = f
            .app
            .send_message(&relay.bootstrap(), "still here", Some(&hex::encode(&group)));
        assert!(sent.is_ok(), "{sent:?}");
        f.sync(&relay);
        assert_eq!(epoch_of(&me, &group), 2);
    }
}

#[test]
fn taking_out_one_device_takes_out_every_revoked_one() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let [laptop, tablet] = [(); 2].map(|()| another_device(&f));
    let group = starts(&f, &relay, &laptop, &[&me, &tablet, &f.contact]);
    meets(&f.contact, &group, &[&me]);
    revokes(&f, &relay, &laptop);
    revokes(&f, &relay, &tablet);
    f.sync(&relay);
    let removed = f.takes_out(&relay, &group, &id_of(&tablet)).unwrap();
    let leaves = removed.changes.iter().filter_map(|change| match change {
        StateChange::DeviceRemoved {
            device_id,
            leaf,
            epoch,
        } => Some((device_id.clone(), *leaf, *epoch)),
        _ => None,
    });
    let expected = [(id_of(&laptop), 0, 2), (id_of(&tablet), 2, 2)];
    assert_eq!(leaves.collect::<Vec<_>>(), expected);
    let got = gets(&relay, &f.contact, &group);
    assert_eq!(kinds(&got), ["roster", "change"]);
    assert_eq!(epoch_of(&f.contact, &group), 2);
}

#[test]
fn a_conversation_that_cannot_be_used_stops_neither_the_relay_nor_the_others() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let damaged = f.conversation_from(&relay, &f.contact);
    let state = "SELECT data FROM mls_group_state WHERE group_id = ?1";
    let store = f.store();
    let whole: Vec<u8> = store
        .lock()
        .query_row(state, [&damaged], |row| row.get(0))
        .unwrap();
    let keep = |state: &[u8]| {
        let sql = "UPDATE mls_group_state SET data = ?1 WHERE group_id = ?2";
        let kept = store.lock().execute(sql, rusqlite::params![state, damaged]);
        assert_eq!(kept.unwrap(), 1);
    };
    keep(&whole[..40]);
    // What arrives for it waits, and does not keep the rest from being read.
    f.deliver(&relay, &writes(&f.contact, &damaged, "text", b"for later"));
    f.contact_sends(&relay, "text", b"for now");
    let first = f.revoke_linked(&relay);
    assert!(f.progress().relay_published);
    assert_eq!((f.texts(), waiting(&relay)), (vec!["for now".into()], 1));
    assert_eq!(members(&me, &f.group), [id_of(&me), id_of(&f.contact)]);
    // Nothing says that the device is out of the one that cannot be read.
    assert_eq!(f.progress().groups_waiting, 1);
    let second = f.sync(&relay);
    for result in [&first, &second] {
        assert_eq!(skipped(result), [&*damaged]);
    }
    keep(&whole);
    f.contact
        .peer_manifest_accept(
            &me.identity_id().unwrap().unwrap(),
            &me.latest_manifest().unwrap().unwrap(),
        )
        .unwrap();
    f.deliver(&relay, &removes(&f.contact, &damaged, &[2]));
    let third = f.sync(&relay);
    assert!(skipped(&third).is_empty());
    assert_eq!((f.texts().len(), waiting(&relay)), (2, 0));
    assert_eq!(f.progress().groups_waiting, 0);
}

#[test]
fn nobody_is_taken_out_before_everything_is_read() {
    for missing in ["the mailbox", "part of it", "a list"] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        let epoch = epoch_of(&me, &f.group);
        match missing {
            "the mailbox" => relay.probe.cut_fetches.store(2, Ordering::SeqCst),
            "part of it" => {
                for text in written(&f.contact, &f.group, MAX_SYNC_ENVELOPES + 1) {
                    f.deliver(&relay, &text);
                }
            }
            _ => relay
                .refuses(|request| matches!(request, Payload::ManifestGet { .. }).then_some(429)),
        }
        let revoked = f.try_to_revoke_linked(&relay);
        assert_eq!(revoked.is_err(), missing == "the mailbox");
        assert!(f.progress().relay_published, "{missing}");
        assert_eq!(epoch_of(&me, &f.group), epoch, "{missing}");
        relay.refuses_nothing();
        f.sync(&relay);
        assert_eq!(epoch_of(&me, &f.group), epoch + 1, "{missing}");
        assert_eq!(members(&me, &f.group), [id_of(&me), id_of(&f.contact)]);
    }
}

#[test]
fn what_a_revoked_device_changed_before_goes_before_its_removal() {
    for followed in [true, false] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        let group = f.conversation_from(&relay, &f.linked);
        // Nobody else brings this person to the conversation.
        let newcomer = somebody();
        let (_, change, _) = adds(&f.linked, Some(&group), package(&newcomer));
        f.deliver(&relay, &change);
        f.deliver(&relay, &writes(&f.linked, &group, "text", b"welcome"));
        if followed {
            follows(&f.contact, &group, &change);
            f.deliver(&relay, &writes(&f.contact, &group, "text", b"hello"));
        }
        f.revoke_linked(&relay);
        let got = gets(&relay, &f.contact, &group);
        assert_eq!(kinds(&got), ["roster", "manifest", "change"]);
        assert_eq!(epoch_of(&me, &group), epoch_of(&f.contact, &group));
        let mut expected = vec![id_of(&me), id_of(&f.contact)];
        if followed {
            expected.push(id_of(&newcomer));
            assert_eq!(f.texts(), ["welcome", "hello"]);
        }
        assert_eq!(members(&me, &group), expected);
        f.sync(&relay);
        assert_eq!(waiting(&relay), 0);
    }
}

/// The contact starts a conversation with a new device, and may then change it
/// a page later. The relay has the list `before`, and the newest one of the
/// contact once `when` says so of a request, together with what `also` does.
fn a_new_device_comes_with_a_list(
    f: &Fixture,
    relay: &Relay,
    before: Vec<u8>,
    changes: bool,
    mut when: impl FnMut(&Payload) -> bool + Send + 'static,
    also: impl FnOnce() + Send + 'static,
) {
    let me = open_client(&f.config).unwrap();
    let tablet = device_of(&f.contact);
    let newest = f.contact.latest_manifest().unwrap().unwrap();
    relay.probe.manifests.lock().unwrap().push(before);
    let (other, invitation) = invites(&tablet, &[&me, &f.contact]);
    f.deliver(relay, &invitation);
    let whole = routes(&[&tablet, &f.contact]);
    f.deliver(relay, &writes(&tablet, &other, "roster", &whole));
    if changes {
        for text in written(&f.contact, &f.group, PAGE.into()) {
            f.deliver(relay, &text);
        }
        let (_, change, _) = adds(&tablet, Some(&other), package(&somebody()));
        f.deliver(relay, &change);
    }
    let probe = relay.probe.clone();
    let mut then = Some(also);
    relay.refuses(move |request| {
        if then.is_some() && when(request) {
            probe.manifests.lock().unwrap().push(newest.clone());
            then.take().unwrap()();
        }
        None
    });
}

fn reads(request: &Payload) -> bool {
    matches!(request, Payload::EnvelopeFetch { .. })
}

/// Whether a request asks for the list of somebody after reading.
fn asks_after_reading(who: &Client) -> impl FnMut(&Payload) -> bool + Send + 'static {
    let who = who.identity_id().unwrap().unwrap();
    let mut read = false;
    move |request| {
        read |= reads(request);
        read && matches!(request, Payload::ManifestGet { identity_id } if *identity_id == who)
    }
}

#[test]
fn a_list_that_comes_while_the_mailbox_is_read_says_again_which_changes_count() {
    // It comes for a change of another conversation, or once all is read.
    for changes in [true, false] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        let laptop = another_device(&f);
        let another = somebody();
        let group = starts(&f, &relay, &f.linked, &[&laptop, &me, &another]);
        let (_, change, _) = adds(&f.linked, Some(&group), package(&somebody()));
        follows(&another, &group, &change);
        f.deliver(&relay, &change);
        let after = writes(&another, &group, "text", b"after the change");
        f.deliver(&relay, &after);
        f.linked_is_revoked_elsewhere(&relay);
        // The laptop is the next one, and has said nothing.
        f.sync(&relay);
        assert_eq!((epoch_of(&me, &group), waiting(&relay)), (1, 2));

        let before = f.contact.latest_manifest().unwrap().unwrap();
        f.contact.device_revoke(&id_of(&laptop)).unwrap();
        a_new_device_comes_with_a_list(&f, &relay, before, changes, reads, || {});
        let result = f.sync(&relay);
        let left = (refused(&result), waiting(&relay));
        assert_eq!(left, (0, 0), "changes: {changes}");
        assert!(f.texts().contains(&"after the change".into()));
        assert_eq!(epoch_of(&me, &group), 3);
        let there = members(&me, &group);
        let gone = [&f.linked, &laptop].map(|who| !there.contains(&id_of(who)));
        assert_eq!(gone, [true; 2], "changes: {changes}");
    }
}

#[test]
fn a_change_that_waited_for_a_list_counts_if_its_device_is_in_it_too() {
    for changes in [true, false] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        let [laptop, tablet] = [(); 2].map(|()| another_device(&f));
        let another = somebody();
        let all = [&laptop, &tablet, &me, &f.linked, &another];
        let group = starts(&f, &relay, &laptop, &all[1..]);
        f.linked_is_revoked_elsewhere(&relay);
        // The tablet takes out both revoked devices. This one does not know yet
        // that the laptop is.
        let before = f.contact.latest_manifest().unwrap().unwrap();
        f.contact.device_revoke(&id_of(&laptop)).unwrap();
        let theirs = f.contact.latest_manifest().unwrap().unwrap();
        let mine = me.latest_manifest().unwrap().unwrap();
        for who in [&tablet, &another] {
            meets(who, &group, &all);
            let me = me.identity_id().unwrap().unwrap();
            who.peer_manifest_accept(&me, &mine).unwrap();
        }
        tablet.manifest_accept_own(&theirs).unwrap();
        let contact = f.contact.identity_id().unwrap().unwrap();
        another.peer_manifest_accept(&contact, &theirs).unwrap();
        let change = removes(&tablet, &group, &[0, 3]);
        follows(&another, &group, &change);
        f.deliver(&relay, &change);
        let after = writes(&another, &group, "text", b"after the change");
        f.deliver(&relay, &after);
        f.contact.device_revoke(&id_of(&tablet)).unwrap();
        a_new_device_comes_with_a_list(&f, &relay, before, changes, reads, || {});
        let result = f.sync(&relay);
        let left = (refused(&result), waiting(&relay));
        assert_eq!(left, (0, 0), "changes: {changes}");
        assert!(f.texts().contains(&"after the change".into()));
        assert_eq!(epoch_of(&me, &group), 2);
        assert!(!members(&me, &group).contains(&id_of(&laptop)));
    }
}

#[test]
fn a_change_is_judged_with_the_last_lists_however_often_it_was_tried() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let laptop = another_device(&f);
    let another = somebody();
    let group = starts(&f, &relay, &f.linked, &[&laptop, &me, &another]);
    let (_, change, _) = adds(&f.linked, Some(&group), package(&somebody()));
    follows(&another, &group, &change);
    f.deliver(&relay, &change);
    let after = writes(&another, &group, "text", b"after the change");
    f.deliver(&relay, &after);
    f.linked_is_revoked_elsewhere(&relay);
    let before = f.contact.latest_manifest().unwrap().unwrap();
    relay.probe.manifests.lock().unwrap().push(before);
    // Every one of these can say something new about that change.
    let route = route_of(&f.contact);
    for _ in 0..PAGE {
        f.contact_sends(&relay, "roster", route.as_bytes());
    }
    let (list, _) = f.contact.device_revoke(&id_of(&laptop)).unwrap();
    f.contact_sends(&relay, "manifest", &list);
    let result = f.sync(&relay);
    assert_eq!((refused(&result), waiting(&relay)), (0, 0));
    assert_eq!(f.texts(), ["after the change"]);
    assert_eq!(epoch_of(&me, &group), 3);
}

#[test]
fn what_arrives_before_the_last_lists_goes_before_a_removal() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let laptop = another_device(&f);
    let another = somebody();
    let group = starts(&f, &relay, &laptop, &[&f.linked, &me, &another]);
    f.linked_is_revoked_elsewhere(&relay);
    f.sync(&relay);
    assert_eq!(epoch_of(&me, &group), 1);

    // The laptop is the next one. It changes the conversation, and is revoked,
    // when this device has read its mailbox and asks for the last lists.
    let (_, change, _) = adds(&laptop, Some(&group), package(&somebody()));
    follows(&another, &group, &change);
    let after = writes(&another, &group, "text", b"after the change");
    let late = [change, after].map(|message| f.sealed(&message));
    let before = f.contact.latest_manifest().unwrap().unwrap();
    f.contact.device_revoke(&id_of(&laptop)).unwrap();
    let probe = relay.probe.clone();
    let when = asks_after_reading(&f.contact);
    a_new_device_comes_with_a_list(&f, &relay, before, false, when, move || {
        for (id, sealed) in late {
            probe.enqueue(&MINE, id, sealed);
        }
    });
    let result = f.sync(&relay);
    assert_eq!((refused(&result), waiting(&relay)), (0, 0));
    assert_eq!(f.texts(), ["after the change"]);
    assert_eq!(epoch_of(&me, &group), 3);
    let there = members(&me, &group);
    let gone = [&f.linked, &laptop].map(|who| !there.contains(&id_of(who)));
    assert_eq!(gone, [true; 2]);
}

#[test]
fn a_list_behind_a_change_that_counts_says_again_which_ones_count_elsewhere() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let phone = another_device(&f);
    let bea = somebody();
    let laptop = device_of(&bea);
    let all = [&phone, &laptop, &me, &bea];
    let mut groups = [(); 2].map(|()| starts(&f, &relay, &f.linked, &all));
    // They are judged in this order.
    groups.sort();
    let [first, second] = &groups;
    for group in &groups {
        let (_, change, _) = adds(&f.linked, Some(group), package(&somebody()));
        follows(&laptop, group, &change);
        follows(&bea, group, &change);
        f.deliver(&relay, &change);
    }
    f.deliver(&relay, &writes(&bea, first, "text", b"after the change"));
    f.deliver(&relay, &writes(&laptop, second, "text", b"after this one"));
    f.linked_is_revoked_elsewhere(&relay);
    // The phone is the next one in both, and has said nothing.
    f.sync(&relay);
    let epochs = || [first, second].map(|group| epoch_of(&me, group));
    assert_eq!((epochs(), waiting(&relay)), ([1, 1], 4));

    // Both are revoked while this device reads. Without the phone, the laptop
    // is the next one. What it wrote in the second conversation makes the
    // change count there, and only after that change does Bea say that the
    // laptop is revoked: then this device is the next one in the first.
    let before = f.contact.latest_manifest().unwrap().unwrap();
    f.contact.device_revoke(&id_of(&phone)).unwrap();
    let (list, _) = bea.device_revoke(&id_of(&laptop)).unwrap();
    let (id, sealed) = f.sealed(&writes(&bea, second, "manifest", &list));
    let probe = relay.probe.clone();
    a_new_device_comes_with_a_list(&f, &relay, before, false, reads, move || {
        probe.enqueue(&MINE, id, sealed);
    });
    let result = f.sync(&relay);
    assert_eq!((refused(&result), waiting(&relay)), (0, 0));
    assert_eq!(epochs(), [3, 3]);
    let mut texts = f.texts();
    texts.sort();
    assert_eq!(texts, ["after the change", "after this one"]);
}

#[test]
fn a_removal_by_hand_uses_the_lists_that_were_there_when_it_read() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let [phone, tablet, laptop] = [(); 3].map(|()| another_device(&f));
    let another = somebody();
    let all = [&phone, &tablet, &laptop, &me, &another];
    let group = starts(&f, &relay, &phone, &all[1..]);
    revokes(&f, &relay, &phone);
    revokes(&f, &relay, &tablet);
    f.sync(&relay);
    // The laptop is the next one. It takes them out, and is revoked, when this
    // device has read its mailbox.
    let theirs = f.contact.latest_manifest().unwrap().unwrap();
    for who in [&laptop, &another] {
        meets(who, &group, &all);
    }
    laptop.manifest_accept_own(&theirs).unwrap();
    let contact = f.contact.identity_id().unwrap().unwrap();
    another.peer_manifest_accept(&contact, &theirs).unwrap();
    let change = removes(&laptop, &group, &[0, 1]);
    follows(&another, &group, &change);
    let after = writes(&another, &group, "text", b"after the change");
    let late = [change, after].map(|message| f.sealed(&message));
    let (list, _) = f.contact.device_revoke(&id_of(&laptop)).unwrap();
    let probe = relay.probe.clone();
    let mut arrives = Some(move || {
        probe.manifests.lock().unwrap().push(list);
        for (id, sealed) in late {
            probe.enqueue(&MINE, id, sealed);
        }
    });
    let mut read = false;
    relay.refuses(move |request| {
        read |= reads(request);
        // The sync is over: it goes to the relay only to send the removal.
        if read
            && !reads(request)
            && let Some(arrives) = arrives.take()
        {
            arrives();
        }
        None
    });
    let first = f.takes_out(&relay, &group, &id_of(&phone));
    assert!(first.is_err(), "{first:?}");
    assert_eq!(epoch_of(&me, &group), 1);
    f.takes_out(&relay, &group, &id_of(&phone)).unwrap();
    assert_eq!(f.texts(), ["after the change"]);
    assert_eq!((epoch_of(&me, &group), waiting(&relay)), (2, 0));
    f.takes_out(&relay, &group, &id_of(&laptop)).unwrap();
    assert_eq!(members(&me, &group), [id_of(&me), id_of(&another)]);
}

#[test]
fn a_list_that_is_first_asked_for_in_a_sync_counts_for_its_removals() {
    // For a change, or once all is read.
    for changes in [true, false] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        f.linked_is_revoked_elsewhere(&relay);
        // Somebody new started a conversation with a device that they lost.
        let friend = somebody();
        let lost = device_of(&friend);
        let (group, invitation) = invites(&lost, &[&f.linked, &me, &friend]);
        joins(&friend, &invitation);
        f.deliver(&relay, &invitation);
        let whole = routes(&[&lost, &f.linked, &friend]);
        f.deliver(&relay, &writes(&lost, &group, "roster", &whole));
        if changes {
            let (_, change, _) = adds(&lost, Some(&group), package(&somebody()));
            follows(&friend, &group, &change);
            f.deliver(&relay, &change);
            let after = writes(&friend, &group, "text", b"after the change");
            f.deliver(&relay, &after);
        }
        let (list, _) = friend.device_revoke(&id_of(&lost)).unwrap();
        relay.probe.manifests.lock().unwrap().push(list);
        let result = f.sync(&relay);
        assert!(skipped(&result).is_empty(), "changes: {changes}");
        let there = members(&me, &group);
        let gone = [&lost, &f.linked].map(|who| !there.contains(&id_of(who)));
        assert_eq!(gone, [true; 2], "changes: {changes}");
    }
}

#[test]
fn a_list_that_is_first_asked_for_in_a_sync_and_is_refused_takes_out_nobody() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    f.linked_is_revoked_elsewhere(&relay);
    // Somebody new started a conversation with a device that they lost, and
    // says so there, but the relay does not give their list.
    let friend = somebody();
    let lost = device_of(&friend);
    let (group, invitation) = invites(&lost, &[&f.linked, &me, &friend]);
    joins(&friend, &invitation);
    f.deliver(&relay, &invitation);
    let whole = routes(&[&lost, &f.linked, &friend]);
    f.deliver(&relay, &writes(&lost, &group, "roster", &whole));
    let (list, _) = friend.device_revoke(&id_of(&lost)).unwrap();
    f.deliver(&relay, &writes(&friend, &group, "manifest", &list));
    refuses_the_list_of(&relay, &friend, 500);
    let result = f.sync(&relay);
    assert!(me.leaf_revoked(&group, &id_of(&lost)).unwrap());
    let mut steps = result.changes.iter().filter_map(|change| match change {
        StateChange::SyncStepFailed { step, .. } => Some(step),
        _ => None,
    });
    assert_eq!(steps.next(), Some(&SyncStep::DeviceLists));
    assert_eq!(steps.next(), None);
    assert_eq!(skipped(&result), [&*group]);
    assert_eq!(epoch_of(&me, &group), 1);
    relay.refuses_nothing();
    f.sync(&relay);
    assert_eq!(members(&me, &group), [id_of(&me), id_of(&friend)]);
}

#[test]
fn a_declined_conversation_stays_as_it_is() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let laptop = another_device(&f);
    let group = f.conversation_from(&relay, &laptop);
    me.request_open(&group).unwrap();
    me.request_resolve(&group, false).unwrap();
    revokes(&f, &relay, &laptop);
    f.revoke_linked(&relay);
    f.sync(&relay);
    assert_eq!(epoch_of(&me, &group), 1);
    assert!(gets(&relay, &f.contact, &group).is_empty());
    assert_eq!(members(&me, &f.group).len(), 2);
}

#[test]
fn whichever_device_of_a_person_comes_next_takes_out_the_revoked_one() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let group = f.conversation_from(&relay, &f.linked);
    let list = f.linked_is_revoked_elsewhere(&relay);
    f.sync(&relay);
    assert_eq!(members(&me, &group), [id_of(&me), id_of(&f.contact)]);
    let owner = me.identity_id().unwrap().unwrap();
    f.contact.peer_manifest_accept(&owner, &list).unwrap();
    let got = gets(&relay, &f.contact, &group);
    assert_eq!(kinds(&got), ["roster", "change"]);
}

#[test]
fn whoever_revoked_a_device_says_if_what_it_changed_before_counts() {
    for counts in [true, false] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        let desktop = device_of(&me);
        let group = starts(&f, &relay, &f.linked, &[&me, &desktop, &f.contact]);
        // The contact went on after the change, and does not write.
        let newcomer = somebody();
        let (_, change, _) = adds(&f.linked, Some(&group), package(&newcomer));
        f.deliver(&relay, &change);
        let came = routes(&[&newcomer]);
        f.deliver(&relay, &writes(&f.linked, &group, "roster", &came));
        follows(&f.contact, &group, &change);
        if counts {
            follows(&desktop, &group, &change);
        }
        // The relay tells first who is revoked.
        let list = f.linked_is_revoked_elsewhere(&relay);
        for _ in 0..2 {
            assert_eq!(waits(&f.sync(&relay)), [&*group]);
            assert_eq!((epoch_of(&me, &group), waiting(&relay)), (1, 2));
        }
        f.deliver(&relay, &writes(&desktop, &group, "manifest", &list));
        // A sync that is cut after reading it does not forget it.
        let mut pages = 0;
        relay.refuses(move |request| {
            pages += u32::from(matches!(request, Payload::EnvelopeFetch { .. }));
            (pages == 2).then_some(500)
        });
        assert!(f.app.sync(&relay.bootstrap()).is_err());
        relay.refuses_nothing();
        let done = f.sync(&relay);
        assert!(waits(&done).is_empty() && skipped(&done).is_empty());
        let mut expected = vec![id_of(&me), id_of(&desktop), id_of(&f.contact)];
        expected.extend(counts.then(|| id_of(&newcomer)));
        assert_eq!(members(&me, &group), expected);
        f.sync(&relay);
        assert_eq!(waiting(&relay), 0);
    }
}

#[test]
fn the_list_of_somebody_else_is_needed_only_to_judge_a_change() {
    // One that contradicts what is known of them says that there is no newer.
    for (changed, contradicts) in [(false, false), (true, false), (true, true)] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        let group = f.conversation_from(&relay, &f.linked);
        if changed {
            let (_, change, _) = adds(&f.linked, Some(&group), package(&somebody()));
            f.deliver(&relay, &change);
        }
        let contact = f.contact.identity_id().unwrap().unwrap();
        let known = f.contact.latest_manifest().unwrap().unwrap();
        me.peer_manifest_accept(&contact, &known).unwrap();
        if contradicts {
            let root = f.contact.root().unwrap().unwrap();
            let other = issue_manifest(&root, None, &[vec![1; 32]], &[]).unwrap();
            relay.probe.manifests.lock().unwrap().push(other);
        } else {
            relay.refuses(move |request| match request {
                Payload::ManifestGet { identity_id } => (*identity_id == contact).then_some(400),
                _ => None,
            });
        }
        let first = f.revoke_linked(&relay);
        let left = changed && !contradicts;
        let expected: &[&[u8]] = if left { &[&group] } else { &[] };
        assert_eq!(skipped(&first), expected);
        assert_eq!(epoch_of(&me, &group), 1 + u64::from(!left));
        relay.refuses_nothing();
        assert!(skipped(&f.sync(&relay)).is_empty());
        assert_eq!(members(&me, &group), [id_of(&me), id_of(&f.contact)]);
    }
}

#[test]
fn only_the_routes_of_the_members_go_before_a_removal() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let group = f.conversation_from(&relay, &f.linked);
    let mut conversation = me.conversation(&group).unwrap().unwrap();
    let peers = &mut conversation.peers;
    for device in 0..800_u128 {
        let mut other = peers[0].clone();
        other.device_id = device.to_be_bytes().to_vec();
        other.credential_hash = [device.to_be_bytes(); 2].concat();
        peers.push(other);
    }
    me.conversation_save(&conversation).unwrap();
    let revoked = f.revoke_linked(&relay);
    assert!(skipped(&revoked).is_empty());
    assert_eq!(members(&me, &group), [id_of(&me), id_of(&f.contact)]);
    let got = gets(&relay, &f.contact, &group);
    assert_eq!(kinds(&got), ["roster", "manifest", "change"]);
    let routes = String::from_utf8(got[0].1.clone()).unwrap();
    assert_eq!(routes.lines().count(), 3);
    let kept = "SELECT count(*) FROM outbox";
    let kept: i64 = f
        .store()
        .lock()
        .query_row(kept, [], |row| row.get(0))
        .unwrap();
    // Those three for the contact, here and in the other conversation.
    assert_eq!(kept, 6);
}

#[test]
fn a_route_with_a_key_of_no_use_is_not_sent_on() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let other = somebody();
    let group = starts(&f, &relay, &f.linked, &[&me, &f.contact, &other]);
    meets(&f.contact, &group, &[&me, &f.linked, &other]);
    let key = "UPDATE peers SET hpke = zeroblob(32) WHERE device_id = ?1";
    let changed = f.store().lock().execute(key, [id_of(&other)]);
    assert_eq!(changed.unwrap(), 1);
    f.revoke_linked(&relay);
    assert_eq!(members(&me, &group), [&me, &f.contact, &other].map(id_of));
    let got = gets(&relay, &f.contact, &group);
    assert_eq!(kinds(&got), ["roster", "manifest", "change"]);
    let sent = String::from_utf8(got[0].1.clone()).unwrap();
    let sent = sent.lines().map(|route| parse_route(route).unwrap());
    let mut sent: Vec<_> = sent.map(|route| route.device_id).collect();
    sent.sort();
    let mut expected = [&me, &f.linked, &f.contact].map(id_of);
    expected.sort();
    assert_eq!(sent, expected);
}

#[test]
fn taking_out_a_device_asks_first_whether_the_others_are_still_revoked() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let laptop = another_device(&f);
    let group = f.conversation_from(&relay, &laptop);
    f.linked_is_revoked_elsewhere(&relay);
    let mark = "UPDATE peers SET revoked = 1 WHERE device_id = ?1";
    let marked = f.store().lock().execute(mark, [id_of(&laptop)]).unwrap();
    assert_eq!(marked, 1);
    let list = f.contact.latest_manifest().unwrap().unwrap();
    relay.probe.manifests.lock().unwrap().push(list);
    let target = hex::encode(&f.target);
    let remove = || {
        let group = hex::encode(&group);
        f.app
            .remove_device(&relay.bootstrap(), &target, Some(&group))
    };
    relay.refuses(|request| matches!(request, Payload::ManifestGet { .. }).then_some(400));
    let unsure = remove().unwrap_err();
    assert!(unsure.to_string().contains("could not be checked"));
    relay.refuses_nothing();
    // It is not, so it is the one to take out the other.
    assert!(remove().is_err());
    assert_eq!(epoch_of(&me, &group), 1);
    assert!(gets(&relay, &f.contact, &group).is_empty());
}

#[test]
fn only_who_invited_this_device_can_have_started_a_conversation() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let contact = f.contact.identity_id().unwrap().unwrap();
    me.contact_seen(&contact, &[1; 32]).unwrap();
    me.contact_accept(&contact).unwrap();
    let stranger = somebody();
    let (group, invitation) = invites(&stranger, &[&f.contact, &me]);
    joins(&f.contact, &invitation);
    f.deliver(&relay, &invitation);
    let whole = routes(&[&stranger, &f.contact]);
    f.deliver(&relay, &writes(&f.contact, &group, "roster", &whole));
    f.sync(&relay);
    let request = me.request(&group).unwrap().unwrap();
    assert_eq!(
        (request.status, request.from),
        (RequestStatus::Pending, None)
    );
    f.deliver(&relay, &writes(&stranger, &group, "roster", &whole));
    f.sync(&relay);
    let request = me.request(&group).unwrap().unwrap();
    assert_eq!(request.status, RequestStatus::Pending);
    assert_eq!(request.from, stranger.identity_id().unwrap());

    // This device can have a leaf before that of who invited it.
    let laptop = another_device(&f);
    let (group, invitation) = invites(&laptop, &[&f.contact]);
    joins(&f.contact, &invitation);
    f.contact.device_revoke(&id_of(&laptop)).unwrap();
    meets(&f.contact, &group, &[&laptop]);
    removes(&f.contact, &group, &[0]);
    let (_, _, invitation) = adds(&f.contact, Some(&group), package(&me));
    f.deliver(&relay, &invitation);
    let whole = routes(&[&f.contact]);
    f.deliver(&relay, &writes(&f.contact, &group, "roster", &whole));
    f.sync(&relay);
    assert_eq!(members(&me, &group)[0], id_of(&me));
    assert_eq!(me.request(&group).unwrap(), None);
}

/// The linked device starts a conversation with another one of this person and
/// the contact, and changes it before the other one revokes it.
struct Undecided {
    group: Vec<u8>,
    /// Another one with the same devices, which the contact started.
    elsewhere: Vec<u8>,
    desktop: Client,
    /// Who the change adds.
    newcomer: Client,
    change: Vec<u8>,
    /// The lists before and after the revocation.
    lists: [Vec<u8>; 2],
    /// The second one, as the revoked device repeats it there.
    repeated: Vec<u8>,
}

fn undecided(f: &Fixture, relay: &Relay) -> Undecided {
    let me = open_client(&f.config).unwrap();
    let desktop = device_of(&me);
    let group = starts(f, relay, &f.linked, &[&me, &desktop, &f.contact]);
    let elsewhere = starts(f, relay, &f.contact, &[&me, &desktop, &f.linked]);
    let before = me.latest_manifest().unwrap().unwrap();
    let after = f.linked_is_revoked_elsewhere(relay);
    let repeated = writes(&f.linked, &group, "manifest", &after);
    let newcomer = somebody();
    let (_, change, _) = adds(&f.linked, Some(&group), package(&newcomer));
    f.deliver(relay, &change);
    Undecided {
        group,
        elsewhere,
        desktop,
        newcomer,
        change,
        lists: [before, after],
        repeated,
    }
}

#[test]
fn only_another_device_of_the_same_person_says_there_that_one_is_revoked() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let found = undecided(&f, &relay);
    let [before, after] = &found.lists;
    let (group, desktop) = (&*found.group, &found.desktop);
    assert_eq!(waits(&f.sync(&relay)), [group]);
    let mut unsigned = after.clone();
    *unsigned.last_mut().unwrap() ^= 1;
    let others = [
        writes(desktop, group, "manifest", before),
        writes(desktop, group, "manifest", &unsigned),
        writes(&f.contact, group, "manifest", after),
        found.repeated,
    ];
    for (case, message) in others.iter().enumerate() {
        f.deliver(&relay, message);
        assert_eq!(waits(&f.sync(&relay)), [group], "{case}");
        // They are read, and only the change waits.
        assert_eq!(waiting(&relay), 1, "{case}");
    }
    // It says so only where it is written.
    let list = writes(desktop, &found.elsewhere, "manifest", after);
    f.deliver(&relay, &list);
    assert_eq!(waits(&f.sync(&relay)), [group]);
    f.deliver(&relay, &writes(desktop, group, "manifest", after));
    assert!(waits(&f.sync(&relay)).is_empty());
    let expected = [id_of(&me), id_of(desktop), id_of(&f.contact)];
    assert_eq!(members(&me, group), expected);
}

#[test]
fn an_older_list_says_who_was_revoked_then() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let found = undecided(&f, &relay);
    // The one who revoked it has linked another one since.
    device_of(&me);
    let newest = me.latest_manifest().unwrap().unwrap();
    relay.probe.manifests.lock().unwrap().push(newest);
    let list = writes(&found.desktop, &found.group, "manifest", &found.lists[1]);
    f.deliver(&relay, &list);
    // It is not said again if the sync that reads it is cut.
    cut_second_page(&relay);
    assert!(f.app.sync(&relay.bootstrap()).is_err());
    relay.refuses_nothing();
    let done = f.sync(&relay);
    assert!(waits(&done).is_empty() && skipped(&done).is_empty());
    let expected = [id_of(&me), id_of(&found.desktop), id_of(&f.contact)];
    assert_eq!(members(&me, &found.group), expected);
}

#[test]
fn a_list_speaks_only_of_the_devices_that_it_revokes() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let [desktop, tablet] = [(); 2].map(|()| device_of(&me));
    let others = [&me, &desktop, &tablet, &f.contact];
    let group = starts(&f, &relay, &f.linked, &others);
    let (first, _) = me.device_revoke(&id_of(&tablet)).unwrap();
    let forget = "DELETE FROM device_revocations WHERE device_id = ?1";
    f.store().lock().execute(forget, [id_of(&tablet)]).unwrap();
    let second = f.linked_is_revoked_elsewhere(&relay);
    let (_, change, _) = adds(&f.linked, Some(&group), package(&somebody()));
    f.deliver(&relay, &change);
    f.deliver(&relay, &writes(&desktop, &group, "manifest", &first));
    assert_eq!(waits(&f.sync(&relay)), [&*group]);
    assert_eq!(epoch_of(&me, &group), 1);
    f.deliver(&relay, &writes(&desktop, &group, "manifest", &second));
    assert!(waits(&f.sync(&relay)).is_empty());
    let expected = [id_of(&me), id_of(&desktop), id_of(&f.contact)];
    assert_eq!(members(&me, &group), expected);
}

#[test]
fn a_list_that_nobody_had_shown_this_device_says_it_as_well() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let desktop = device_of(&me);
    let group = starts(&f, &relay, &f.linked, &[&me, &desktop, &f.contact]);
    let (_, change, _) = adds(&f.linked, Some(&group), package(&somebody()));
    let root = me.root().unwrap().unwrap();
    let latest = me.latest_manifest().unwrap().unwrap();
    let latest = arveil_core::identity::accept_manifest(&latest, &root.public(), None);
    let (body, state) = latest.unwrap();
    let gone = f.linked.device().unwrap().unwrap().credential_hash;
    let active = body.active_credential_hashes.iter().map(|h| h.to_vec());
    let active: Vec<_> = active.filter(|hash| *hash != gone).collect();
    let list = issue_manifest(&root, Some(&state), &active, &[gone]).unwrap();
    f.deliver(&relay, &writes(&desktop, &group, "manifest", &list));
    f.deliver(&relay, &change);
    assert!(waits(&f.sync(&relay)).is_empty());
    let expected = [id_of(&me), id_of(&desktop), id_of(&f.contact)];
    assert_eq!(members(&me, &group), expected);
}

#[test]
fn a_list_also_speaks_of_a_device_that_comes_later() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let [spare, desktop, second] = [(); 3].map(|()| device_of(&me));
    let forget = |who: &Client| {
        let forget = "DELETE FROM device_revocations WHERE device_id = ?1";
        f.store().lock().execute(forget, [id_of(who)]).unwrap();
    };
    // A leaf below that of this device is free.
    let group = starts(&f, &relay, &f.linked, &[&spare, &me, &desktop, &f.contact]);
    me.device_revoke(&id_of(&spare)).unwrap();
    forget(&spare);
    let everybody = [&f.linked, &spare, &me, &desktop, &f.contact];
    for who in [&f.linked, &desktop, &f.contact] {
        meets(who, &group, &everybody);
    }
    let list = me.latest_manifest().unwrap().unwrap();
    f.linked.manifest_accept_own(&list).unwrap();
    desktop.manifest_accept_own(&list).unwrap();
    let own = me.identity_id().unwrap().unwrap();
    f.contact.peer_manifest_accept(&own, &list).unwrap();
    let out = removes(&f.linked, &group, &[1]);
    for who in [&desktop, &f.contact] {
        follows(who, &group, &out);
    }
    f.deliver(&relay, &out);
    relay.probe.manifests.lock().unwrap().push(list);
    f.sync(&relay);
    assert_eq!(members(&me, &group).len(), 4);
    // The linked one adds another, which the contact follows.
    let (_, change, invitation) = adds(&f.linked, Some(&group), package(&second));
    joins(&second, &invitation);
    meets(&second, &group, &[&f.linked, &me, &desktop, &f.contact]);
    follows(&f.contact, &group, &change);
    f.deliver(&relay, &change);
    let came = routes(&[&f.linked, &second]);
    f.deliver(&relay, &writes(&f.linked, &group, "roster", &came));
    f.deliver(&relay, &writes(&f.contact, &group, "text", b"welcome"));
    // The desktop follows none of it, and says that both are revoked.
    let first = f.linked_is_revoked_elsewhere(&relay);
    second.manifest_accept_own(&first).unwrap();
    let out = removes(&second, &group, &[0]);
    let (_, last, _) = adds(&second, Some(&group), package(&somebody()));
    f.deliver(&relay, &out);
    f.deliver(&relay, &last);
    let (both, _) = me.device_revoke(&id_of(&second)).unwrap();
    forget(&second);
    relay.probe.manifests.lock().unwrap().push(both.clone());
    f.deliver(&relay, &writes(&desktop, &group, "manifest", &first));
    f.deliver(&relay, &writes(&desktop, &group, "manifest", &both));
    let done = f.sync(&relay);
    assert!(skipped(&done).is_empty());
    assert!(waits(&done).is_empty());
    let expected = [id_of(&me), id_of(&desktop), id_of(&f.contact)];
    assert_eq!(members(&me, &group), expected);
}

#[test]
fn whoever_follows_a_change_after_its_word_says_it_again() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    // The contact is the next one there.
    let group = starts(&f, &relay, &f.linked, &[&f.contact, &me]);
    let other = starts(&f, &relay, &f.contact, &[&me, &f.linked]);
    for group in [&group, &other] {
        meets(&f.contact, group, &[&me, &f.linked]);
    }
    let (_, change, _) = adds(&f.linked, Some(&group), package(&somebody()));
    follows(&f.contact, &group, &change);
    // This device revokes that one before it hears of the change.
    f.revoke_linked(&relay);
    assert_eq!(
        kinds(&gets(&relay, &f.contact, &group)),
        ["roster", "manifest"]
    );
    f.deliver(&relay, &change);
    f.deliver(&relay, &writes(&f.contact, &group, "text", b"welcome"));
    f.sync(&relay);
    assert_eq!(epoch_of(&me, &group), 2);
    assert_eq!(
        kinds(&gets(&relay, &f.contact, &group)),
        ["roster", "manifest"]
    );
    f.sync(&relay);
    assert!(gets(&relay, &f.contact, &group).is_empty());

    // Any other change says nothing of what counts.
    let group = other;
    assert_eq!(gets(&relay, &f.contact, &group).len(), 2);
    let (_, change, _) = adds(&f.contact, Some(&group), package(&somebody()));
    f.deliver(&relay, &change);
    f.sync(&relay);
    assert_eq!((epoch_of(&me, &group), members(&me, &group).len()), (2, 4));
    assert!(gets(&relay, &f.contact, &group).is_empty());
}

#[test]
fn a_list_that_comes_after_the_routes_takes_out_a_device_at_once() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let [desktop, laptop] = [(); 2].map(|()| device_of(&me));
    // This device knows the list, and not whose the laptop is.
    let (list, _) = me.device_revoke(&id_of(&laptop)).unwrap();
    let forget = "DELETE FROM device_revocations WHERE device_id = ?1";
    f.store().lock().execute(forget, [id_of(&laptop)]).unwrap();
    let forget = "DELETE FROM identity_devices WHERE device_id = ?1";
    f.store().lock().execute(forget, [id_of(&laptop)]).unwrap();
    let (group, invitation) = invites(&laptop, &[&me, &desktop, &f.contact]);
    for who in [&desktop, &f.contact] {
        joins(who, &invitation);
    }
    f.deliver(&relay, &invitation);
    let whole = routes(&[&laptop, &desktop, &f.contact]);
    f.deliver(&relay, &writes(&laptop, &group, "roster", &whole));
    f.deliver(&relay, &writes(&desktop, &group, "manifest", &list));
    let done = f.sync(&relay);
    assert!(waits(&done).is_empty() && skipped(&done).is_empty());
    let expected = [id_of(&me), id_of(&desktop), id_of(&f.contact)];
    assert_eq!(members(&me, &group), expected);
    assert_eq!(waiting(&relay), 0);
}

#[test]
fn who_revoked_a_device_is_not_forgotten_before_it_is_out() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let desktop = device_of(&me);
    let first = starts(&f, &relay, &f.linked, &[&me, &desktop, &f.contact]);
    let second = starts(&f, &relay, &f.contact, &[&me, &desktop, &f.linked]);
    let (_, change, _) = adds(&f.linked, Some(&first), package(&somebody()));
    let list = f.linked_is_revoked_elsewhere(&relay);
    for group in [&first, &second] {
        f.deliver(&relay, &writes(&desktop, group, "manifest", &list));
    }
    cut_second_page(&relay);
    assert!(f.app.sync(&relay.bootstrap()).is_err());
    relay.refuses_nothing();
    // What the revoked device had changed comes after the list.
    f.deliver(&relay, &change);
    let done = f.sync(&relay);
    assert!(waits(&done).is_empty() && skipped(&done).is_empty());
    let expected = [id_of(&me), id_of(&desktop), id_of(&f.contact)];
    assert_eq!(members(&me, &first), expected);

    // The contact is the next one in the other, and nothing waits there: only
    // that change is refused, which comes too late.
    let done = f.sync(&relay);
    assert_eq!((refused(&done), waiting(&relay)), (1, 0));
    assert_eq!(members(&me, &second).len(), 4);
}

#[test]
fn a_change_that_is_read_with_the_list_goes_before_the_removal() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let desktop = device_of(&me);
    let group = starts(&f, &relay, &f.linked, &[&me, &desktop, &f.contact]);
    let newcomer = somebody();
    let (_, change, _) = adds(&f.linked, Some(&group), package(&newcomer));
    f.deliver(&relay, &change);
    let came = routes(&[&newcomer]);
    f.deliver(&relay, &writes(&f.linked, &group, "roster", &came));
    follows(&desktop, &group, &change);
    let list = f.linked_is_revoked_elsewhere(&relay);
    f.deliver(&relay, &writes(&desktop, &group, "manifest", &list));
    let done = f.sync(&relay);
    assert!(waits(&done).is_empty() && skipped(&done).is_empty());
    let mut expected = vec![id_of(&me), id_of(&desktop), id_of(&f.contact)];
    expected.push(id_of(&newcomer));
    assert_eq!(members(&me, &group), expected);
}

#[test]
fn nothing_waits_for_a_change_that_cannot_count() {
    // One that its device could not make, and one where it leaves nobody who
    // could say so.
    for forbidden in [true, false] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        let (group, change) = if forbidden {
            let desktop = device_of(&me);
            let group = starts(&f, &relay, &f.linked, &[&me, &desktop, &f.contact]);
            let change = removes(&f.linked, &group, &[3]);
            (group, change)
        } else {
            let group = starts(&f, &relay, &f.linked, &[&me]);
            let (_, change, _) = adds(&f.linked, Some(&group), package(&somebody()));
            (group, change)
        };
        f.deliver(&relay, &change);
        f.linked_is_revoked_elsewhere(&relay);
        assert!(waits(&f.sync(&relay)).is_empty(), "{forbidden}");
        let left = members(&me, &group);
        assert_eq!(left.len(), if forbidden { 3 } else { 1 });
        assert!(!left.contains(&f.target));
    }
}

#[test]
fn whoever_takes_out_a_device_by_hand_reads_the_mailbox_and_does_not_wait() {
    for told in [true, false] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        let found = undecided(&f, &relay);
        let group = &found.group;
        if told {
            // This device has not read yet that the change counts.
            follows(&found.desktop, group, &found.change);
            let list = writes(&found.desktop, group, "manifest", &found.lists[1]);
            f.deliver(&relay, &list);
        }
        let remove = || f.takes_out(&relay, group, &f.target);
        remove().unwrap();
        let left = members(&me, group);
        assert!(!left.contains(&f.target));
        assert_eq!(left.contains(&id_of(&found.newcomer)), told);
        // One change, whoever made it.
        assert_eq!(epoch_of(&me, group), if told { 3 } else { 2 });
        // It is not there anymore.
        let epoch = epoch_of(&me, group);
        assert!(remove().is_err());
        assert_eq!(epoch_of(&me, group), epoch);
    }
}

#[test]
fn whoever_takes_out_a_device_by_hand_reads_the_whole_mailbox() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let laptop = another_device(&f);
    let group = starts(&f, &relay, &laptop, &[&me, &f.contact]);
    for text in written(&f.contact, &f.group, MAX_SYNC_ENVELOPES + 1) {
        f.deliver(&relay, &text);
    }
    let newcomer = somebody();
    let (_, change, _) = adds(&laptop, Some(&group), package(&newcomer));
    follows(&f.contact, &group, &change);
    f.deliver(&relay, &change);
    f.deliver(&relay, &writes(&f.contact, &group, "text", b"welcome"));
    revokes(&f, &relay, &laptop);
    f.takes_out(&relay, &group, &id_of(&laptop)).unwrap();
    let expected = [id_of(&me), id_of(&f.contact), id_of(&newcomer)];
    assert_eq!(members(&me, &group), expected);
}

#[test]
fn nobody_is_taken_out_by_hand_while_a_change_cannot_be_judged() {
    for code in [429, 500] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        let laptop = another_device(&f);
        let [newcomer, other] = [(); 2].map(|()| somebody());
        let group = starts(&f, &relay, &laptop, &[&me, &f.contact, &other]);
        revokes(&f, &relay, &laptop);
        let (_, change, _) = adds(&laptop, Some(&group), package(&newcomer));
        follows(&other, &group, &change);
        let welcome = writes(&other, &group, "text", b"welcome");
        for message in [&change, &welcome] {
            f.deliver(&relay, message);
        }
        refuses_the_list_of(&relay, &other, code);
        let removed = f.takes_out(&relay, &group, &id_of(&laptop));
        assert!(removed.is_err(), "{code}");
        assert_eq!(epoch_of(&me, &group), 1);
        relay.refuses_nothing();
        f.takes_out(&relay, &group, &id_of(&laptop)).unwrap();
        let left = members(&me, &group);
        assert_eq!((epoch_of(&me, &group), left.len()), (3, 4), "{code}");
        assert!(left.contains(&id_of(&newcomer)));
        assert_eq!(f.texts(), ["welcome"]);
    }
}

#[test]
fn the_list_of_somebody_who_left_does_not_matter() {
    for by_hand in [true, false] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        let laptop = another_device(&f);
        let [gone, newcomer] = [(); 2].map(|()| somebody());
        let from = if by_hand { &laptop } else { &f.linked };
        let group = starts(&f, &relay, from, &[&me, &f.contact, &gone]);
        // That person lost the only device they had, and it was taken out.
        let root = gone.root().unwrap().unwrap();
        let list = gone.latest_manifest().unwrap().unwrap();
        let known = arveil_core::identity::accept_manifest(&list, &root.public(), None);
        let hash = gone.device().unwrap().unwrap().credential_hash;
        let known = Some(known.unwrap().1);
        let list = issue_manifest(&root, known.as_ref(), &[vec![9; 32]], &[hash]).unwrap();
        for who in [&me, from, &f.contact] {
            meets(who, &group, &[&gone]);
            let whose = gone.identity_id().unwrap().unwrap();
            who.peer_manifest_accept(&whose, &list).unwrap();
        }
        let out = removes(from, &group, &[3]);
        follows(&f.contact, &group, &out);
        f.deliver(&relay, &out);
        f.sync(&relay);
        let expected = [id_of(from), id_of(&me), id_of(&f.contact)];
        assert_eq!(members(&me, &group), expected);

        let (_, change, _) = adds(from, Some(&group), package(&newcomer));
        follows(&f.contact, &group, &change);
        f.deliver(&relay, &change);
        f.deliver(&relay, &writes(&f.contact, &group, "text", b"welcome"));
        refuses_the_list_of(&relay, &gone, 500);
        if by_hand {
            revokes(&f, &relay, &laptop);
            f.takes_out(&relay, &group, &id_of(&laptop)).unwrap();
        } else {
            assert!(skipped(&f.revoke_linked(&relay)).is_empty());
        }
        let expected = [id_of(&me), id_of(&f.contact), id_of(&newcomer)];
        let mut left = members(&me, &group);
        left.sort_by_key(|id| expected.iter().position(|other| other == id));
        assert_eq!(left, expected, "{by_hand}");
        assert_eq!(f.texts(), ["welcome"]);
    }
}

#[test]
fn a_change_that_cannot_be_judged_stops_a_removal_by_hand_only_there() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let laptop = another_device(&f);
    let other = somebody();
    let here = starts(&f, &relay, &laptop, &[&me, &f.contact]);
    let elsewhere = starts(&f, &relay, &laptop, &[&me, &f.contact, &other]);
    revokes(&f, &relay, &laptop);
    let (_, change, _) = adds(&laptop, Some(&elsewhere), package(&somebody()));
    f.deliver(&relay, &change);
    refuses_the_list_of(&relay, &other, 500);
    f.takes_out(&relay, &here, &id_of(&laptop)).unwrap();
    assert_eq!(members(&me, &here), [id_of(&me), id_of(&f.contact)]);
    assert!(f.takes_out(&relay, &elsewhere, &id_of(&laptop)).is_err());
    assert_eq!(epoch_of(&me, &elsewhere), 1);
}

#[test]
fn a_list_that_cannot_be_checked_does_not_matter_by_hand_if_no_change_waits() {
    // Not even that of whoever has the device.
    for (theirs, declined) in [(false, false), (true, false), (true, true)] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        let laptop = another_device(&f);
        let other = somebody();
        let group = starts(&f, &relay, &laptop, &[&me, &f.contact, &other]);
        revokes(&f, &relay, &laptop);
        if theirs {
            f.sync(&relay);
        }
        if declined {
            f.app.answer_request(&group, false).unwrap();
        }
        let whose = if theirs { &f.contact } else { &other };
        refuses_the_list_of(&relay, whose, 500);
        f.takes_out(&relay, &group, &id_of(&laptop)).unwrap();
        let expected = [id_of(&me), id_of(&f.contact), id_of(&other)];
        assert_eq!(members(&me, &group), expected, "{theirs} {declined}");
    }
}

#[test]
fn taking_out_a_device_again_sends_what_was_left() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let laptop = another_device(&f);
    let group = starts(&f, &relay, &laptop, &[&me, &f.contact]);
    meets(&f.contact, &group, &[&me]);
    revokes(&f, &relay, &laptop);
    f.sync(&relay);
    relay.refuses(|request| matches!(request, Payload::EnvelopePut { .. }).then_some(500));
    f.takes_out(&relay, &group, &id_of(&laptop)).unwrap();
    let left = [id_of(&me), id_of(&f.contact)];
    assert_eq!(members(&me, &group), left);
    assert!(gets(&relay, &f.contact, &group).is_empty());
    relay.refuses_nothing();
    // It is not there anymore, and the contact did not know.
    assert!(f.takes_out(&relay, &group, &id_of(&laptop)).is_err());
    let got = gets(&relay, &f.contact, &group);
    assert_eq!(kinds(&got), ["roster", "change"]);
    assert_eq!(members(&f.contact, &group), left);
}

#[test]
fn whoever_takes_out_a_device_by_hand_lets_a_sync_finish_first() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let laptop = another_device(&f);
    let group = starts(&f, &relay, &laptop, &[&me, &f.contact]);
    revokes(&f, &relay, &laptop);
    f.sync(&relay);
    // Several pages, so that the sync that runs has a lot left to read.
    for text in written(&f.contact, &f.group, 450) {
        f.deliver(&relay, &text);
    }
    let cursors: Arc<Mutex<Vec<u64>>> = Arc::default();
    let seen = cursors.clone();
    relay.refuses(move |request| {
        if let Payload::EnvelopeFetch { cursor, .. } = request {
            seen.lock().unwrap().push(*cursor);
        }
        None
    });
    let (began, begins) = std::sync::mpsc::channel();
    *relay.probe.during_fetch.lock().unwrap() = Some(Box::new(move || {
        began.send(()).unwrap();
        // Time for the other command to be there.
        std::thread::sleep(std::time::Duration::from_millis(300));
    }));
    std::thread::scope(|scope| {
        let first = scope.spawn(|| f.sync(&relay));
        begins.recv().unwrap();
        f.takes_out(&relay, &group, &id_of(&laptop)).unwrap();
        first.join().unwrap();
    });
    // It reads from the start once there is nothing left to read.
    let cursors = cursors.lock().unwrap();
    assert!(
        cursors.len() > 2 && cursors.last() == Some(&0),
        "{cursors:?}"
    );
    assert_eq!(members(&me, &group), [id_of(&me), id_of(&f.contact)]);
}

#[test]
fn a_route_counts_only_once_its_device_is_a_member() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let laptop = another_device(&f);
    let newcomer = somebody();
    let device = id_of(&newcomer);
    let group = starts(&f, &relay, &f.contact, &[&me]);
    // Of the laptop, but with the id of somebody who comes later.
    let route = route_of(&laptop);
    let mut route: Vec<_> = route.split(':').map(String::from).collect();
    route[3] = hex::encode(&device);
    let route = route.join(":");
    f.deliver(
        &relay,
        &writes(&f.contact, &group, "roster", route.as_bytes()),
    );
    revokes(&f, &relay, &laptop);
    f.sync(&relay);
    assert_eq!(me.device_identity(&group, &device).unwrap(), None);
    let (_, change, _) = adds(&f.contact, Some(&group), package(&newcomer));
    f.deliver(&relay, &change);
    let whole = routes(&[&f.contact, &newcomer]);
    f.deliver(&relay, &writes(&f.contact, &group, "roster", &whole));
    f.sync(&relay);
    let owner = me.device_identity(&group, &device).unwrap();
    assert_eq!(owner, newcomer.identity_id().unwrap());
    assert!(!me.leaf_revoked(&group, &device).unwrap());
}

#[test]
fn an_identity_whose_list_cannot_be_checked_leaves_only_its_own_devices() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let laptop = another_device(&f);
    let group = starts(&f, &relay, &f.linked, &[&me, &laptop, &f.contact]);
    revokes(&f, &relay, &laptop);
    f.sync(&relay);
    refuses_the_list_of(&relay, &f.contact, 400);
    assert!(skipped(&f.revoke_linked(&relay)).is_empty());
    let expected = [id_of(&me), id_of(&laptop), id_of(&f.contact)];
    assert_eq!(members(&me, &group), expected);
}

#[test]
fn a_list_that_is_refused_the_second_time_still_revokes() {
    for changes in [true, false] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        let group = starts(&f, &relay, &f.linked, &[&me, &f.contact]);
        // A new device of this person starts a conversation.
        let tablet = device_of(&me);
        f.linked_is_revoked_elsewhere(&relay);
        let (other, invitation) = invites(&tablet, &[&me]);
        f.deliver(&relay, &invitation);
        let route = routes(&[&tablet]);
        f.deliver(&relay, &writes(&tablet, &other, "roster", &route));
        if changes {
            let (_, change, _) = adds(&tablet, Some(&other), package(&somebody()));
            f.deliver(&relay, &change);
        }
        let mut asks = asks_after_reading(&me);
        let refused = Arc::new(AtomicUsize::new(0));
        let count = refused.clone();
        relay.refuses(move |request| {
            let asks = asks(request);
            count.fetch_add(asks.into(), Ordering::SeqCst);
            asks.then_some(500)
        });
        let result = f.sync(&relay);
        assert_eq!(refused.load(Ordering::SeqCst), 1, "changes: {changes}");
        assert!(skipped(&result).is_empty(), "changes: {changes}");
        assert_eq!(members(&me, &group), [id_of(&me), id_of(&f.contact)]);
    }
}

#[test]
fn a_removal_by_hand_asks_for_the_lists_of_a_declined_conversation() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    // Somebody else and the contact lost the two devices before this one.
    let friend = somebody();
    let lost = device_of(&friend);
    let laptop = another_device(&f);
    let group = starts(&f, &relay, &lost, &[&laptop, &me, &friend]);
    revokes(&f, &relay, &laptop);
    let (list, _) = friend.device_revoke(&id_of(&lost)).unwrap();
    relay.probe.manifests.lock().unwrap().push(list);
    f.sync(&relay);
    f.app.answer_request(&group, false).unwrap();
    // The rest wait for this device, which is the next one there.
    f.takes_out(&relay, &group, &id_of(&laptop)).unwrap();
    assert_eq!(members(&me, &group), [id_of(&me), id_of(&friend)]);
}

#[test]
fn a_removal_by_hand_learns_of_the_other_devices_of_whoever_it_names() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    // Known from this conversation alone, which no sync asks about.
    let (owner, friend) = (somebody(), somebody());
    let (laptop, tablet) = (device_of(&owner), device_of(&owner));
    let group = starts(&f, &relay, &laptop, &[&tablet, &me, &friend]);
    let theirs = owner.identity_id().unwrap().unwrap();
    let (list, _) = owner.device_revoke(&id_of(&laptop)).unwrap();
    me.peer_manifest_accept(&theirs, &list).unwrap();
    f.app.answer_request(&group, false).unwrap();
    // Only the relay knows of the second one, which is also before this one.
    let (list, _) = owner.device_revoke(&id_of(&tablet)).unwrap();
    relay.probe.manifests.lock().unwrap().push(list);
    f.takes_out(&relay, &group, &id_of(&laptop)).unwrap();
    assert_eq!(members(&me, &group), [id_of(&me), id_of(&friend)]);
}

#[test]
fn a_removal_by_hand_in_a_declined_conversation_does_not_need_every_list() {
    // Without an answer it goes on, but not if the relay does not know this device.
    for (code, goes_on) in [(500, true), (401, false)] {
        let relay = Relay::new();
        let f = Fixture::new(&relay);
        let me = open_client(&f.config).unwrap();
        // Somebody else lost a device that comes after this one.
        let friend = somebody();
        let lost = device_of(&friend);
        let laptop = another_device(&f);
        let group = starts(&f, &relay, &laptop, &[&me, &lost, &friend]);
        revokes(&f, &relay, &laptop);
        let (list, _) = friend.device_revoke(&id_of(&lost)).unwrap();
        relay.probe.manifests.lock().unwrap().push(list);
        f.sync(&relay);
        f.app.answer_request(&group, false).unwrap();
        refuses_the_list_of(&relay, &friend, code);
        let removed = f.takes_out(&relay, &group, &id_of(&laptop));
        assert_eq!(removed.is_ok(), goes_on, "{code}: {removed:?}");
        let there = [&laptop, &me, &lost, &friend].map(id_of);
        let left = &there[usize::from(goes_on)..];
        assert_eq!(members(&me, &group), left, "{code}");
    }
}

#[test]
fn a_removal_by_hand_keeps_the_lists_that_its_sync_checked() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    // Somebody else and the contact lost the two devices before this one.
    let friend = somebody();
    let lost = device_of(&friend);
    let laptop = another_device(&f);
    let group = starts(&f, &relay, &lost, &[&laptop, &me, &friend]);
    revokes(&f, &relay, &laptop);
    let (list, _) = friend.device_revoke(&id_of(&lost)).unwrap();
    relay.probe.manifests.lock().unwrap().push(list);
    f.sync(&relay);
    assert_eq!(epoch_of(&me, &group), 1);
    // A new device of that person makes this one ask again, without an answer.
    let tablet = device_of(&friend);
    let (other, invitation) = invites(&tablet, &[&me]);
    f.deliver(&relay, &invitation);
    let route = routes(&[&tablet]);
    f.deliver(&relay, &writes(&tablet, &other, "roster", &route));
    let mut asks = asks_after_reading(&friend);
    relay.refuses(move |request| asks(request).then_some(500));
    f.takes_out(&relay, &group, &id_of(&laptop)).unwrap();
    assert_eq!(members(&me, &group), [id_of(&me), id_of(&friend)]);
}

#[test]
fn a_list_that_follows_an_unknown_one_says_that_there_is_no_newer() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let group = f.conversation_from(&relay, &f.linked);
    let (_, change, _) = adds(&f.linked, Some(&group), package(&somebody()));
    f.deliver(&relay, &change);
    let contact = f.contact.identity_id().unwrap().unwrap();
    let root = f.contact.root().unwrap().unwrap();
    let known = f.contact.latest_manifest().unwrap().unwrap();
    me.peer_manifest_accept(&contact, &known).unwrap();
    let other = issue_manifest(&root, None, &[vec![1; 32]], &[]).unwrap();
    let accepted = arveil_core::identity::accept_manifest(&other, &root.public(), None);
    let (_, state) = accepted.unwrap();
    let next = issue_manifest(&root, Some(&state), &[vec![2; 32]], &[]).unwrap();
    relay.probe.manifests.lock().unwrap().push(next);
    assert!(skipped(&f.revoke_linked(&relay)).is_empty());
    assert_eq!(members(&me, &group), [id_of(&me), id_of(&f.contact)]);
}

#[test]
fn a_damaged_conversation_is_told_only_if_something_is_left_to_do_there() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let damaged = f.conversation_from(&relay, &f.contact);
    let sql = "UPDATE mls_group_state SET data = substr(data, 1, 40) WHERE group_id = ?1";
    f.store().lock().execute(sql, [&damaged]).unwrap();
    assert!(skipped(&f.sync(&relay)).is_empty());
}

#[test]
fn a_revocation_is_queued_for_everybody_even_if_the_mailbox_is_not_read() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    relay.probe.cut_fetches.store(2, Ordering::SeqCst);
    assert!(f.try_to_revoke_linked(&relay).is_err());
    let progress = f.progress();
    assert!(progress.relay_published && progress.notifications_pending > 0);
}

#[test]
fn members_without_a_route_are_counted_and_do_not_stop_a_removal() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    // The linked device was lost before it sent the routes.
    let (group, invitation) = invites(&f.linked, &[&me, &f.contact]);
    joins(&f.contact, &invitation);
    f.deliver(&relay, &invitation);
    f.sync(&relay);
    f.revoke_linked(&relay);
    assert_eq!(f.progress().without_route, 1);
    assert_eq!(members(&me, &group), [id_of(&me), id_of(&f.contact)]);
    // They are not counted where the revoked device never was.
    let (_, invitation) = invites(&somebody(), &[&me, &f.contact]);
    f.deliver(&relay, &invitation);
    f.sync(&relay);
    assert_eq!(f.progress().without_route, 1);
}

#[test]
fn another_device_of_whoever_invited_this_one_gives_the_routes_as_well() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let contact = f.contact.identity_id().unwrap().unwrap();
    me.contact_seen(&contact, &[1; 32]).unwrap();
    me.contact_accept(&contact).unwrap();
    let laptop = another_device(&f);
    let (group, invitation) = invites(&f.contact, &[&laptop, &me]);
    joins(&laptop, &invitation);
    f.deliver(&relay, &invitation);
    let whole = routes(&[&f.contact, &laptop]);
    f.deliver(&relay, &writes(&laptop, &group, "roster", &whole));
    f.sync(&relay);
    assert_eq!(me.request(&group).unwrap(), None);

    // Two devices of this person can come at once, in the first places.
    let tablet = another_device(&f);
    let (group, invitation) = invites(&laptop, &[&tablet, &f.contact]);
    joins(&f.contact, &invitation);
    f.contact.device_revoke(&id_of(&laptop)).unwrap();
    f.contact.device_revoke(&id_of(&tablet)).unwrap();
    meets(&f.contact, &group, &[&laptop, &tablet]);
    removes(&f.contact, &group, &[0, 1]);
    let desktop = device_of(&me);
    let who = f.contact.device().unwrap().unwrap().mls_identity();
    let mut theirs = f.contact.mls_engine(who).load_group(&group).unwrap();
    let mut both = theirs.commit_builder();
    for device in [&me, &desktop] {
        both = both.add_member(package(device)).unwrap();
    }
    let invitation = both.build().unwrap().welcome_messages.remove(0);
    theirs.apply_pending_commit().unwrap();
    theirs.write_to_storage().unwrap();
    f.deliver(&relay, &invitation.to_bytes().unwrap());
    let whole = routes(&[&f.contact, &desktop]);
    f.deliver(&relay, &writes(&f.contact, &group, "roster", &whole));
    f.sync(&relay);
    let expected = [id_of(&me), id_of(&desktop), id_of(&f.contact)];
    assert_eq!(members(&me, &group), expected);
    assert_eq!(me.request(&group).unwrap(), None);
}
