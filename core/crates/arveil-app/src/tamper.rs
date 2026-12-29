//! A client that breaks one rule on purpose, so that the scenarios of
//! `scripts/bench` can check what the others do about it. It exists only with
//! the `tamper` feature, which a release build refuses to compile.
//!
//! `ARVEIL_TAMPER=<operation>=<value>` chooses the rule, one for each run.
//! Without it this client behaves as any other. A new operation arrives with
//! the change that protects from it.
use crate::*;

enum Operation {
    /// Send again the last envelopes that the relay had already accepted.
    Repeat(u32),
    /// Add a line of one's own to the list of members.
    Roster(String),
    /// Choose the delivery id of every envelope, in hexadecimal.
    Delivery(Vec<u8>),
    /// Send this many bytes that mean nothing in place of the MLS message.
    Unreadable(usize),
    /// Choose the id of the conversation that is started (hexadecimal; it
    /// may be empty).
    Group(Vec<u8>),
    /// Send, in place of a text, a proposal to remove the device with this id
    /// (hexadecimal).
    Propose(Vec<u8>),
}

/// A request that is not understood is an error: a scenario must not pass
/// because nothing was broken.
fn operation() -> Result<Option<Operation>, CliError> {
    let Ok(request) = std::env::var("ARVEIL_TAMPER") else {
        return Ok(None);
    };
    match request.split_once('=') {
        Some(("repeat", count)) => count.parse().map(Operation::Repeat).ok(),
        Some(("roster", line)) => Some(Operation::Roster(line.to_owned())),
        Some(("delivery", id)) => hex::decode(id).map(Operation::Delivery).ok(),
        Some(("unreadable", size)) => size.parse().map(Operation::Unreadable).ok(),
        Some(("group", id)) => hex::decode(id).map(Operation::Group).ok(),
        Some(("propose", device)) => hex::decode(device).map(Operation::Propose).ok(),
        _ => None,
    }
    .map(Some)
    .ok_or_else(|| CliError::Internal(format!("ARVEIL_TAMPER={request} is not an operation")))
}

/// Runs each time this device is about to send what it has queued.
pub(super) fn before_publishing(s: &Session) -> Result<(), CliError> {
    if let Some(Operation::Repeat(count)) = operation()? {
        s.delivery
            .requeue_accepted(count)
            .map_err(storage_error("outbox"))?;
    }
    Ok(())
}

/// Goes after the lines of the real members.
pub(super) fn roster_line() -> Result<Option<String>, CliError> {
    Ok(match operation()? {
        Some(Operation::Roster(line)) => Some(line),
        _ => None,
    })
}

pub(super) fn delivery_id(random: Vec<u8>) -> Result<Vec<u8>, CliError> {
    Ok(match operation()? {
        Some(Operation::Delivery(id)) => id,
        _ => random,
    })
}

/// What the envelope carries when it is not the message it should.
pub(super) fn unreadable() -> Result<Option<Vec<u8>>, CliError> {
    Ok(match operation()? {
        Some(Operation::Unreadable(size)) => Some(vec![0xff; size]),
        _ => None,
    })
}

pub(super) fn create_group<C: MlsConfig>(
    engine: &Engine<C>,
) -> Result<Result<Group<C>, MlsError>, CliError> {
    Ok(match operation()? {
        Some(Operation::Group(id)) => engine.create_group_named(id),
        _ => engine.create_group(),
    })
}

pub(super) fn proposal<C: MlsConfig>(group: &mut Group<C>) -> Result<Option<MlsMessage>, CliError> {
    let Some(Operation::Propose(device)) = operation()? else {
        return Ok(None);
    };
    let mut members = group.roster().members().into_iter();
    let leaf = members
        .find(|m| {
            let name = m.signing_identity.credential.as_basic();
            name.is_some_and(|name| name.identifier == device)
        })
        .ok_or_else(|| CliError::Domain("that device is not in the conversation".into()))?
        .index;
    group
        .propose_remove(leaf, Vec::new())
        .map(Some)
        .map_err(protocol_error("mls propose"))
}
