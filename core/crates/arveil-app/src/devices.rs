//! Own-device inventory and durable revocation. Queries do no network work.
use crate::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInventory {
    pub administrator: bool,
    pub manifest_sequence: u64,
    pub unknown_active: u32,
    pub unknown_revoked: u32,
    pub devices: Vec<ManagedDevice>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManagedDevice {
    pub device_id: Vec<u8>,
    pub current: bool,
    pub revoked: bool,
    pub revocation: Option<RevocationProgress>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevocationProgress {
    pub relay_published: bool,
    pub groups_waiting: u32,
    pub notifications_pending: u32,
    pub notifications_unconfirmed: u32,
    pub without_route: u32,
}

pub(super) fn inventory(config: &ProfileConfig) -> Result<DeviceInventory, CliError> {
    let (s, engine) = session(config)?;
    let own = s.client.own_devices().map_err(storage_error("devices"))?;
    let manifest = s
        .client
        .latest_manifest_body()
        .map_err(storage_error("manifest"))?
        .ok_or_else(|| CliError::Domain("no manifest".into()))?;
    let journals = s
        .client
        .revocations()
        .map_err(storage_error("revocations"))?;
    let mut rosters = vec![];
    for conv in s
        .client
        .conversations()
        .map_err(storage_error("conversations"))?
    {
        // In one that cannot be used, nothing says that they are out.
        rosters.push(match engine.load_group(&conv.group_id) {
            Ok(group) => roster_device_ids(&group),
            Err(_) => conv.peers.into_iter().map(|peer| peer.device_id).collect(),
        });
    }
    let unknown = |hashes: &[serde_bytes::ByteBuf]| {
        hashes
            .iter()
            .filter(|h| !own.iter().any(|d| d.credential_hash == h.as_slice()))
            .count() as u32
    };
    let mut devices = vec![];
    for d in &own {
        let revocation = journals
            .iter()
            .find(|r| r.device_id == d.device_id)
            .map(|r| {
                let (pending, unconfirmed) = s
                    .delivery
                    .notification_counts(&r.notification_id, onboarding::now() as i64)
                    .map_err(storage_error("notifications"))?;
                Ok::<_, CliError>(RevocationProgress {
                    relay_published: r.relay_published,
                    groups_waiting: rosters
                        .iter()
                        .filter(|ids| ids.contains(&d.device_id))
                        .count() as u32,
                    notifications_pending: pending,
                    notifications_unconfirmed: unconfirmed,
                    without_route: s
                        .client
                        .revocation_without_route(&d.device_id)
                        .map_err(storage_error("notifications"))?,
                })
            })
            .transpose()?;
        devices.push(ManagedDevice {
            device_id: d.device_id.clone(),
            current: d.device_id == s.device.keys.device_id,
            revoked: d.revoked,
            revocation,
        });
    }
    Ok(DeviceInventory {
        administrator: s
            .client
            .root()
            .map_err(storage_error("identity"))?
            .is_some(),
        manifest_sequence: manifest.manifest_sequence,
        unknown_active: unknown(&manifest.active_credential_hashes),
        unknown_revoked: unknown(&manifest.revoked_credential_hashes),
        devices,
    })
}

/// What each conversation has to know of the devices of this person that were
/// revoked. Whoever changes a conversation next takes them out, and only if
/// the whole mailbox was read: a change made on top of one that this device had
/// not read would divide the conversation.
///
/// It does no network work. A conversation that this device cannot use stops
/// none of the others; a disk without room stops them all.
pub(super) fn settle<C: MlsConfig>(
    receiver: &MailReceiver<'_, C>,
    read_whole: bool,
) -> Result<(), CliError> {
    let s = receiver.s;
    let revoked: HashSet<Vec<u8>> = s
        .client
        .own_devices()
        .map_err(storage_error("devices"))?
        .into_iter()
        .filter(|device| device.revoked)
        .map(|device| device.device_id)
        .collect();
    let conversations = s.client.conversations();
    for conversation in conversations.map_err(storage_error("conversations"))? {
        let theirs = conversation.peers.iter();
        let theirs = theirs.filter(|peer| peer.revoked && peer.identity == s.identity_id);
        let revoked: HashSet<_> = revoked.iter().chain(theirs.map(|p| &p.device_id)).collect();
        if revoked.is_empty() {
            continue;
        }
        match settle_in(receiver, &conversation, &revoked, read_whole) {
            Err(error) if error.kind() == FailureKind::NoSpace => return Err(error),
            Err(error) => record_change(StateChange::ConversationSkipped {
                group_id: conversation.group_id,
                reason: error.to_string(),
            }),
            Ok(()) => {}
        }
    }
    Ok(())
}

fn settle_in<C: MlsConfig>(
    receiver: &MailReceiver<'_, C>,
    conversation: &Conversation,
    revoked: &HashSet<&Vec<u8>>,
    read_whole: bool,
) -> Result<(), CliError> {
    let s = receiver.s;
    let group_id = &conversation.group_id;
    if requests::declined(s, group_id)? {
        return Ok(());
    }
    let mut group = receiver
        .engine
        .load_group(group_id)
        .map_err(storage_error("mls load"))?;
    let members = roster_device_ids(&group);
    let next = i_am_committer(s, &group);
    let routes_sent = announce(s, &mut group, conversation, &members, next)?;
    if !read_whole || !next || !members.iter().any(|member| revoked.contains(member)) {
        return Ok(());
    }
    if receiver.may_count_yet(conversation)? {
        record_change(StateChange::RemovalWaits {
            group_id: group_id.clone(),
        });
        return Ok(());
    }
    let sure = &receiver.checked;
    take_out_revoked(s, &mut group, conversation, sure, !routes_sent)
}

/// The members of a conversation whose routes this device has. The routes of
/// anybody else say nothing there, and can be any number.
fn members_of(conversation: &Conversation, members: &[Vec<u8>]) -> Vec<Peer> {
    let peers = conversation.peers.iter();
    let peers = peers.filter(|peer| members.contains(&peer.device_id));
    peers.cloned().collect()
}

/// Say in a conversation which devices this one revoked. The journal
/// suppresses duplicate application messages after a retry/restart.
///
/// The routes of the members go before if one of those devices is among them:
/// somebody who joined without them does not know whose that device is, can do
/// nothing with the list, and may be the one that has to take it out. Returns
/// whether they went.
fn announce<C: MlsConfig>(
    s: &Session,
    group: &mut Group<C>,
    conversation: &Conversation,
    members: &[Vec<u8>],
    next: bool,
) -> Result<bool, CliError> {
    let group_id = &conversation.group_id;
    let mut unannounced = Vec::new();
    for revocation in s
        .client
        .revocations()
        .map_err(storage_error("revocations"))?
    {
        let queued = s
            .client
            .revocation_group_queued(&revocation.device_id, group_id);
        if !queued.map_err(storage_error("revocation journal"))? {
            unannounced.push(revocation);
        }
    }
    if unannounced.is_empty() {
        return Ok(false);
    }
    let manifest = s
        .client
        .latest_manifest()
        .map_err(storage_error("manifest"))?
        .ok_or_else(|| CliError::Domain("no manifest".into()))?;
    let peers = members_of(conversation, members);
    let mut devices = unannounced.iter().map(|r| &r.device_id);
    let with_routes = devices.any(|device| members.contains(device));
    // Nothing says how to reach the others who are there.
    let mut unreachable = 0;
    for member in members {
        let known = peers.iter().any(|peer| peer.device_id == *member);
        if !known && *member != s.device.keys.device_id {
            let revoked = s.client.leaf_revoked(group_id, member);
            unreachable += usize::from(!revoked.map_err(storage_error("revocations"))?);
        }
    }
    s.client.unit_of_work(|| {
        if with_routes {
            let routes = roster_message(s, group, &peers)?;
            enqueue_for_all(s, &peers, None, &routes)?;
        }
        for r in &unannounced {
            let event = manifest_message(group, &manifest)?;
            let sent = enqueue_for_all(s, &peers, Some(&r.notification_id), &event)?;
            let there = members.contains(&r.device_id);
            let without_route = sent.no_route + if there { unreachable } else { 0 };
            s.client
                .revocation_group_record(&r.device_id, group_id, without_route)
                .map_err(storage_error("revocation journal"))?;
        }
        group
            .write_to_storage()
            .map_err(storage_error("mls persist"))
    })?;
    for r in unannounced {
        record_change(StateChange::ConversationManifestSent {
            group_id: group_id.clone(),
            removal: match members.contains(&r.device_id) {
                false => RemovalOutcome::NotInGroup,
                true if next => RemovalOutcome::LeftToThisDevice,
                true => RemovalOutcome::LeftToCommitter,
            },
        });
    }
    Ok(with_routes)
}

/// Take every member known to be revoked out of a conversation in one change,
/// which is how the policy lets whoever comes next make it.
///
/// Only those of the identities whose list is `sure` go out: another list may
/// say otherwise. The ones that are left can go later, except those before this
/// device: without them out, it is not the next.
///
/// The routes of the members go before, unless they have just gone: somebody
/// who joined without them would refuse the change.
pub(super) fn take_out_revoked<C: MlsConfig>(
    s: &Session,
    group: &mut Group<C>,
    conversation: &Conversation,
    sure: &HashSet<Vec<u8>>,
    with_routes: bool,
) -> Result<(), CliError> {
    let peers = members_of(conversation, &roster_device_ids(group));
    let mut out = Vec::new();
    let mut unsure = None;
    for member in group.roster().members_iter() {
        let basic = member.signing_identity.credential.as_basic();
        let device_id = basic.map_or_else(Vec::new, |basic| basic.identifier.clone());
        let peer = peers.iter().find(|peer| peer.device_id == device_id);
        let revoked = s.client.leaf_revoked(&conversation.group_id, &device_id);
        if member.index == group.current_member_index()
            || !revoked.map_err(storage_error("revocations"))?
        {
            continue;
        }
        // Without its route here, only a device of this person is known to be.
        let theirs = peer.filter(|peer| peer.revoked).map(|peer| &peer.identity);
        if sure.contains(theirs.unwrap_or(&s.identity_id)) {
            out.push((member.index, device_id));
        } else {
            unsure.get_or_insert(member.index);
        }
    }
    let own = group.current_member_index();
    if let Some(leaf) = unsure.filter(|leaf| *leaf < own || out.is_empty()) {
        return Err(CliError::Domain(format!(
            "the device list that revokes its leaf {leaf} could not be checked"
        )));
    }
    let routes = match with_routes {
        true => Some(roster_message(s, group, &peers)?),
        false => None,
    };
    let mut change = group.commit_builder();
    for (leaf, _) in &out {
        change = change
            .remove_member(*leaf)
            .map_err(domain_error("mls remove"))?;
    }
    let change = change
        .build()
        .map_err(domain_error("mls commit"))?
        .commit_message
        .to_bytes()
        .map_err(protocol_error("commit"))?;
    group
        .apply_pending_commit()
        .map_err(protocol_error("mls apply"))?;
    // The progress of a revocation counts its change too.
    let revocations = s.client.revocations();
    let notification = revocations
        .map_err(storage_error("revocations"))?
        .into_iter()
        .find(|r| out.iter().any(|(_, device_id)| *device_id == r.device_id))
        .map(|r| r.notification_id);
    s.client.unit_of_work(|| {
        group
            .write_to_storage()
            .map_err(storage_error("mls persist"))?;
        if let Some(routes) = &routes {
            enqueue_for_all(s, &peers, None, routes)?;
        }
        enqueue_for_all(s, &peers, notification.as_deref(), &change)
    })?;
    for (leaf, device_id) in out {
        record_change(StateChange::DeviceRemoved {
            device_id,
            leaf,
            epoch: group.current_epoch(),
        });
    }
    Ok(())
}

/// Publish the latest local manifest (which may also include a subsequent link),
/// and only acknowledge the revocations included in this specific request.
pub(super) async fn publish(s: &Session, conn: &mut Connection) -> Result<(), CliError> {
    let pending: Vec<_> = s
        .client
        .revocations()
        .map_err(storage_error("revocations"))?
        .into_iter()
        .filter(|r| !r.relay_published)
        .collect();
    if pending.is_empty() {
        return Ok(());
    }
    let manifest = s
        .client
        .latest_manifest()
        .map_err(storage_error("manifest"))?
        .ok_or_else(|| CliError::Domain("no manifest".into()))?;
    match conn.request(Payload::ManifestPut { manifest }).await? {
        Payload::Ack => {
            s.client
                .unit_of_work(|| {
                    for r in &pending {
                        s.client.revocation_published(&r.device_id)?;
                    }
                    Ok::<_, rusqlite::Error>(())
                })
                .map_err(storage_error("revocation journal"))?;
            record_change(StateChange::RealmRevocationPublished);
            Ok(())
        }
        _ => Err(CliError::Protocol(
            "unexpected manifest publication reply".into(),
        )),
    }
}

/// Save the revocation, which from then on does not depend on the network,
/// tell the relay, and go on like any other sync, which tells the conversations
/// and takes the device out of them.
pub(super) async fn revoke(
    config: &ProfileConfig,
    bootstrap: &str,
    device_hex: &str,
) -> Result<Left, CliError> {
    let b = Bootstrap::parse(bootstrap)?;
    let device_id = hex::decode(device_hex).map_err(domain_error("device id"))?;
    let (s, engine) = session(config)?;
    let (_, hash) = s
        .client
        .device_revoke(&device_id)
        .map_err(domain_error("revoke"))?;
    record_change(StateChange::DeviceRevoked {
        device_id,
        credential_hash: hash,
    });
    // The relay goes first: no conversation keeps it from refusing the device.
    let mut conn = connect(config, &s, &b).await?;
    publish(&s, &mut conn).await?;
    // Preserve the CLI's view of separately imported, read-only history.
    for group_id in s
        .client
        .archived_groups()
        .map_err(storage_error("archived"))?
    {
        record_change(StateChange::ArchivedConversation {
            group_id: group_id.clone(),
        });
        for row in s
            .client
            .archived(&group_id)
            .map_err(storage_error("archived"))?
        {
            record_change(StateChange::ArchivedEvent {
                kind: row.kind,
                body: row.body,
            });
        }
    }
    exchange(config, &s, &engine, &b, conn).await
}
