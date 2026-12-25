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

    /// A conversation with `others` devices of as many people.
    fn conversation(&self, others: usize) -> (Conversation, Vec<Client>) {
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
        commit.build().unwrap();
        group.apply_pending_commit().unwrap();
        group.write_to_storage().unwrap();
        let conversation = Conversation {
            group_id: group.group_id().to_vec(),
            creator: true,
            peers,
        };
        s.client.conversation_save(&conversation).unwrap();
        (conversation, clients)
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
    let (conversation, clients) = fixture.conversation(8);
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
    let (conversation, _) = fixture.conversation(2);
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
