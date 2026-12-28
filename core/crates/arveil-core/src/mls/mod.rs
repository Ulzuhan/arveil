//! MLS integration (ADR-002: mls-rs, selected after the M0.5 spike).

pub mod engine;
pub mod policy;
pub mod store;

pub use engine::{CIPHERSUITE, Engine, GROUP_ID_LEN, JoinError, MlsIdentity, open};
pub use policy::{GroupPolicy, PolicyError, PolicyRules};

#[cfg(test)]
mod tests;
