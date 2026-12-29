//! Which group changes by a device known to be revoked still count
//! (PROTOCOL §5).
//!
//! Neither the change nor the relay can tell whether it came before the
//! revocation. The next device that can change the group decides, and the
//! others go where it goes. It believes what others wrote after the change:
//! whoever knows of the revocation does not follow it, and writes nothing
//! while the device is in the group. One that only takes out revoked devices
//! needs nobody's word: it is what the next device would do.

use std::collections::VecDeque;

use mls_rs::identity::SigningIdentity;

use crate::receive::guarded;
use crate::*;

/// How many messages one search tries, among as many as may wait and several
/// changes of the same epoch. The oldest ones go first.
const MAX_TRIED: usize = 4000;

fn device_id(member: &Member) -> &[u8] {
    let device = member.signing_identity.credential.as_basic();
    device.map_or(&[], |device| &device.identifier)
}

fn is_revoked<C: MlsConfig>(
    s: &Session,
    group: &Group<C>,
    member: &Member,
) -> Result<bool, CliError> {
    let revoked = s.client.leaf_revoked(group.group_id(), device_id(member));
    revoked.map_err(storage_error("revocations"))
}

/// What a change by a revoked device did to who is in a group.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Effect {
    /// It took out revoked devices, and nothing else.
    OnlyRevokedOut,
    /// It let others in, or did nothing.
    Other,
    /// It took out somebody who is not revoked, which no device does.
    Forbidden,
}

fn effect<C: MlsConfig>(
    s: &Session,
    before: &Group<C>,
    after: &Group<C>,
) -> Result<Effect, CliError> {
    let missing = |from: &Group<C>, of: &Group<C>| -> Vec<Member> {
        let members = of.roster().members_iter();
        let missing = members.filter(|member| {
            let now = from.member_at_index(member.index);
            now.is_none_or(|now| now.signing_identity != member.signing_identity)
        });
        missing.collect()
    };
    let gone = missing(after, before);
    for member in &gone {
        if !is_revoked(s, before, member)? {
            return Ok(Effect::Forbidden);
        }
    }
    Ok(if !gone.is_empty() && missing(before, after).is_empty() {
        Effect::OnlyRevokedOut
    } else {
        Effect::Other
    })
}

/// What the changes that wait for a conversation say to do.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Search {
    /// The changes to follow one after another from the present epoch, by
    /// delivery id. Empty if none counts.
    pub follow: Vec<Vec<u8>>,
    /// None counts, but one of these devices would still count if somebody who
    /// went on after its change wrote.
    pub undecided: Vec<Vec<u8>>,
}

/// Search among the messages that wait for a conversation, in the order of the
/// mailbox, for the changes to follow even if a revoked device made them. All
/// of it in memory: nothing is stored.
///
/// They lead to where the next device that can change the group wrote. If it
/// is this one, to where any other did who is in the present epoch and is not
/// revoked, or it is one that only takes out revoked devices. Nobody counts
/// whose route has not arrived.
pub(crate) fn to_follow<C: MlsConfig>(
    s: &Session,
    engine: &Engine<C>,
    group_id: &[u8],
    waiting: &[(&[u8], MlsMessage)],
) -> Result<Search, CliError> {
    let follow = |follow| Search {
        follow,
        undecided: Vec::new(),
    };
    let start = engine
        .load_group_before_revocations(group_id)
        .map_err(storage_error("mls load"))?;
    let present = start.current_epoch();
    // Whose word counts, by the leaves and the keys of the present epoch: a
    // change can give a leaf to somebody else. Without the route of a device,
    // this one does not know whose it is, nor if it is revoked.
    let mut believed: Vec<(u32, Option<SigningIdentity>)> = Vec::new();
    for member in start.roster().members_iter() {
        if !is_revoked(s, &start, &member)? {
            let whose = s.client.device_identity(group_id, device_id(&member));
            let known = whose.map_err(storage_error("devices"))?.is_some();
            believed.push((member.index, known.then_some(member.signing_identity)));
        }
    }
    believed.sort_unstable_by_key(|(leaf, _)| *leaf);
    let own = start.current_member_index();
    let decides = believed.first().is_some_and(|(leaf, _)| *leaf == own);
    if decides {
        believed.remove(0);
    } else {
        believed.truncate(1);
    }
    let is_believed = |group: &Group<C>, leaf: u32| {
        group.member_at_index(leaf).is_some_and(|member| {
            let mut all = believed.iter();
            all.any(|(index, identity)| {
                *index == leaf && identity.as_ref() == Some(&member.signing_identity)
            })
        })
    };
    let mut without_word = Vec::new();
    let mut undecided = Vec::new();
    let mut tried = 0;
    let mut branches = VecDeque::from([(start, Vec::new())]);
    while let Some((group, path)) = branches.pop_front() {
        let epoch = group.current_epoch();
        let mut reading = group.clone();
        for (id, message) in waiting {
            let change = content_type(message) == Some(ContentType::Commit);
            // What was written in the present epoch is not after any change.
            if message.epoch() != Some(epoch) || (epoch == present && !change) {
                continue;
            }
            tried += 1;
            if tried > MAX_TRIED {
                break;
            }
            if !change {
                match guarded(|| reading.process_incoming_message(message.clone())) {
                    Ok(Ok(ReceivedMessage::ApplicationMessage(written)))
                        if is_believed(&reading, written.sender_index) =>
                    {
                        return Ok(follow(path));
                    }
                    Ok(_) => {}
                    // MLS gave up half way: that copy may be damaged.
                    Err(_) => reading = group.clone(),
                }
                continue;
            }
            let mut next = group.clone();
            let made = guarded(|| next.process_incoming_message(message.clone()));
            let Ok(Ok(ReceivedMessage::Commit(commit))) = made else {
                continue;
            };
            if epoch > present && is_believed(&group, commit.committer) {
                return Ok(follow(path));
            }
            // It stays where it was if the change takes this device out.
            if next.current_epoch() == epoch {
                continue;
            }
            // Copies of a change lead to the same place.
            if branches
                .iter()
                .any(|(other, _)| other.context() == next.context())
            {
                continue;
            }
            let path = [path.as_slice(), &[id.to_vec()]].concat();
            if decides {
                match effect(s, &group, &next)? {
                    Effect::Forbidden => continue,
                    Effect::OnlyRevokedOut if epoch == present && without_word.is_empty() => {
                        without_word.clone_from(&path);
                    }
                    _ if epoch == present && !believed.is_empty() => {
                        let author = group.member_at_index(commit.committer);
                        undecided.extend(author.map(|author| device_id(&author).to_vec()));
                    }
                    _ => {}
                }
            }
            branches.push_back((next, path));
        }
    }
    if !without_word.is_empty() {
        return Ok(follow(without_word));
    }
    Ok(Search {
        follow: without_word,
        undecided,
    })
}

/// Whether a change that arrives when its epoch is gone, and that claims to be
/// from this leaf, is one that this device should have followed instead of the
/// one it did.
///
/// It is not if its author was revoked. But whoever holds the leaf now can be
/// somebody else. A device that takes others out for being revoked leaves none
/// before its own leaf, so if one is there, the change that this device
/// followed was not the one that takes it out. If the leaf of a revoked device
/// already has a new one, this takes an old change of the first for one of the
/// second.
pub(crate) fn was_left<C: MlsConfig>(
    s: &Session,
    group: &Group<C>,
    leaf: u32,
) -> Result<bool, CliError> {
    for member in group.roster().members_iter() {
        let revoked = is_revoked(s, group, &member)?;
        if (member.index < leaf && revoked) || (member.index == leaf && !revoked) {
            return Ok(true);
        }
    }
    Ok(false)
}
