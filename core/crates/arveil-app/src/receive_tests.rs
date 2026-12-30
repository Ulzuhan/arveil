//! The rules of the mailbox, without a relay or MLS groups.
use std::collections::HashSet;

use arveil_core::mls::GROUP_ID_LEN;
use mls_rs::error::IntoAnyError;
use mls_rs::mls_rules::CommitDirection;

use super::*;

/// The events of the envelopes on which MLS gives up.
pub(crate) static GIVES_UP: std::sync::Mutex<Vec<Vec<u8>>> = std::sync::Mutex::new(Vec::new());

pub(crate) fn give_up_on(event_id: &[u8]) {
    let gives_up = GIVES_UP.lock().unwrap().iter().any(|id| id == event_id);
    assert!(!gives_up, "MLS gives up half way");
}

/// What an envelope is for the receiver of these tests.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Text(u64),
    /// The change that leads to an epoch.
    Change(u64),
    /// The same, from a device that this one accepts only with a newer list.
    ChangeOfSuccessor(u64),
    /// The same, from a revoked device, which counts if a word follows it.
    ChangeOfRevoked(u64),
    /// Written after an epoch by somebody whose word counts.
    Word(u64),
    Invitation,
    /// A newer device list.
    List,
    /// The list of an identity whose route has not arrived.
    ListOfNewcomer,
    Route,
    Junk,
}
use Kind::*;

/// Groups that only have an epoch, 1 when this device joins them.
#[derive(Default)]
struct Groups {
    sent: HashMap<Vec<u8>, (u8, Kind)>,
    epochs: HashMap<u8, u64>,
    listed: bool,
    routed: bool,
    recorded: HashSet<Vec<u8>>,
    /// What the history has, in order.
    history: Vec<Vec<u8>>,
    refused: Vec<(Vec<u8>, RejectReason)>,
    tries: HashMap<Vec<u8>, usize>,
    /// The changes of revoked devices that count.
    followed: HashSet<Vec<u8>>,
    /// Among how many envelopes it was asked to find them, each time.
    asked: Vec<usize>,
    /// The conversation with devices whose lists were not asked for.
    new: Option<u8>,
    /// The envelope that this device cannot store.
    full_at: Option<Vec<u8>>,
}

fn id(seq: u64) -> Vec<u8> {
    seq.to_be_bytes().to_vec()
}

fn known(group: u8) -> Groups {
    Groups {
        epochs: HashMap::from([(group, 1)]),
        ..Groups::default()
    }
}

impl Groups {
    /// An envelope whose place in the mailbox is also its name.
    fn send(&mut self, seq: u64, group: u8, kind: Kind) -> EnvelopeItem {
        self.send_sized(seq, group, kind, 1)
    }

    fn send_sized(&mut self, seq: u64, group: u8, kind: Kind, size: usize) -> EnvelopeItem {
        self.sent.insert(id(seq), (group, kind));
        EnvelopeItem {
            seq,
            delivery_id: id(seq),
            hpke_enc: Vec::new(),
            ciphertext: vec![0; size],
        }
    }
}

impl Receiver for Groups {
    fn receive(&mut self, item: &EnvelopeItem) -> Result<Verdict, CliError> {
        if self.full_at.as_ref() == Some(&item.delivery_id) {
            return Err(CliError::NoSpace("full".into()));
        }
        if self.recorded.contains(&item.delivery_id) {
            return Ok(Verdict::Duplicate);
        }
        *self.tries.entry(item.delivery_id.clone()).or_default() += 1;
        let (group, kind) = self.sent[&item.delivery_id];
        let group_id = vec![group];
        let epoch = self.epochs.get(&group).copied();
        let wait = |reason| {
            Ok(Verdict::Waiting(Waiting {
                group: vec![group],
                known: epoch.is_some(),
                change: matches!(kind, Change(_) | ChangeOfSuccessor(_) | ChangeOfRevoked(_)),
                reason,
            }))
        };
        let change = match (kind, epoch) {
            (Junk, _) => {
                return Ok(Verdict::Rejected {
                    group: None,
                    reason: RejectReason::Envelope("junk".into()),
                });
            }
            (Invitation, _) => {
                self.epochs.insert(group, 1);
                StateChange::ConversationJoined { group_id, epoch: 1 }
            }
            (_, None) => return wait(WaitReason::UnknownGroup),
            (Text(needed) | Word(needed), Some(epoch)) if needed > epoch => {
                return wait(WaitReason::FutureEpoch(needed));
            }
            (Change(next) | ChangeOfSuccessor(next) | ChangeOfRevoked(next), Some(epoch))
                if next > epoch + 1 =>
            {
                return wait(WaitReason::FutureEpoch(next - 1));
            }
            (Change(next) | ChangeOfRevoked(next), Some(epoch)) if next <= epoch => {
                return Ok(Verdict::Rejected {
                    group: Some(group_id),
                    reason: RejectReason::OldEpoch(next - 1),
                });
            }
            (ChangeOfRevoked(_), _) if !self.followed.contains(&item.delivery_id) => {
                return wait(WaitReason::CommitterRevoked(0));
            }
            (Change(_), _) if self.new == Some(group) => return wait(WaitReason::NewDevices),
            (ChangeOfSuccessor(_), _) if !self.listed => {
                return wait(WaitReason::CommitterBlocked(0));
            }
            (Change(epoch) | ChangeOfSuccessor(epoch) | ChangeOfRevoked(epoch), _) => {
                self.epochs.insert(group, epoch);
                StateChange::CommitApplied {
                    group_id,
                    committer: 0,
                    epoch,
                }
            }
            (Route, _) => {
                self.routed = true;
                StateChange::RosterUpdated { group_id, peers: 1 }
            }
            (ListOfNewcomer, _) if !self.routed => return wait(WaitReason::UnknownIdentity),
            (List | ListOfNewcomer, _) => {
                self.listed |= matches!(kind, List);
                StateChange::ManifestUpdated {
                    identity_id: vec![1],
                    sequence: 2,
                    active_devices: 1,
                    revoked_devices: 1,
                    source: ManifestSource::Group,
                    already_known: false,
                }
            }
            (Text(_) | Word(_), _) => StateChange::MessageReceived {
                group_id,
                event_id: item.delivery_id.clone(),
                body: Vec::new(),
            },
        };
        self.recorded.insert(item.delivery_id.clone());
        self.history.push(item.delivery_id.clone());
        Ok(Verdict::Applied(change))
    }

    fn discard(
        &mut self,
        item: &EnvelopeItem,
        _group: Option<&[u8]>,
        reason: &RejectReason,
    ) -> Result<(), CliError> {
        self.recorded.insert(item.delivery_id.clone());
        self.refused
            .push((item.delivery_id.clone(), reason.clone()));
        Ok(())
    }

    fn to_follow(
        &mut self,
        group: &[u8],
        waiting: &[&EnvelopeItem],
    ) -> Result<Vec<Vec<u8>>, CliError> {
        self.asked.push(waiting.len());
        let of = |item: &EnvelopeItem| self.sent[&item.delivery_id];
        assert!(waiting.iter().all(|item| of(item).0 == group[0]));
        let mut epoch = self.epochs[&group[0]];
        let mut path = Vec::new();
        // The change of somebody else, only where there is no other.
        let next = |epoch| {
            let find = |kind| waiting.iter().find(|item| of(item).1 == kind);
            find(ChangeOfRevoked(epoch)).or_else(|| find(Change(epoch)))
        };
        while let Some(change) = next(epoch + 1) {
            epoch += 1;
            path.push(change.delivery_id.clone());
            let mut words = waiting.iter();
            if words.any(|item| matches!(of(item).1, Word(at) if at == epoch)) {
                self.followed.extend(path.iter().cloned());
                return Ok(path);
            }
        }
        Ok(Vec::new())
    }
}

fn run(groups: &mut Groups, held: &mut Held, page: Vec<EnvelopeItem>) -> PageOutcome {
    let mut outcome = PageOutcome::default();
    process_page(&mut page.into(), held, groups, &mut outcome).unwrap();
    outcome
}

fn ids(seqs: impl IntoIterator<Item = u64>) -> Vec<Vec<u8>> {
    seqs.into_iter().map(id).collect()
}

fn held_ids(held: &Held) -> Vec<Vec<u8>> {
    held.waiting().map(|(id, _)| id.to_vec()).collect()
}

fn over_limit(groups: &Groups) -> Vec<Vec<u8>> {
    let refused = groups.refused.iter();
    let over = refused.filter(|(_, reason)| *reason == RejectReason::OverLimit);
    over.map(|(id, _)| id.clone()).collect()
}

#[test]
fn a_page_is_read_in_the_order_of_the_mailbox() {
    let mut groups = known(1);
    let mut held = Held::default();
    let page = vec![
        groups.send(3, 1, Text(1)),
        groups.send(1, 1, Text(1)),
        groups.send(2, 1, Junk),
        groups.send(4, 2, Text(1)),
    ];
    let outcome = run(&mut groups, &mut held, page);
    assert_eq!(groups.history, ids([1, 3]));
    assert_eq!(outcome.applied, 2);
    // The one that waits is not acknowledged: the relay keeps it.
    assert_eq!(outcome.ack, ids([1, 2, 3]));
    assert_eq!(held_ids(&held), ids([4]));
    assert_eq!(groups.refused.len(), 1);
}

#[test]
fn what_was_waiting_comes_in_before_the_next_envelope() {
    let mut groups = known(1);
    let mut held = Held::default();
    let page = vec![
        groups.send(1, 1, Text(3)),
        groups.send(2, 1, Change(3)),
        groups.send(3, 1, Text(2)),
        groups.send(4, 2, Text(1)),
    ];
    run(&mut groups, &mut held, page);
    assert_eq!(held.len(), 4);
    let page = vec![
        groups.send(5, 1, Change(2)),
        groups.send(6, 1, Text(3)),
        groups.send(7, 2, Invitation),
        groups.send(8, 2, Text(1)),
    ];
    let outcome = run(&mut groups, &mut held, page);
    assert_eq!(groups.history, ids([5, 2, 1, 3, 6, 7, 4, 8]));
    assert_eq!(outcome.ack, groups.history);
    assert_eq!(held.len(), 0);
}

#[test]
fn what_was_waiting_comes_in_from_the_oldest() {
    let read = |kinds: [Kind; 4]| {
        let mut groups = known(1);
        let mut held = Held::default();
        let page = (1..)
            .zip(kinds)
            .map(|(seq, kind)| groups.send(seq, 1, kind));
        let page = page.collect();
        run(&mut groups, &mut held, page);
        assert_eq!(held.len(), 0);
        groups.history
    };
    // Whichever change of the two explains each text.
    let history = read([Text(2), ChangeOfSuccessor(2), Text(2), List]);
    assert_eq!(history, ids([4, 2, 1, 3]));
    let history = read([Text(3), Change(3), Text(3), Change(2)]);
    assert_eq!(history, ids([4, 2, 1, 3]));
    let history = read([Change(3), Text(3), Text(2), Change(2)]);
    assert_eq!(history, ids([4, 1, 2, 3]));
}

#[test]
fn a_device_list_brings_in_a_change_and_what_follows_it() {
    let mut groups = known(1);
    groups.epochs.insert(2, 1);
    let mut held = Held::default();
    let page = vec![
        groups.send(1, 1, ChangeOfSuccessor(2)),
        groups.send(2, 1, Text(2)),
        // It arrives in another conversation.
        groups.send(3, 2, List),
        groups.send(4, 1, Text(2)),
    ];
    run(&mut groups, &mut held, page);
    assert_eq!(groups.history, ids([3, 1, 2, 4]));
    // A message is tried again only when it can be read.
    assert_eq!(groups.tries[&id(2)], 2);
}

#[test]
fn a_change_by_a_revoked_device_counts_if_somebody_wrote_after_it() {
    let read = |pages: &[&[Kind]]| {
        let mut groups = known(1);
        let mut held = Held::default();
        let mut seqs = 1..;
        for kinds in pages {
            let page = kinds.iter().zip(&mut seqs);
            let page = page.map(|(kind, seq)| groups.send(seq, 1, *kind));
            let page = page.collect();
            run(&mut groups, &mut held, page);
        }
        let refused: Vec<_> = groups.refused.into_iter().map(|(id, _)| id).collect();
        (groups.history, refused, held_ids(&held))
    };
    let nothing = || ids([]);
    let one = ChangeOfRevoked(2);
    let two = ChangeOfRevoked(3);
    let found = read(&[&[one, Text(2)]]);
    assert_eq!(found, (nothing(), nothing(), ids([1, 2])));
    let found = read(&[&[one, Text(2), Word(2)]]);
    assert_eq!(found, (ids([1, 2, 3]), nothing(), nothing()));
    // In whatever page each one comes.
    let found = read(&[&[Word(2)], &[Text(1), one], &[Text(2)]]);
    assert_eq!(found, (ids([2, 3, 1, 4]), nothing(), nothing()));
    // As many as it made, each with what was written after it: the next one
    // may take out who wrote that. Any other change comes too late.
    let found = read(&[&[one, Change(3), Text(2), two, Text(3)], &[Word(3)]]);
    assert_eq!(found, (ids([1, 3, 4, 5, 6]), ids([2]), nothing()));
    // But not those after the last word.
    let found = read(&[&[one, two, Text(3), Word(2)]]);
    assert_eq!(found, (ids([1, 4]), nothing(), ids([2, 3])));
    // The change of somebody else goes first in the same page.
    let found = read(&[&[one, Word(2), Change(2)]]);
    assert_eq!(found, (ids([3, 2]), ids([1]), nothing()));
}

#[test]
fn what_did_not_help_a_change_to_count_is_not_looked_at_again() {
    let mut groups = known(1);
    groups.epochs.insert(2, 1);
    let mut held = Held::default();
    let mut asked = |kinds: &[(u64, u8, Kind)]| {
        let page = kinds.iter();
        let page = page.map(|(seq, group, kind)| groups.send(*seq, *group, *kind));
        let page = page.collect();
        run(&mut groups, &mut held, page);
        std::mem::take(&mut groups.asked)
    };
    assert_eq!(asked(&[(1, 1, Text(2)), (2, 1, Text(2))]), []);
    assert_eq!(asked(&[(3, 1, ChangeOfRevoked(2))]), [3]);
    // The change, and what is new.
    assert_eq!(asked(&[(4, 1, Text(2)), (5, 1, Text(3))]), [3]);
    assert_eq!(asked(&[(6, 1, Text(1)), (7, 2, Text(2))]), []);
    // Another change, or a newer list, can make a difference for all of it.
    assert_eq!(asked(&[(8, 1, ChangeOfRevoked(3))]), [6]);
    assert_eq!(asked(&[(9, 2, List)]), [6]);
    // The second change is asked about when its turn comes.
    assert_eq!(asked(&[(10, 1, Word(2))]), [3, 2]);
}

#[test]
fn a_change_that_cannot_be_applied_in_the_end_stops_nobody() {
    /// It always finds the first one, and never accepts it.
    struct Never(usize);
    impl Receiver for Never {
        fn receive(&mut self, item: &EnvelopeItem) -> Result<Verdict, CliError> {
            self.0 += 1;
            let reason = match item.seq {
                1 => WaitReason::CommitterRevoked(0),
                _ => WaitReason::FutureEpoch(2),
            };
            Ok(Verdict::Waiting(Waiting {
                group: vec![1],
                known: true,
                change: item.seq == 1,
                reason,
            }))
        }
        fn discard(
            &mut self,
            _: &EnvelopeItem,
            _: Option<&[u8]>,
            _: &RejectReason,
        ) -> Result<(), CliError> {
            panic!("nothing is refused here")
        }
        fn to_follow(&mut self, _: &[u8], _: &[&EnvelopeItem]) -> Result<Vec<Vec<u8>>, CliError> {
            Ok(ids([1, 2]))
        }
    }
    let mut groups = known(1);
    let mut held = Held::default();
    let mut receiver = Never(0);
    for seq in 1..=300 {
        let mut page = vec![groups.send(seq, 1, Junk)].into();
        process_page(
            &mut page,
            &mut held,
            &mut receiver,
            &mut PageOutcome::default(),
        )
        .unwrap();
    }
    assert_eq!((receiver.0, held.len()), (300 + 300, 300));
}

#[test]
fn what_was_recorded_before_is_acknowledged_again() {
    let mut groups = known(1);
    let mut held = Held::default();
    let page = vec![groups.send(1, 1, Text(1)), groups.send(2, 1, Text(2))];
    run(&mut groups, &mut held, page.clone());
    let again = run(&mut groups, &mut held, page);
    assert_eq!((again.applied, again.ack), (0, ids([1])));
    // One that already waits is not tried again only because it came twice.
    assert_eq!(groups.tries[&id(2)], 1);
    assert_eq!(held.len(), 1);
}

#[test]
fn a_device_that_cannot_store_stops_and_keeps_what_it_did() {
    let mut groups = known(1);
    let mut held = Held::default();
    let page = vec![
        groups.send(1, 1, Text(1)),
        groups.send(2, 1, Text(1)),
        groups.send(3, 1, Text(1)),
    ];
    let mut page = page.into();
    groups.full_at = Some(id(2));
    let mut outcome = PageOutcome::default();
    let stop = process_page(&mut page, &mut held, &mut groups, &mut outcome).unwrap_err();
    let Stop::Failed(error) = stop else {
        panic!("no device is new");
    };
    assert_eq!(error.kind(), FailureKind::NoSpace);
    assert_eq!((outcome.applied, outcome.ack), (1, ids([1])));
    assert_eq!(groups.history, ids([1]));
    assert!(groups.refused.is_empty());
}

#[test]
fn a_page_stops_before_a_change_with_new_devices_and_goes_on_there() {
    let mut groups = known(1);
    let mut held = Held::default();
    let revoked = MAX_OPENED as u64;
    let mut page: Vec<_> = (1..=revoked)
        .map(|seq| groups.send(seq, 1, ChangeOfRevoked(2)))
        .collect();
    page.push(groups.send(revoked + 1, 1, Change(2)));
    page.push(groups.send(revoked + 2, 1, Text(2)));
    page.push(groups.send(revoked + 3, 1, Text(1)));
    let mut page = page.into();
    let mut outcome = PageOutcome::default();
    groups.new = Some(1);
    // It takes the place of nothing, and stopping does not count as a try.
    for _ in 0..=MAX_TRIES {
        let stop = process_page(&mut page, &mut held, &mut groups, &mut outcome).unwrap_err();
        assert!(matches!(stop, Stop::NewDevices), "{stop:?}");
        assert_eq!((page.len(), held.len()), (2, MAX_OPENED + 1));
    }
    assert!(outcome.ack.is_empty());
    groups.new = None;
    process_page(&mut page, &mut held, &mut groups, &mut outcome).unwrap();
    assert_eq!(groups.history, ids(revoked + 1..=revoked + 3));
    let old = |(_, reason): &(_, RejectReason)| *reason == RejectReason::OldEpoch(1);
    assert!(groups.refused.iter().all(old), "{:?}", groups.refused);
    assert_eq!((groups.refused.len(), held.len()), (MAX_OPENED, 0));
}

#[test]
fn a_change_outlasts_the_messages_that_depend_on_it() {
    let mut groups = known(1);
    let mut held = Held::default();
    let mut page = vec![groups.send(1, 1, ChangeOfSuccessor(2))];
    page.extend((2..=MAX_GROUP as u64 + 3).map(|seq| groups.send(seq, 1, Text(2))));
    let outcome = run(&mut groups, &mut held, page);
    assert_eq!(held.len(), MAX_GROUP);
    assert_eq!(over_limit(&groups), ids([2, 3, 4]));
    assert_eq!(outcome.ack, ids([2, 3, 4]));
    let page = vec![groups.send(1000, 1, List)];
    run(&mut groups, &mut held, page);
    assert_eq!(groups.history.len(), MAX_GROUP + 1);
    assert_eq!(groups.history[..3], ids([1000, 1, 5]));
}

#[test]
fn only_the_oldest_changes_are_set_apart() {
    let mut groups = known(1);
    let mut held = Held::default();
    let changes = KEPT_CHANGES as u64 + 2;
    let mut page: Vec<_> = (1..=changes)
        .map(|seq| groups.send(seq, 1, Change(3)))
        .collect();
    page.extend((changes + 1..=500).map(|seq| groups.send(seq, 1, Text(2))));
    page.push(groups.send(501, 1, Text(2)));
    page.push(groups.send(502, 1, Text(2)));
    page.push(groups.send(503, 1, Text(2)));
    run(&mut groups, &mut held, page);
    // The first changes stay, then the oldest of the rest goes.
    assert_eq!(over_limit(&groups), ids([65, 66, 67]));
}

#[test]
fn what_every_sync_has_to_open_again_has_little_room() {
    let mut groups = known(1);
    let mut held = Held::default();
    let mut page = vec![
        groups.send(1, 1, Text(2)),
        groups.send(2, 1, ListOfNewcomer),
        groups.send(3, 1, Change(3)),
    ];
    let changes = MAX_OPENED as u64 + 1;
    page.extend((4..4 + changes).map(|seq| match seq % 2 {
        0 => groups.send(seq, 1, ChangeOfSuccessor(2)),
        _ => groups.send(seq, 1, ChangeOfRevoked(2)),
    }));
    run(&mut groups, &mut held, page);
    // First what is not a change, then the newest changes. What waits for a
    // later epoch does not count.
    assert_eq!(over_limit(&groups), ids([2, 3 + changes]));
    assert_eq!(held.len(), 2 + MAX_OPENED);
}

#[test]
fn only_a_route_explains_the_list_of_a_newcomer() {
    let mut groups = known(1);
    let mut held = Held::default();
    let mut page = vec![groups.send(1, 1, ListOfNewcomer), groups.send(2, 1, List)];
    page.extend((3..=30).map(|seq| groups.send(seq, 1, Change(seq - 1))));
    page.push(groups.send(31, 1, Route));
    run(&mut groups, &mut held, page);
    assert_eq!((groups.tries[&id(1)], held.len()), (2, 0));
}

#[test]
fn what_waits_for_a_conversation_is_also_limited_by_its_size() {
    let mut groups = known(1);
    let mut held = Held::default();
    let size = MAX_GROUP_BYTES / 4;
    let mut page: Vec<_> = (1..=5)
        .map(|seq| groups.send_sized(seq, 1, ChangeOfSuccessor(2), size))
        .collect();
    page.push(groups.send_sized(6, 1, Text(2), size));
    run(&mut groups, &mut held, page);
    // With nothing else left, changes go too.
    assert_eq!(over_limit(&groups), ids([1, 6]));
    assert_eq!(held_ids(&held), ids([2, 3, 4, 5]));
}

#[test]
fn unknown_conversations_have_little_room() {
    let mut groups = known(1);
    let mut held = Held::default();
    let mut seq = 0;
    let mut next = |groups: &mut Groups, group, kind| {
        seq += 1;
        groups.send(seq, group, kind)
    };
    // More than any unknown one may have, and an older one than the fullest has.
    let page = (0..=MAX_UNKNOWN_GROUP).map(|_| next(&mut groups, 1, Text(2)));
    let mut page: Vec<_> = page.collect();
    page.push(next(&mut groups, 3, Text(1)));
    run(&mut groups, &mut held, page);
    let page = (0..MAX_UNKNOWN_GROUP + 1).map(|_| next(&mut groups, 2, Text(1)));
    let page = page.collect();
    run(&mut groups, &mut held, page);
    assert_eq!(over_limit(&groups), ids([67]));
    let page =
        (1..MAX_UNKNOWN - MAX_UNKNOWN_GROUP).map(|n| next(&mut groups, 3 + n as u8, Text(1)));
    let page = page.collect();
    run(&mut groups, &mut held, page);
    assert_eq!(held.len(), MAX_UNKNOWN_GROUP + 1 + MAX_UNKNOWN);
    assert_eq!(over_limit(&groups).len(), 1);
    let page = vec![next(&mut groups, 200, Text(1))];
    run(&mut groups, &mut held, page);
    // The oldest one of the unknown conversation that has the most.
    assert_eq!(over_limit(&groups), ids([67, 68]));
}

#[test]
fn all_that_waits_has_a_limit_too() {
    let mut groups = known(1);
    let mut held = Held::default();
    let each = MAX_WAITING as u64 / 4;
    let mut page = Vec::new();
    for group in 1..=4 {
        groups.epochs.insert(group, 1);
        let first = u64::from(group - 1) * each + 1;
        page.extend((first..first + each).map(|seq| groups.send(seq, group, Text(2))));
    }
    run(&mut groups, &mut held, page);
    assert_eq!((held.len(), groups.refused.len()), (MAX_WAITING, 0));
    // The conversation that has the most gives way, and no other.
    let page = vec![groups.send(5000, 4, Text(2))];
    run(&mut groups, &mut held, page);
    let refused = ids([3 * each + 1]);
    assert_eq!((held.len(), over_limit(&groups)), (MAX_WAITING, refused));

    let mut groups = known(1);
    let mut held = Held::default();
    let quarter = MAX_GROUP_BYTES / 4;
    // The second has the most bytes, and the third the most envelopes.
    let sizes = [
        (1, 3),
        (2, 4),
        (3, 1),
        (3, 1),
        (3, 1),
        (4, 3),
        (5, 3),
        (6, 1),
    ];
    for (seq, (group, quarters)) in (1..).zip(sizes) {
        assert!(groups.refused.is_empty());
        groups.epochs.insert(group, 1);
        let page = vec![groups.send_sized(seq, group, Text(2), quarters * quarter)];
        run(&mut groups, &mut held, page);
    }
    assert_eq!(over_limit(&groups), ids([2]));
}

#[test]
fn a_conversation_with_little_waiting_keeps_it_whatever_the_others_have() {
    let mut groups = known(1);
    let mut held = Held::default();
    let mut page = vec![groups.send(1, 1, Change(3)), groups.send(2, 1, Text(3))];
    // Only changes, of as many conversations as it takes.
    for seq in 3..MAX_WAITING as u64 + 100 {
        let group = 2 + (seq % 14) as u8;
        groups.epochs.insert(group, 1);
        page.push(groups.send(seq, group, Change(3)));
    }
    run(&mut groups, &mut held, page);
    assert_eq!(held.len(), MAX_WAITING);
    let page = vec![groups.send(5000, 1, Change(2))];
    run(&mut groups, &mut held, page);
    assert_eq!(groups.history, ids([5000, 1, 2]));
}

#[test]
fn an_envelope_is_not_tried_without_end() {
    let mut groups = known(1);
    let mut held = Held::default();
    let mut page = vec![groups.send(1, 1, ChangeOfSuccessor(9))];
    page.push(groups.send(2, 1, Text(1)));
    run(&mut groups, &mut held, page);
    assert_eq!(groups.tries[&id(1)], 1);

    // One that every list could explain, and none does.
    struct Never {
        tries: usize,
        /// The last envelope that is a route. The rest are messages.
        routes: u64,
    }
    impl Receiver for Never {
        fn receive(&mut self, item: &EnvelopeItem) -> Result<Verdict, CliError> {
            if item.seq > self.routes {
                return Ok(Verdict::Applied(StateChange::MessageReceived {
                    group_id: vec![1],
                    event_id: item.delivery_id.clone(),
                    body: Vec::new(),
                }));
            }
            if item.seq > 1 {
                return Ok(Verdict::Applied(StateChange::RosterUpdated {
                    group_id: vec![1],
                    peers: 1,
                }));
            }
            self.tries += 1;
            Ok(Verdict::Waiting(Waiting {
                group: vec![1],
                known: true,
                change: true,
                reason: WaitReason::ListsUnchecked,
            }))
        }
        fn discard(
            &mut self,
            _: &EnvelopeItem,
            _: Option<&[u8]>,
            _: &RejectReason,
        ) -> Result<(), CliError> {
            panic!("nothing is refused here")
        }
        fn to_follow(&mut self, _: &[u8], _: &[&EnvelopeItem]) -> Result<Vec<Vec<u8>>, CliError> {
            panic!("no change is of a revoked device")
        }
    }
    // Nor is it tried again when nothing new was applied.
    for (routes, tries) in [(50, usize::from(MAX_TRIES)), (2, 2)] {
        let mut held = Held::default();
        let mut receiver = Never { tries: 0, routes };
        let mut page = (1..=50).map(|seq| groups.send(seq, 1, List)).collect();
        process_page(
            &mut page,
            &mut held,
            &mut receiver,
            &mut PageOutcome::default(),
        )
        .unwrap();
        assert_eq!((receiver.tries, held.len()), (tries, 1));
    }
}

#[test]
fn a_change_keeps_its_tries_for_the_list_that_explains_it() {
    let mut groups = known(1);
    let mut held = Held::default();
    let mut page = vec![
        groups.send(1, 1, ChangeOfSuccessor(2)),
        groups.send(2, 1, Change(2)),
    ];
    page.extend((3..=30).map(|seq| groups.send(seq, 1, Text(2))));
    page.push(groups.send(31, 1, List));
    run(&mut groups, &mut held, page);
    assert_eq!((groups.tries[&id(1)], held.len()), (3, 0));
}

#[test]
fn what_waits_is_tried_once_more_with_what_it_was_not_tried_with() {
    let mut groups = known(1);
    let mut held = Held::default();
    let page = vec![
        groups.send(1, 1, ChangeOfSuccessor(2)),
        groups.send(2, 1, Text(2)),
    ];
    run(&mut groups, &mut held, page);
    assert!(!held.try_again(false));
    // The relay gives a list, which came in no envelope.
    assert!(held.try_again(true));
    run(&mut groups, &mut held, Vec::new());
    assert_eq!((groups.tries[&id(1)], held.len()), (2, 2));
    assert!(!held.try_again(false));

    // What came in the mailbox used up its tries before the list that helps.
    let last = 3 + u64::from(MAX_TRIES);
    let mut page: Vec<_> = (3..last).map(|seq| groups.send(seq, 1, Route)).collect();
    page.push(groups.send(last, 1, List));
    run(&mut groups, &mut held, page);
    let tries = usize::from(MAX_TRIES);
    assert_eq!((groups.tries[&id(1)], held.len()), (tries, 2));
    assert!(held.try_again(false));
    run(&mut groups, &mut held, Vec::new());
    assert_eq!((groups.tries[&id(1)], held.len()), (tries + 1, 0));
    assert_eq!(groups.history[last as usize - 2..], ids([1, 2]));
    assert!(!held.try_again(true));
}

const CONTEXT: MlsContext = MlsContext {
    message_epoch: Some(4),
    group_epoch: 4,
    own_leaf: 2,
    manifests_fresh: true,
    divided: false,
};

fn refused(error: MlsError, context: MlsContext) -> RejectReason {
    match classify_mls(error, &context) {
        Failure::Reject(reason) => reason,
        other => panic!("not refused: {other:?}"),
    }
}

fn waits(error: MlsError, context: MlsContext) -> WaitReason {
    match classify_mls(error, &context) {
        Failure::Wait(reason) => reason,
        other => panic!("does not wait: {other:?}"),
    }
}

fn by_policy(error: PolicyError) -> MlsError {
    MlsError::MlsRulesError(error.into_any_error())
}

fn failing() -> rusqlite::Error {
    rusqlite::Error::InvalidQuery
}

#[test]
fn a_message_of_an_epoch_to_come_waits_and_one_of_an_epoch_gone_does_not() {
    let at = |epoch| MlsContext {
        message_epoch: Some(epoch),
        ..CONTEXT
    };
    for error in [|| MlsError::InvalidEpoch, || MlsError::EpochNotFound] {
        assert_eq!(waits(error(), at(5)), WaitReason::FutureEpoch(5));
        assert_eq!(refused(error(), at(3)), RejectReason::OldEpoch(3));
        assert_eq!(refused(error(), at(4)), RejectReason::OldEpoch(4));
        // Unless it is a change that this device should have followed.
        let divided = MlsContext {
            divided: true,
            ..at(3)
        };
        assert_eq!(refused(error(), divided), RejectReason::Divided(3));
    }
    // Whatever else is wrong with it is known when its epoch arrives.
    let forbidden = by_policy(PolicyError::ExternalCommit);
    assert_eq!(waits(forbidden, at(9)), WaitReason::FutureEpoch(9));
}

#[test]
fn a_forbidden_change_is_refused_once_the_lists_are_checked() {
    let unchecked = MlsContext {
        manifests_fresh: false,
        ..CONTEXT
    };
    let below = |blocking| PolicyError::UnauthorizedCommitter {
        committer: 3,
        blocking,
        direction: CommitDirection::Receive,
    };
    let forbidden: [fn() -> MlsError; 5] = [
        || by_policy(PolicyError::MissingPolicy),
        || by_policy(PolicyError::UnsupportedVersion(9)),
        || by_policy(PolicyError::Extension("cut".into())),
        || {
            by_policy(PolicyError::RevokedLeafNotRemoved {
                committer: 3,
                revoked: 1,
                direction: CommitDirection::Receive,
            })
        },
        || {
            by_policy(PolicyError::UnauthorizedCommitter {
                committer: 3,
                blocking: CONTEXT.own_leaf,
                direction: CommitDirection::Receive,
            })
        },
    ];
    for error in forbidden {
        let reason = refused(error(), CONTEXT);
        assert!(matches!(reason, RejectReason::Policy(_)), "{reason:?}");
        assert_eq!(waits(error(), unchecked), WaitReason::ListsUnchecked);
    }
    // What shows that it came before its revocation can always arrive too.
    for context in [CONTEXT, unchecked] {
        let revoked = PolicyError::RevokedCommitter {
            committer: 1,
            direction: CommitDirection::Receive,
        };
        let reason = waits(by_policy(revoked), context);
        assert_eq!(reason, WaitReason::CommitterRevoked(1));
    }
    // The list that revokes another device can always arrive.
    for context in [CONTEXT, unchecked] {
        let reason = waits(by_policy(below(1)), context);
        assert_eq!(reason, WaitReason::CommitterBlocked(1));
    }
}

#[test]
fn a_change_that_nobody_could_make_is_refused_at_once() {
    // No list makes it valid.
    for manifests_fresh in [false, true] {
        for error in [
            by_policy(PolicyError::ExternalCommit),
            by_policy(PolicyError::ForbiddenProposal {
                committer: 0,
                found: "a proposal of type 4".into(),
                direction: CommitDirection::Receive,
            }),
            MlsError::ProposalNotFound,
        ] {
            let context = MlsContext {
                manifests_fresh,
                ..CONTEXT
            };
            let reason = refused(error, context);
            assert!(matches!(reason, RejectReason::Policy(_)), "{reason:?}");
        }
    }
}

#[test]
fn a_failure_of_this_device_says_nothing_of_the_envelope() {
    let any = || failing().to_string();
    #[derive(Debug, thiserror::Error)]
    #[error("{0}")]
    struct Stored(String);
    impl IntoAnyError for Stored {
        fn into_dyn_error(self) -> Result<Box<dyn std::error::Error + Send + Sync>, Self> {
            Ok(Box::new(self))
        }
    }
    let later = MlsContext {
        message_epoch: Some(9),
        ..CONTEXT
    };
    for error in [
        MlsError::GroupStorageError(Stored(any()).into_any_error()),
        MlsError::KeyPackageRepoError(Stored(any()).into_any_error()),
        MlsError::PskStoreError(Stored(any()).into_any_error()),
        by_policy(PolicyError::Storage(failing())),
    ] {
        let failure = classify_mls(error, &later);
        let Failure::Local(error) = failure else {
            panic!("not of this device: {failure:?}");
        };
        assert_eq!(error.kind(), FailureKind::Storage);
    }
    let error = MlsError::KeyPackageRepoError(Stored(any()).into_any_error());
    assert!(matches!(
        classify_join(JoinError::Mls(error)),
        Failure::Local(_)
    ));
    for error in [
        ClientError::Sqlite(failing()),
        ClientError::Identity(IdentityError::Random),
    ] {
        let failure = classify_client("list", RejectReason::Manifest)(error);
        assert!(matches!(failure, Failure::Local(_)), "{failure:?}");
    }
    for error in [
        CliError::NoSpace("full".into()),
        CliError::Internal("no".into()),
    ] {
        assert!(matches!(Failure::from(error), Failure::Local(_)));
    }
}

#[test]
fn the_rest_is_refused_by_its_name() {
    assert_eq!(
        refused(MlsError::InvalidFutureGeneration(2000), CONTEXT),
        RejectReason::TooFarAhead { epoch: 4 }
    );
    for (error, name) in [
        (MlsError::InvalidSignature, "InvalidSignature"),
        (
            MlsError::CantProcessMessageFromSelf,
            "CantProcessMessageFromSelf",
        ),
    ] {
        assert_eq!(refused(error, CONTEXT), RejectReason::Mls(name.into()));
    }
    let reason = waits(MlsError::GroupNotFound, CONTEXT);
    assert_eq!(reason, WaitReason::UnknownGroup);
    // Its epoch has the same number, and other keys.
    assert_eq!(
        refused(MlsError::InvalidMembershipTag, CONTEXT),
        RejectReason::Divided(4)
    );
}

#[test]
fn an_invitation_that_cannot_be_used_is_refused() {
    for error in [
        JoinError::Mls(MlsError::WelcomeKeyPackageNotFound),
        JoinError::GroupIdLength(GROUP_ID_LEN + 1),
        JoinError::KnownGroup,
    ] {
        let failure = classify_join(error);
        assert!(
            matches!(failure, Failure::Reject(RejectReason::Invitation(_))),
            "{failure:?}"
        );
    }
}

#[test]
fn a_list_of_somebody_unknown_waits_for_their_route() {
    let failure = classify_client("list", RejectReason::Manifest)(ClientError::UnknownIdentity);
    assert!(matches!(
        failure,
        Failure::Wait(WaitReason::UnknownIdentity)
    ));
    let mismatch = ClientError::ContactRootMismatch {
        identity: "somebody".into(),
    };
    let failure = classify_client("roster", RejectReason::Content)(mismatch);
    assert!(matches!(failure, Failure::Reject(RejectReason::Content(_))));
}
