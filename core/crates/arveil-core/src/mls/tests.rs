//! M0.5 integration tests (issue #18): 1:1 and 3-member groups, Add and
//! Remove, application messages, policy enforcement, transactional units.

use mls_rs::error::MlsError;
use mls_rs::group::{CommitBuilder, ReceivedMessage};
use mls_rs::{ExtensionList, MlsMessage, client_builder::MlsConfig, group::Group};
use mls_rs_core::group::GroupStateStorage;

use super::*;
use crate::storage::SharedConn;

struct Peer<C: MlsConfig> {
    conn: SharedConn,
    identity: MlsIdentity,
    engine: Engine<C>,
}

fn peer(name: &str) -> Peer<impl MlsConfig> {
    let conn = SharedConn::open_in_memory().unwrap();
    let identity = MlsIdentity::generate(name).unwrap();
    let engine = open(conn.clone(), identity.clone());
    Peer {
        conn,
        identity,
        engine,
    }
}

fn decrypt<C: MlsConfig>(group: &mut Group<C>, msg: MlsMessage) -> Vec<u8> {
    match group.process_incoming_message(msg).unwrap() {
        ReceivedMessage::ApplicationMessage(m) => m.data().to_vec(),
        other => panic!("expected application message, got {other:?}"),
    }
}

#[test]
fn one_to_one_group_exchanges_messages_both_ways() {
    let alice = peer("alice");
    let bob = peer("bob");

    let mut g_alice = alice.engine.create_group().unwrap();
    let commit = g_alice
        .commit_builder()
        .add_member(bob.engine.key_package().unwrap())
        .unwrap()
        .build()
        .unwrap();
    g_alice.apply_pending_commit().unwrap();
    let mut g_bob = bob.engine.join(&commit.welcome_messages[0]).unwrap();

    let m = g_alice
        .encrypt_application_message(b"hi bob", Default::default())
        .unwrap();
    assert_eq!(decrypt(&mut g_bob, m), b"hi bob");

    let m = g_bob
        .encrypt_application_message(b"hi alice", Default::default())
        .unwrap();
    assert_eq!(decrypt(&mut g_alice, m), b"hi alice");
    assert_eq!(g_alice.current_epoch(), 1);
    assert_eq!(g_bob.current_epoch(), 1);
}

#[test]
fn three_member_group_add_then_remove() {
    let alice = peer("alice");
    let bob = peer("bob");
    let carol = peer("carol");

    let mut g_alice = alice.engine.create_group().unwrap();
    let commit = g_alice
        .commit_builder()
        .add_member(bob.engine.key_package().unwrap())
        .unwrap()
        .add_member(carol.engine.key_package().unwrap())
        .unwrap()
        .build()
        .unwrap();
    g_alice.apply_pending_commit().unwrap();
    assert_eq!(
        commit.welcome_messages.len(),
        1,
        "one Welcome covers both joiners"
    );
    let mut g_bob = bob.engine.join(&commit.welcome_messages[0]).unwrap();
    let mut g_carol = carol.engine.join(&commit.welcome_messages[0]).unwrap();
    assert_eq!(g_alice.roster().members().len(), 3);

    let m = g_alice
        .encrypt_application_message(b"to all", Default::default())
        .unwrap();
    assert_eq!(decrypt(&mut g_bob, m.clone()), b"to all");
    assert_eq!(decrypt(&mut g_carol, m), b"to all");

    // Remove carol (leaf 2). Alice is the only authorized committer.
    let carol_index = g_carol.current_member_index();
    let commit = g_alice
        .commit_builder()
        .remove_member(carol_index)
        .unwrap()
        .build()
        .unwrap();
    g_alice.apply_pending_commit().unwrap();
    g_bob
        .process_incoming_message(commit.commit_message.clone())
        .unwrap();
    assert_eq!(g_alice.current_epoch(), 2);
    assert_eq!(g_bob.current_epoch(), 2);
    assert_eq!(g_alice.roster().members().len(), 2);

    // Carol learns she was removed; a message from the new epoch is not for her.
    g_carol
        .process_incoming_message(commit.commit_message)
        .unwrap();
    let m = g_alice
        .encrypt_application_message(b"after removal", Default::default())
        .unwrap();
    assert_eq!(decrypt(&mut g_bob, m.clone()), b"after removal");
    assert!(
        g_carol.process_incoming_message(m).is_err(),
        "a removed member cannot read the new epoch (I-06)"
    );
}

#[test]
fn replacement_device_joins_with_fresh_keys_and_only_reads_the_new_epoch() {
    let coordinator = peer("coordinator");
    let lost = peer("old-device");
    let replacement = peer("replacement-device");
    let mut group = coordinator.engine.create_group().unwrap();
    let initial = group
        .commit_builder()
        .add_member(lost.engine.key_package().unwrap())
        .unwrap()
        .build()
        .unwrap();
    group.apply_pending_commit().unwrap();
    let mut old_group = lost.engine.join(&initial.welcome_messages[0]).unwrap();
    let before = group
        .encrypt_application_message(b"old epoch", Default::default())
        .unwrap();

    // Group-level building block for #137. Peer authorization belongs to the application.
    let replace = group
        .commit_builder()
        .remove_member(old_group.current_member_index())
        .unwrap()
        .add_member(replacement.engine.key_package().unwrap())
        .unwrap()
        .build()
        .unwrap();
    group.apply_pending_commit().unwrap();
    let welcome = &replace.welcome_messages[0];
    assert!(lost.engine.join(welcome).is_err());
    let mut new_group = replacement.engine.join(welcome).unwrap();
    assert!(new_group.process_incoming_message(before).is_err());

    let after = group
        .encrypt_application_message(b"after rejoin", Default::default())
        .unwrap();
    assert!(old_group.process_incoming_message(after.clone()).is_err());
    assert_eq!(decrypt(&mut new_group, after), b"after rejoin");
    let reply = new_group
        .encrypt_application_message(b"received", Default::default())
        .unwrap();
    assert_eq!(decrypt(&mut group, reply), b"received");
}

#[test]
fn unauthorized_commit_is_refused_by_every_member() {
    let alice = peer("alice");
    let bob = peer("bob");
    let carol = peer("carol");

    let mut g_alice = alice.engine.create_group().unwrap();
    let commit = g_alice
        .commit_builder()
        .add_member(bob.engine.key_package().unwrap())
        .unwrap()
        .add_member(carol.engine.key_package().unwrap())
        .unwrap()
        .build()
        .unwrap();
    g_alice.apply_pending_commit().unwrap();
    let mut g_bob = bob.engine.join(&commit.welcome_messages[0]).unwrap();
    let mut g_carol = carol.engine.join(&commit.welcome_messages[0]).unwrap();

    // Bob's own client refuses to produce the commit (Send direction).
    let err = g_bob.commit_builder().build().unwrap_err().to_string();
    assert!(
        err.contains("only the lowest active leaf may commit"),
        "got: {err}"
    );

    // A forged commit from bob, built by a client without rules, is refused
    // by alice and carol (Receive direction) with the epoch unchanged.
    let rogue = rogue_commit_from(&bob, &commit.welcome_messages[0]);
    for (name, g) in [("alice", &mut g_alice), ("carol", &mut g_carol)] {
        let before = g.current_epoch();
        let err = g
            .process_incoming_message(rogue.clone())
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("only the lowest active leaf may commit"),
            "{name}: {err}"
        );
        assert_eq!(g.current_epoch(), before, "{name}: epoch must not move");
    }
}

/// Mark a device id revoked in a peer's store, the way an accepted manifest
/// does, so its policy sees the revocation (M2.4).
fn mark_revoked<C: MlsConfig>(p: &Peer<C>, device: &[u8]) {
    p.conn
        .lock()
        .execute_batch(crate::client::CLIENT_SCHEMA)
        .unwrap();
    p.conn
        .lock()
        .execute(
            "INSERT INTO identity_devices (device_id, credential_hash, revoked) VALUES (?1, X'00', 1)",
            [device],
        )
        .unwrap();
}

#[test]
fn the_successor_removes_a_revoked_committer_and_everyone_accepts() {
    let alice = peer("alice");
    let bob = peer("bob");
    let carol = peer("carol");

    let mut g_alice = alice.engine.create_group().unwrap();
    let commit = g_alice
        .commit_builder()
        .add_member(bob.engine.key_package().unwrap())
        .unwrap()
        .add_member(carol.engine.key_package().unwrap())
        .unwrap()
        .build()
        .unwrap();
    g_alice.apply_pending_commit().unwrap();
    let mut g_bob = bob.engine.join(&commit.welcome_messages[0]).unwrap();
    let mut g_carol = carol.engine.join(&commit.welcome_messages[0]).unwrap();

    // Alice (leaf 0) is revoked. Bob and carol learn it from a manifest.
    for p in [&bob.conn, &carol.conn] {
        p.lock()
            .execute_batch(crate::client::CLIENT_SCHEMA)
            .unwrap();
        p.lock()
            .execute(
                "INSERT INTO identity_devices (device_id, credential_hash, revoked) VALUES (?1, X'00', 1)",
                [b"alice".as_slice()],
            )
            .unwrap();
    }

    // Bob, the lowest leaf that is not revoked, may commit only if the same
    // commit removes alice.
    let err = g_bob.commit_builder().build().unwrap_err().to_string();
    assert!(
        err.contains("must also remove the revoked leaf 0"),
        "got: {err}"
    );

    let removal = g_bob
        .commit_builder()
        .remove_member(0)
        .unwrap()
        .build()
        .unwrap();
    g_bob.apply_pending_commit().unwrap();
    match g_carol
        .process_incoming_message(removal.commit_message.clone())
        .unwrap()
    {
        ReceivedMessage::Commit(c) => assert_eq!(c.committer, 1),
        other => panic!("expected a commit, got {other:?}"),
    }
    assert_eq!(g_bob.current_epoch(), g_carol.current_epoch());
    assert_eq!(g_bob.roster().members().len(), 2);

    // Carol (leaf 2) is still not the committer while bob holds leaf 1.
    let err = g_carol.commit_builder().build().unwrap_err().to_string();
    assert!(
        err.contains("only the lowest active leaf may commit"),
        "got: {err}"
    );

    // And a device that nobody revoked cannot be displaced by removing it.
    mark_revoked(&carol, b"nobody");
    let err = g_carol
        .commit_builder()
        .remove_member(1)
        .unwrap()
        .build()
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("only the lowest active leaf may commit"),
        "got: {err}"
    );
}

/// Mark a member of one conversation as retired, as its identity's list does.
fn mark_member_revoked<C: MlsConfig>(p: &Peer<C>, group: &[u8], device: &[u8]) {
    let conn = p.conn.lock();
    conn.execute("INSERT INTO conversations (group_id) VALUES (?1)", [group])
        .unwrap();
    conn.execute(
        "INSERT INTO peers (group_id, device_id, peer_identity, credential_hash, root_public, revoked)
         VALUES (?1, ?2, X'01', X'02', X'03', 1)",
        [group, device],
    )
    .unwrap();
}

#[test]
fn a_device_retired_in_one_conversation_still_coordinates_another() {
    let alice = peer("alice");
    let bob = peer("bob");
    let carol = peer("carol");
    let start = || {
        let mut group = alice.engine.create_group().unwrap();
        let commit = group
            .commit_builder()
            .add_member(bob.engine.key_package().unwrap())
            .unwrap()
            .add_member(carol.engine.key_package().unwrap())
            .unwrap()
            .build()
            .unwrap();
        group.apply_pending_commit().unwrap();
        let welcome = &commit.welcome_messages[0];
        (
            bob.engine.join(welcome).unwrap(),
            carol.engine.join(welcome).unwrap(),
        )
    };
    let (mut bob_first, mut carol_first) = start();
    let (mut bob_second, mut carol_second) = start();
    for p in [&bob, &carol] {
        mark_member_revoked(p, bob_first.group_id(), b"alice");
    }

    // In the first conversation bob comes next and may remove her.
    let removal = |group: &mut Group<_>| {
        group
            .commit_builder()
            .remove_member(0)
            .unwrap()
            .build()
            .map(|commit| commit.commit_message)
    };
    let commit = removal(&mut bob_first).unwrap();
    carol_first.process_incoming_message(commit).unwrap();

    // In the second one she keeps her place, whoever asks.
    let err = removal(&mut bob_second).unwrap_err().to_string();
    assert!(
        err.contains("leaf 0 is lower and not known to be revoked"),
        "got: {err}"
    );
    let bob_second_id = bob_second.group_id().to_vec();
    mark_member_revoked(&bob, &bob_second_id, b"alice");
    let commit = removal(&mut bob_second).unwrap();
    let err = carol_second
        .process_incoming_message(commit)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("leaf 0 is lower and not known to be revoked"),
        "got: {err}"
    );
}

/// The policy did not let it because a revoked device made it.
fn is_from_revoked<T>(outcome: Result<T, MlsError>) -> bool {
    match outcome {
        Err(MlsError::MlsRulesError(error)) => matches!(
            error.inner_dyn_error().downcast_ref::<PolicyError>(),
            Some(PolicyError::RevokedCommitter { committer: 0, .. })
        ),
        _ => false,
    }
}

#[test]
fn a_change_by_a_revoked_device_is_accepted_only_as_one_from_before() {
    let [alice, bob, carol] = ["alice", "bob", "carol"].map(peer);
    let id = stored_group(&alice, &[&bob, &carol]);
    let mut of_alice = alice.engine.load_group(&id).unwrap();
    let change = of_alice.commit_builder().build().unwrap().commit_message;
    mark_revoked(&bob, b"alice");
    let mut group = bob.engine.load_group(&id).unwrap();
    assert!(is_from_revoked(
        group.process_incoming_message(change.clone())
    ));
    assert_eq!(group.current_epoch(), 1);

    let mut before = bob.engine.load_group_before_revocations(&id).unwrap();
    before.process_incoming_message(change).unwrap();
    assert_eq!(before.current_epoch(), 2);
    // Any other rule is the same.
    let mut rogue = without_rules(&carol).load_group(&id).unwrap();
    let change = rogue.commit_builder().build().unwrap().commit_message;
    let mut before = bob.engine.load_group_before_revocations(&id).unwrap();
    let error = before.process_incoming_message(change).unwrap_err();
    let error = error.to_string();
    assert!(
        error.contains("must also remove the revoked leaf 0"),
        "{error}"
    );

    // One that was not next to change the group is refused for that.
    mark_revoked(&carol, b"bob");
    let mut rogue = without_rules(&bob).load_group(&id).unwrap();
    let change = rogue.commit_builder().build().unwrap().commit_message;
    let mut of_carol = carol.engine.load_group(&id).unwrap();
    let error = of_carol.process_incoming_message(change).unwrap_err();
    let error = error.to_string();
    assert!(error.contains("leaf 1 refused"), "{error}");
    assert!(error.contains("leaf 0"), "{error}");

    // Nor does a device that knows that it was revoked make one.
    mark_revoked(&alice, b"alice");
    let mut of_alice = alice.engine.load_group(&id).unwrap();
    assert!(is_from_revoked(of_alice.commit_builder().build()));
}

/// A client with the identity, the keys and the groups of a peer, and with
/// *default* rules. Simulates a dishonest or buggy client.
fn without_rules<C: MlsConfig>(peer: &Peer<C>) -> mls_rs::Client<impl MlsConfig + use<C>> {
    use mls_rs::identity::basic::BasicIdentityProvider;
    use mls_rs_crypto_rustcrypto::RustCryptoProvider;

    mls_rs::Client::builder()
        .identity_provider(BasicIdentityProvider)
        .crypto_provider(RustCryptoProvider::default())
        .key_package_repo(store::SqliteKeyPackageStore::new(peer.conn.clone()))
        .group_state_storage(store::SqliteGroupStore::new(peer.conn.clone()))
        .psk_store(store::SqlitePskStore::new(peer.conn.clone()))
        .extension_type(policy::GROUP_POLICY_EXTENSION_TYPE)
        .signing_identity(
            peer.identity.signing_identity.clone(),
            peer.identity.secret.clone(),
            CIPHERSUITE,
        )
        .build()
}

/// A commit that bob, joined from the same Welcome, may not make.
fn rogue_commit_from<C: MlsConfig>(bob: &Peer<C>, welcome: &MlsMessage) -> MlsMessage {
    let (mut g, _) = without_rules(bob).join_group(None, welcome, None).unwrap();
    g.commit_builder().build().unwrap().commit_message
}

/// A group that the first peer starts with the others and all of them keep.
fn stored_group<C: MlsConfig>(first: &Peer<C>, others: &[&Peer<C>]) -> Vec<u8> {
    let mut group = first.engine.create_group().unwrap();
    let mut commit = group.commit_builder();
    for other in others {
        let package = other.engine.key_package().unwrap();
        commit = commit.add_member(package).unwrap();
    }
    let commit = commit.build().unwrap();
    group.apply_pending_commit().unwrap();
    group.write_to_storage().unwrap();
    for other in others {
        let mut joined = other.engine.join(&commit.welcome_messages[0]).unwrap();
        joined.write_to_storage().unwrap();
    }
    group.group_id().to_vec()
}

/// Who is in a group, by leaf, and whether it still has its policy.
fn members<C: MlsConfig>(group: &Group<C>) -> (Vec<String>, bool) {
    let policy = group.context().extensions.get_as::<GroupPolicy>().unwrap();
    let members = group.roster().members().into_iter().map(|member| {
        let name = member.signing_identity.credential.as_basic().unwrap();
        String::from_utf8(name.identifier.clone()).unwrap()
    });
    (members.collect(), policy.is_some())
}

/// Bob proposes to change the group in every way he can.
fn proposals_of_bob(bob: &mut Group<impl MlsConfig>, newcomer: MlsMessage) -> [MlsMessage; 4] {
    [
        bob.propose_add(newcomer, Vec::new()),
        bob.propose_remove(2, Vec::new()),
        bob.propose_update(Vec::new()),
        bob.propose_group_context_extensions(ExtensionList::new(), Vec::new()),
    ]
    .map(Result::unwrap)
}

#[test]
fn a_change_has_only_what_its_committer_decides() {
    let [alice, bob, carol, dave, erin] = ["alice", "bob", "carol", "dave", "erin"].map(peer);
    let id = stored_group(&alice, &[&bob, &carol]);
    let mut of_bob = bob.engine.load_group(&id).unwrap();
    let mut of_alice = alice.engine.load_group(&id).unwrap();
    for proposal in proposals_of_bob(&mut of_bob, dave.engine.key_package().unwrap()) {
        of_alice.process_incoming_message(proposal).unwrap();
    }
    let change = of_alice
        .commit_builder()
        .add_member(erin.engine.key_package().unwrap())
        .unwrap()
        .build()
        .unwrap();
    of_alice.apply_pending_commit().unwrap();
    let expected = (
        ["alice", "bob", "carol", "erin"].map(String::from).to_vec(),
        true,
    );
    assert_eq!(members(&of_alice), expected);
    // It is the same for who knows of the proposals and for who does not.
    let mut of_carol = carol.engine.load_group(&id).unwrap();
    for group in [&mut of_bob, &mut of_carol] {
        let change = change.commit_message.clone();
        group.process_incoming_message(change).unwrap();
        assert_eq!(members(group), expected);
    }
}

#[test]
fn what_an_earlier_version_kept_of_a_proposal_is_left_behind() {
    let [alice, bob, carol, dave] = ["alice", "bob", "carol", "dave"].map(peer);
    let id = stored_group(&alice, &[&bob, &carol]);
    let mut of_bob = bob.engine.load_group(&id).unwrap();
    let proposals = proposals_of_bob(&mut of_bob, dave.engine.key_package().unwrap());
    of_bob.write_to_storage().unwrap();
    for member in [&alice, &carol] {
        let mut group = member.engine.load_group(&id).unwrap();
        for proposal in proposals.clone() {
            group.process_incoming_message(proposal).unwrap();
        }
        group.write_to_storage().unwrap();
    }
    // MLS lets nobody write while there is a proposal.
    for member in [&alice, &bob, &carol] {
        let mut group = member.engine.load_group(&id).unwrap();
        let text = group.encrypt_application_message(b"hi", Default::default());
        assert!(text.is_ok(), "{:?}", text.err());
    }
    let mut group = alice.engine.load_group(&id).unwrap();
    let change = group.commit_builder().build().unwrap();
    assert!(change.unused_proposals.is_empty());
    group.apply_pending_commit().unwrap();
    let expected = (["alice", "bob", "carol"].map(String::from).to_vec(), true);
    assert_eq!(members(&group), expected);
}

/// A change with something else in it than members to add or remove.
fn with<'a, C: MlsConfig>(
    what: &str,
    commit: CommitBuilder<'a, C>,
    epoch: u64,
) -> CommitBuilder<'a, C> {
    let policy = |leaf| {
        let mut extensions = ExtensionList::new();
        extensions
            .set_from(GroupPolicy::lowest_active_leaf(leaf))
            .unwrap();
        extensions
    };
    match what {
        "no policy" => commit.set_group_context_ext(ExtensionList::new()),
        "another policy" => commit.set_group_context_ext(policy(1)),
        "the same policy" => commit.set_group_context_ext(policy(0)),
        "a shared key" => commit.add_resumption_psk(epoch),
        "another group" => commit.reinit(
            None,
            mls_rs::ProtocolVersion::MLS_10,
            CIPHERSUITE,
            policy(0),
        ),
        other => panic!("{other}"),
    }
    .unwrap()
}

/// The policy did not let it because of what the change has.
fn is_forbidden<T>(outcome: Result<T, MlsError>) -> bool {
    match outcome {
        Err(MlsError::MlsRulesError(error)) => matches!(
            error.inner_dyn_error().downcast_ref::<PolicyError>(),
            Some(PolicyError::ForbiddenProposal { .. })
        ),
        _ => false,
    }
}

#[test]
fn a_change_with_anything_else_in_it_is_neither_made_nor_accepted() {
    for what in [
        "no policy",
        "another policy",
        "the same policy",
        "a shared key",
        "another group",
    ] {
        let [alice, bob] = ["alice", "bob"].map(peer);
        let id = stored_group(&alice, &[&bob]);
        let mut own = alice.engine.load_group(&id).unwrap();
        let epoch = own.current_epoch();
        let made = with(what, own.commit_builder(), epoch).build();
        assert!(is_forbidden(made), "{what}: made");
        assert!(!own.has_pending_commit(), "{what}");

        let mut rogue = without_rules(&alice).load_group(&id).unwrap();
        let change = with(what, rogue.commit_builder(), epoch).build().unwrap();
        let mut group = bob.engine.load_group(&id).unwrap();
        let before = members(&group);
        let accepted = group.process_incoming_message(change.commit_message);
        assert!(is_forbidden(accepted), "{what}: accepted");
        assert_eq!((group.current_epoch(), members(&group)), (epoch, before));
    }
}

#[test]
fn a_change_that_names_a_proposal_sent_before_is_refused() {
    let [alice, bob, carol] = ["alice", "bob", "carol"].map(peer);
    let id = stored_group(&alice, &[&bob, &carol]);
    // Whose proposal it was makes no difference: somebody may not have it.
    for own in [false, true] {
        let mut rogue = without_rules(&alice).load_group(&id).unwrap();
        let mut of_bob = without_rules(&bob).load_group(&id).unwrap();
        let proposer = if own { &mut rogue } else { &mut of_bob };
        let proposal = proposer.propose_remove(2, Vec::new()).unwrap();
        let mut knows = bob.engine.load_group(&id).unwrap();
        if !own {
            rogue.process_incoming_message(proposal.clone()).unwrap();
        }
        knows.process_incoming_message(proposal).unwrap();
        let change = rogue.commit_builder().build().unwrap().commit_message;
        assert!(is_forbidden(knows.process_incoming_message(change.clone())));
        let mut group = carol.engine.load_group(&id).unwrap();
        let error = group.process_incoming_message(change).unwrap_err();
        assert!(matches!(error, MlsError::ProposalNotFound), "{error:?}");
    }
}

#[test]
fn what_a_change_has_is_judged_before_who_makes_it() {
    let [alice, bob, carol] = ["alice", "bob", "carol"].map(peer);
    let id = stored_group(&alice, &[&bob, &carol]);
    let mut of_carol = carol.engine.load_group(&id).unwrap();
    // It would not be valid from the coordinator either.
    let mut rogue = without_rules(&bob).load_group(&id).unwrap();
    let change = with("no policy", rogue.commit_builder(), 0)
        .build()
        .unwrap();
    assert!(is_forbidden(
        of_carol.process_incoming_message(change.commit_message)
    ));

    // The successor has to remove by itself the device before its own.
    mark_revoked(&bob, b"alice");
    let mut of_bob = bob.engine.load_group(&id).unwrap();
    let proposal = of_carol.propose_remove(0, Vec::new()).unwrap();
    of_bob.process_incoming_message(proposal).unwrap();
    let error = of_bob.commit_builder().build().unwrap_err().to_string();
    assert!(
        error.contains("must also remove the revoked leaf 0"),
        "{error}"
    );
}

#[test]
fn a_kind_of_proposal_of_ones_own_is_no_exception() {
    use mls_rs::group::Sender;
    use mls_rs::group::proposal::{CustomProposal, Proposal, ProposalType};
    use mls_rs::mls_rules::{CommitDirection, ProposalBundle, ProposalSource};
    use mls_rs_codec::MlsDecode;

    // The library itself refuses them, while no member says it knows them.
    let by_reference = ProposalSource::mls_decode(&mut &[2, 1, 7][..]).unwrap();
    for (source, sent) in [(ProposalSource::ByValue, None), (by_reference, Some(0))] {
        for direction in [CommitDirection::Send, CommitDirection::Receive] {
            let custom = CustomProposal::new(ProposalType::new(0xF001), Vec::new());
            let mut proposals = ProposalBundle::default();
            proposals.add(Proposal::Custom(custom), Sender::Member(0), source.clone());
            let decided = policy::decided_by(0, direction, proposals);
            if direction == CommitDirection::Send && sent.is_some() {
                assert_eq!(decided.map(|left| left.length()).ok(), sent);
            } else {
                assert!(matches!(
                    decided,
                    Err(PolicyError::ForbiddenProposal { .. })
                ));
            }
        }
    }
}

#[test]
fn nobody_joins_by_their_own_means() {
    let [alice, bob, dave] = ["alice", "bob", "dave"].map(peer);
    let id = stored_group(&alice, &[&bob]);
    let mut group = bob.engine.load_group(&id).unwrap();
    let info = group.group_info_message_allowing_ext_commit(true).unwrap();
    let joining = without_rules(&dave).external_commit_builder().unwrap();
    let (_, change) = joining.build(info).unwrap();
    let error = group.process_incoming_message(change).unwrap_err();
    assert!(error.to_string().contains("external commits"), "{error}");
}

#[test]
fn group_without_policy_fails_closed() {
    let alice = peer("alice");
    let bob = peer("bob");
    let mut g = alice.engine.create_group_without_policy().unwrap();
    let err = g
        .commit_builder()
        .add_member(bob.engine.key_package().unwrap())
        .unwrap()
        .build()
        .unwrap_err()
        .to_string();
    assert!(err.contains("no Arveil policy extension"), "got: {err}");
}

#[test]
fn an_invitation_is_kept_only_under_an_identifier_of_its_own() {
    let alice = peer("alice");
    let bob = peer("bob");
    let stored = |id: &[u8]| {
        store::SqliteGroupStore::new(bob.conn.clone())
            .state(id)
            .unwrap()
    };
    let invite = |group: &mut Group<_>| {
        let package = bob.engine.key_package().unwrap();
        let commit = group.commit_builder().add_member(package).unwrap();
        let commit = commit.build().unwrap();
        group.apply_pending_commit().unwrap();
        commit.welcome_messages[0].clone()
    };
    for length in [0, 1, GROUP_ID_LEN - 1, GROUP_ID_LEN + 1] {
        let id = vec![7; length];
        let mut group = alice.engine.create_group_named(id.clone()).unwrap();
        let error = bob.engine.join(&invite(&mut group)).err().unwrap();
        assert!(matches!(error, JoinError::GroupIdLength(found) if found == length));
        assert!(stored(&id).is_none());
    }

    // The library gives that length to the groups this client creates.
    let mut group = alice.engine.create_group().unwrap();
    assert_eq!(group.group_id().len(), GROUP_ID_LEN);
    let mut joined = bob.engine.join(&invite(&mut group)).unwrap();
    joined.write_to_storage().unwrap();
    let before = stored(group.group_id());
    let mut other = alice
        .engine
        .create_group_named(group.group_id().to_vec())
        .unwrap();
    let error = bob.engine.join(&invite(&mut other)).err().unwrap();
    assert!(matches!(error, JoinError::KnownGroup));
    assert!(before.is_some() && stored(group.group_id()) == before);
}

#[test]
fn a_device_that_cannot_read_who_is_revoked_does_not_judge_a_change() {
    let alice = peer("alice");
    let bob = peer("bob");
    let mut group = alice.engine.create_group().unwrap();
    let invitation = group
        .commit_builder()
        .add_member(bob.engine.key_package().unwrap())
        .unwrap()
        .build()
        .unwrap();
    group.apply_pending_commit().unwrap();
    let rogue = rogue_commit_from(&bob, &invitation.welcome_messages[0]);

    let refusal = |group: &mut Group<_>| match group.process_incoming_message(rogue.clone()) {
        Err(MlsError::MlsRulesError(error)) => {
            let error = error.inner_dyn_error().downcast_ref::<PolicyError>();
            matches!(error, Some(PolicyError::Storage(_)))
        }
        other => panic!("not refused by the policy: {other:?}"),
    };
    assert!(!refusal(&mut group), "it can read that nobody is revoked");
    alice
        .conn
        .lock()
        .execute_batch("DROP TABLE identity_devices")
        .unwrap();
    assert!(refusal(&mut group));
}

#[test]
fn group_state_and_outbox_share_the_unit_of_work() {
    let alice = peer("alice");
    let delivery = crate::delivery::Delivery::open(alice.conn.clone()).unwrap();
    let mut g = alice.engine.create_group().unwrap();
    let id = g.group_id().to_vec();

    let failed: Result<(), rusqlite::Error> = alice.conn.unit_of_work(|_| {
        delivery.enqueue(b"mailbox", b"d1", None, b"enc", b"ct")?;
        g.write_to_storage().unwrap();
        Err(rusqlite::Error::InvalidQuery)
    });
    assert!(failed.is_err());
    assert_eq!(alice.conn.count("outbox").unwrap(), 0);
    assert!(alice.engine.load_group(&id).is_err());

    alice
        .conn
        .unit_of_work(|_| {
            delivery.enqueue(b"mailbox", b"d1", None, b"enc", b"ct")?;
            g.write_to_storage().unwrap();
            Ok::<_, rusqlite::Error>(())
        })
        .unwrap();
    assert_eq!(alice.conn.count("outbox").unwrap(), 1);
    assert_eq!(alice.engine.load_group(&id).unwrap().current_epoch(), 0);
}
