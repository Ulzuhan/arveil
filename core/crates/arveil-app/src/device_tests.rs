use super::*;
use arveil_core::channel::codec::Frame;
use arveil_core::channel::{Channel, Responder, StaticKeypair};
use arveil_core::identity::{ManifestState, issue_manifest, manifest_identity_unverified};
use futures_util::SinkExt;
use tokio_tungstenite::tungstenite::Message;

#[path = "mailbox_tests.rs"]
mod mailbox_tests;
#[path = "outgoing_tests.rs"]
mod outgoing_tests;

/// The code with which the relay refuses a request, if it does.
type Refusal = Box<dyn FnMut(&Payload) -> Option<u16> + Send>;

#[derive(Default)]
struct Probe {
    manifests: Mutex<Vec<Vec<u8>>>,
    lose_manifest_ack: AtomicBool,
    lose_envelope_ack: AtomicBool,
    envelopes: Mutex<Vec<(Vec<u8>, Vec<u8>)>>,
    /// What waits in each mailbox.
    queues: Mutex<HashMap<Vec<u8>, Vec<EnvelopeItem>>>,
    last_seq: AtomicU64,
    /// How many envelopes each fetch asked for.
    fetches: Mutex<Vec<u16>>,
    /// How many of the next fetches lose the connection.
    cut_fetches: AtomicUsize,
    /// Runs once, when a page has been read and not yet answered.
    during_fetch: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// How many envelopes each acknowledgement named.
    acks: Mutex<Vec<usize>>,
    /// How many fetches came before each envelope sent.
    fetches_before_put: Mutex<Vec<usize>>,
    /// The credential that it gives for any device.
    credential: Mutex<Vec<u8>>,
    /// What it refuses.
    refusal: Mutex<Option<Refusal>>,
}

impl Probe {
    fn refusal_of(&self, request: &Payload) -> Option<u16> {
        self.refusal.lock().unwrap().as_mut()?(request)
    }

    /// The last list published by an identity, empty if there is none.
    fn manifest_of(&self, identity: &[u8]) -> Vec<u8> {
        let manifests = self.manifests.lock().unwrap();
        let last = manifests
            .iter()
            .rfind(|signed| manifest_identity_unverified(signed).as_deref() == Some(identity));
        last.cloned().unwrap_or_default()
    }

    fn enqueue(&self, mailbox: &[u8], delivery_id: Vec<u8>, sealed: envelope::Sealed) {
        let mut queues = self.queues.lock().unwrap();
        let queue = queues.entry(mailbox.to_vec()).or_default();
        if queue.iter().all(|item| item.delivery_id != delivery_id) {
            queue.push(EnvelopeItem {
                seq: self.last_seq.fetch_add(1, Ordering::SeqCst) + 1,
                delivery_id,
                hpke_enc: sealed.enc,
                ciphertext: sealed.ciphertext,
            });
        }
    }

    fn page(&self, mailbox: &[u8], cursor: u64, limit: u16) -> Vec<EnvelopeItem> {
        let queues = self.queues.lock().unwrap();
        let queue = queues.get(mailbox).into_iter().flatten();
        let after = queue.filter(|item| item.seq > cursor);
        after.take(limit.into()).cloned().collect()
    }

    fn acknowledge(&self, mailbox: &[u8], delivery_ids: &[serde_bytes::ByteBuf]) {
        self.acks.lock().unwrap().push(delivery_ids.len());
        if let Some(queue) = self.queues.lock().unwrap().get_mut(mailbox) {
            queue.retain(|item| delivery_ids.iter().all(|id| **id != item.delivery_id));
        }
    }
}

struct Relay {
    noise: StaticKeypair,
    signing: ed25519_dalek::SigningKey,
    url: String,
    probe: Arc<Probe>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Relay {
    fn new() -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/v1/channel", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let noise = StaticKeypair::generate().unwrap();
        let signing = ed25519_dalek::SigningKey::from_bytes(&[8; 32]);
        let endpoints = arveil_core::channel::endpoints::RealmEndpointList {
            version: 1,
            realm_id: vec![7; 32],
            sequence: 1,
            realm_noise_public_key: noise.public.clone(),
            endpoints: vec![arveil_core::channel::endpoints::Endpoint {
                kind: "test".into(),
                url: url.clone(),
                priority: 0,
            }],
        };
        let signed = arveil_core::signed::sign_value(
            arveil_core::channel::endpoints::CONTEXT,
            &endpoints,
            &signing,
        )
        .unwrap();
        let probe = Arc::new(Probe::default());
        let state = probe.clone();
        let key = noise.clone();
        let (stop, mut stopped) = tokio::sync::oneshot::channel();
        let thread = std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                let mut tasks = Vec::new();
                loop {
                    tokio::select! {
                        _ = &mut stopped => break,
                        incoming = listener.accept() => {
                            let (socket, _) = incoming.unwrap();
                            tasks.push(tokio::spawn(serve(socket, key.clone(), signed.clone(), state.clone())));
                        }
                    }
                }
                for task in tasks { task.abort(); let _ = task.await; }
            });
        });
        Self {
            noise,
            signing,
            url,
            probe,
            stop: Some(stop),
            thread: Some(thread),
        }
    }
    /// From now on, refuse what this says.
    fn refuses(&self, refusal: impl FnMut(&Payload) -> Option<u16> + Send + 'static) {
        *self.probe.refusal.lock().unwrap() = Some(Box::new(refusal));
    }
    fn refuses_nothing(&self) {
        *self.probe.refusal.lock().unwrap() = None;
    }
    fn bootstrap(&self) -> String {
        format!(
            "arveil-bootstrap:v0:{}:{}:{}:{}",
            hex::encode([7; 32]),
            hex::encode(self.signing.verifying_key().as_bytes()),
            hex::encode(&self.noise.public),
            self.url
        )
    }
}
impl Drop for Relay {
    fn drop(&mut self) {
        let _ = self.stop.take().unwrap().send(());
        self.thread.take().unwrap().join().unwrap();
    }
}

async fn serve(
    socket: tokio::net::TcpStream,
    key: StaticKeypair,
    endpoints: Vec<u8>,
    probe: Arc<Probe>,
) {
    let mut ws = tokio_tungstenite::accept_async(socket).await.unwrap();
    let Ok(Message::Binary(first)) = ws.next().await.unwrap() else {
        return;
    };
    let mut responder = Responder::new(&key, &arveil_core::channel::prologue(&[7; 32])).unwrap();
    responder.read_message_1(&first).unwrap();
    let (second, transport) = responder.write_message_2().unwrap();
    ws.send(Message::Binary(second.into())).await.unwrap();
    let mut channel = Channel::new(transport);
    while let Some(Ok(Message::Binary(bytes))) = ws.next().await {
        let Some(frame) = channel.open(&bytes).unwrap() else {
            continue;
        };
        let code = probe.refusal_of(&frame.payload);
        let reply = match frame.payload {
            _ if code.is_some() => Payload::Error {
                code: code.unwrap(),
                message: "not now".into(),
            },
            Payload::EndpointListGet => Payload::EndpointList {
                signed: endpoints.clone(),
            },
            Payload::ManifestPut { manifest } => {
                probe.manifests.lock().unwrap().push(manifest);
                if probe.lose_manifest_ack.swap(false, Ordering::SeqCst) {
                    return;
                }
                Payload::Ack
            }
            Payload::EnvelopePut {
                mailbox_id,
                delivery_id,
                hpke_enc,
                ciphertext,
                ..
            } => {
                probe
                    .envelopes
                    .lock()
                    .unwrap()
                    .push((delivery_id.clone(), ciphertext.clone()));
                let fetches = probe.fetches.lock().unwrap().len();
                probe.fetches_before_put.lock().unwrap().push(fetches);
                let sealed = envelope::Sealed {
                    enc: hpke_enc,
                    ciphertext,
                };
                probe.enqueue(&mailbox_id, delivery_id, sealed);
                if probe.lose_envelope_ack.swap(false, Ordering::SeqCst) {
                    return;
                }
                Payload::EnvelopeAccepted {
                    effective_expiry: onboarding::now() + 600,
                }
            }
            Payload::ManifestGet { identity_id } => Payload::ManifestLatest {
                manifest: probe.manifest_of(&identity_id),
            },
            Payload::CredentialGet { .. } => Payload::CredentialFound {
                credential: probe.credential.lock().unwrap().clone(),
            },
            Payload::KeyPackagesStatus => Payload::KeyPackagesAvailable { count: 100 },
            Payload::EnvelopeFetch {
                mailbox_id,
                cursor,
                limit,
                ..
            } => {
                probe.fetches.lock().unwrap().push(limit);
                let cuts = probe.cut_fetches.load(Ordering::SeqCst);
                if cuts > 0 {
                    probe.cut_fetches.store(cuts - 1, Ordering::SeqCst);
                    return;
                }
                let items = probe.page(&mailbox_id, cursor, limit);
                let during = probe.during_fetch.lock().unwrap().take();
                if let Some(during) = during {
                    during();
                }
                Payload::Envelopes {
                    next_cursor: items.last().map_or(cursor, |item| item.seq),
                    items,
                }
            }
            Payload::EnvelopeAck {
                mailbox_id,
                delivery_ids,
                ..
            } => {
                probe.acknowledge(&mailbox_id, &delivery_ids);
                Payload::Ack
            }
            other => panic!("unexpected test payload: {other:?}"),
        };
        // Like a relay that does not limit its pages by size, it closes the
        // connection when a reply does not fit in a frame.
        let Ok(sealed) = channel.seal(&Frame {
            id: frame.id,
            payload: reply,
        }) else {
            return;
        };
        for bytes in sealed {
            if ws.send(Message::Binary(bytes.into())).await.is_err() {
                return;
            }
        }
    }
}

/// Encrypt an event of a conversation as one of its devices.
fn writes(who: &Client, group: &[u8], kind: &str, body: &[u8]) -> Vec<u8> {
    let device = who.device().unwrap().unwrap();
    let engine = who.mls_engine(device.mls_identity());
    let mut group = engine.load_group(group).unwrap();
    let event = encode_event(kind, body).unwrap();
    let message = group
        .encrypt_application_message(&event, Default::default())
        .unwrap();
    group.write_to_storage().unwrap();
    message.to_bytes().unwrap()
}

struct Fixture {
    config: ProfileConfig,
    app: Application,
    target: Vec<u8>,
    group: Vec<u8>,
    linked: Client,
    /// Somebody else, with one device in the same conversation.
    contact: Client,
}

impl Fixture {
    fn new(relay: &Relay) -> Self {
        let path = std::env::temp_dir().join(format!(
            "arveil-devices-{}",
            hex::encode(random_delivery_id().unwrap())
        ));
        let config = ProfileConfig::encrypted(&path, "23".repeat(32))
            .unwrap()
            .with_manual_attachments();
        let client = open_client(&config).unwrap();
        let root = client.identity_new().unwrap();
        let (me, _) = client.device_new(onboarding::now()).unwrap();
        client
            .realm_save(
                &[7; 32],
                &relay.signing.verifying_key(),
                &relay.noise.public,
                &relay.url,
            )
            .unwrap();
        client.realm_mark_enrolled(&[7; 32]).unwrap();
        client
            .mailbox_save(&OwnMailbox {
                mailbox_id: vec![3; 16],
                read_capability: vec![4; 32],
                write_capability: vec![5; 32],
            })
            .unwrap();
        let linked = Client::open(SharedConn::open_in_memory().unwrap()).unwrap();
        let target = linked.device_pending_new().unwrap();
        let (credential, manifest) = client
            .device_authorize(&target.keys.public(), onboarding::now())
            .unwrap();
        linked
            .device_link_complete(
                &credential,
                &manifest,
                root.public().as_bytes(),
                onboarding::now(),
            )
            .unwrap();
        let other = Client::open(SharedConn::open_in_memory().unwrap()).unwrap();
        let other_root = other.identity_new().unwrap();
        let (other_device, _) = other.device_new(onboarding::now()).unwrap();
        let engine = client.mls_engine(me.mls_identity());
        let target_engine = linked.mls_engine(linked.device().unwrap().unwrap().mls_identity());
        let other_engine = other.mls_engine(other_device.mls_identity());
        let mut group = engine.create_group().unwrap();
        let invitation = group
            .commit_builder()
            .add_member(target_engine.key_package().unwrap())
            .unwrap()
            .add_member(other_engine.key_package().unwrap())
            .unwrap()
            .build()
            .unwrap()
            .welcome_messages
            .remove(0);
        group.apply_pending_commit().unwrap();
        group.write_to_storage().unwrap();
        let mut joined = other_engine.join(&invitation).unwrap();
        joined.write_to_storage().unwrap();
        let target_id = target.keys.device_id.to_vec();
        client
            .conversation_save(&Conversation {
                group_id: group.group_id().to_vec(),
                creator: true,
                peers: vec![
                    Peer {
                        identity: root.identity_id(),
                        device_id: target_id.clone(),
                        credential_hash: arveil_core::identity::credential_hash(&credential),
                        root_public: root.public().as_bytes().to_vec(),
                        mailbox: Some(vec![9; 16]),
                        write_cap: Some(vec![10; 32]),
                        hpke: Some(target.keys.envelope_hpke.public),
                        revoked: false,
                    },
                    Peer {
                        identity: other_root.identity_id(),
                        device_id: other_device.keys.device_id.to_vec(),
                        credential_hash: other_device.credential_hash,
                        root_public: other_root.public().as_bytes().to_vec(),
                        mailbox: Some(vec![11; 16]),
                        write_cap: Some(vec![12; 32]),
                        hpke: Some(other_device.keys.envelope_hpke.public),
                        revoked: false,
                    },
                ],
            })
            .unwrap();
        Self {
            app: Application::open(config.clone()).unwrap(),
            config,
            target: target_id,
            group: group.group_id().to_vec(),
            linked,
            contact: other,
        }
    }
    /// The contact sends an event of the conversation, which waits at the
    /// relay for the next sync.
    fn contact_sends(&self, relay: &Relay, kind: &str, body: &[u8]) {
        self.contact_sends_as(relay, random_delivery_id().unwrap(), kind, body);
    }
    /// The same, with a delivery id that the contact chooses.
    fn contact_sends_as(&self, relay: &Relay, delivery_id: Vec<u8>, kind: &str, body: &[u8]) {
        let message = writes(&self.contact, &self.group, kind, body);
        self.deliver_as(relay, delivery_id, &message);
    }
    /// Leave an MLS message, or what passes for one, in the mailbox of this
    /// profile.
    fn deliver_as(&self, relay: &Relay, delivery_id: Vec<u8>, message: &[u8]) {
        let me = open_client(&self.config).unwrap();
        let mailbox = me.mailbox_own().unwrap().unwrap().mailbox_id;
        let sealed = envelope::seal(
            &me.device().unwrap().unwrap().keys.envelope_hpke.public,
            &EnvelopeContext::new(&[7; 32], &mailbox, &delivery_id),
            KIND_MLS,
            message,
        )
        .unwrap();
        relay.probe.enqueue(&mailbox, delivery_id, sealed);
    }
    /// What this profile keeps of the events of one kind, in order.
    fn events(&self, kind: &str) -> Vec<Vec<u8>> {
        let (s, _) = session(&self.config).unwrap();
        let rows = s.delivery.events_of_kind(kind).unwrap();
        rows.into_iter().map(|row| row.2).collect()
    }
    fn progress(&self) -> RevocationProgress {
        self.app
            .devices()
            .unwrap()
            .devices
            .into_iter()
            .find(|d| d.device_id == self.target)
            .unwrap()
            .revocation
            .unwrap()
    }
    fn reopen(&mut self) {
        self.app.close();
        self.app = Application::open(self.config.clone()).unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.app.close();
        std::fs::remove_dir_all(&self.config.dir).unwrap();
    }
}

#[test]
fn revocation_resumes_lost_acks_and_reopen_without_new_manifests_or_mls_changes() {
    let relay = Relay::new();
    let mut f = Fixture::new(&relay);
    relay.probe.lose_manifest_ack.store(true, Ordering::SeqCst);
    let target = hex::encode(&f.target);
    assert!(f.app.revoke_device(&relay.bootstrap(), &target).is_err());
    let before = f.app.devices().unwrap();
    assert_eq!(before.manifest_sequence, 3);
    // No conversation changes until this device knows that the relay has it.
    assert_eq!(f.progress().groups_waiting, 1);
    assert!(!f.progress().relay_published);
    assert_eq!(f.progress().notifications_pending, 0);
    f.reopen();
    relay.probe.lose_envelope_ack.store(true, Ordering::SeqCst);
    assert!(f.app.revoke_device(&relay.bootstrap(), &target).is_err());
    assert_eq!(f.progress().groups_waiting, 0);
    assert!(f.progress().relay_published);
    assert_eq!(f.progress().notifications_pending, 2);
    let (s, engine) = session(&f.config).unwrap();
    let epoch = engine.load_group(&f.group).unwrap().current_epoch();
    let sealed = s.delivery.pending().unwrap();
    assert!(
        sealed.iter().all(|r| r.mailbox_id == vec![11; 16]),
        "revoked recipient got notifications"
    );
    drop(engine);
    drop(s);
    f.reopen();
    // Normal sync resumes an earlier confirmed revocation.
    f.app.sync(&relay.bootstrap()).unwrap();
    assert_eq!(f.progress().notifications_pending, 0);
    let (s, engine) = session(&f.config).unwrap();
    assert_eq!(engine.load_group(&f.group).unwrap().current_epoch(), epoch);
    assert_eq!(
        f.app.devices().unwrap().manifest_sequence,
        before.manifest_sequence
    );
    assert!(s.delivery.pending().unwrap().is_empty());
    let manifests = relay.probe.manifests.lock().unwrap();
    assert_eq!(manifests.len(), 2);
    assert_eq!(manifests[0], manifests[1]);
    let envelopes = relay.probe.envelopes.lock().unwrap();
    // The list, the routes and the change, the first one twice.
    assert_eq!(envelopes.len(), 4);
    assert_eq!(
        envelopes[0], envelopes[1],
        "lost ACK retry changed the sealed bytes/id"
    );
    let ids: HashSet<_> = envelopes.iter().map(|(id, _)| id).collect();
    assert_eq!(ids.len(), 3);
}

#[test]
fn invalid_revocations_and_failed_local_transaction_leave_no_partial_state() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let client = open_client(&f.config).unwrap();
    let before = client.latest_manifest().unwrap();
    let own = client.device().unwrap().unwrap().keys.device_id;
    for id in [hex::encode(own), "unknown".into(), hex::encode([99; 16])] {
        assert!(f.app.revoke_device(&relay.bootstrap(), &id).is_err());
    }
    assert!(
        f.linked.device_revoke(&own).is_err(),
        "linked device must not have root authority"
    );
    assert_eq!(client.latest_manifest().unwrap(), before);
    assert!(client.revocations().unwrap().is_empty());
    let conn =
        SharedConn::open_file_keyed(&f.config.dir.join("client.db"), f.config.key()).unwrap();
    conn.lock().execute_batch("CREATE TRIGGER fail_revoke BEFORE INSERT ON device_revocations BEGIN SELECT RAISE(ABORT, 'injected'); END;").unwrap();
    assert!(
        f.app
            .revoke_device(&relay.bootstrap(), &hex::encode(&f.target))
            .is_err()
    );
    assert_eq!(client.latest_manifest().unwrap(), before);
    assert!(!client.leaf_revoked(&f.group, &f.target).unwrap());
    assert!(client.revocations().unwrap().is_empty());
    assert!(relay.probe.manifests.lock().unwrap().is_empty());
}

#[test]
fn group_failure_rolls_back_mls_and_outbox_then_retry_uses_the_latest_manifest() {
    let relay = Relay::new();
    let mut f = Fixture::new(&relay);
    let epoch = {
        let (_, engine) = session(&f.config).unwrap();
        engine.load_group(&f.group).unwrap().current_epoch()
    };
    relay.refuses(|request| matches!(request, Payload::ManifestPut { .. }).then_some(500));
    let target = hex::encode(&f.target);
    assert!(f.app.revoke_device(&relay.bootstrap(), &target).is_err());
    assert!(!f.progress().relay_published);
    relay.refuses_nothing();
    // A later authorized link advances the manifest while revocation is pending.
    let another = Client::open(SharedConn::open_in_memory().unwrap()).unwrap();
    let public = another.device_pending_new().unwrap().keys.public();
    let client = open_client(&f.config).unwrap();
    client.device_authorize(&public, onboarding::now()).unwrap();
    let latest = client.latest_manifest().unwrap().unwrap();
    f.reopen();

    let conn =
        SharedConn::open_file_keyed(&f.config.dir.join("client.db"), f.config.key()).unwrap();
    conn.lock().execute_batch("CREATE TRIGGER fail_group BEFORE INSERT ON revocation_groups BEGIN SELECT RAISE(ABORT, 'injected'); END;").unwrap();
    f.app.sync(&relay.bootstrap()).unwrap();
    // What a conversation cannot do does not keep it from the relay.
    assert!(f.progress().relay_published);
    assert_eq!(f.progress().groups_waiting, 1);
    assert_eq!(f.progress().notifications_pending, 0);
    {
        let (s, engine) = session(&f.config).unwrap();
        assert_eq!(engine.load_group(&f.group).unwrap().current_epoch(), epoch);
        assert!(s.delivery.pending().unwrap().is_empty());
    }
    conn.lock()
        .execute_batch("DROP TRIGGER fail_group")
        .unwrap();
    f.reopen();
    f.app.sync(&relay.bootstrap()).unwrap();
    assert_eq!(f.progress().groups_waiting, 0);
    assert_eq!(f.app.devices().unwrap().manifest_sequence, 4);
    assert_eq!(*relay.probe.manifests.lock().unwrap(), vec![latest]);
}

#[test]
fn a_stale_link_request_cannot_reauthorize_a_known_revoked_device() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    f.app
        .revoke_device(&relay.bootstrap(), &hex::encode(&f.target))
        .unwrap();
    let client = open_client(&f.config).unwrap();
    let before = client.latest_manifest().unwrap();
    let public = f.linked.device().unwrap().unwrap().keys.public();
    assert!(matches!(
        client.device_authorize(&public, onboarding::now() + 1),
        Err(arveil_core::client::ClientError::RevokedDevice)
    ));
    assert_eq!(client.latest_manifest().unwrap(), before);
    assert!(client.leaf_revoked(&f.group, &f.target).unwrap());
    assert!(f.progress().relay_published);
    assert_eq!(relay.probe.manifests.lock().unwrap().len(), 1);
}

#[test]
fn who_coordinates_a_conversation_does_not_depend_on_another_one() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let (s, engine) = session(&f.config).unwrap();
    let group = engine.load_group(&f.group).unwrap();
    let mark_me_in = |group_id: &[u8]| {
        s.client
            .conversation_save(&Conversation {
                group_id: group_id.to_vec(),
                creator: true,
                peers: vec![Peer {
                    identity: vec![20; 32],
                    device_id: s.device.keys.device_id.to_vec(),
                    credential_hash: vec![21; 32],
                    root_public: vec![22; 32],
                    mailbox: None,
                    write_cap: None,
                    hpke: None,
                    revoked: true,
                }],
            })
            .unwrap();
    };
    mark_me_in(&[30; 32]);
    assert_eq!(committer_leaf(&s, &group), Some(0));
    assert!(i_am_committer(&s, &group));
    // In this one, the next device takes over.
    mark_me_in(&f.group);
    assert_eq!(committer_leaf(&s, &group), Some(1));
}

/// Sync once with an older list and a text in the mailbox, in that order.
fn sync_after_an_older_list(f: &Fixture, relay: &Relay, older: &[u8]) {
    f.contact_sends(relay, "manifest", older);
    f.contact_sends(relay, "text", b"still here");
    let result = f.app.sync(&relay.bootstrap()).unwrap();
    assert_eq!(f.events("received"), [b"still here"]);
    assert!(result.changes.contains(&StateChange::MlsMessageProcessed {
        group_id: f.group.clone(),
        description: "manifest 3 already superseded".into(),
    }));
    assert!(
        relay.probe.page(&[3; 16], 0, 50).is_empty(),
        "an envelope already read waits at the relay"
    );
}

#[test]
fn an_older_list_of_a_contact_changes_nothing_and_stops_nothing() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let identity = f.contact.identity_id().unwrap().unwrap();
    let new_device = || Client::open(SharedConn::open_in_memory().unwrap()).unwrap();
    let authorize = |device: &Client| {
        let keys = device.device_pending_new().unwrap().keys;
        let (credential, list) = f
            .contact
            .device_authorize(&keys.public(), onboarding::now())
            .unwrap();
        (keys.device_id.to_vec(), credential, list)
    };
    let (laptop, tablet) = (new_device(), new_device());
    let (laptop_id, credential, second) = authorize(&laptop);
    let mut conversation = me.conversations().unwrap().remove(0);
    let row = conversation.peers.iter().find(|p| p.identity == identity);
    let row = Peer {
        device_id: laptop_id.clone(),
        credential_hash: arveil_core::identity::credential_hash(&credential),
        ..row.unwrap().clone()
    };
    conversation.peers.push(row);
    me.conversation_save(&conversation).unwrap();
    me.peer_manifest_accept(&identity, &second).unwrap();

    // The relay already has the fourth list when the third one, where the
    // laptop is still active, arrives in the conversation.
    let (_, _, third) = authorize(&tablet);
    let (fourth, _) = f.contact.device_revoke(&laptop_id).unwrap();
    relay.probe.manifests.lock().unwrap().push(fourth);
    sync_after_an_older_list(&f, &relay, &third);
    assert_eq!(
        me.peer_manifest_state(&identity).unwrap().unwrap().sequence,
        4
    );
    assert!(me.leaf_revoked(&f.group, &laptop_id).unwrap());
    let change = DeviceChange {
        added: 1,
        removed: 1,
    };
    assert_eq!(
        f.events(arveil_core::delivery::DEVICES_CHANGED),
        [change.encode()],
        "only the fourth list is a change"
    );
}

#[test]
fn an_older_list_of_ones_own_devices_changes_nothing_and_stops_nothing() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let tablet = Client::open(SharedConn::open_in_memory().unwrap()).unwrap();
    let keys = tablet.device_pending_new().unwrap().keys;
    let (_, third) = me
        .device_authorize(&keys.public(), onboarding::now())
        .unwrap();
    me.device_revoke(&keys.device_id).unwrap();
    sync_after_an_older_list(&f, &relay, &third);
    let devices = f.app.devices().unwrap();
    assert_eq!(devices.manifest_sequence, 4);
    let revoked = |id: &[u8]| {
        devices
            .devices
            .iter()
            .find(|d| d.device_id == id)
            .map(|d| d.revoked)
    };
    assert_eq!(revoked(&keys.device_id), Some(true));
    assert_eq!(revoked(&f.target), Some(false));
}

#[test]
fn a_list_that_is_wrong_and_not_older_is_refused() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let identity = f.contact.identity_id().unwrap().unwrap();
    let known = f.contact.latest_manifest().unwrap().unwrap();
    me.peer_manifest_accept(&identity, &known).unwrap();
    let state = me.peer_manifest_state(&identity).unwrap().unwrap();
    let issue = |previous: Option<&ManifestState>| {
        let root = f.contact.root().unwrap().unwrap();
        issue_manifest(&root, previous, &[vec![1; 32]], &[]).unwrap()
    };
    let same_number = issue(None);
    let does_not_follow = issue(Some(&ManifestState {
        hash: vec![0; 32],
        ..state.clone()
    }));
    let mut badly_signed = known.clone();
    *badly_signed.last_mut().unwrap() ^= 1;

    for (list, reason) in [
        (same_number, "conflicts"),
        (does_not_follow, "chain broken"),
        (badly_signed, "signature"),
    ] {
        f.contact_sends(&relay, "manifest", &list);
        let result = f.app.sync(&relay.bootstrap()).unwrap();
        let refused = |change: &StateChange| matches!(change, StateChange::DeliveryRejected { reason: why, .. } if why.contains(reason));
        assert!(result.changes.iter().any(refused), "{:?}", result.changes);
        assert_eq!(me.peer_manifest_state(&identity).unwrap().unwrap(), state);
        assert!(relay.probe.queues.lock().unwrap()[&vec![3; 16]].is_empty());
    }
}

#[test]
fn an_older_list_offered_by_the_relay_is_reported() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let me = open_client(&f.config).unwrap();
    let identity = f.contact.identity_id().unwrap().unwrap();
    let first = f.contact.latest_manifest().unwrap().unwrap();
    let laptop = Client::open(SharedConn::open_in_memory().unwrap()).unwrap();
    let keys = laptop.device_pending_new().unwrap().keys.public();
    let (_, second) = f
        .contact
        .device_authorize(&keys, onboarding::now())
        .unwrap();
    me.peer_manifest_accept(&identity, &second).unwrap();
    relay.probe.manifests.lock().unwrap().push(first);
    let result = f.app.sync(&relay.bootstrap()).unwrap();
    let reported = |change: &StateChange| matches!(change, StateChange::ManifestRejected { identity_id, .. } if *identity_id == identity);
    assert!(result.changes.iter().any(reported), "{:?}", result.changes);
    let known = me.peer_manifest_state(&identity).unwrap().unwrap();
    assert_eq!(known.sequence, 2);
}

#[test]
fn what_arrives_is_kept_whatever_the_id_of_its_delivery() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let (s, _) = session(&f.config).unwrap();
    let kept = vec![42; 16];
    s.delivery
        .record_event(&f.group, &kept, "sent", b"mine")
        .unwrap();
    let texts: [&[u8]; 3] = [b"the id of mine", b"a short id", b"a long id"];
    for (id, text) in [kept, vec![1], vec![2; 32]].into_iter().zip(texts) {
        f.contact_sends_as(&relay, id, "text", text);
    }
    let file = FileDescriptor {
        version: attachments::VERSION,
        blob_id: vec![1; 16],
        read_capability: vec![2; 32],
        file_key: vec![3; 16],
        nonce: vec![4; 12],
        ciphertext_hash: vec![5; 32],
        size: 16,
        name: "note.txt".into(),
        mime: "text/plain".into(),
    };
    f.contact_sends_as(&relay, vec![3], "file", &file.encode().unwrap());

    let result = f.app.sync(&relay.bootstrap()).unwrap();
    assert_eq!(f.events("received"), texts);
    // Whoever asked for the sync finds each event by the id it is told.
    let told: Vec<_> = result
        .changes
        .into_iter()
        .filter_map(|change| match change {
            StateChange::MessageReceived { event_id, .. }
            | StateChange::FileAnnounced { event_id, .. } => Some(event_id),
            _ => None,
        })
        .collect();
    let ids = |kind| s.delivery.events_of_kind(kind).unwrap();
    let stored: Vec<_> = ids("received")
        .into_iter()
        .chain(ids("file-pending"))
        .map(|row| row.0)
        .collect();
    assert_eq!(told, stored);
    assert!(stored.iter().all(|id| id.len() == 16), "{stored:?}");
    assert_eq!(f.app.export_archive().unwrap().records, 5);
}

#[test]
fn what_arrives_is_kept_beside_the_events_of_an_earlier_version() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let (s, _) = session(&f.config).unwrap();
    let mailbox = s.client.mailbox_own().unwrap().unwrap().mailbox_id;
    let delivery_id = vec![9; 16];
    // Earlier versions did not derive the id of an event, so one of theirs
    // may have any.
    let taken = arveil_core::delivery::received_event_id(&mailbox, &delivery_id);
    s.delivery
        .record_event(&f.group, &taken, "received", b"earlier")
        .unwrap();
    f.contact_sends_as(&relay, delivery_id, "text", b"now");
    f.contact_sends(&relay, "text", b"later");
    f.app.sync(&relay.bootstrap()).unwrap();
    let texts: [&[u8]; 3] = [b"earlier", b"now", b"later"];
    assert_eq!(f.events("received"), texts);
    let stored = s.delivery.events_of_kind("received").unwrap();
    assert!(stored.iter().all(|row| row.0.len() == 16), "{stored:?}");
}

/// Totals of one sync: read, new and acknowledged envelopes, and whether it
/// stopped with more to read.
fn totals(result: OperationResult) -> (usize, usize, usize, bool) {
    let mut found = result
        .changes
        .into_iter()
        .filter_map(|change| match change {
            StateChange::SyncCompleted {
                fetched,
                new,
                acked,
                more,
            } => Some((fetched, new, acked, more)),
            _ => None,
        });
    let totals = found.next().unwrap();
    assert!(found.next().is_none(), "one sync gave two results");
    totals
}

#[test]
fn one_sync_reads_everything_that_waits() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let texts: Vec<_> = (0..120).map(|n| format!("text {n}").into_bytes()).collect();
    for text in &texts {
        f.contact_sends(&relay, "text", text);
    }
    let result = f.app.sync(&relay.bootstrap()).unwrap();
    assert_eq!(totals(result), (120, 120, 120, false));
    assert!(f.events("received") == texts, "a text is missing");
    assert!(relay.probe.queues.lock().unwrap()[&vec![3; 16]].is_empty());
    // The last read, which finds nothing, comes after the last acknowledgement.
    assert_eq!(*relay.probe.acks.lock().unwrap(), [50, 50, 20]);
    assert_eq!(*relay.probe.fetches.lock().unwrap(), [50; 4]);
}

#[test]
fn what_arrives_during_a_sync_is_read_by_it() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    f.contact_sends(&relay, "text", b"waiting");
    f.contact_sends(&relay, "text", b"after the read");
    let mailbox = vec![3; 16];
    let mut queues = relay.probe.queues.lock().unwrap();
    let late = queues.get_mut(&mailbox).unwrap().pop().unwrap();
    drop(queues);
    let probe = relay.probe.clone();
    *relay.probe.during_fetch.lock().unwrap() = Some(Box::new(move || {
        let mut queues = probe.queues.lock().unwrap();
        queues.get_mut(&mailbox).unwrap().push(late);
    }));
    let result = f.app.sync(&relay.bootstrap()).unwrap();
    let texts: [&[u8]; 2] = [b"waiting", b"after the read"];
    assert_eq!(f.events("received"), texts);
    assert_eq!(totals(result), (2, 2, 2, false));
}

#[test]
fn what_is_written_during_a_sync_does_not_wait_for_its_end() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    for n in 0..120 {
        f.contact_sends(&relay, "text", &[n]);
    }
    let (app, group) = (f.app.clone(), hex::encode(&f.group));
    *relay.probe.during_fetch.lock().unwrap() = Some(Box::new(move || {
        app.queue_message("an answer", &group).unwrap();
    }));
    f.app.sync(&relay.bootstrap()).unwrap();
    assert_eq!(relay.probe.fetches.lock().unwrap().len(), 4);
    // One for each of the other two devices.
    assert_eq!(*relay.probe.fetches_before_put.lock().unwrap(), [1, 1]);
}

#[test]
fn long_messages_arrive_from_a_relay_that_does_not_limit_its_pages_by_size() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    // Each one fills an envelope of the largest size.
    let texts: Vec<_> = (0..16).map(|n| vec![n; 64 * 1024]).collect();
    for text in &texts {
        f.contact_sends(&relay, "text", text);
    }
    let result = f.app.sync(&relay.bootstrap()).unwrap();
    assert!(f.events("received") == texts, "a text is missing");
    assert_eq!(totals(result), (16, 16, 16, false));
    assert_eq!(
        *relay.probe.fetches.lock().unwrap(),
        [50, 3, 3, 3, 3, 3, 3, 3]
    );
}

#[test]
fn a_lost_connection_makes_only_the_next_pages_small() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    for n in 0..60 {
        f.contact_sends(&relay, "text", &[n]);
    }
    relay.probe.cut_fetches.store(1, Ordering::SeqCst);
    let result = f.app.sync(&relay.bootstrap()).unwrap();
    assert_eq!(totals(result), (60, 60, 60, false));
    let mut expected = vec![50];
    expected.extend([3; 17]);
    expected.extend([50, 50]);
    assert_eq!(*relay.probe.fetches.lock().unwrap(), expected);
}

#[test]
fn a_sync_ends_when_connecting_again_does_not_help() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    f.contact_sends(&relay, "text", b"waiting");
    relay.probe.cut_fetches.store(2, Ordering::SeqCst);
    let error = f.app.sync(&relay.bootstrap()).unwrap_err();
    assert!(
        matches!(error, ApplicationError::Transport { .. }),
        "{error:?}"
    );
    assert_eq!(*relay.probe.fetches.lock().unwrap(), [50, 3]);
    f.app.sync(&relay.bootstrap()).unwrap();
    assert_eq!(f.events("received"), [b"waiting"]);
}

#[test]
fn acknowledgements_left_by_earlier_syncs_go_in_groups() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    let (s, _) = session(&f.config).unwrap();
    for n in 0..230 {
        let id = random_delivery_id().unwrap();
        assert!(s.delivery.record_incoming(&[3; 16], &id, n).unwrap());
    }
    f.contact_sends(&relay, "text", b"waiting");
    let result = f.app.sync(&relay.bootstrap()).unwrap();
    assert_eq!(*relay.probe.acks.lock().unwrap(), [100, 100, 30, 1]);
    assert_eq!(totals(result), (1, 1, 231, false));
    assert!(s.delivery.unacked(&[3; 16]).unwrap().is_empty());
}

#[test]
fn a_sync_that_reaches_its_limit_says_that_more_may_wait() {
    let relay = Relay::new();
    let f = Fixture::new(&relay);
    for n in 0..MAX_SYNC_ENVELOPES + 1 {
        f.contact_sends(&relay, "text", &n.to_be_bytes());
    }
    let first = f.app.sync(&relay.bootstrap()).unwrap();
    assert!(first.more());
    assert_eq!(totals(first), (500, 500, 500, true));
    let rest = f.app.sync(&relay.bootstrap()).unwrap();
    assert!(!rest.more());
    assert_eq!(totals(rest), (1, 1, 1, false));
    assert_eq!(f.events("received").len(), 501);
}

#[test]
fn files_wait_for_the_sync_that_finishes_the_mailbox() {
    let relay = Relay::new();
    let mut f = Fixture::new(&relay);
    // This profile downloads files by itself, as the CLI does, and has one
    // that it cannot write.
    f.app.close();
    f.config = ProfileConfig::encrypted(f.config.dir(), "23".repeat(32)).unwrap();
    f.app = Application::open(f.config.clone()).unwrap();
    std::fs::write(f.config.dir().join("downloads"), b"not a folder").unwrap();
    let (s, _) = session(&f.config).unwrap();
    s.delivery
        .record_event(&f.group, &[1; 16], "file-pending", b"a file")
        .unwrap();
    for n in 0..MAX_SYNC_ENVELOPES + 1 {
        f.contact_sends(&relay, "text", &n.to_be_bytes());
    }
    assert!(f.app.sync(&relay.bootstrap()).unwrap().more());
    let error = f.app.sync(&relay.bootstrap()).unwrap_err();
    assert!(
        matches!(error, ApplicationError::FileSystem { .. }),
        "{error:?}"
    );
    assert_eq!(f.events("received").len(), 501);
}
