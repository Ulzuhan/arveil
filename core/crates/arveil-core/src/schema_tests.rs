use std::path::PathBuf;

use super::*;
use crate::storage::SharedConn;

/// A fresh profile path for one test; the directory is recreated empty.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("arveil-schema-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("client.db")
}

fn cleanup(path: &std::path::Path) {
    std::fs::remove_dir_all(path.parent().unwrap()).ok();
}

fn version_of(conn: &Connection) -> u32 {
    schema_version(conn).unwrap()
}

fn count(conn: &Connection, table: &str) -> i64 {
    conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

fn schema_text(conn: &Connection) -> String {
    conn.query_row(
        "SELECT group_concat(sql, ';') FROM (SELECT sql FROM sqlite_schema ORDER BY name)",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

#[test]
fn migrations_are_contiguous_and_end_at_the_current_version() {
    for (index, migration) in MIGRATIONS.iter().enumerate() {
        assert_eq!(migration.version, index as u32 + 1);
    }
    assert_eq!(MIGRATIONS.last().unwrap().version, PROFILE_SCHEMA_VERSION);
}

#[test]
fn a_new_profile_starts_at_the_current_version_with_every_table() {
    let conn = SharedConn::open_in_memory().unwrap();
    let conn = conn.lock();
    assert_eq!(version_of(&conn), PROFILE_SCHEMA_VERSION);

    // Every baseline table, plus what later migrations added.
    let reference = Connection::open_in_memory().unwrap();
    reference.execute_batch(&baseline_schema()).unwrap();
    let present = tables(&conn).unwrap();
    for table in tables(&reference).unwrap() {
        assert!(present.contains(&table), "missing {table}");
    }
    assert!(present.contains(&"read_markers".to_string()));
}

/// What every build before versioning left behind: the baseline tables it
/// knew about, version 0, and rows that must survive adoption.
#[test]
fn an_unversioned_profile_is_adopted_with_its_rows() {
    let path = scratch("adopt");
    {
        let old = Connection::open(&path).unwrap();
        old.execute_batch(&baseline_schema()).unwrap();
        // Tables a later build added do not exist yet.
        old.execute_batch("DROP TABLE realm; DROP TABLE peer_manifests;")
            .unwrap();
        old.execute_batch(
            "INSERT INTO events (group_id, event_id, kind, body)
                 VALUES (x'01', x'02', 'received', CAST('hola' AS BLOB));
             INSERT INTO contacts (identity_id, root_public, name)
                 VALUES (x'03', x'04', 'Lucía');",
        )
        .unwrap();
        assert_eq!(version_of(&old), 0);
    }

    let conn = SharedConn::open_file(&path).unwrap();
    let conn = conn.lock();
    assert_eq!(version_of(&conn), PROFILE_SCHEMA_VERSION);
    assert_eq!(count(&conn, "events"), 1);
    let (body, name): (Vec<u8>, String) = conn
        .query_row(
            "SELECT body, (SELECT name FROM contacts) FROM events",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        (body.as_slice(), name.as_str()),
        (b"hola".as_slice(), "Lucía")
    );
    // The missing tables were added, empty.
    assert_eq!(count(&conn, "realm"), 0);
    assert_eq!(count(&conn, "peer_manifests"), 0);
    drop(conn);
    cleanup(&path);
}

/// Contact names arrived with Phase 4 by editing the table text in place;
/// a profile from before has the table without the column.
#[test]
fn a_contact_table_from_before_names_gains_the_column() {
    let path = scratch("repair");
    {
        let old = Connection::open(&path).unwrap();
        old.execute_batch(&baseline_schema()).unwrap();
        old.execute_batch(
            "DROP TABLE contacts;
             CREATE TABLE contacts (
                 identity_id BLOB PRIMARY KEY,
                 root_public BLOB NOT NULL,
                 verified    INTEGER NOT NULL DEFAULT 0,
                 verified_at INTEGER,
                 first_seen  INTEGER NOT NULL DEFAULT (unixepoch())
             );
             INSERT INTO contacts (identity_id, root_public, verified) VALUES (x'05', x'06', 1);",
        )
        .unwrap();
    }

    let conn = SharedConn::open_file(&path).unwrap();
    let conn = conn.lock();
    assert_eq!(version_of(&conn), PROFILE_SCHEMA_VERSION);
    let row: (Vec<u8>, bool, Option<String>) = conn
        .query_row(
            "SELECT identity_id, verified, name FROM contacts",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(row, (vec![5], true, None));
    drop(conn);
    cleanup(&path);
}

/// A shape no supported build wrote (here the Phase 0 identity table) is
/// refused, and the rollback leaves its tables and rows as it found them.
#[test]
fn an_unsupported_shape_is_refused_and_left_as_it_was() {
    let path = scratch("unsupported");
    {
        let old = Connection::open(&path).unwrap();
        old.execute_batch(
            "CREATE TABLE identity (
                 id          INTEGER PRIMARY KEY CHECK (id = 1),
                 root_seed   BLOB NOT NULL,
                 identity_id BLOB NOT NULL
             );
             INSERT INTO identity VALUES (1, x'07', x'08');",
        )
        .unwrap();
    }
    let before = {
        let old = Connection::open(&path).unwrap();
        schema_text(&old)
    };

    match SharedConn::open_file(&path) {
        Err(StorageError::UnsupportedSchema { table, .. }) => assert_eq!(table, "identity"),
        other => panic!("expected an unsupported schema, got {other:?}"),
    }

    let after = Connection::open(&path).unwrap();
    assert_eq!(version_of(&after), 0);
    assert_eq!(
        schema_text(&after),
        before,
        "baseline tables were rolled back"
    );
    assert_eq!(count(&after, "identity"), 1);
    drop(after);
    cleanup(&path);
}

/// A profile from a newer build is refused before anything writes to it,
/// including the journal-mode pragma.
#[test]
fn a_newer_profile_is_refused_without_writes() {
    let path = scratch("newer");
    {
        let newer = Connection::open(&path).unwrap();
        newer
            .execute_batch(&format!(
                "CREATE TABLE future (v BLOB); PRAGMA user_version = {};",
                PROFILE_SCHEMA_VERSION + 1
            ))
            .unwrap();
    }
    let before = std::fs::read(&path).unwrap();

    match SharedConn::open_file(&path) {
        Err(StorageError::SchemaTooNew { found, supported }) => {
            assert_eq!(
                (found, supported),
                (PROFILE_SCHEMA_VERSION + 1, PROFILE_SCHEMA_VERSION)
            );
        }
        other => panic!("expected a newer schema, got {other:?}"),
    }
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert!(!path.with_extension("db-wal").exists());
    cleanup(&path);
}

/// The same check works through SQLCipher, after the key opened the file.
#[test]
fn a_newer_encrypted_profile_is_refused() {
    let path = scratch("newer-keyed");
    let key = "c".repeat(64);
    drop(SharedConn::open_file_keyed(&path, Some(&key)).unwrap());
    {
        let newer = Connection::open(&path).unwrap();
        newer
            .execute_batch(&format!(
                "PRAGMA key = \"x'{key}'\"; PRAGMA user_version = 9;"
            ))
            .unwrap();
    }

    assert!(matches!(
        SharedConn::open_file_keyed(&path, Some(&key)),
        Err(StorageError::SchemaTooNew { found: 9, .. })
    ));
    // A wrong key is still a wrong key, not a version problem.
    assert!(matches!(
        SharedConn::open_file_keyed(&path, Some(&"d".repeat(64))),
        Err(StorageError::WrongKey)
    ));
    cleanup(&path);
}

#[test]
fn a_negative_version_is_refused() {
    let path = scratch("negative");
    {
        let odd = Connection::open(&path).unwrap();
        odd.execute_batch("PRAGMA user_version = -1;").unwrap();
    }
    assert!(matches!(
        SharedConn::open_file(&path),
        Err(StorageError::UnsupportedSchema { table, .. }) if table == "user_version"
    ));
    cleanup(&path);
}

fn create_step(conn: &Connection) -> Result<(), StorageError> {
    conn.execute_batch("CREATE TABLE step_two (v BLOB)")?;
    Ok(())
}

fn broken_step(conn: &Connection) -> Result<(), StorageError> {
    conn.execute_batch("CREATE TABLE step_two (v BLOB)")?;
    Err(StorageError::UnsupportedSchema {
        table: "step_two".into(),
        detail: "failed half way on purpose".into(),
    })
}

#[test]
fn a_failed_migration_keeps_the_previous_version_and_a_later_one_resumes() {
    let conn = Connection::open_in_memory().unwrap();
    let broken = [
        Migration {
            version: 1,
            apply: baseline,
        },
        Migration {
            version: 2,
            apply: broken_step,
        },
    ];
    assert!(migrate_with(&conn, &broken).is_err());
    assert_eq!(version_of(&conn), 1, "the baseline committed on its own");
    let exists: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name = 'step_two'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(exists, 0, "the failed step left nothing behind");

    let fixed = [
        Migration {
            version: 1,
            apply: baseline,
        },
        Migration {
            version: 2,
            apply: create_step,
        },
    ];
    migrate_with(&conn, &fixed).unwrap();
    assert_eq!(version_of(&conn), 2);
    assert_eq!(count(&conn, "step_two"), 0);
}

#[test]
fn reopening_changes_nothing() {
    let path = scratch("reopen");
    let first = SharedConn::open_file(&path).unwrap();
    first
        .lock()
        .execute(
            "INSERT INTO events (group_id, event_id, kind, body) VALUES (x'09', x'0a', 'sent', x'0b')",
            [],
        )
        .unwrap();
    let schema = schema_text(&first.lock());
    drop(first);

    let second = SharedConn::open_file(&path).unwrap();
    let second = second.lock();
    assert_eq!(version_of(&second), PROFILE_SCHEMA_VERSION);
    assert_eq!(schema_text(&second), schema);
    assert_eq!(count(&second, "events"), 1);
    drop(second);
    cleanup(&path);
}

/// A version 1 profile gains the sender columns, empty for the events it
/// already had: nothing guesses who wrote them.
#[test]
fn version_two_adds_empty_sender_columns_to_existing_events() {
    let path = scratch("senders");
    {
        let v1 = Connection::open(&path).unwrap();
        v1.execute_batch(&baseline_schema()).unwrap();
        v1.execute_batch(
            "INSERT INTO events (group_id, event_id, kind, body)
                 VALUES (x'01', x'02', 'received', CAST('antes' AS BLOB));
             PRAGMA user_version = 1;",
        )
        .unwrap();
    }

    let conn = SharedConn::open_file(&path).unwrap();
    let conn = conn.lock();
    assert_eq!(version_of(&conn), PROFILE_SCHEMA_VERSION);
    let row: (Vec<u8>, Option<Vec<u8>>, Option<Vec<u8>>) = conn
        .query_row(
            "SELECT body, sender_device, sender_identity FROM events",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(row, (b"antes".to_vec(), None, None));
    drop(conn);
    cleanup(&path);
}

/// Conversations that existed before read markers count as read, so an
/// update does not turn old messages into new ones.
#[test]
fn version_three_marks_existing_conversations_read() {
    let path = scratch("markers");
    {
        let v2 = Connection::open(&path).unwrap();
        v2.execute_batch(&baseline_schema()).unwrap();
        v2.execute_batch(
            "ALTER TABLE events ADD COLUMN sender_device BLOB;
             ALTER TABLE events ADD COLUMN sender_identity BLOB;
             INSERT INTO events (group_id, event_id, kind, body) VALUES (x'01', x'a1', 'received', x'00');
             INSERT INTO events (group_id, event_id, kind, body) VALUES (x'01', x'a2', 'received', x'00');
             INSERT INTO events (group_id, event_id, kind, body) VALUES (x'02', x'b1', 'received', x'00');
             PRAGMA user_version = 2;",
        )
        .unwrap();
    }

    let conn = SharedConn::open_file(&path).unwrap();
    let delivery = crate::delivery::Delivery::open(conn.clone()).unwrap();
    assert_eq!(version_of(&conn.lock()), PROFILE_SCHEMA_VERSION);
    for group in [[1u8], [2u8]] {
        assert_eq!(delivery.unread_count(&group, None).unwrap(), 0);
    }
    assert_eq!(delivery.read_cursor(&[1u8]).unwrap(), 2);
    assert_eq!(delivery.read_cursor(&[2u8]).unwrap(), 3);
    drop((delivery, conn));
    cleanup(&path);
}

/// Contacts recorded before cards existed stay chosen, and their earlier
/// verifications count as comparisons: an update demotes nobody.
#[test]
fn version_seven_keeps_every_earlier_contact_chosen() {
    let path = scratch("cards");
    {
        let conn = Connection::open(&path).unwrap();
        for migration in MIGRATIONS.iter().filter(|m| m.version <= 6) {
            (migration.apply)(&conn).unwrap();
        }
        conn.execute_batch(
            "INSERT INTO contacts (identity_id, root_public, verified) VALUES (x'01', x'aa', 1);
             INSERT INTO contacts (identity_id, root_public, verified) VALUES (x'02', x'bb', 0);
             INSERT INTO conversations (group_id) VALUES (x'c1');
             PRAGMA user_version = 6;",
        )
        .unwrap();
    }
    let conn = SharedConn::open_file(&path).unwrap();
    let guard = conn.lock();
    assert_eq!(version_of(&guard), PROFILE_SCHEMA_VERSION);
    let rows: Vec<(Vec<u8>, i64, Option<String>)> = guard
        .prepare("SELECT identity_id, accepted, verified_how FROM contacts ORDER BY identity_id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        rows,
        vec![(vec![1], 1, Some("comparison".into())), (vec![2], 1, None)]
    );
    let request: Option<i64> = guard
        .query_row("SELECT request FROM conversations", [], |r| r.get(0))
        .unwrap();
    assert_eq!(request, None, "an existing conversation is not a request");
    drop(guard);
    drop(conn);
    cleanup(&path);
}

#[test]
fn version_eight_migrates_a_version_seven_profile_without_changing_contacts() {
    let path = scratch("invitations-v8");
    {
        let conn = Connection::open(&path).unwrap();
        for m in MIGRATIONS.iter().filter(|m| m.version <= 7) {
            (m.apply)(&conn).unwrap();
        }
        conn.execute_batch("INSERT INTO contacts(identity_id,root_public,name,accepted) VALUES(x'01',x'02','Ana',1); PRAGMA user_version=7;").unwrap();
    }
    let conn = SharedConn::open_file(&path).unwrap();
    assert_eq!(version_of(&conn.lock()), PROFILE_SCHEMA_VERSION);
    assert_eq!(count(&conn.lock(), "contacts"), 1);
    assert_eq!(count(&conn.lock(), "invitation_operations"), 0);
    drop(conn);
    cleanup(&path);
}

fn index_names(conn: &Connection) -> Vec<String> {
    conn.prepare(
        "SELECT name FROM sqlite_schema WHERE type = 'index' AND sql IS NOT NULL ORDER BY name",
    )
    .unwrap()
    .query_map([], |r| r.get(0))
    .unwrap()
    .collect::<Result<_, _>>()
    .unwrap()
}

/// A profile as beta 7 leaves it: version 8 with rows and no index.
fn version_eight_profile(path: &std::path::Path) {
    let conn = Connection::open(path).unwrap();
    migrate_with(&conn, MIGRATIONS).unwrap();
    conn.execute_batch(
        "INSERT INTO events (group_id, event_id, kind, body)
             VALUES (x'01', x'a1', 'sent', x'00'), (x'02', x'b1', 'received', x'00');
         INSERT INTO outbox (mailbox_id, delivery_id, event_id, hpke_enc, ciphertext)
             VALUES (x'03', x'04', x'a1', x'00', x'00');",
    )
    .unwrap();
    assert!(index_names(&conn).is_empty());
}

#[test]
fn an_existing_profile_gains_the_indexes_and_keeps_its_version() {
    let path = scratch("indexes");
    version_eight_profile(&path);

    let conn = SharedConn::open_file(&path).unwrap();
    let conn = conn.lock();
    assert_eq!(version_of(&conn), 8, "an index is not a new schema version");
    assert_eq!(
        index_names(&conn),
        [
            "events_by_group",
            "outbox_by_event",
            "outbox_sealed",
            "peers_by_credential"
        ]
    );
    assert_eq!((count(&conn, "events"), count(&conn, "outbox")), (2, 1));
    let schema = schema_text(&conn);
    let changes: i64 = conn
        .query_row("PRAGMA schema_version", [], |r| r.get(0))
        .unwrap();
    drop(conn);

    let again = SharedConn::open_file(&path).unwrap();
    let again = again.lock();
    assert_eq!(schema_text(&again), schema);
    let after: i64 = again
        .query_row("PRAGMA schema_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(after, changes, "the second open wrote no schema");
    drop(again);
    cleanup(&path);
}

/// Earlier builds run the migrations and nothing else. They must open a
/// profile that has the indexes, write to it, and leave them correct.
#[test]
fn an_earlier_build_still_opens_and_writes_an_indexed_profile() {
    let path = scratch("indexes-back");
    version_eight_profile(&path);
    drop(SharedConn::open_file(&path).unwrap());

    {
        let earlier = Connection::open(&path).unwrap();
        migrate_with(&earlier, MIGRATIONS).unwrap();
        earlier
            .execute_batch(
                "INSERT INTO events (group_id, event_id, kind, body) VALUES (x'01', x'a2', 'sent', x'00');
                 UPDATE outbox SET state = 'accepted';",
            )
            .unwrap();
    }

    let conn = SharedConn::open_file(&path).unwrap();
    let conn = conn.lock();
    let sound: String = conn
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(sound, "ok");
    let (events, sealed): (i64, i64) = conn
        .query_row(
            "SELECT (SELECT count(*) FROM events INDEXED BY events_by_group WHERE group_id = x'01'),
                    (SELECT count(*) FROM outbox INDEXED BY outbox_sealed WHERE state = 'sealed')",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((events, sealed), (2, 0));
    drop(conn);
    cleanup(&path);
}

#[test]
fn an_index_that_cannot_be_created_does_not_close_the_profile() {
    let path = scratch("indexes-busy");
    version_eight_profile(&path);

    // Another connection holds the write lock for as long as this open lasts.
    let writer = Connection::open(&path).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    let conn = Connection::open(&path).unwrap();
    conn.busy_timeout(std::time::Duration::ZERO).unwrap();
    migrate(&conn).unwrap();
    assert!(index_names(&conn).is_empty());
    assert_eq!(count(&conn, "events"), 2);
    writer.execute_batch("ROLLBACK").unwrap();

    migrate(&conn).unwrap();
    assert_eq!(index_names(&conn).len(), INDEXES.len());
    drop((conn, writer));
    cleanup(&path);
}
