//! What becomes of each envelope of the mailbox: it is kept, refused, or left
//! waiting for what explains it (PROTOCOL §6). None of the three keeps the
//! next one from being read. Only a failure of this device stops a sync.
//!
//! Nothing here opens a connection or knows the relay, so every rule can be
//! tested without a network.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::ops::Bound;
use std::panic::{AssertUnwindSafe, catch_unwind};

use arveil_core::client::ClientError;
use arveil_core::identity::IdentityError;
use arveil_core::mls::{JoinError, PolicyError};
use mls_rs::error::MlsError;

use crate::*;

/// What waits for one conversation of this profile. Beyond this and the next
/// limits, the oldest envelope of the conversation that holds the most is
/// refused, so none loses its own because of another that holds more.
const MAX_GROUP: usize = 500;
const MAX_GROUP_BYTES: usize = 16 * 1024 * 1024;
/// What waits for a conversation that this profile does not have, and for all
/// of them together.
const MAX_UNKNOWN_GROUP: usize = 64;
const MAX_UNKNOWN: usize = 128;
/// What waits in all, below what the relays in use keep in a mailbox: the
/// change that is missing has to fit. The bytes are held in memory.
const MAX_WAITING: usize = 800;
const MAX_WAITING_BYTES: usize = 64 * 1024 * 1024;
/// The oldest group changes of each conversation of this profile are refused
/// only when it has nothing else waiting: without one of them, this device is
/// out for good.
const KEPT_CHANGES: usize = 64;
/// What waits for a route or a device list in one conversation. Every sync has
/// to open it again to know, and few are expected. Less would refuse changes
/// that are kept.
const MAX_OPENED: usize = KEPT_CHANGES;
/// How often one sync tries the same envelope, and once more each time that it
/// reads the mailbox again. The next one starts again.
const MAX_TRIES: u8 = 16;

/// Why an envelope is of no use, now or later.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum RejectReason {
    /// It does not open, or not into a message of a conversation.
    #[error("unreadable envelope: {0}")]
    Envelope(String),
    /// A valid message with something in it that cannot be read.
    #[error("unreadable content: {0}")]
    Content(String),
    #[error("invitation: {0}")]
    Invitation(String),
    #[error("device list: {0}")]
    Manifest(String),
    /// The group policy forbids that change.
    #[error("group change: {0}")]
    Policy(String),
    /// From before what this device keeps of the conversation.
    #[error("epoch {0} is no longer kept")]
    OldEpoch(u64),
    /// It is not of the changes that this device followed: the conversation was
    /// divided, and its author went on elsewhere.
    #[error("epoch {0} of a conversation that was divided")]
    Divided(u64),
    /// Too many messages of the same device are missing before this one.
    #[error("too many messages are missing before it")]
    TooFarAhead { epoch: u64 },
    /// Any other refusal of MLS, by its name.
    #[error("mls: {0}")]
    Mls(String),
    #[error("too many envelopes were waiting")]
    OverLimit,
}

/// What an envelope waits for. It stays at the relay meanwhile.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum WaitReason {
    #[error("the change to epoch {0} has not arrived")]
    FutureEpoch(u64),
    #[error("the invitation to its conversation has not arrived")]
    UnknownGroup,
    /// The route of the identity whose devices it lists.
    #[error("nothing is known of the identity it is about")]
    UnknownIdentity,
    /// Only the lowest leaf that nobody revoked changes a group.
    #[error("leaf {0}, below the one that changes the group, is not known to be revoked")]
    CommitterBlocked(u32),
    /// Its change can be from before the revocation, and still count.
    #[error("leaf {0}, which made that change, is known to be revoked")]
    CommitterRevoked(u32),
    #[error("the device lists of the conversation could not be checked")]
    ListsUnchecked,
    /// It stops the page, and is the first to be tried when it goes on.
    #[error("the device lists of the new devices have not been asked for")]
    NewDevices,
    /// What this device keeps of the conversation cannot be read.
    #[error("its conversation cannot be used")]
    Unusable,
}

/// Why a page stopped before its end.
#[derive(Debug)]
pub(crate) enum Stop {
    /// Before a change of a conversation with devices that this one has just
    /// learned of: the one that made it may be revoked, so the relay has to be
    /// asked first for the lists of whoever has them.
    NewDevices,
    Failed(CliError),
}

impl From<CliError> for Stop {
    fn from(error: CliError) -> Self {
        Self::Failed(error)
    }
}

/// Why an envelope was not kept.
#[derive(Debug)]
pub(crate) enum Failure {
    Reject(RejectReason),
    Wait(WaitReason),
    /// This device could not read or write. It says nothing of the envelope.
    Local(CliError),
}

/// While an envelope is processed, a failure that is not of this device is
/// about what the envelope says.
impl From<CliError> for Failure {
    fn from(error: CliError) -> Self {
        match error.kind() {
            FailureKind::Protocol | FailureKind::Domain => {
                Self::Reject(RejectReason::Content(error.to_string()))
            }
            _ => Self::Local(error),
        }
    }
}

impl From<rusqlite::Error> for Failure {
    fn from(error: rusqlite::Error) -> Self {
        Self::Local(storage_error("receive")(error))
    }
}

/// Give MLS something that arrived. If the library gives up half way, that is
/// about the message, and nothing of it is kept.
pub(crate) fn guarded<T>(work: impl FnOnce() -> T) -> Result<T, Failure> {
    catch_unwind(AssertUnwindSafe(work))
        .map_err(|_| Failure::Reject(RejectReason::Mls("not understood".into())))
}

/// What MLS knew when it refused a message.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MlsContext {
    pub message_epoch: Option<u64>,
    pub group_epoch: u64,
    pub own_leaf: u32,
    /// The relay was asked in this sync for the newest device list of
    /// everybody in the conversation.
    pub manifests_fresh: bool,
    /// If the epoch of a change is gone, whether this device should have
    /// followed that change.
    pub divided: bool,
}

/// The group policy, when it was what refused.
fn policy(error: &MlsError) -> Option<&PolicyError> {
    match error {
        MlsError::MlsRulesError(error) => error.inner_dyn_error().downcast_ref(),
        _ => None,
    }
}

/// Whether what failed was the store of this device.
pub(crate) fn is_local(error: &MlsError) -> bool {
    matches!(
        error,
        MlsError::GroupStorageError(_)
            | MlsError::KeyPackageRepoError(_)
            | MlsError::PskStoreError(_)
    ) || matches!(policy(error), Some(PolicyError::Storage(_)))
}

/// The name of the error, without what it carries.
fn name(error: &MlsError) -> String {
    let error = format!("{error:?}");
    let end = error.find(|c: char| !c.is_alphanumeric());
    error[..end.unwrap_or(error.len())].to_owned()
}

pub(crate) fn classify_mls(error: MlsError, context: &MlsContext) -> Failure {
    if is_local(&error) {
        return Failure::Local(storage_error("mls")(error));
    }
    let epoch = context.message_epoch.unwrap_or(context.group_epoch);
    // MLS gives the same error for an epoch that is gone and for one to come.
    if epoch > context.group_epoch {
        return Failure::Wait(WaitReason::FutureEpoch(epoch));
    }
    // Refused for good only if no revocation can be missing.
    let forbidden = |why: String| match context.manifests_fresh {
        true => Failure::Reject(RejectReason::Policy(why)),
        false => Failure::Wait(WaitReason::ListsUnchecked),
    };
    if let Some(refusal) = policy(&error) {
        return match refusal {
            PolicyError::UnauthorizedCommitter { blocking, .. }
                if *blocking != context.own_leaf =>
            {
                Failure::Wait(WaitReason::CommitterBlocked(*blocking))
            }
            PolicyError::RevokedCommitter { committer, .. } => {
                Failure::Wait(WaitReason::CommitterRevoked(*committer))
            }
            PolicyError::UnauthorizedCommitter { .. }
            | PolicyError::MissingPolicy
            | PolicyError::UnsupportedVersion(_)
            | PolicyError::RevokedLeafNotRemoved { .. }
            | PolicyError::Extension(_) => forbidden(refusal.to_string()),
            // Whoever may change the group, and whatever arrives later.
            PolicyError::ExternalCommit | PolicyError::ForbiddenProposal { .. } => {
                Failure::Reject(RejectReason::Policy(refusal.to_string()))
            }
            PolicyError::Storage(_) => unreachable!("a local failure"),
        };
    }
    match error {
        // It names a proposal, and none is kept.
        MlsError::ProposalNotFound => Failure::Reject(RejectReason::Policy(error.to_string())),
        MlsError::GroupNotFound => Failure::Wait(WaitReason::UnknownGroup),
        MlsError::InvalidEpoch | MlsError::EpochNotFound => {
            Failure::Reject(match context.divided {
                true => RejectReason::Divided(epoch),
                false => RejectReason::OldEpoch(epoch),
            })
        }
        MlsError::InvalidFutureGeneration(_) => {
            Failure::Reject(RejectReason::TooFarAhead { epoch })
        }
        // An epoch with the same number and other keys. The first is what a
        // message gives, and the second is what a change does.
        MlsError::CryptoProviderError(_) | MlsError::InvalidMembershipTag => {
            Failure::Reject(RejectReason::Divided(epoch))
        }
        error => Failure::Reject(RejectReason::Mls(name(&error))),
    }
}

pub(crate) fn classify_join(error: JoinError) -> Failure {
    match error {
        JoinError::Mls(error) if is_local(&error) => Failure::Local(storage_error("mls")(error)),
        JoinError::Mls(error) => Failure::Reject(RejectReason::Invitation(name(&error))),
        error => Failure::Reject(RejectReason::Invitation(error.to_string())),
    }
}

/// What the store of this profile says about what arrived: a failure of its
/// own, or that it does not accept it, which `refused` turns into a reason.
pub(crate) fn classify_client(
    context: &str,
    refused: fn(String) -> RejectReason,
) -> impl FnOnce(ClientError) -> Failure + '_ {
    move |error| match error {
        ClientError::Sqlite(_)
        | ClientError::Mls(_)
        | ClientError::Identity(IdentityError::Random)
        | ClientError::NoIdentity
        | ClientError::NoDevice
        | ClientError::NoRoot
        | ClientError::InvalidCompletionPhase(_)
        | ClientError::NoKitExport => Failure::Local(storage_error(context)(error)),
        ClientError::UnknownIdentity => Failure::Wait(WaitReason::UnknownIdentity),
        ClientError::Identity(_)
        | ClientError::EndpointList(_)
        | ClientError::IdentityExists
        | ClientError::KeyPackagePublication(_)
        | ClientError::GrantMismatch
        | ClientError::GrantManifest
        | ClientError::DeviceExists
        | ClientError::UnknownDevice(_)
        | ClientError::RevokeSelf
        | ClientError::RevokedDevice
        | ClientError::ContactRootMismatch { .. }
        | ClientError::NoSuchContact(_) => Failure::Reject(refused(error.to_string())),
    }
}

/// An envelope that waits, and for what.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Waiting {
    pub group: Vec<u8>,
    /// The group is a conversation of this profile.
    pub known: bool,
    /// It is a change of the group, by what the message says of itself.
    pub change: bool,
    pub reason: WaitReason,
}

impl Waiting {
    /// It was opened with the keys of its conversation, and undone.
    fn opened(&self) -> bool {
        match self.reason {
            WaitReason::FutureEpoch(_)
            | WaitReason::UnknownGroup
            | WaitReason::NewDevices
            | WaitReason::Unusable => false,
            WaitReason::UnknownIdentity
            | WaitReason::CommitterBlocked(_)
            | WaitReason::CommitterRevoked(_)
            | WaitReason::ListsUnchecked => true,
        }
    }
}

#[derive(Debug)]
pub(crate) enum Verdict {
    /// Processed and recorded, whether or not it changed anything.
    Applied(StateChange),
    /// Recorded by an earlier sync.
    Duplicate,
    Rejected {
        group: Option<Vec<u8>>,
        reason: RejectReason,
    },
    Waiting(Waiting),
}

/// What processing an envelope takes. An error is always a failure of this
/// device: the sync ends and the envelope is not acknowledged.
pub(crate) trait Receiver {
    /// In one unit of work, undone unless the verdict is `Applied`.
    fn receive(&mut self, item: &EnvelopeItem) -> Result<Verdict, CliError>;
    /// In another one, record that the envelope was refused and, if the
    /// person has to know, say so in its conversation.
    fn discard(
        &mut self,
        item: &EnvelopeItem,
        group: Option<&[u8]>,
        reason: &RejectReason,
    ) -> Result<(), CliError>;
    /// Among what waits for one conversation, find the changes by a revoked
    /// device that still count, and accept them from then on. Returns the
    /// delivery ids of those to apply, in order.
    fn to_follow(
        &mut self,
        group: &[u8],
        waiting: &[&EnvelopeItem],
    ) -> Result<Vec<Vec<u8>>, CliError>;
}

/// The position of an envelope in the mailbox, and its delivery id.
type Place = (u64, Vec<u8>);

struct Entry {
    item: EnvelopeItem,
    waiting: Waiting,
    tries: u8,
    /// The last move when it was tried.
    seen: usize,
    /// It was among what [`Receiver::to_follow`] was asked about.
    asked: bool,
}

impl Entry {
    fn size(&self) -> usize {
        self.item.ciphertext.len() + self.item.hpke_enc.len()
    }
}

/// What waits, in the order of the mailbox, during one sync. Nothing of it is
/// kept in the profile: the next sync reads it again.
#[derive(Default)]
pub(crate) struct Held {
    entries: BTreeMap<Place, Entry>,
    moves: Moves,
}

#[derive(Default)]
struct Load {
    count: usize,
    opened: usize,
    bytes: usize,
    known: bool,
}

impl Held {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// The delivery id of each envelope that waits, and for what.
    pub fn waiting(&self) -> impl Iterator<Item = (&[u8], &Waiting)> {
        self.entries
            .iter()
            .map(|((_, delivery_id), entry)| (delivery_id.as_slice(), &entry.waiting))
    }

    fn contains(&self, delivery_id: &[u8]) -> bool {
        self.entries.keys().any(|(_, id)| id == delivery_id)
    }

    fn take(&mut self, delivery_id: &[u8]) -> Option<Entry> {
        let place = self.entries.keys().find(|(_, id)| id == delivery_id)?;
        let place = place.clone();
        self.entries.remove(&place)
    }

    /// Let what waits be tried once more, however often it was, if it was not
    /// tried yet with everything that this device knows: with `new_lists`, which
    /// came in no envelope, or with what did when it had no tries left. Returns
    /// whether anything is, or is still to be asked about: a change that counts
    /// in one conversation can bring a list after another one was judged.
    pub fn try_again(&mut self, new_lists: bool) -> bool {
        if new_lists {
            self.moves.last += 1;
            self.moves.lists = self.moves.last;
        }
        let mut any = !self.to_ask().is_empty();
        for entry in self.entries.values_mut() {
            if self.moves.free(entry) {
                entry.tries = entry.tries.min(MAX_TRIES - 1);
                any = true;
            }
        }
        any
    }

    /// Whether a change by a revoked device waits for a conversation.
    fn to_judge(&self, group: &[u8]) -> bool {
        let mut waiting = self.entries.values().map(|entry| &entry.waiting);
        waiting.any(|w| w.group == group && matches!(w.reason, WaitReason::CommitterRevoked(_)))
    }

    /// The conversations for which a change by a revoked device waits, and
    /// something that nobody was asked about.
    fn to_ask(&self) -> Vec<Vec<u8>> {
        let mut groups: BTreeMap<&[u8], (bool, bool)> = BTreeMap::new();
        for entry in self.entries.values() {
            let (revoked, new) = groups.entry(&entry.waiting.group).or_default();
            *revoked |= matches!(entry.waiting.reason, WaitReason::CommitterRevoked(_));
            *new |= !entry.asked;
        }
        let groups = groups
            .into_iter()
            .filter(|(_, (revoked, new))| *revoked && *new);
        groups.map(|(group, _)| group.to_vec()).collect()
    }

    /// The changes that wait for a conversation, and what was written after
    /// them. What did not help is left out until there is a new change.
    fn after_changes(&mut self, group: &[u8]) -> Vec<&EnvelopeItem> {
        let entries = self.entries.values_mut();
        let mut entries: Vec<_> = entries.filter(|e| e.waiting.group == group).collect();
        let new = entries.iter().any(|e| e.waiting.change && !e.asked);
        entries.retain(|entry| new || entry.waiting.change || !entry.asked);
        let entries = entries.into_iter().map(|entry| {
            entry.asked = true;
            &entry.item
        });
        entries.collect()
    }

    /// The oldest envelope after a place that can be tried again, be it a
    /// change or not.
    fn next_free(&self, after: Bound<Place>, changes: bool) -> Option<Place> {
        let mut rest = self.entries.range((after, Bound::Unbounded));
        rest.find(|(_, entry)| {
            (changes || !entry.waiting.change) && entry.tries < MAX_TRIES && self.moves.free(entry)
        })
        .map(|(place, _)| place.clone())
    }

    /// Take out the envelope to refuse first in what is over its limit.
    fn take_excess(&mut self) -> Option<Entry> {
        let mut groups: HashMap<&[u8], Load> = HashMap::new();
        let mut bytes = 0;
        for entry in self.entries.values() {
            let load = groups.entry(&entry.waiting.group).or_default();
            load.count += 1;
            load.opened += usize::from(entry.waiting.opened());
            load.bytes += entry.size();
            load.known |= entry.waiting.known;
            bytes += entry.size();
        }
        let unknown_count: usize = groups.values().filter(|l| !l.known).map(|l| l.count).sum();
        let full: fn(&Load) -> bool = |load| match load.known {
            true => load.count > MAX_GROUP || load.bytes > MAX_GROUP_BYTES,
            false => load.count > MAX_UNKNOWN_GROUP,
        };
        // The oldest of the conversation that holds the most, or of them all
        // if several do.
        let of_the_fullest = |among: fn(&Load) -> bool, size: fn(&Load) -> usize| {
            let among: HashMap<_, _> = groups.iter().filter(|(_, load)| among(load)).collect();
            let most = among.values().map(|load| size(load)).max();
            self.oldest(|waiting| {
                among.get(&waiting.group.as_slice()).map(|load| size(load)) == most
            })
        };
        let find = |over: fn(&Load) -> bool| {
            let mut groups = groups.iter().filter(|(_, load)| over(load));
            groups.next().map(|(group, _)| *group)
        };
        let place = if let Some(group) = find(|load| load.opened > MAX_OPENED) {
            self.oldest(|waiting| waiting.group == group && waiting.opened())
        } else if let Some(group) = find(full) {
            self.oldest(|waiting| waiting.group == group)
        } else if unknown_count > MAX_UNKNOWN {
            of_the_fullest(|load| !load.known, |load| load.count)
        } else if self.entries.len() > MAX_WAITING {
            of_the_fullest(|_| true, |load| load.count)
        } else if bytes > MAX_WAITING_BYTES {
            of_the_fullest(|_| true, |load| load.bytes)
        } else {
            None
        }?;
        self.entries.remove(&place)
    }

    /// The oldest of some envelopes, after setting apart the oldest changes of
    /// each conversation if anything else is left.
    fn oldest(&self, among: impl Fn(&Waiting) -> bool) -> Option<Place> {
        let mut changes: HashMap<&[u8], usize> = HashMap::new();
        let mut first = None;
        for (place, entry) in &self.entries {
            let waiting = &entry.waiting;
            if !among(waiting) {
                continue;
            }
            if waiting.known && waiting.change {
                let before = changes.entry(&waiting.group).or_default();
                *before += 1;
                if *before <= KEPT_CHANGES {
                    first.get_or_insert(place);
                    continue;
                }
            }
            return Some(place.clone());
        }
        first.cloned()
    }
}

/// What was applied in this sync that can explain what waits. Moves are
/// numbered, and an envelope is tried again only after a newer one.
#[derive(Default)]
struct Moves {
    last: usize,
    /// The epoch of each conversation that moved, and its last move.
    groups: HashMap<Vec<u8>, (u64, usize)>,
    /// The last move of a route.
    routes: usize,
    /// The last move of a route or a device list.
    lists: usize,
}

impl Moves {
    fn add(&mut self, change: &StateChange) {
        let next = self.last + 1;
        match change {
            StateChange::ConversationJoined { group_id, epoch }
            | StateChange::CommitApplied {
                group_id, epoch, ..
            } => {
                self.groups.insert(group_id.clone(), (*epoch, next));
            }
            StateChange::RosterUpdated { .. } => {
                self.routes = next;
                self.lists = next;
            }
            StateChange::ManifestUpdated {
                already_known: false,
                ..
            } => self.lists = next,
            _ => return,
        }
        self.last = next;
    }

    fn free(&self, entry: &Entry) -> bool {
        let group = self.groups.get(&entry.waiting.group);
        let group = group.filter(|(_, at)| *at > entry.seen);
        match entry.waiting.reason {
            WaitReason::FutureEpoch(needed) => group.is_some_and(|(epoch, _)| *epoch >= needed),
            WaitReason::UnknownGroup => group.is_some(),
            WaitReason::UnknownIdentity => self.routes > entry.seen,
            WaitReason::CommitterBlocked(_)
            | WaitReason::CommitterRevoked(_)
            | WaitReason::ListsUnchecked => group.is_some() || self.lists > entry.seen,
            WaitReason::NewDevices => true,
            WaitReason::Unusable => false,
        }
    }
}

#[derive(Default)]
pub(crate) struct PageOutcome {
    /// What was applied, refused or repeated, in that order of events.
    pub changes: Vec<StateChange>,
    pub applied: usize,
    /// What the relay can delete: only envelopes seen in this page or held
    /// from the ones before.
    pub ack: Vec<Vec<u8>>,
}

/// Process one page in the order of the mailbox. A change that explains what
/// was waiting brings it in at once, before the next envelope and from the
/// oldest, because the history keeps the order in which this device records it.
/// Whether a change by a revoked device counts is only asked with the whole page.
///
/// If it stops, `page` and `held` have what is left, and `outcome` what was
/// done until then.
pub(crate) fn process_page(
    page: &mut VecDeque<EnvelopeItem>,
    held: &mut Held,
    receiver: &mut dyn Receiver,
    outcome: &mut PageOutcome,
) -> Result<(), Stop> {
    page.make_contiguous().sort_by_key(|item| item.seq);
    // The change before which it stopped, if it did.
    release(true, held, receiver, outcome)?;
    while let Some(item) = page.pop_front() {
        if held.contains(&item.delivery_id) {
            continue;
        }
        settle(item, 1, held, receiver, outcome)?;
        release(true, held, receiver, outcome)?;
    }
    follow(held, receiver, outcome)
}

/// Apply the changes by revoked devices that count.
fn follow(
    held: &mut Held,
    receiver: &mut dyn Receiver,
    outcome: &mut PageOutcome,
) -> Result<(), Stop> {
    for group in held.to_ask() {
        loop {
            let last = held.moves.last;
            for change in receiver.to_follow(&group, &held.after_changes(&group))? {
                let Some(entry) = held.take(&change) else {
                    break;
                };
                let before = held.moves.last;
                settle(entry.item, entry.tries, held, receiver, outcome)?;
                if held.moves.last == before {
                    break;
                }
                // The next change may take out who wrote after this one.
                release(false, held, receiver, outcome)?;
            }
            if held.moves.last == last {
                break;
            }
            release(true, held, receiver, outcome)?;
            if !held.to_judge(&group) {
                break;
            }
        }
    }
    Ok(())
}

/// Try again what was waiting for something that has just been applied, with
/// or without the changes.
fn release(
    changes: bool,
    held: &mut Held,
    receiver: &mut dyn Receiver,
    outcome: &mut PageOutcome,
) -> Result<(), Stop> {
    let mut after = Bound::Unbounded;
    while let Some(place) = held.next_free(after, changes) {
        let last = held.moves.last;
        if let Some(entry) = held.entries.remove(&place) {
            settle(entry.item, entry.tries + 1, held, receiver, outcome)?;
        }
        // What this one explains may be older than itself.
        after = match held.moves.last > last {
            true => Bound::Unbounded,
            false => Bound::Excluded(place),
        };
    }
    Ok(())
}

/// Do with one envelope what its verdict says.
fn settle(
    item: EnvelopeItem,
    tries: u8,
    held: &mut Held,
    receiver: &mut dyn Receiver,
    outcome: &mut PageOutcome,
) -> Result<(), Stop> {
    match receiver.receive(&item)? {
        Verdict::Applied(change) => {
            held.moves.add(&change);
            outcome.applied += 1;
            outcome.changes.push(change);
            outcome.ack.push(item.delivery_id);
        }
        Verdict::Duplicate => {
            outcome.changes.push(StateChange::DuplicateDelivery {
                delivery_id: item.delivery_id.clone(),
            });
            outcome.ack.push(item.delivery_id);
        }
        Verdict::Rejected { group, reason } => {
            refuse(item, group.as_deref(), reason, receiver, outcome)?;
        }
        Verdict::Waiting(waiting) => {
            let place = (item.seq, item.delivery_id.clone());
            let seen = held.moves.last;
            let stops = waiting.reason == WaitReason::NewDevices;
            let entry = Entry {
                item,
                waiting,
                // Stopping before it is not one.
                tries: tries - u8::from(stops),
                seen,
                asked: false,
            };
            held.entries.insert(place, entry);
            if stops {
                return Err(Stop::NewDevices);
            }
            while let Some(entry) = held.take_excess() {
                let group = Some(entry.waiting.group.as_slice());
                let reason = RejectReason::OverLimit;
                refuse(entry.item, group, reason, receiver, outcome)?;
            }
        }
    }
    Ok(())
}

fn refuse(
    item: EnvelopeItem,
    group: Option<&[u8]>,
    reason: RejectReason,
    receiver: &mut dyn Receiver,
    outcome: &mut PageOutcome,
) -> Result<(), CliError> {
    receiver.discard(&item, group, &reason)?;
    outcome.changes.push(StateChange::DeliveryRejected {
        delivery_id: item.delivery_id.clone(),
        reason: reason.to_string(),
    });
    outcome.ack.push(item.delivery_id);
    Ok(())
}

#[cfg(test)]
#[path = "receive_tests.rs"]
pub(crate) mod tests;
