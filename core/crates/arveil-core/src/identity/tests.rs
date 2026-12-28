use super::*;

fn device() -> DevicePublicKeys {
    DeviceKeys::generate(vec![7u8; 32]).unwrap().public()
}

const NOW: u64 = 1_800_000_000;
const VALID: Validity = Validity {
    not_before: NOW - 10,
    not_after: NOW + 3600,
};

#[test]
fn credential_issued_by_root_verifies_and_binds_keys() {
    let root = RootKey::generate().unwrap();
    let dev = device();
    let signed = issue_credential(&root, &dev, VALID, USE_MLS_LEAF | USE_TRANSPORT).unwrap();

    let v = verify_credential(&signed, None, NOW).unwrap();
    assert_eq!(v.root, root.public());
    assert_eq!(v.credential.device_id, dev.device_id);
    assert_eq!(
        v.credential.transport_noise_public_key,
        dev.transport_noise_public_key
    );
    assert_eq!(v.credential.allowed_uses, USE_MLS_LEAF | USE_TRANSPORT);
    assert_eq!(v.hash, credential_hash(&signed));

    // Known contact with a different root: refused (I-02).
    let other = RootKey::generate().unwrap();
    assert!(matches!(
        verify_credential(&signed, Some(&other.public()), NOW),
        Err(IdentityError::RootMismatch)
    ));
    // Outside the validity window.
    assert!(matches!(
        verify_credential(&signed, None, NOW + 7200),
        Err(IdentityError::NotValidAt(_))
    ));
    // Tampered body: signature fails.
    let mut tampered = signed.clone();
    let i = tampered.len() / 2;
    tampered[i] ^= 0x01;
    assert!(verify_credential(&tampered, None, NOW).is_err());
}

#[test]
fn a_credential_field_of_the_wrong_size_is_refused() {
    type Change = fn(&mut DevicePublicKeys);
    let root = RootKey::generate().unwrap();
    let issue = |change: Change| {
        let mut dev = device();
        change(&mut dev);
        let signed = issue_credential(&root, &dev, VALID, USE_TRANSPORT).unwrap();
        verify_credential(&signed, None, NOW)
    };
    assert!(issue(|_| {}).is_ok());
    let wrong: [(&str, Change); 6] = [
        ("device id", |d| d.device_id = vec![1]),
        ("device id", |d| d.device_id.push(1)),
        ("signature key", |d| d.mls_signature_public_key.truncate(31)),
        ("transport key", |d| {
            d.transport_noise_public_key.truncate(31)
        }),
        ("envelope key", |d| d.envelope_hpke_public_key.truncate(31)),
        ("envelope key", |d| d.envelope_hpke_public_key.push(1)),
    ];
    for (field, change) in wrong {
        assert!(
            matches!(issue(change), Err(IdentityError::CredentialShape(f)) if f == field),
            "{field}"
        );
    }
}

#[test]
fn a_claimed_device_is_believed_only_when_its_root_signed_it_active() {
    let root = RootKey::generate().unwrap();
    let dev = device();
    let all = USE_MLS_LEAF | USE_TRANSPORT | USE_ENVELOPE;
    let signed = issue_credential(&root, &dev, VALID, all).unwrap();
    let hash = credential_hash(&signed);
    let manifest = issue_manifest(&root, None, std::slice::from_ref(&hash), &[]).unwrap();
    let public = root.public();
    let claimed = ClaimedDevice {
        root: &public,
        device_id: &dev.device_id,
        credential_hash: &hash,
        envelope_hpke_public_key: &dev.envelope_hpke_public_key,
    };
    let c = verify_claimed_device(claimed, &signed, &manifest, NOW).unwrap();
    assert_eq!(c.mls_signature_public_key, dev.mls_signature_public_key);

    // Each claimed field must be the signed one.
    let other_key = vec![9u8; 32];
    let other_device = vec![9u8; 16];
    for (field, wrong) in [
        (
            "envelope key",
            ClaimedDevice {
                envelope_hpke_public_key: &other_key,
                ..claimed
            },
        ),
        (
            "device",
            ClaimedDevice {
                device_id: &other_device,
                ..claimed
            },
        ),
        (
            "credential hash",
            ClaimedDevice {
                credential_hash: &other_key,
                ..claimed
            },
        ),
    ] {
        assert!(
            matches!(
                verify_claimed_device(wrong, &signed, &manifest, NOW),
                Err(IdentityError::BindingMismatch(f)) if f == field
            ),
            "{field}"
        );
    }
    // Another root cannot vouch for the device.
    let impostor = RootKey::generate().unwrap().public();
    assert!(matches!(
        verify_claimed_device(
            ClaimedDevice {
                root: &impostor,
                ..claimed
            },
            &signed,
            &manifest,
            NOW
        ),
        Err(IdentityError::RootMismatch)
    ));
    // Revoked (or never listed): not active.
    let revoked = issue_manifest(
        &root,
        Some(&ManifestState {
            sequence: 1,
            hash: manifest_hash(&manifest),
        }),
        &[],
        std::slice::from_ref(&hash),
    )
    .unwrap();
    assert!(matches!(
        verify_claimed_device(claimed, &signed, &revoked, NOW),
        Err(IdentityError::NotActive)
    ));
    // A credential without the envelope use cannot receive envelopes.
    let transport_only = issue_credential(&root, &dev, VALID, USE_TRANSPORT).unwrap();
    let h2 = credential_hash(&transport_only);
    let m2 = issue_manifest(&root, None, std::slice::from_ref(&h2), &[]).unwrap();
    assert!(matches!(
        verify_claimed_device(
            ClaimedDevice {
                credential_hash: &h2,
                ..claimed
            },
            &transport_only,
            &m2,
            NOW
        ),
        Err(IdentityError::BindingMismatch("use"))
    ));
}

#[test]
fn credential_signed_by_a_foreign_root_is_refused() {
    // Body claims root A but is signed by root B.
    let a = RootKey::generate().unwrap();
    let b = RootKey::generate().unwrap();
    let body = DeviceCredential {
        version: CREDENTIAL_VERSION,
        identity_root_public_key: a.public().as_bytes().to_vec(),
        device_id: vec![1; 16],
        mls_signature_public_key: vec![2; 32],
        transport_noise_public_key: vec![3; 32],
        envelope_hpke_public_key: vec![4; 32],
        validity: VALID,
        allowed_uses: USE_TRANSPORT,
    };
    let forged = crate::signed::sign_value(CREDENTIAL_CONTEXT, &body, &b.signing).unwrap();
    assert!(matches!(
        verify_credential(&forged, None, NOW),
        Err(IdentityError::Signed(SignedError::BadSignature))
    ));
}

#[test]
fn manifest_chain_sequence_and_conflicts() {
    let root = RootKey::generate().unwrap();
    let c1 = credential_hash(b"cred-1");
    let c2 = credential_hash(b"cred-2");

    let m1 = issue_manifest(&root, None, std::slice::from_ref(&c1), &[]).unwrap();
    let (body1, s1) = accept_manifest(&m1, &root.public(), None).unwrap();
    assert_eq!(body1.manifest_sequence, 1);
    assert!(body1.previous_manifest_hash.is_empty());

    let m2 = issue_manifest(&root, Some(&s1), &[c1.clone(), c2.clone()], &[]).unwrap();
    let (body2, s2) = accept_manifest(&m2, &root.public(), Some(&s1)).unwrap();
    assert_eq!(body2.manifest_sequence, 2);
    assert_eq!(body2.previous_manifest_hash, s1.hash);

    // Rollback refused.
    assert!(matches!(
        accept_manifest(&m1, &root.public(), Some(&s2)),
        Err(IdentityError::ManifestRollback { got: 1, known: 2 })
    ));
    // Whoever hears that it is old knows that this root signed it.
    let forger = RootKey::generate().unwrap();
    let forged = crate::signed::sign_value(MANIFEST_CONTEXT, &body1, &forger.signing).unwrap();
    assert!(matches!(
        accept_manifest(&forged, &root.public(), Some(&s2)),
        Err(IdentityError::Signed(_))
    ));
    // Same manifest again is idempotent.
    assert_eq!(
        accept_manifest(&m2, &root.public(), Some(&s2)).unwrap().1,
        s2
    );
    // A different manifest with the same sequence is a conflict (fork).
    let m2b = issue_manifest(
        &root,
        Some(&s1),
        std::slice::from_ref(&c2),
        std::slice::from_ref(&c1),
    )
    .unwrap();
    assert!(matches!(
        accept_manifest(&m2b, &root.public(), Some(&s2)),
        Err(IdentityError::ManifestConflict(2))
    ));
    // Chain broken: a sequence-3 manifest chained to s1's hash instead of s2's.
    let m3_body = DeviceManifest {
        version: MANIFEST_VERSION,
        identity_id: root.identity_id(),
        manifest_sequence: 3,
        previous_manifest_hash: s1.hash.clone(),
        active_credential_hashes: vec![],
        revoked_credential_hashes: vec![],
    };
    let m3 = crate::signed::sign_value(MANIFEST_CONTEXT, &m3_body, &root.signing).unwrap();
    assert!(matches!(
        accept_manifest(&m3, &root.public(), Some(&s2)),
        Err(IdentityError::ChainBroken)
    ));
    // Manifest for another identity signed by this root: refused.
    let other = RootKey::generate().unwrap();
    let foreign = issue_manifest(&other, None, &[], &[]).unwrap();
    assert!(accept_manifest(&foreign, &root.public(), None).is_err());
}

#[test]
fn identity_id_is_domain_separated_hash_of_root() {
    let root = RootKey::from_seed(&[9u8; 32]);
    let id = root.identity_id();
    assert_eq!(id.len(), 32);
    assert_ne!(id, sha2::Sha256::digest(root.public().as_bytes()).to_vec());
    assert_eq!(id, identity_id(&root.public()));
}

/// M3.2: the safety number is order independent and pins a contact.
#[cfg(test)]
mod contacts {
    use crate::client::{Client, Contact, Conversation, Peer, safety_number};
    use crate::storage::SharedConn;

    fn peer(identity: &[u8], root: &[u8]) -> Peer {
        Peer {
            identity: identity.to_vec(),
            device_id: vec![1; 16],
            credential_hash: vec![2; 32],
            root_public: root.to_vec(),
            mailbox: Some(vec![3; 16]),
            write_cap: Some(vec![4; 32]),
            hpke: Some(vec![5; 32]),
            revoked: false,
        }
    }

    #[test]
    fn adding_route_storage_preserves_legacy_names_and_verification() {
        let dir = std::env::temp_dir().join(format!(
            "arveil-legacy-routes-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("client.db");
        let identity = vec![2; 32];
        {
            // A pre-address-book profile predates schema versioning: the
            // baseline tables without the route table, and a named,
            // verified contact. Opening it adds the table.
            let old = rusqlite::Connection::open(&path).unwrap();
            old.execute_batch(&crate::schema::baseline_schema())
                .unwrap();
            old.execute_batch("DROP TABLE contact_routes").unwrap();
            old.execute(
                "INSERT INTO contacts (identity_id, root_public, name, verified, verified_at)
                 VALUES (?1, ?2, 'Existing contact', 1, 0)",
                rusqlite::params![identity, vec![3u8; 32]],
            )
            .unwrap();
        }
        let client = Client::open(SharedConn::open_file(&path).unwrap()).unwrap();
        let contact = client.contact(&identity).unwrap().unwrap();
        assert_eq!(contact.name.as_deref(), Some("Existing contact"));
        assert!(contact.verified);
        assert!(client.contact_routes(&identity).unwrap().is_empty());
        client
            .contact_route_save(&identity, &[4; 16], "validated by the application")
            .unwrap();
        assert_eq!(client.contact_routes(&identity).unwrap().len(), 1);
        drop(client);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_number_is_the_same_on_both_sides_and_changes_with_the_identity() {
        let a = [1u8; 32];
        let b = [2u8; 32];
        assert_eq!(safety_number(&a, &b), safety_number(&b, &a));
        assert_ne!(safety_number(&a, &b), safety_number(&a, &[3u8; 32]));
        let n = safety_number(&a, &b);
        assert_eq!(n.split(' ').count(), 8, "eight groups: {n}");
        assert!(
            n.split(' ')
                .all(|g| g.len() == 5 && g.bytes().all(|c| c.is_ascii_digit()))
        );
    }

    #[test]
    fn a_verified_contact_is_not_replaced_by_a_route_with_another_root() {
        let c = Client::open(SharedConn::open_in_memory().unwrap()).unwrap();
        c.identity_new().unwrap();
        let them = [9u8; 32];
        let conv = Conversation {
            group_id: vec![7; 32],
            creator: true,
            peers: vec![peer(&them, &[4u8; 32])],
        };
        c.conversation_save(&conv).unwrap();
        let number = c.safety_number_with(&them).unwrap();
        assert!(!c.contact_verify(&them, "00000 00000", 0).unwrap());
        assert!(c.contact_verify(&them, &number, 0).unwrap());
        assert_eq!(
            c.contact(&them).unwrap(),
            Some(Contact {
                identity_id: them.to_vec(),
                root_public: vec![4; 32],
                verified: true,
                name: None,
                accepted: true,
                verified_how: Some(crate::client::VerifiedHow::Comparison),
            })
        );
        // The same identity arriving with a different root is refused, and
        // the stored contact is untouched.
        let forged = Conversation {
            peers: vec![peer(&them, &[8u8; 32])],
            ..conv.clone()
        };
        assert!(c.conversation_save(&forged).is_err());
        assert_eq!(c.contact(&them).unwrap().unwrap().root_public, vec![4; 32]);
        // A local name changes what is shown and nothing else.
        c.contact_rename(&them, "  Ana  ").unwrap();
        let named = c.contact(&them).unwrap().unwrap();
        assert_eq!(named.name.as_deref(), Some("Ana"));
        assert_eq!(named.label(), "Ana");
        assert_eq!(c.safety_number_with(&them).unwrap(), number);
        c.contact_rename(&them, "").unwrap();
        assert_eq!(c.contact(&them).unwrap().unwrap().name, None);
        assert!(c.contact_rename(&[0u8; 32], "nadie").is_err());

        // Before verification, a changed root is accepted and shown as new.
        let other = [10u8; 32];
        c.conversation_save(&Conversation {
            peers: vec![peer(&other, &[5u8; 32])],
            ..conv.clone()
        })
        .unwrap();
        c.conversation_save(&Conversation {
            peers: vec![peer(&other, &[6u8; 32])],
            ..conv.clone()
        })
        .unwrap();
        assert_eq!(c.contact(&other).unwrap().unwrap().root_public, vec![6; 32]);
    }
}
