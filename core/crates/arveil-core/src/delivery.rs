//! Durable outbox and inbox (DOMAIN_MODEL §5, invariants I-04 and I-05).
//!
//! **Send unit**: the caller opens one unit of work, advances MLS
//! (`write_to_storage`), records the local event and enqueues one outbox row
//! per recipient device with the *sealed bytes*. Nothing is sent before that
//! transaction commits; retransmissions reuse the stored bytes and never
//! re-run MLS encryption from an older state.
//!
//! **Receive unit**: the caller opens one unit of work, records the delivery
//! in the inbox (deduplication), processes the MLS message and stores the
//! event. Only after the commit is the relay ACKed. A duplicate delivery is
//! detected before any MLS processing.

use rusqlite::{OptionalExtension, params};

use crate::storage::SharedConn;

#[path = "attachment_store.rs"]
mod attachment_store;
pub use attachment_store::AttachmentRow;

/// Delivery tables, part of the version 1 baseline in [`crate::schema`].
/// Frozen: a change to these tables is a new migration, not an edit here.
pub const DELIVERY_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS outbox (
    id          INTEGER PRIMARY KEY,
    mailbox_id  BLOB NOT NULL,
    delivery_id BLOB NOT NULL,
    event_id    BLOB,
    hpke_enc    BLOB NOT NULL,
    ciphertext  BLOB NOT NULL,
    state       TEXT NOT NULL DEFAULT 'sealed',
    attempts    INTEGER NOT NULL DEFAULT 0,
    expires_at  INTEGER,
    created_at  INTEGER NOT NULL DEFAULT (unixepoch()),
    UNIQUE (mailbox_id, delivery_id)
);
CREATE TABLE IF NOT EXISTS inbox (
    mailbox_id  BLOB NOT NULL,
    delivery_id BLOB NOT NULL,
    seq         INTEGER NOT NULL,
    received_at INTEGER NOT NULL DEFAULT (unixepoch()),
    acked       INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (mailbox_id, delivery_id)
);
CREATE TABLE IF NOT EXISTS mailbox_cursor (
    mailbox_id BLOB PRIMARY KEY,
    cursor     INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS events (
    id         INTEGER PRIMARY KEY,
    group_id   BLOB NOT NULL,
    event_id   BLOB NOT NULL UNIQUE,
    kind       TEXT NOT NULL,
    body       BLOB NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE TABLE IF NOT EXISTS attachment_transfers (
    event_id BLOB PRIMARY KEY REFERENCES events(event_id),
    outgoing INTEGER NOT NULL,
    name TEXT NOT NULL,
    size INTEGER NOT NULL,
    state TEXT NOT NULL,
    descriptor BLOB NOT NULL,
    offset INTEGER NOT NULL DEFAULT 0,
    committed INTEGER NOT NULL DEFAULT 0,
    expires_at INTEGER
);
CREATE TABLE IF NOT EXISTS attachment_chunks (
    event_id BLOB NOT NULL REFERENCES attachment_transfers(event_id),
    offset INTEGER NOT NULL,
    data BLOB NOT NULL,
    PRIMARY KEY (event_id, offset)
);
";

/// One event as the archive carries it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportedEvent {
    pub group_id: Vec<u8>,
    pub event_id: Vec<u8>,
    pub kind: String,
    pub body: Vec<u8>,
    pub created_at: i64,
}

/// A local event: `(event_id, kind, body)`.
pub type EventRow = (Vec<u8>, String, Vec<u8>);

/// Kinds of event this device writes itself. Everything else arrived.
pub const OWN_KINDS: &[&str] = &["sent", "sent-file", "file-outgoing"];

/// A contact's accepted manifest added or removed devices.
pub const DEVICES_CHANGED: &str = "devices-changed";

/// This device lost messages of the conversation that will not come back.
pub const OUT_OF_SYNC: &str = "out-of-sync";

/// Local notices about a conversation, not messages anybody wrote to it.
/// They never count as unread, and no archive carries them.
pub const NOTICE_KINDS: &[&str] = &[DEVICES_CHANGED, OUT_OF_SYNC];

/// These kinds as the values of an SQL `IN` list.
pub(crate) fn sql_kinds<'a>(kinds: impl IntoIterator<Item = &'a &'a str>) -> String {
    kinds
        .into_iter()
        .map(|kind| format!("'{kind}'"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The event identifier of what one delivery brought. The sender chooses the
/// delivery identifier, of 1 to 32 bytes; this one always has 16 and never
/// meets the random identifiers of what this device writes. To record an
/// event, ask [`Delivery::event_id_for`].
pub fn received_event_id(mailbox_id: &[u8], delivery_id: &[u8]) -> Vec<u8> {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(b"arveil/received-event/v1");
    h.update((mailbox_id.len() as u32).to_be_bytes());
    h.update(mailbox_id);
    h.update(delivery_id);
    h.finalize()[..16].to_vec()
}

/// The device that wrote an event, as MLS authenticated it, and the
/// identity this profile knows for that device, if any yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventSender {
    /// Absent when no device stands behind the event, as for a notice
    /// about a manifest the relay served.
    pub device_id: Option<Vec<u8>>,
    pub identity_id: Option<Vec<u8>>,
}

/// A stored event with its position in the conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PagedEvent {
    pub cursor: i64,
    pub event_id: Vec<u8>,
    pub kind: String,
    pub body: Vec<u8>,
    /// Unix seconds when this device recorded it: arrival for what it
    /// received, creation for what it sent.
    pub created_at: i64,
    /// Empty for events recorded before senders were kept, and for events
    /// no MLS sender stands behind.
    pub sender_device: Option<Vec<u8>>,
    pub sender_identity: Option<Vec<u8>>,
}

/// One sealed envelope waiting for, or accepted by, the relay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutboxRow {
    pub id: i64,
    pub mailbox_id: Vec<u8>,
    pub delivery_id: Vec<u8>,
    pub event_id: Option<Vec<u8>>,
    pub hpke_enc: Vec<u8>,
    pub ciphertext: Vec<u8>,
    pub state: String,
    pub attempts: i64,
}

// The queries every refresh of the chat list, an open conversation or the
// send queue repeats. They have names so that a test can ask SQLite for the
// plan of the text that runs: each one must use an index of
// [`crate::schema`], or its cost grows with everything ever sent.
const NOTIFICATION_COUNTS: &str = "SELECT COALESCE(SUM(state = 'sealed'), 0),
            COALESCE(SUM(state = 'undeliverable' OR (state = 'accepted' AND expires_at <= ?2)), 0)
     FROM outbox WHERE event_id = ?1";
const STATES_FOR_EVENT: &str =
    "SELECT mailbox_id, state, expires_at FROM outbox WHERE event_id = ?1 ORDER BY id";
const PENDING: &str =
    "SELECT id, mailbox_id, delivery_id, event_id, hpke_enc, ciphertext, state, attempts
     FROM outbox WHERE state = 'sealed' ORDER BY id";
const PENDING_IDS: &str = "SELECT id, mailbox_id FROM outbox WHERE state = 'sealed' ORDER BY id";
const SEALED: &str =
    "SELECT id, mailbox_id, delivery_id, event_id, hpke_enc, ciphertext, state, attempts
     FROM outbox WHERE id = ?1 AND state = 'sealed'";
const EVENTS_COUNT: &str = "SELECT count(*) FROM events WHERE group_id = ?1";
const EVENTS_PAGE: &str =
    "SELECT id, event_id, kind, body, created_at, sender_device, sender_identity
     FROM events
     WHERE group_id = ?1 AND (?2 IS NULL OR id < ?2)
     ORDER BY id DESC LIMIT ?3";
const MARK_READ: &str = "INSERT INTO read_markers (group_id, cursor)
     SELECT ?1, MIN(?2, newest)
       FROM (SELECT MAX(id) AS newest FROM events WHERE group_id = ?1)
      WHERE newest IS NOT NULL AND ?2 > 0
     ON CONFLICT(group_id) DO UPDATE SET cursor = MAX(cursor, excluded.cursor)";

fn unread_count_sql() -> String {
    let not_unread = sql_kinds(OWN_KINDS.iter().chain(NOTICE_KINDS));
    format!(
        "SELECT count(*) FROM events
          WHERE group_id = ?1
            AND id > COALESCE((SELECT cursor FROM read_markers WHERE group_id = ?1), 0)
            AND kind NOT IN ({not_unread})
            AND (?2 IS NULL OR sender_identity IS NULL OR sender_identity != ?2)"
    )
}

fn outbox_row(r: &rusqlite::Row<'_>) -> Result<OutboxRow, rusqlite::Error> {
    Ok(OutboxRow {
        id: r.get(0)?,
        mailbox_id: r.get(1)?,
        delivery_id: r.get(2)?,
        event_id: r.get(3)?,
        hpke_enc: r.get(4)?,
        ciphertext: r.get(5)?,
        state: r.get(6)?,
        attempts: r.get(7)?,
    })
}

pub struct Delivery {
    conn: SharedConn,
}

impl Delivery {
    /// Pending and failed/expired notifications; acceptance is not delivery.
    pub fn notification_counts(&self, event: &[u8], now: i64) -> rusqlite::Result<(u32, u32)> {
        self.conn
            .lock()
            .query_row(NOTIFICATION_COUNTS, params![event, now], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
    }

    /// Wrap an open profile connection. Opening the connection already
    /// brought its schema up to date (see [`crate::schema`]).
    pub fn open(conn: SharedConn) -> Result<Self, rusqlite::Error> {
        Ok(Self { conn })
    }

    /// Enqueue one sealed envelope for the event it carries. Call inside
    /// the send unit of work.
    pub fn enqueue(
        &self,
        mailbox_id: &[u8],
        delivery_id: &[u8],
        event_id: Option<&[u8]>,
        hpke_enc: &[u8],
        ciphertext: &[u8],
    ) -> Result<(), rusqlite::Error> {
        self.conn.lock().execute(
            "INSERT INTO outbox (mailbox_id, delivery_id, event_id, hpke_enc, ciphertext) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![mailbox_id, delivery_id, event_id, hpke_enc, ciphertext],
        )?;
        Ok(())
    }

    /// Delivery state of every envelope produced for an event, as the
    /// sender can truthfully know it: `queued`, `accepted` (with the relay's
    /// effective expiry) or `expired-unknown` once that expiry has passed.
    /// Relay acceptance never becomes "delivered" or "read" (DOMAIN_MODEL §6).
    pub fn states_for_event(
        &self,
        event_id: &[u8],
        now: i64,
    ) -> Result<Vec<(Vec<u8>, String)>, rusqlite::Error> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(STATES_FOR_EVENT)?;
        let rows = stmt.query_map(params![event_id], |r| {
            let mailbox: Vec<u8> = r.get(0)?;
            let state: String = r.get(1)?;
            let expires: Option<i64> = r.get(2)?;
            let label = match (state.as_str(), expires) {
                ("sealed", _) => "queued".to_string(),
                ("accepted", Some(t)) if t <= now => "expired/unknown".to_string(),
                ("accepted", Some(t)) => format!("accepted (relay keeps it until {t})"),
                ("accepted", None) => "accepted".to_string(),
                ("undeliverable", _) => "undeliverable (mailbox refused)".to_string(),
                (other, _) => other.to_string(),
            };
            Ok((mailbox, label))
        })?;
        rows.collect()
    }

    /// The identifier under which to record what a delivery brought: its
    /// [`received_event_id`], or a random one if an event that an earlier
    /// version stored already has it. Call inside the receive unit, after
    /// [`Self::record_incoming`], which is what detects a repeated delivery.
    pub fn event_id_for(
        &self,
        mailbox_id: &[u8],
        delivery_id: &[u8],
    ) -> Result<Vec<u8>, rusqlite::Error> {
        self.conn.lock().query_row(
            "SELECT CASE WHEN EXISTS (SELECT 1 FROM events WHERE event_id = ?1)
                    THEN randomblob(16) ELSE ?1 END",
            params![received_event_id(mailbox_id, delivery_id)],
            |r| r.get(0),
        )
    }

    /// Record a local event. Call inside the send or receive unit of work.
    pub fn record_event(
        &self,
        group_id: &[u8],
        event_id: &[u8],
        kind: &str,
        body: &[u8],
    ) -> Result<(), rusqlite::Error> {
        self.record_event_by(group_id, event_id, kind, body, None)
    }

    /// Record a local event together with who wrote it.
    pub fn record_event_by(
        &self,
        group_id: &[u8],
        event_id: &[u8],
        kind: &str,
        body: &[u8],
        sender: Option<&EventSender>,
    ) -> Result<(), rusqlite::Error> {
        self.conn.lock().execute(
            "INSERT INTO events (group_id, event_id, kind, body, sender_device, sender_identity)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                group_id,
                event_id,
                kind,
                body,
                sender.and_then(|s| s.device_id.as_ref()),
                sender.and_then(|s| s.identity_id.as_ref()),
            ],
        )?;
        Ok(())
    }

    /// Rows still to be published, oldest first. The bytes are the ones to
    /// retransmit; they are never regenerated.
    pub fn pending(&self) -> Result<Vec<OutboxRow>, rusqlite::Error> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(PENDING)?;
        let rows = stmt.query_map([], outbox_row)?;
        rows.collect()
    }

    /// The rows of [`Self::pending`] without their bytes: `(id, mailbox)`. A
    /// device that never reads its mail may leave thousands.
    pub fn pending_ids(&self) -> Result<Vec<(i64, Vec<u8>)>, rusqlite::Error> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(PENDING_IDS)?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect()
    }

    /// One row, if it is still to be published.
    pub fn sealed(&self, id: i64) -> Result<Option<OutboxRow>, rusqlite::Error> {
        self.conn
            .lock()
            .query_row(SEALED, params![id], outbox_row)
            .optional()
    }

    pub fn mark_attempt(&self, id: i64) -> Result<(), rusqlite::Error> {
        self.conn.lock().execute(
            "UPDATE outbox SET attempts = attempts + 1 WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    /// This envelope will never go out: the relay refused it for good (every
    /// known capability rejected, too large) or its device was revoked. The
    /// row stays for the history; it is never retried and never counted as
    /// delivered.
    pub fn mark_undeliverable(&self, id: i64) -> Result<(), rusqlite::Error> {
        self.conn.lock().execute(
            "UPDATE outbox SET state = 'undeliverable' WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    /// The relay confirmed durable custody until `expires_at`. Idempotent.
    pub fn mark_accepted(&self, id: i64, expires_at: Option<i64>) -> Result<(), rusqlite::Error> {
        self.conn.lock().execute(
            "UPDATE outbox SET state = 'accepted', expires_at = COALESCE(?2, expires_at) WHERE id = ?1",
            params![id, expires_at],
        )?;
        Ok(())
    }

    /// Queue again the last `count` envelopes the relay accepted, as they
    /// were: the same bytes with the same delivery ids.
    #[cfg(feature = "tamper")]
    pub fn requeue_accepted(&self, count: u32) -> Result<usize, rusqlite::Error> {
        self.conn.lock().execute(
            "UPDATE outbox SET state = 'sealed' WHERE id IN
                 (SELECT id FROM outbox WHERE state = 'accepted' ORDER BY id DESC LIMIT ?1)",
            params![count],
        )
    }

    /// Say in a conversation that messages of one epoch were lost, once for
    /// each epoch. `identity` is who wrote them, if it can only be one.
    pub fn record_out_of_sync(
        &self,
        group_id: &[u8],
        epoch: u64,
        identity: Option<Vec<u8>>,
    ) -> Result<(), rusqlite::Error> {
        let mut body = Vec::new();
        ciborium::into_writer(&epoch, &mut body).expect("a number always encodes");
        self.conn.lock().execute(
            "INSERT INTO events (group_id, event_id, kind, body, sender_identity)
             SELECT ?1, randomblob(16), ?2, ?3, ?4
              WHERE NOT EXISTS (SELECT 1 FROM events
                                 WHERE group_id = ?1 AND kind = ?2 AND body = ?3)",
            params![group_id, OUT_OF_SYNC, body, identity],
        )?;
        Ok(())
    }

    /// Record an incoming delivery. Returns `false` if it was already
    /// recorded (duplicate). Call inside the receive unit of work, before
    /// any MLS processing.
    pub fn record_incoming(
        &self,
        mailbox_id: &[u8],
        delivery_id: &[u8],
        seq: i64,
    ) -> Result<bool, rusqlite::Error> {
        let n = self.conn.lock().execute(
            "INSERT OR IGNORE INTO inbox (mailbox_id, delivery_id, seq) VALUES (?1, ?2, ?3)",
            params![mailbox_id, delivery_id, seq],
        )?;
        Ok(n == 1)
    }

    /// Record that another device of the same person has said in a
    /// conversation that one with this credential is revoked. Call in the unit
    /// that reads it.
    ///
    /// It goes with what was read, under the conversation in place of a
    /// mailbox: the id of a conversation is longer, and everything else asks
    /// for a mailbox. A table for it needs a new version of the profile.
    pub fn record_told(
        &self,
        group_id: &[u8],
        identity: &[u8],
        credential_hash: &[u8],
    ) -> Result<(), rusqlite::Error> {
        self.conn.lock().execute(
            "INSERT OR IGNORE INTO inbox (mailbox_id, delivery_id, seq, acked) VALUES (?1, ?2, 0, 1)",
            params![group_id, [identity, credential_hash].concat()],
        )?;
        Ok(())
    }

    /// Whether [`Self::record_told`] was called for them.
    pub fn was_told(
        &self,
        group_id: &[u8],
        identity: &[u8],
        credential_hash: &[u8],
    ) -> Result<bool, rusqlite::Error> {
        self.conn.lock().query_row(
            "SELECT EXISTS (SELECT 1 FROM inbox WHERE mailbox_id = ?1 AND delivery_id = ?2)",
            params![group_id, [identity, credential_hash].concat()],
            |r| r.get(0),
        )
    }

    /// Deliveries recorded but not yet ACKed to the relay.
    pub fn unacked(&self, mailbox_id: &[u8]) -> Result<Vec<Vec<u8>>, rusqlite::Error> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT delivery_id FROM inbox WHERE mailbox_id = ?1 AND acked = 0 ORDER BY seq",
        )?;
        let rows = stmt.query_map(params![mailbox_id], |r| r.get(0))?;
        rows.collect()
    }

    pub fn mark_acked(
        &self,
        mailbox_id: &[u8],
        delivery_ids: &[Vec<u8>],
    ) -> Result<(), rusqlite::Error> {
        let conn = self.conn.lock();
        for d in delivery_ids {
            conn.execute(
                "UPDATE inbox SET acked = 1 WHERE mailbox_id = ?1 AND delivery_id = ?2",
                params![mailbox_id, d],
            )?;
        }
        Ok(())
    }

    pub fn cursor(&self, mailbox_id: &[u8]) -> Result<i64, rusqlite::Error> {
        Ok(self
            .conn
            .lock()
            .query_row(
                "SELECT cursor FROM mailbox_cursor WHERE mailbox_id = ?1",
                params![mailbox_id],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(0))
    }

    pub fn set_cursor(&self, mailbox_id: &[u8], cursor: i64) -> Result<(), rusqlite::Error> {
        self.conn.lock().execute(
            "INSERT INTO mailbox_cursor (mailbox_id, cursor) VALUES (?1, ?2)
             ON CONFLICT(mailbox_id) DO UPDATE
             SET cursor = MAX(mailbox_cursor.cursor, excluded.cursor)",
            params![mailbox_id, cursor],
        )?;
        Ok(())
    }

    pub fn event_count(&self) -> Result<i64, rusqlite::Error> {
        self.conn.count("events")
    }

    /// Events of one kind across all groups: `(event_id, kind, body)`.
    pub fn events_of_kind(&self, kind: &str) -> Result<Vec<EventRow>, rusqlite::Error> {
        let conn = self.conn.lock();
        let mut stmt =
            conn.prepare("SELECT event_id, kind, body FROM events WHERE kind = ?1 ORDER BY id")?;
        let rows = stmt.query_map(params![kind], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.collect()
    }

    /// Move an event to another kind with a new body (a pending file that
    /// was downloaded, or found unavailable).
    pub fn update_event(
        &self,
        event_id: &[u8],
        kind: &str,
        body: &[u8],
    ) -> Result<(), rusqlite::Error> {
        self.conn.lock().execute(
            "UPDATE events SET kind = ?2, body = ?3 WHERE event_id = ?1",
            params![event_id, kind, body],
        )?;
        Ok(())
    }

    /// Events of a group: `(event_id, kind, body)` in local order.
    /// Every local event with its conversation and time, for the archive.
    pub fn all_events(&self) -> Result<Vec<ExportedEvent>, rusqlite::Error> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare("SELECT group_id, event_id, kind, body, created_at FROM events ORDER BY id")?;
        let rows = stmt.query_map([], |r| {
            Ok(ExportedEvent {
                group_id: r.get(0)?,
                event_id: r.get(1)?,
                kind: r.get(2)?,
                body: r.get(3)?,
                created_at: r.get(4)?,
            })
        })?;
        rows.collect()
    }

    /// How many events one conversation holds, without reading any of
    /// them: a summary needs the number, not the bodies.
    pub fn events_count(&self, group_id: &[u8]) -> Result<usize, rusqlite::Error> {
        let conn = self.conn.lock();
        let count: i64 = conn.query_row(EVENTS_COUNT, params![group_id], |r| r.get(0))?;
        Ok(count as usize)
    }

    /// One page of a conversation's events, newest first. `before` excludes
    /// everything at or above that cursor, so a page never shifts under a
    /// reader: an event recorded meanwhile takes a higher identifier and
    /// belongs to a newer page, never to one already read.
    pub fn events_page(
        &self,
        group_id: &[u8],
        before: Option<i64>,
        limit: usize,
    ) -> Result<Vec<PagedEvent>, rusqlite::Error> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(EVENTS_PAGE)?;
        let rows = stmt.query_map(params![group_id, before, limit as i64], |r| {
            Ok(PagedEvent {
                cursor: r.get(0)?,
                event_id: r.get(1)?,
                kind: r.get(2)?,
                body: r.get(3)?,
                created_at: r.get(4)?,
                sender_device: r.get(5)?,
                sender_identity: r.get(6)?,
            })
        })?;
        rows.collect()
    }

    /// Mark `group` read up to `cursor`. A marker only moves forward, and
    /// never past the newest event the conversation holds, so a stale or
    /// overreaching caller cannot hide what arrives later. Returns the
    /// marker in effect; 0 while nothing has been read.
    pub fn mark_read(&self, group_id: &[u8], cursor: i64) -> Result<i64, rusqlite::Error> {
        let conn = self.conn.lock();
        conn.execute(MARK_READ, params![group_id, cursor])?;
        drop(conn);
        self.read_cursor(group_id)
    }

    /// How far `group` has been read on this device; 0 while nothing has.
    pub fn read_cursor(&self, group_id: &[u8]) -> Result<i64, rusqlite::Error> {
        self.conn.lock().query_row(
            "SELECT COALESCE((SELECT cursor FROM read_markers WHERE group_id = ?1), 0)",
            params![group_id],
            |r| r.get(0),
        )
    }

    /// Events after the read marker that another identity wrote. What this
    /// device or another device of `own_identity` wrote is never unread,
    /// and neither are local notices.
    pub fn unread_count(
        &self,
        group_id: &[u8],
        own_identity: Option<&[u8]>,
    ) -> Result<u32, rusqlite::Error> {
        self.conn
            .lock()
            .query_row(&unread_count_sql(), params![group_id, own_identity], |r| {
                r.get(0)
            })
    }

    pub fn events(&self, group_id: &[u8]) -> Result<Vec<EventRow>, rusqlite::Error> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare("SELECT event_id, kind, body FROM events WHERE group_id = ?1 ORDER BY id")?;
        let rows = stmt.query_map(params![group_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.collect()
    }
}

#[cfg(test)]
mod tests;
