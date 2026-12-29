//! Phase 0 commands: identity, enrollment, probe, status.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use arveil_app::{Application, ProfileConfig, parse_route};
use arveil_core::channel::StaticKeypair;
use arveil_core::channel::codec::Payload;
use arveil_core::client::{Client, OwnMailbox, StoredDevice};
use arveil_core::envelope::{self, EnvelopeContext};
use arveil_core::storage::SharedConn;

/// Phase 0 CLI payload kind: plain text without MLS. The chat demo (M0.6)
/// replaces it with `envelope::KIND_MLS`.
const KIND_PLAIN_TEXT: u8 = 250;

use crate::carrier::{Bootstrap, CliError, Connection, block_on, err};

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The key that encrypts this device's database at rest, if the operator
/// set one. Arveil never stores it: losing it loses the local history.
pub fn db_key() -> Option<String> {
    std::env::var("ARVEIL_DB_KEY")
        .ok()
        .filter(|k| !k.is_empty())
}

/// The command line is where the environment is still read: it translates
/// its own variables into the explicit configuration the application layer
/// now requires, so the library depends on none of them. A graphical client
/// builds the same value from the platform key store instead.
pub fn profile_config(data_dir: &Path) -> Result<ProfileConfig, CliError> {
    let mut config = match db_key() {
        Some(key) => ProfileConfig::encrypted(data_dir, key)
            .map_err(|error| CliError::Domain(error.to_string()))?,
        None => ProfileConfig::unencrypted(data_dir),
    };
    if let Ok(path) = std::env::var("ARVEIL_TLS_CA") {
        config = config.with_tls_ca(path);
    }
    if let Some(seconds) = env_seconds("ARVEIL_ENVELOPE_TTL_SECS") {
        config = config.with_envelope_ttl(seconds);
    }
    if let Some(seconds) = env_seconds("ARVEIL_BLOB_TTL_SECS") {
        config = config.with_blob_ttl(seconds);
    }
    if let Some(seconds) = env_seconds("ARVEIL_PAIR_TIMEOUT_SECS") {
        config = config.with_pairing_timeout(seconds);
    }
    Ok(config)
}

/// The extra certificate authority the carrier should trust, when the
/// operator points at one for a self-signed proxy.
pub fn tls_ca() -> Option<PathBuf> {
    std::env::var("ARVEIL_TLS_CA").ok().map(PathBuf::from)
}

fn env_seconds(name: &str) -> Option<u64> {
    std::env::var(name).ok()?.parse().ok()
}

/// Open the one session a command is allowed: it owns the profile
/// reservation for as long as it runs.
pub fn open_session(data_dir: &Path) -> Result<Application, CliError> {
    open_with(profile_config(data_dir)?)
}

pub fn open_with(config: ProfileConfig) -> Result<Application, CliError> {
    Application::open(config).map_err(|error| CliError::FileSystem(error.to_string()))
}

pub fn open_client(data_dir: &Path) -> Result<Client, CliError> {
    std::fs::create_dir_all(data_dir).map_err(err("data dir"))?;
    let conn = SharedConn::open_file_keyed(&data_dir.join("client.db"), db_key().as_deref())
        .map_err(err("storage"))?;
    Client::open(conn).map_err(err("client"))
}

/// `arveil identity new --data-dir D`
pub fn identity_new(data_dir: &Path) -> Result<(), CliError> {
    let result = open_session(data_dir)?
        .create_identity()
        .map_err(crate::chat::cli_error)?;
    crate::chat::render(result.operation);
    Ok(())
}

/// `arveil enroll --data-dir D <join-link>` (ADR-012 §2): the link, QR text
/// or bare payload `arveil-relay invite` printed, which carries the realm
/// and the invitation at once.
pub fn enroll_link(data_dir: &Path, link: &str) -> Result<(), CliError> {
    match arveil_app::links::Card::find(link) {
        Ok(arveil_app::links::Card::Join { realm, invitation }) => {
            enroll(data_dir, &realm.bootstrap(), &hex::encode(invitation))
        }
        Ok(other) => Err(CliError(format!(
            "this is a {} code, not an invitation",
            other.kind()
        ))),
        Err(e) => Err(CliError(format!("invitation link: {e}"))),
    }
}

/// `arveil enroll --data-dir D <bootstrap> <invite-token-hex>`
///
/// Creates the device keys and credential under the local root, opens a
/// provisional channel with the device's Noise key, redeems the invite with
/// credential and first manifest, and stores the realm and its endpoint list.
pub fn enroll(data_dir: &Path, bootstrap: &str, invite_hex: &str) -> Result<(), CliError> {
    let result = open_session(data_dir)?
        .enroll(bootstrap, invite_hex)
        .map_err(crate::chat::cli_error)?;
    crate::chat::render(result.operation);
    Ok(())
}

/// `arveil probe [--data-dir D] <bootstrap>`: with a data dir, connect as
/// the enrolled device; otherwise with a throwaway key (provisional session).
pub fn probe(data_dir: Option<&Path>, bootstrap: &str) -> Result<(), CliError> {
    let b = Bootstrap::parse(bootstrap)?;
    let (device, label) = match data_dir {
        Some(dir) => {
            let c = open_client(dir)?;
            let d = c
                .device()
                .map_err(err("device"))?
                .ok_or_else(|| CliError("no enrolled device in this data dir".into()))?;
            (d.keys.transport_noise, "enrolled device")
        }
        None => (
            StaticKeypair::generate().map_err(err("keygen"))?,
            "throwaway key (provisional session)",
        ),
    };
    block_on(async {
        let mut conn = Connection::open(
            &b.url,
            &b.realm_id,
            &b.noise_public,
            &device,
            tls_ca().as_deref(),
        )
        .await?;
        println!(
            "channel: established as {label}; realm noise key {}",
            hex::encode(conn.remote_static()?)
        );
        match conn.request(Payload::EndpointListGet).await? {
            Payload::EndpointList { signed } => {
                let list = arveil_core::channel::endpoints::verify(
                    &signed,
                    &b.signing_key,
                    &b.realm_id,
                    None,
                )
                .map_err(err("endpoint list"))?;
                if list.realm_noise_public_key != b.noise_public {
                    return Err(CliError(
                        "endpoint list advertises a different noise key than the bootstrap".into(),
                    ));
                }
                println!("endpoint list: sequence {}, signature valid", list.sequence);
                for e in &list.endpoints {
                    println!("  {:<8} priority {} {}", e.kind, e.priority, e.url);
                }
            }
            other => return Err(CliError(format!("unexpected reply: {other:?}"))),
        }
        match conn.request(Payload::Ping).await? {
            Payload::Pong => println!("ping: pong"),
            other => return Err(CliError(format!("expected pong, got {other:?}"))),
        }
        // A member session may publish; a provisional one must be refused.
        let manifest_put = conn
            .request(Payload::ManifestPut {
                manifest: vec![0xde, 0xad],
            })
            .await;
        match (data_dir.is_some(), manifest_put) {
            (true, Err(e)) if e.relay_code() == Some(401) => {
                println!("manifest_put: rejected as expected (garbage manifest)")
            }
            (false, Err(e)) if e.relay_code() == Some(401) => {
                println!("manifest_put: refused on provisional session, as expected")
            }
            (_, r) => return Err(CliError(format!("unexpected manifest_put outcome: {r:?}"))),
        }
        // Delivery frames: members need a valid capability; provisional
        // sessions are refused outright.
        let put = conn
            .request(Payload::EnvelopePut {
                mailbox_id: vec![0; 16],
                write_capability: vec![0; 32],
                delivery_id: vec![1; 16],
                requested_expiry: 0,
                hpke_enc: vec![0; 32],
                ciphertext: vec![0; 32],
            })
            .await;
        match (data_dir.is_some(), put) {
            (true, Err(e)) if e.relay_code() == Some(403) => {
                println!("envelope_put: rejected as expected (unknown capability)")
            }
            (false, Err(e)) if e.relay_code() == Some(401) => {
                println!("envelope_put: refused on provisional session, as expected")
            }
            (_, r) => return Err(CliError(format!("unexpected envelope_put outcome: {r:?}"))),
        }
        conn.close().await;
        println!("probe ok");
        Ok(())
    })?
}

/// `arveil status --data-dir D`
pub fn status(data_dir: &Path) -> Result<(), CliError> {
    let c = open_client(data_dir)?;
    match c.identity_id().map_err(err("identity"))? {
        Some(id) => println!(
            "identity: {} ({})",
            hex::encode(id),
            if c.root().map_err(err("identity"))?.is_some() {
                "root key on this device"
            } else {
                "linked device, no root key"
            }
        ),
        None => println!("identity: none"),
    }
    match c.device().map_err(err("device"))? {
        Some(d) => println!(
            "device:   {} (noise {})",
            hex::encode(d.keys.device_id),
            hex::encode(&d.keys.transport_noise.public)
        ),
        None => println!("device:   none"),
    }
    println!(
        "database: {}",
        if db_key().is_some() {
            "encrypted at rest with ARVEIL_DB_KEY (SQLCipher)"
        } else {
            "NOT encrypted at rest; set ARVEIL_DB_KEY to a 64-hex-character key"
        }
    );
    match c.realm().map_err(err("realm"))? {
        Some(r) => {
            println!(
                "realm:    {} enrolled={} url={}",
                hex::encode(&r.realm_id),
                r.enrolled,
                r.bootstrap_url
            );
            if let Some(list) = r.endpoint_list {
                for e in list.endpoints {
                    println!("  {:<8} priority {} {}", e.kind, e.priority, e.url);
                }
            }
        }
        None => println!("realm:    none"),
    }
    Ok(())
}

/// Pull `--name value` out of the arguments, leaving the rest in order.
pub fn flag_arg(args: &[String], flag: &str) -> (Option<String>, Vec<String>) {
    let mut value = None;
    let mut rest = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == flag && i + 1 < args.len() {
            value = Some(args[i + 1].clone());
            i += 2;
        } else {
            rest.push(args[i].clone());
            i += 1;
        }
    }
    (value, rest)
}

pub fn data_dir_arg(args: &[String]) -> (Option<PathBuf>, Vec<String>) {
    let mut dir = None;
    let mut rest = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--data-dir" && i + 1 < args.len() {
            dir = Some(PathBuf::from(&args[i + 1]));
            i += 2;
        } else {
            rest.push(args[i].clone());
            i += 1;
        }
    }
    (dir, rest)
}

/// `arveil-route:v1:<identity_id>:<device_id>:<credential_hash>:<root_public>:<mailbox_id>:<write_capability>:<hpke_public>`:
/// the contact card a peer needs to claim this device's KeyPackage, deliver
/// to it, and later verify manifests of its identity (PROTOCOL §4). Exchanged
/// out of band for the first contact; inside MLS-protected roster events
/// once a group exists.
pub fn route_string(c: &Client, d: &StoredDevice, m: &OwnMailbox) -> Result<String, CliError> {
    let identity_id = c
        .identity_id()
        .map_err(err("identity"))?
        .ok_or_else(|| CliError("no identity".into()))?;
    let root_public = c
        .root_public()
        .map_err(err("identity"))?
        .ok_or_else(|| CliError("no identity".into()))?;
    Ok(format!(
        "arveil-route:v1:{}:{}:{}:{}:{}:{}:{}",
        hex::encode(identity_id),
        hex::encode(d.keys.device_id),
        hex::encode(&d.credential_hash),
        hex::encode(root_public.as_bytes()),
        hex::encode(&m.mailbox_id),
        hex::encode(&m.write_capability),
        hex::encode(&d.keys.envelope_hpke.public)
    ))
}

pub fn enrolled(
    data_dir: &Path,
) -> Result<
    (
        Client,
        arveil_core::client::StoredDevice,
        arveil_core::client::StoredRealm,
    ),
    CliError,
> {
    let c = open_client(data_dir)?;
    let d = c
        .device()
        .map_err(err("device"))?
        .ok_or_else(|| CliError("no enrolled device in this data dir".into()))?;
    let r = c
        .realm()
        .map_err(err("realm"))?
        .filter(|r| r.enrolled)
        .ok_or_else(|| CliError("not enrolled in a realm".into()))?;
    Ok((c, d, r))
}

pub fn random_delivery_id() -> Result<Vec<u8>, CliError> {
    let mut id = [0u8; 16];
    getrandom::fill(&mut id).map_err(err("random"))?;
    Ok(id.to_vec())
}

/// `arveil mailbox create --data-dir D <bootstrap>`
pub fn mailbox_create(data_dir: &Path, bootstrap: &str) -> Result<(), CliError> {
    let b = Bootstrap::parse(bootstrap)?;
    let (c, d, _) = enrolled(data_dir)?;
    if let Some(m) = c.mailbox_own().map_err(err("mailbox"))? {
        println!("route: {}", route_string(&c, &d, &m)?);
        return Ok(());
    }
    block_on(async {
        let mut conn = Connection::open(
            &b.url,
            &b.realm_id,
            &b.noise_public,
            &d.keys.transport_noise,
            tls_ca().as_deref(),
        )
        .await?;
        // The legacy path asks with the same persisted request as the
        // application layer, so the two cannot create two mailboxes.
        let request = c.mailbox_request().map_err(err("mailbox request"))?;
        match conn
            .request(Payload::MailboxCreate {
                request_key: request.request_key,
                read_capability: request.read_capability,
                write_capability: request.write_capability,
            })
            .await?
        {
            Payload::MailboxCreated {
                mailbox_id,
                read_capability,
                write_capability,
            } => {
                let m = OwnMailbox {
                    mailbox_id,
                    read_capability,
                    write_capability,
                };
                c.mailbox_save(&m).map_err(err("mailbox"))?;
                println!("mailbox: {} created", hex::encode(&m.mailbox_id));
                println!("route: {}", route_string(&c, &d, &m)?);
            }
            other => return Err(CliError(format!("unexpected reply: {other:?}"))),
        }
        conn.close().await;
        Ok(())
    })?
}

/// `arveil send --data-dir D <bootstrap> <route> <text>`: seal, enqueue in
/// the send unit of work, then publish everything pending.
pub fn send(data_dir: &Path, bootstrap: &str, route: &str, text: &str) -> Result<(), CliError> {
    let b = Bootstrap::parse(bootstrap)?;
    let r = parse_route(route)?;
    let (c, d, realm) = enrolled(data_dir)?;
    let delivery = c.delivery().map_err(err("delivery"))?;

    let delivery_id = random_delivery_id()?;
    let ctx = EnvelopeContext::new(&realm.realm_id, &r.mailbox_id, &delivery_id);
    let sealed = envelope::seal(&r.hpke_public, &ctx, KIND_PLAIN_TEXT, text.as_bytes())
        .map_err(err("seal"))?;
    c.unit_of_work(|| {
        delivery.record_event(&r.mailbox_id, &delivery_id, "sent", text.as_bytes())?;
        delivery.enqueue(
            &r.mailbox_id,
            &delivery_id,
            Some(&delivery_id),
            &sealed.enc,
            &sealed.ciphertext,
        )
    })
    .map_err(err("send unit"))?;
    println!("queued: delivery {}", hex::encode(&delivery_id));

    let pending = delivery.pending().map_err(err("outbox"))?;
    block_on(async {
        let mut conn = Connection::open(
            &b.url,
            &b.realm_id,
            &b.noise_public,
            &d.keys.transport_noise,
            tls_ca().as_deref(),
        )
        .await?;
        for row in pending {
            delivery.mark_attempt(row.id).map_err(err("outbox"))?;
            match conn
                .request(Payload::EnvelopePut {
                    mailbox_id: row.mailbox_id.clone(),
                    write_capability: r.write_capability.clone(),
                    delivery_id: row.delivery_id.clone(),
                    requested_expiry: 0,
                    hpke_enc: row.hpke_enc.clone(),
                    ciphertext: row.ciphertext.clone(),
                })
                .await?
            {
                Payload::EnvelopeAccepted { effective_expiry } => {
                    delivery
                        .mark_accepted(row.id, Some(effective_expiry as i64))
                        .map_err(err("outbox"))?;
                    println!(
                        "accepted: delivery {} (expires {effective_expiry})",
                        hex::encode(&row.delivery_id)
                    );
                }
                other => return Err(CliError(format!("unexpected reply: {other:?}"))),
            }
        }
        conn.close().await;
        Ok(())
    })?
}

/// `arveil fetch --data-dir D <bootstrap>`: page the own mailbox, run the
/// receive unit per envelope, then ACK what is durably stored.
pub fn fetch(data_dir: &Path, bootstrap: &str) -> Result<(), CliError> {
    let b = Bootstrap::parse(bootstrap)?;
    let (c, d, realm) = enrolled(data_dir)?;
    let m = c
        .mailbox_own()
        .map_err(err("mailbox"))?
        .ok_or_else(|| CliError("no mailbox; run `mailbox create` first".into()))?;
    let delivery = c.delivery().map_err(err("delivery"))?;

    block_on(async {
        let mut conn = Connection::open(
            &b.url,
            &b.realm_id,
            &b.noise_public,
            &d.keys.transport_noise,
            tls_ca().as_deref(),
        )
        .await?;
        let cursor = delivery.cursor(&m.mailbox_id).map_err(err("cursor"))? as u64;
        let (items, next) = match conn
            .request(Payload::EnvelopeFetch {
                mailbox_id: m.mailbox_id.clone(),
                read_capability: m.read_capability.clone(),
                cursor,
                limit: 50,
            })
            .await?
        {
            Payload::Envelopes { items, next_cursor } => (items, next_cursor),
            other => return Err(CliError(format!("unexpected reply: {other:?}"))),
        };
        let mut received = 0;
        for item in &items {
            let ctx = EnvelopeContext::new(&realm.realm_id, &m.mailbox_id, &item.delivery_id);
            let outcome: Result<Option<Vec<u8>>, rusqlite::Error> = c.unit_of_work(|| {
                if !delivery.record_incoming(&m.mailbox_id, &item.delivery_id, item.seq as i64)? {
                    return Ok(None);
                }
                let inner = envelope::open(
                    &d.keys.envelope_hpke.private,
                    &ctx,
                    &envelope::Sealed {
                        enc: item.hpke_enc.clone(),
                        ciphertext: item.ciphertext.clone(),
                    },
                )
                .map_err(|_| rusqlite::Error::InvalidQuery)?;
                delivery.record_event(
                    &m.mailbox_id,
                    &delivery.event_id_for(&m.mailbox_id, &item.delivery_id)?,
                    "received",
                    &inner.payload,
                )?;
                Ok(Some(inner.payload))
            });
            match outcome {
                Ok(Some(text)) => {
                    received += 1;
                    println!("message: {}", String::from_utf8_lossy(&text));
                }
                Ok(None) => println!(
                    "duplicate: delivery {} ignored",
                    hex::encode(&item.delivery_id)
                ),
                Err(_) => println!(
                    "undecryptable: delivery {} left unacked",
                    hex::encode(&item.delivery_id)
                ),
            }
        }
        let unacked = delivery.unacked(&m.mailbox_id).map_err(err("inbox"))?;
        if !unacked.is_empty() {
            match conn
                .request(Payload::EnvelopeAck {
                    mailbox_id: m.mailbox_id.clone(),
                    read_capability: m.read_capability.clone(),
                    delivery_ids: unacked
                        .iter()
                        .cloned()
                        .map(serde_bytes::ByteBuf::from)
                        .collect(),
                })
                .await?
            {
                Payload::Ack => delivery
                    .mark_acked(&m.mailbox_id, &unacked)
                    .map_err(err("inbox"))?,
                other => return Err(CliError(format!("unexpected reply: {other:?}"))),
            }
        }
        delivery
            .set_cursor(&m.mailbox_id, next as i64)
            .map_err(err("cursor"))?;
        println!(
            "fetched: {} envelope(s), {received} new, {} acked",
            items.len(),
            unacked.len()
        );
        conn.close().await;
        Ok(())
    })?
}

/// `arveil contact list --data-dir D`
///
/// Every identity this device has met in a conversation, with the number to
/// read aloud and whether it has been verified.
pub fn contact_list(data_dir: &Path) -> Result<(), CliError> {
    let c = open_client(data_dir)?;
    let contacts = c.contacts().map_err(err("contacts"))?;
    if contacts.is_empty() {
        println!("contacts: none yet; they appear once you share a conversation");
        return Ok(());
    }
    for contact in contacts {
        let number = c
            .safety_number_with(&contact.identity_id)
            .map_err(err("safety number"))?;
        println!(
            "contact {} [{}]{}",
            hex::encode(&contact.identity_id),
            if contact.verified {
                "verified"
            } else {
                "not verified"
            },
            match &contact.name {
                Some(n) => format!(" {n}"),
                None => String::new(),
            }
        );
        println!("  safety number: {number}");
        if contact.verified_how == Some(arveil_core::client::VerifiedHow::InPerson) {
            println!("  verified: in person");
        }
    }
    Ok(())
}

/// `arveil contact verify --data-dir D <identity-id> <safety-number>`
pub fn contact_verify(data_dir: &Path, identity_hex: &str, number: &str) -> Result<(), CliError> {
    let c = open_client(data_dir)?;
    let identity = hex::decode(identity_hex).map_err(err("identity id"))?;
    let expected = c
        .safety_number_with(&identity)
        .map_err(err("safety number"))?;
    if c.contact_verify(&identity, number, now() as i64)
        .map_err(err("verify"))?
    {
        println!(
            "verified: {} matches the number this device computes",
            hex::encode(&identity)
        );
        println!("From now on a route naming a different root key for that identity is refused.");
    } else {
        return Err(CliError(format!(
            "the number does not match: this device computes {expected}. \
             Do not verify until both of you read the same one."
        )));
    }
    Ok(())
}

/// `arveil notify set --data-dir D <bootstrap> <url>` and
/// `arveil notify clear --data-dir D <bootstrap>`
///
/// Gives the realm one endpoint to poke when this device's mailbox stops
/// being empty. The request carries nothing else, and only that transition
/// is signalled. What it costs: whoever runs that endpoint learns it was
/// poked, and when.
pub fn notify_set(data_dir: &Path, bootstrap: &str, url: &str) -> Result<(), CliError> {
    let b = Bootstrap::parse(bootstrap)?;
    let (_c, d, _r) = enrolled(data_dir)?;
    block_on(async {
        let mut conn = Connection::open(
            &b.url,
            &b.realm_id,
            &b.noise_public,
            &d.keys.transport_noise,
            tls_ca().as_deref(),
        )
        .await?;
        match conn
            .request(Payload::NotifyHintSet {
                url: url.to_string(),
            })
            .await?
        {
            Payload::Ack if url.is_empty() => println!("notify: hint removed from the realm"),
            Payload::Ack => {
                println!("notify: the realm will poke {url} when this mailbox stops being empty");
                println!(
                    "It sends no sender, no size and no conversation, and only that transition."
                );
            }
            other => return Err(CliError(format!("unexpected reply: {other:?}"))),
        }
        conn.close().await;
        Ok::<_, CliError>(())
    })?
}

/// `arveil watch --data-dir D <bootstrap> [<count>]` and
/// `arveil watch clear --data-dir D <bootstrap>`
///
/// Registers a fresh watch key for this device (ADR-014), then waits on a
/// watch session and prints one line per activity notice, stopping after
/// `count` of them. The session can do nothing but wait: it cannot fetch,
/// acknowledge or send. `ARVEIL_WATCH_KEEPALIVE` sets the ping interval in
/// seconds (default 60).
pub fn watch(data_dir: &Path, bootstrap: &str, count: Option<u64>) -> Result<(), CliError> {
    use std::io::Write;
    let b = Bootstrap::parse(bootstrap)?;
    // The watch session needs the device's transport key once, to register
    // its own key, and nothing from the profile after that: the profile is
    // reserved only while it is read, so it stays usable while this waits.
    let guard = arveil_app::ProfileGuard::acquire(data_dir)
        .map_err(|error| CliError::FileSystem(error.to_string()))?;
    let (c, d, _r) = enrolled(data_dir)?;
    drop(c);
    drop(guard);
    let key = StaticKeypair::generate().map_err(err("watch key"))?;
    let ca = tls_ca();
    block_on(async {
        let mut conn = Connection::open(
            &b.url,
            &b.realm_id,
            &b.noise_public,
            &d.keys.transport_noise,
            ca.as_deref(),
        )
        .await?;
        let reply = conn
            .request(Payload::WatchKeySet {
                key: key.public.clone(),
            })
            .await;
        conn.close().await;
        match reply? {
            Payload::Ack => {}
            other => return Err(CliError(format!("unexpected reply: {other:?}"))),
        }
        let credentials = arveil_app::watch::WatchCredentials {
            realm_id: b.realm_id.clone(),
            realm_noise_public: b.noise_public.clone(),
            endpoints: vec![b.url.clone()],
            watch_private: key.private,
            watch_public: key.public,
            tls_ca: ca.clone(),
        };
        let keepalive =
            std::time::Duration::from_secs(env_seconds("ARVEIL_WATCH_KEEPALIVE").unwrap_or(60));
        println!("watch: waiting for activity");
        let _ = std::io::stdout().flush();
        let mut seen = 0_u64;
        arveil_app::watch::run(&credentials, keepalive, |event| {
            if event == arveil_app::watch::WatchEvent::Listening {
                return true;
            }
            seen += 1;
            println!("watch: activity {seen}");
            let _ = std::io::stdout().flush();
            count.is_none_or(|n| seen < n)
        })
        .await
    })?
}

/// `arveil watch credentials --data-dir D <bootstrap> [<url>]`
///
/// Registers a fresh watch key and prints the credentials an Android
/// service waits with, as hex, with `url` as the only endpoint when given
/// (an emulator reaches the host as 10.0.2.2). For acceptance tests: the
/// output contains a private key, so keep it out of logs and files.
pub fn watch_credentials(
    data_dir: &Path,
    bootstrap: &str,
    url: Option<&str>,
) -> Result<(), CliError> {
    let b = Bootstrap::parse(bootstrap)?;
    let guard = arveil_app::ProfileGuard::acquire(data_dir)
        .map_err(|error| CliError::FileSystem(error.to_string()))?;
    let (c, d, _r) = enrolled(data_dir)?;
    drop(c);
    drop(guard);
    let key = StaticKeypair::generate().map_err(err("watch key"))?;
    block_on(async {
        let mut conn = Connection::open(
            &b.url,
            &b.realm_id,
            &b.noise_public,
            &d.keys.transport_noise,
            tls_ca().as_deref(),
        )
        .await?;
        let reply = conn
            .request(Payload::WatchKeySet {
                key: key.public.clone(),
            })
            .await;
        conn.close().await;
        match reply? {
            Payload::Ack => Ok(()),
            other => Err(CliError(format!("unexpected reply: {other:?}"))),
        }
    })??;
    let credentials = arveil_app::watch::WatchCredentials {
        realm_id: b.realm_id.clone(),
        realm_noise_public: b.noise_public.clone(),
        endpoints: vec![url.unwrap_or(&b.url).to_string()],
        watch_private: key.private,
        watch_public: key.public,
        tls_ca: None,
    };
    println!("credentials: {}", hex::encode(credentials.to_bytes()?));
    Ok(())
}

/// `arveil watch clear`: remove this device's watch key from the realm.
pub fn watch_clear(data_dir: &Path, bootstrap: &str) -> Result<(), CliError> {
    let b = Bootstrap::parse(bootstrap)?;
    let _guard = arveil_app::ProfileGuard::acquire(data_dir)
        .map_err(|error| CliError::FileSystem(error.to_string()))?;
    let (_c, d, _r) = enrolled(data_dir)?;
    block_on(async {
        let mut conn = Connection::open(
            &b.url,
            &b.realm_id,
            &b.noise_public,
            &d.keys.transport_noise,
            tls_ca().as_deref(),
        )
        .await?;
        let reply = conn.request(Payload::WatchKeySet { key: Vec::new() }).await;
        conn.close().await;
        match reply? {
            Payload::Ack => {
                println!("watch: key removed from the realm");
                Ok(())
            }
            other => Err(CliError(format!("unexpected reply: {other:?}"))),
        }
    })?
}

/// `arveil contact name --data-dir D <identity-id> <name>`
///
/// A local label, to stop reading hexadecimal. It never leaves this device
/// and never authenticates anybody: the safety number does that.
pub fn contact_name(data_dir: &Path, identity_hex: &str, name: &str) -> Result<(), CliError> {
    let c = open_client(data_dir)?;
    let identity = hex::decode(identity_hex).map_err(err("identity id"))?;
    c.contact_rename(&identity, name).map_err(err("contact"))?;
    if name.trim().is_empty() {
        println!("contact {}: name removed", hex::encode(&identity));
    } else {
        println!(
            "contact {}: shown as {} on this device only",
            hex::encode(&identity),
            name.trim()
        );
    }
    Ok(())
}
