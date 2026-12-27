//! Versioned schema of the local profile database.
//!
//! `PRAGMA user_version` records the last migration a database has seen. A
//! database made before versioning existed reads 0, and so does a new one.
//! Each migration runs in its own transaction together with the version it
//! sets, so a failure leaves the previous version and its rows as they were.
//!
//! A database written by a newer build is refused before anything on this
//! connection writes to it: this build cannot know what the newer one
//! changed. Builds made before versioning existed do not check the version
//! at all, which is why migrations prefer additive changes.
//!
//! Migrations never change once released. A new table, column or data fix
//! is a new entry at the end of [`MIGRATIONS`], never an edit of the schema
//! text an earlier migration applied.
//!
//! [`INDEXES`] are the one exception. An index changes no row and no query
//! result, every earlier build keeps it up to date without knowing it, and
//! raising the version for it would only stop those builds from opening the
//! profile. They are created after the migrations, on every open that finds
//! one missing.

use std::collections::BTreeMap;

use rusqlite::Connection;

use crate::storage::StorageError;

/// The newest profile schema this build reads and writes.
pub const PROFILE_SCHEMA_VERSION: u32 = 8;

/// One step from `version - 1` to `version`.
pub(crate) struct Migration {
    pub(crate) version: u32,
    pub(crate) apply: fn(&Connection) -> Result<(), StorageError>,
}

const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        apply: baseline,
    },
    Migration {
        version: 2,
        apply: event_senders,
    },
    Migration {
        version: 3,
        apply: read_markers,
    },
    Migration {
        version: 4,
        apply: kit_exports,
    },
    Migration {
        version: 5,
        apply: manifest_devices,
    },
    Migration {
        version: 6,
        apply: archived_senders,
    },
    Migration {
        version: 7,
        apply: contact_cards,
    },
    Migration {
        version: 8,
        apply: invitation_operations,
    },
];

/// What the history, the unread counts, the send queue and the device lists
/// look up on every refresh. Without them each one reads its whole table.
const INDEXES: &[&str] = &[
    "CREATE INDEX IF NOT EXISTS outbox_by_event ON outbox(event_id)",
    "CREATE INDEX IF NOT EXISTS outbox_sealed ON outbox(id) WHERE state = 'sealed'",
    "CREATE INDEX IF NOT EXISTS events_by_group ON events(group_id, id)",
    "CREATE INDEX IF NOT EXISTS peers_by_credential ON peers(peer_identity, credential_hash)",
];

/// Bring `conn` up to [`PROFILE_SCHEMA_VERSION`], then add what makes it
/// fast.
pub(crate) fn migrate(conn: &Connection) -> Result<(), StorageError> {
    migrate_with(conn, MIGRATIONS)?;
    create_indexes(conn);
    Ok(())
}

/// Create the indexes this profile lacks; nothing is written once they all
/// exist. A failure, such as a full disk or another connection writing,
/// leaves a slower profile and not a closed one: this open goes on without
/// waiting for the rest, and the next one tries again.
fn create_indexes(conn: &Connection) {
    for sql in INDEXES {
        if conn.execute_batch(sql).is_err() {
            return;
        }
    }
}

/// The version `conn` records. Reading it writes nothing.
pub fn schema_version(conn: &Connection) -> Result<u32, StorageError> {
    let raw: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    u32::try_from(raw).map_err(|_| StorageError::UnsupportedSchema {
        table: "user_version".into(),
        detail: format!("negative schema version {raw}"),
    })
}

pub(crate) fn migrate_with(
    conn: &Connection,
    migrations: &[Migration],
) -> Result<(), StorageError> {
    let supported = migrations.last().map_or(0, |m| m.version);
    let found = schema_version(conn)?;
    if found > supported {
        return Err(StorageError::SchemaTooNew { found, supported });
    }
    for migration in migrations.iter().filter(|m| m.version > found) {
        conn.execute_batch("BEGIN IMMEDIATE")?;
        // Read again under the write lock: another connection may have
        // applied this step while this one waited for it.
        let result = schema_version(conn).and_then(|current| {
            if current >= migration.version {
                return Ok(());
            }
            (migration.apply)(conn)?;
            conn.pragma_update(None, "user_version", migration.version)?;
            Ok(())
        });
        match result {
            Ok(()) => conn.execute_batch("COMMIT")?,
            Err(error) => {
                // Best effort: if the rollback itself fails, closing the
                // connection discards the uncommitted work anyway.
                let _ = conn.execute_batch("ROLLBACK");
                return Err(error);
            }
        }
    }
    Ok(())
}

/// Every table as the builds before versioning created them. Those builds
/// applied this text with `CREATE TABLE IF NOT EXISTS` on every open, so
/// running it here adds whatever tables an older profile is missing and
/// leaves the rest alone.
pub(crate) fn baseline_schema() -> String {
    [
        crate::storage::MLS_SCHEMA,
        crate::client::CLIENT_SCHEMA,
        crate::delivery::DELIVERY_SCHEMA,
    ]
    .concat()
}

/// Columns added to an existing table before versioning existed, without
/// a migration. A profile older than the change lacks them; each one is
/// nullable, so adding it keeps every row as it was.
const BASELINE_REPAIRS: &[(&str, &str, &str)] = &[
    // Contact names arrived with Phase 4.
    (
        "contacts",
        "name",
        "ALTER TABLE contacts ADD COLUMN name TEXT",
    ),
];

/// Version 1: adopt a profile made before versioning. A table that exists
/// with another shape is either a known additive gap, repaired here, or
/// the work of an unsupported development build, refused without change.
fn baseline(conn: &Connection) -> Result<(), StorageError> {
    let schema = baseline_schema();
    conn.execute_batch(&schema)?;

    let reference = Connection::open_in_memory()?;
    reference.execute_batch(&schema)?;
    for table in tables(&reference)? {
        let expected = columns(&reference, &table)?;
        let mut actual = columns(conn, &table)?;
        let missing: Vec<&String> = expected
            .keys()
            .filter(|n| !actual.contains_key(*n))
            .collect();
        for name in &missing {
            let (_, _, repair) = BASELINE_REPAIRS
                .iter()
                .find(|(t, c, _)| *t == table && c == name)
                .ok_or_else(|| StorageError::UnsupportedSchema {
                    table: table.clone(),
                    detail: format!("missing column {name}"),
                })?;
            conn.execute_batch(repair)?;
        }
        if !missing.is_empty() {
            actual = columns(conn, &table)?;
        }
        if actual != expected {
            let detail = actual
                .iter()
                .find(|(name, shape)| expected.get(*name) != Some(shape))
                .map_or_else(
                    || "unexpected column layout".to_string(),
                    |(name, _)| format!("column {name} differs"),
                );
            return Err(StorageError::UnsupportedSchema { table, detail });
        }
    }
    Ok(())
}

/// Version 2: who wrote each event. `sender_device` is the device behind
/// the MLS leaf that sent it; `sender_identity` is the identity this profile
/// knew for that device when it recorded the event. Both stay empty for
/// events recorded before this version: nothing guesses them. The columns
/// are nullable, so builds that predate versioning still read and write
/// the table.
fn event_senders(conn: &Connection) -> Result<(), StorageError> {
    conn.execute_batch(
        "ALTER TABLE events ADD COLUMN sender_device BLOB;
         ALTER TABLE events ADD COLUMN sender_identity BLOB;",
    )?;
    Ok(())
}

/// Version 3: how far this device has read each conversation. What an
/// existing conversation already holds counts as read, so an update does
/// not turn every old message into a new one. Builds that predate
/// versioning never see the table.
fn read_markers(conn: &Connection) -> Result<(), StorageError> {
    conn.execute_batch(
        "CREATE TABLE read_markers (
             group_id BLOB PRIMARY KEY,
             cursor   INTEGER NOT NULL
         );
         INSERT INTO read_markers (group_id, cursor)
             SELECT group_id, MAX(id) FROM events GROUP BY group_id;",
    )?;
    Ok(())
}

/// Version 4: the identity kit this device last handed out, and the one the
/// user confirmed saving with its key. Only a confirmed kit counts; the
/// manifest sequence it covers tells whether later device changes made it
/// stale. Profiles from before have no record: nothing claims a kit exists.
fn kit_exports(conn: &Connection) -> Result<(), StorageError> {
    conn.execute_batch(
        "CREATE TABLE kit_exports (
             id               INTEGER PRIMARY KEY CHECK (id = 1),
             pending_sequence INTEGER,
             pending_at       INTEGER,
             saved_sequence   INTEGER,
             saved_at         INTEGER
         );",
    )?;
    Ok(())
}

/// Version 5: the active devices of each contact's accepted manifest, so
/// the next manifest can say which devices it added or removed. Manifests
/// accepted before this version have no set; the next one becomes the
/// baseline and announces nothing.
fn manifest_devices(conn: &Connection) -> Result<(), StorageError> {
    conn.execute_batch("ALTER TABLE peer_manifests ADD COLUMN active BLOB;")?;
    Ok(())
}

/// Version 6: the author an imported history record names, as the
/// exporting device knew it. Records imported before stay without one.
fn archived_senders(conn: &Connection) -> Result<(), StorageError> {
    conn.execute_batch("ALTER TABLE archived_events ADD COLUMN sender_identity BLOB;")?;
    Ok(())
}

/// Version 7: contact cards and conversation requests (ADR-012 §4).
///
/// - `contacts.accepted` tells a contact this person chose (a saved route,
///   an opened card, an accepted request) from someone only met in a
///   group. Every contact recorded before is taken as chosen: conversations
///   used to be joined without asking, and nobody is demoted by an update.
/// - `contacts.verified_how` says how a verified contact was verified:
///   `comparison` or `in-person`. Earlier verifications were comparisons.
/// - `contact_cards` holds the secrets of the cards this device showed or
///   shared, so a conversation started from one can say so.
/// - `conversations.request` is 1 while a conversation started by someone
///   who is not a contact waits for an answer, and 2 once declined; the
///   other columns say who asked, with which card, and how they describe
///   themselves.
/// - `own_card` keeps the name this person puts on their cards.
fn contact_cards(conn: &Connection) -> Result<(), StorageError> {
    conn.execute_batch(
        "ALTER TABLE contacts ADD COLUMN accepted INTEGER;
         ALTER TABLE contacts ADD COLUMN verified_how TEXT;
         UPDATE contacts SET accepted = 1;
         UPDATE contacts SET verified_how = 'comparison' WHERE verified = 1;
         ALTER TABLE conversations ADD COLUMN request INTEGER;
         ALTER TABLE conversations ADD COLUMN request_from BLOB;
         ALTER TABLE conversations ADD COLUMN request_card TEXT;
         ALTER TABLE conversations ADD COLUMN request_card_at INTEGER;
         ALTER TABLE conversations ADD COLUMN request_name TEXT;
         CREATE TABLE contact_cards (
             secret     BLOB PRIMARY KEY,
             kind       TEXT NOT NULL,
             created_at INTEGER NOT NULL,
             expires_at INTEGER NOT NULL,
             used_at    INTEGER,
             revoked    INTEGER NOT NULL DEFAULT 0
         );
         CREATE TABLE own_card (
             id   INTEGER PRIMARY KEY CHECK (id = 1),
             name TEXT
         );",
    )?;
    Ok(())
}

/// Declared type, NOT NULL, default and primary-key position of a column.
type ColumnShape = (String, bool, Option<String>, i64);

fn tables(conn: &Connection) -> Result<Vec<String>, StorageError> {
    let mut stmt = conn.prepare(
        "SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
    )?;
    let names = stmt
        .query_map([], |r| r.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    Ok(names)
}

fn columns(conn: &Connection, table: &str) -> Result<BTreeMap<String, ColumnShape>, StorageError> {
    let mut stmt =
        conn.prepare("SELECT name, type, \"notnull\", dflt_value, pk FROM pragma_table_info(?1)")?;
    let columns = stmt
        .query_map([table], |r| {
            Ok((
                r.get::<_, String>(0)?,
                (r.get(1)?, r.get::<_, i64>(2)? != 0, r.get(3)?, r.get(4)?),
            ))
        })?
        .collect::<Result<BTreeMap<_, _>, _>>()?;
    Ok(columns)
}

#[cfg(test)]
#[path = "schema_tests.rs"]
mod tests;

/// Version 8: resumable personal invitations; tokens stay inside SQLCipher.
fn invitation_operations(conn: &Connection) -> Result<(), StorageError> {
    conn.execute_batch(
        "CREATE TABLE invitation_operations (
        id BLOB NOT NULL, direction TEXT NOT NULL, link TEXT NOT NULL,
        request_key BLOB NOT NULL, claim_key BLOB NOT NULL, secret BLOB NOT NULL,
        state TEXT NOT NULL, created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL,
        claimant BLOB NOT NULL, group_id BLOB NOT NULL, key_package BLOB NOT NULL,
        checked_at INTEGER NOT NULL, PRIMARY KEY(id,direction)
    );
    CREATE TABLE invitation_hellos (
        group_id BLOB PRIMARY KEY, invitation_id BLOB NOT NULL,
        sender BLOB NOT NULL, name TEXT
    );",
    )?;
    Ok(())
}
