//! What a message, a route or an identifier of any size does to a profile.
use super::*;

struct Fixture {
    config: ProfileConfig,
}

impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "arveil-messages-{}",
            hex::encode(random_delivery_id().unwrap())
        ));
        let config = ProfileConfig::encrypted(&path, "23".repeat(32)).unwrap();
        let client = open_client(&config).unwrap();
        let root = client.identity_new().unwrap();
        client.device_new(onboarding::now()).unwrap();
        client
            .realm_save(&[7; 32], &root.public(), &[8; 32], "ws://127.0.0.1:1")
            .unwrap();
        client.realm_mark_enrolled(&[7; 32]).unwrap();
        client
            .mailbox_save(&OwnMailbox {
                mailbox_id: vec![3; 16],
                read_capability: vec![4; 32],
                write_capability: vec![5; 32],
            })
            .unwrap();
        Self { config }
    }

    /// A conversation with `others` devices of as many people, those devices
    /// in leaf order, and the message that lets them join.
    fn conversation(&self, others: usize) -> (Conversation, Vec<Client>, MlsMessage) {
        let (s, engine) = session(&self.config).unwrap();
        let mut group = engine.create_group().unwrap();
        let mut peers = Vec::new();
        let mut clients = Vec::new();
        let mut commit = group.commit_builder();
        for i in 0..others {
            let client = Client::open(SharedConn::open_in_memory().unwrap()).unwrap();
            let root = client.identity_new().unwrap();
            let (device, _) = client.device_new(onboarding::now()).unwrap();
            commit = commit
                .add_member(
                    client
                        .mls_engine(device.mls_identity())
                        .key_package()
                        .unwrap(),
                )
                .unwrap();
            peers.push(Peer {
                identity: root.identity_id(),
                device_id: device.keys.device_id.to_vec(),
                credential_hash: device.credential_hash,
                root_public: root.public().as_bytes().to_vec(),
                mailbox: Some(vec![i as u8 + 20; 16]),
                write_cap: Some(vec![i as u8 + 40; 32]),
                hpke: Some(device.keys.envelope_hpke.public),
                revoked: false,
            });
            clients.push(client);
        }
        let mut built = commit.build().unwrap();
        group.apply_pending_commit().unwrap();
        group.write_to_storage().unwrap();
        let conversation = Conversation {
            group_id: group.group_id().to_vec(),
            creator: true,
            peers,
        };
        s.client.conversation_save(&conversation).unwrap();
        (conversation, clients, built.welcome_messages.remove(0))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(self.config.dir()).unwrap();
    }
}

#[test]
fn removing_three_of_nine_devices_at_once_reaches_the_others() {
    let fixture = Fixture::new();
    let (conversation, clients, _) = fixture.conversation(8);
    let (s, engine) = session(&fixture.config).unwrap();
    let mut group = engine.load_group(&conversation.group_id).unwrap();
    let mut commit = group.commit_builder();
    for leaf in [2, 4, 5] {
        commit = commit.remove_member(leaf).unwrap();
    }
    let bytes = commit.build().unwrap().commit_message.to_bytes().unwrap();
    assert_eq!(
        bytes.len(),
        964,
        "the case matters for a size without exact padding"
    );

    let peer = &conversation.peers[7];
    let queued = enqueue_for(&s, peer, None, &bytes).unwrap().unwrap();
    let pending = s.delivery.pending().unwrap().remove(0);
    let opened = envelope::open(
        &clients[7]
            .device()
            .unwrap()
            .unwrap()
            .keys
            .envelope_hpke
            .private,
        &EnvelopeContext::new(&s.realm.realm_id, &queued.mailbox_id, &queued.delivery_id),
        &envelope::Sealed {
            enc: pending.hpke_enc,
            ciphertext: pending.ciphertext,
        },
    )
    .unwrap();
    assert_eq!(opened.payload, bytes);
}

#[test]
fn a_payload_no_envelope_can_hold_says_so_and_queues_nothing() {
    let fixture = Fixture::new();
    let (conversation, _, _) = fixture.conversation(2);
    let (s, _) = session(&fixture.config).unwrap();
    let queue = |bytes: &[u8]| {
        s.client
            .unit_of_work(|| enqueue_for_all(&s, &conversation.peers, None, bytes))
    };
    let error = queue(&[0; 262_082]).unwrap_err();
    assert_eq!(error.kind(), FailureKind::Domain, "{error}");
    assert!(error.message().contains("too large"), "{error}");
    assert!(s.delivery.pending().unwrap().is_empty());

    assert_eq!(queue(&[0; 262_081]).unwrap().deliveries.len(), 2);
    assert_eq!(s.delivery.pending().unwrap().len(), 2);
}

/// A route whose fields all have their length, with one of them replaced.
fn route_with(route: &str, field: usize, bytes: &[u8]) -> String {
    let mut parts: Vec<String> = route.split(':').map(str::to_owned).collect();
    parts[field] = hex::encode(bytes);
    parts.join(":")
}

#[test]
fn a_route_field_of_another_length_is_refused() {
    let fixture = Fixture::new();
    let (s, _) = session(&fixture.config).unwrap();
    let route = own_route(&s).unwrap();
    parse_route(&route).unwrap();
    for field in 2..=8 {
        let bytes = hex::decode(route.split(':').nth(field).unwrap()).unwrap();
        let longer = [bytes.as_slice(), &[1]].concat();
        for other in [&bytes[..bytes.len() - 1], &longer, &[]] {
            assert!(
                parse_route(&route_with(&route, field, other)).is_err(),
                "field {field} with {} bytes",
                other.len()
            );
        }
    }
}

#[test]
fn a_route_with_a_key_of_no_use_is_refused() {
    let fixture = Fixture::new();
    let (s, _) = session(&fixture.config).unwrap();
    let route = route_with(&own_route(&s).unwrap(), 8, &[0; 32]);
    let refusal = parse_route(&route).unwrap_err().to_string();
    assert!(refusal.contains("hpke key"), "{refusal}");
}

#[test]
fn a_roster_has_one_route_for_each_member() {
    let fixture = Fixture::new();
    let (conversation, clients, welcome) = fixture.conversation(1);
    let (s, engine) = session(&fixture.config).unwrap();
    let route = route_of_peer(&conversation.peers[0]).unwrap();
    let mut lines: Vec<_> = (90..95).map(|n| route_with(&route, 6, &[n; 16])).collect();
    lines.extend((0..5).map(|n| route_with(&route, 3, &[n; 16])));
    let sender = &clients[0];
    let mut group = sender
        .mls_engine(sender.device().unwrap().unwrap().mls_identity())
        .join(&welcome)
        .unwrap();
    let roster = encode_event("roster", lines.join("\n").as_bytes()).unwrap();
    let roster = group.encrypt_application_message(&roster, Default::default());
    let roster = roster.unwrap();
    let change = handle_mls(&s, &engine, roster, b"roster", &HashSet::new(), false).unwrap();
    assert!(matches!(
        change,
        StateChange::RosterUpdated { peers: 1, .. }
    ));
    let stored = s.client.conversations().unwrap().remove(0).peers;
    let mailboxes: Vec<_> = stored.into_iter().map(|peer| peer.mailbox).collect();
    assert_eq!(mailboxes, [Some(vec![94; 16])]);
}

#[test]
fn a_roster_applies_the_routes_it_can_read() {
    let fixture = Fixture::new();
    let (conversation, clients, welcome) = fixture.conversation(3);
    let (s, engine) = session(&fixture.config).unwrap();
    // The sender announces new mailboxes for the three; one line is damaged.
    let lines: Vec<String> = conversation
        .peers
        .iter()
        .enumerate()
        .map(|(i, peer)| {
            let route = route_of_peer(peer).unwrap();
            let mailbox = vec![i as u8 + 90; if i == 1 { 3 } else { 16 }];
            route_with(&route, 6, &mailbox)
        })
        .collect();
    let sender = &clients[0];
    let mut group = sender
        .mls_engine(sender.device().unwrap().unwrap().mls_identity())
        .join(&welcome)
        .unwrap();
    let roster = group
        .encrypt_application_message(
            &encode_event("roster", lines.join("\n").as_bytes()).unwrap(),
            Default::default(),
        )
        .unwrap();
    let change = handle_mls(&s, &engine, roster, b"roster", &HashSet::new(), false).unwrap();
    assert!(matches!(
        change,
        StateChange::RosterUpdated { peers: 2, .. }
    ));

    let mut stored = s.client.conversations().unwrap().remove(0).peers;
    stored.sort_by_key(|peer| peer.mailbox.clone());
    assert_eq!(
        stored
            .into_iter()
            .map(|peer| (peer.device_id, peer.mailbox.unwrap()))
            .collect::<Vec<_>>(),
        // The unreadable line changes nothing for its device.
        [(1, 21), (0, 90), (2, 92)]
            .map(|(i, mailbox)| (conversation.peers[i].device_id.clone(), vec![mailbox; 16]))
    );
}

#[test]
fn a_complete_conversation_id_wins_over_a_longer_one() {
    let fixture = Fixture::new();
    let (s, _) = session(&fixture.config).unwrap();
    let short = vec![0xAB; 3];
    let long = [short.as_slice(), &[0]].concat();
    for group_id in [&long, &short] {
        s.client
            .conversation_save(&Conversation {
                group_id: group_id.clone(),
                creator: false,
                peers: Vec::new(),
            })
            .unwrap();
    }
    let select = |text: &str| select_conversation(&s, Some(text)).map(|c| c.group_id);
    assert_eq!(select("ababab").unwrap(), short);
    assert_eq!(select("ABABAB00").unwrap(), long);
    // A prefix of both is still refused, and naming them does not need
    // identifiers of any length.
    let error = select("abab").unwrap_err();
    assert!(error.message().contains("ababab00, ababab"), "{error}");
    assert!(select_conversation(&s, None).is_err());
}

#[test]
fn an_identifier_shorter_than_its_abbreviation_is_shown_whole() {
    assert_eq!(short_hex(&[0xAB; 16], 4), "abababab");
    assert_eq!(short_hex(&[0xAB; 3], 4), "ababab");
    assert_eq!(short_hex(&[], 4), "");
}

#[test]
fn a_profile_that_does_not_open_blames_the_room_only_when_nothing_fits() {
    let fixture = Fixture::new();
    let dir = fixture.config.dir();
    assert!(!lacks_room(dir));
    assert!(!lacks_room(&dir.join("absent")), "another failure");
    assert!(!dir.join("client.db-room").exists());

    let unreadable = || {
        SharedConn::open_file(&dir.join("absent/client.db"))
            .err()
            .unwrap()
    };
    assert_eq!(
        opening_error(unreadable(), || true).kind(),
        FailureKind::NoSpace
    );
    assert_eq!(
        opening_error(unreadable(), || false).kind(),
        FailureKind::Storage
    );
    let wrong = SharedConn::open_file_keyed(&dir.join("client.db"), Some(&"45".repeat(32)))
        .err()
        .unwrap();
    assert_eq!(
        opening_error(wrong, || panic!("the file was read")).kind(),
        FailureKind::Storage
    );
}

#[test]
fn a_device_without_room_says_so_wherever_the_write_happens() {
    let fixture = Fixture::new();
    let (conversation, _, _) = fixture.conversation(8);
    let conn = SharedConn::open_file_keyed(
        &fixture.config.dir().join("client.db"),
        fixture.config.key(),
    )
    .unwrap();
    let client = Client::open(conn.clone()).unwrap();
    let engine = client.mls_engine(client.device().unwrap().unwrap().mls_identity());
    let mut group = engine.load_group(&conversation.group_id).unwrap();
    // The file may not grow past the pages it already has.
    conn.lock()
        .execute_batch("CREATE TABLE filler (v BLOB); PRAGMA max_page_count = 1;")
        .unwrap();

    let own: Result<(), CliError> = client.unit_of_work(|| {
        conn.lock()
            .execute("INSERT INTO filler VALUES (zeroblob(1000000))", [])?;
        Ok(())
    });
    assert_eq!(own.unwrap_err().kind(), FailureKind::NoSpace);

    // MLS keeps its state through its own errors.
    let through_mls: Result<(), CliError> = client.unit_of_work(|| {
        for _ in 0..200 {
            group.commit(Vec::new()).map_err(protocol_error("commit"))?;
            group
                .apply_pending_commit()
                .map_err(protocol_error("apply"))?;
            group
                .write_to_storage()
                .map_err(storage_error("mls persist"))?;
        }
        Ok(())
    });
    let error = through_mls.unwrap_err();
    assert_eq!(error.kind(), FailureKind::NoSpace, "{error}");
    assert!(matches!(
        application_error(Operation::QueueMessage, error),
        ApplicationError::NoSpace { .. }
    ));
}
