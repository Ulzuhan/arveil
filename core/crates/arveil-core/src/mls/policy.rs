//! Group policy carried in the authenticated GroupContext and enforced by
//! every member before any commit changes state (`docs/PROTOCOL.md` §5).
//!
//! Phase 2 profile (version 2, REVIEW-v0.3 §3.1): the authorized committer
//! is the **lowest leaf that is not known to be revoked**. A device that
//! wants to displace the leaves below it must remove them in the same
//! commit, and every member checks independently that each of those leaves
//! was revoked by a manifest it verified under that identity's own root.
//! There is no election and no relay sequencing: the committer is a
//! function of state every member already validates.
//!
//! A device known to be revoked changes nothing by itself. What it did before
//! its revocation still counts, and only what others wrote after it can tell
//! ([`PolicyError::RevokedCommitter`]).
//!
//! A commit has only what its committer decided: members to add and to
//! remove, inside the commit itself. MLS would also let any member send a
//! proposal for the committer to take up.

use mls_rs::MlsRules;
use mls_rs::group::proposal::{BorrowedProposal, Proposal};
use mls_rs::group::{GroupContext, Roster};
use mls_rs::mls_rules::{
    CommitDirection, CommitOptions, CommitSource, DefaultMlsRules, EncryptionOptions,
    ProposalBundle,
};
use mls_rs_codec::{MlsDecode, MlsEncode, MlsSize};
use mls_rs_core::error::IntoAnyError;
use mls_rs_core::extension::{ExtensionType, MlsCodecExtension};
use mls_rs_core::group::Member;

use crate::storage::SharedConn;

/// Private-use extension type (RFC 9420 §17.3 reserves 0xF000–0xFFFF).
pub const GROUP_POLICY_EXTENSION_TYPE: ExtensionType = ExtensionType::new(0xF000);

/// Authenticated group policy. Version 2: the lowest active leaf commits.
/// `creator_leaf` records who created the group; it is informational and
/// never overrides the rule.
#[derive(Clone, Debug, PartialEq, Eq, MlsSize, MlsEncode, MlsDecode)]
pub struct GroupPolicy {
    pub version: u8,
    pub creator_leaf: u32,
}

impl GroupPolicy {
    pub const VERSION: u8 = 2;

    pub fn lowest_active_leaf(creator_leaf: u32) -> Self {
        Self {
            version: Self::VERSION,
            creator_leaf,
        }
    }
}

impl MlsCodecExtension for GroupPolicy {
    fn extension_type() -> ExtensionType {
        GROUP_POLICY_EXTENSION_TYPE
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PolicyError {
    #[error(
        "group context carries no Arveil policy extension; refusing to commit or accept commits"
    )]
    MissingPolicy,
    #[error("unsupported policy version {0}")]
    UnsupportedVersion(u8),
    #[error(
        "commit from leaf {committer} refused: leaf {blocking} is lower and not known to be revoked; only the lowest active leaf may commit ({direction:?})"
    )]
    UnauthorizedCommitter {
        committer: u32,
        blocking: u32,
        direction: CommitDirection,
    },
    #[error(
        "commit from leaf {committer} refused: it must also remove the revoked leaf {revoked} below it ({direction:?})"
    )]
    RevokedLeafNotRemoved {
        committer: u32,
        revoked: u32,
        direction: CommitDirection,
    },
    /// It may be from before the revocation, which this rule cannot know.
    #[error(
        "commit from leaf {committer} refused: that leaf is known to be revoked ({direction:?})"
    )]
    RevokedCommitter {
        committer: u32,
        direction: CommitDirection,
    },
    #[error("external commits are not accepted in this profile")]
    ExternalCommit,
    #[error(
        "commit from leaf {committer} refused: it may only add and remove members, and it has {found} ({direction:?})"
    )]
    ForbiddenProposal {
        committer: u32,
        found: String,
        direction: CommitDirection,
    },
    #[error("policy extension unreadable: {0}")]
    Extension(String),
    /// Not a matter of the commit: this device cannot say who is revoked.
    #[error("revocations cannot be read: {0}")]
    Storage(#[source] rusqlite::Error),
}

impl IntoAnyError for PolicyError {
    fn into_dyn_error(self) -> Result<Box<dyn std::error::Error + Send + Sync>, Self> {
        Ok(Box::new(self))
    }
}

/// `MlsRules` that fail closed: no policy in the context means no commits.
///
/// The revocation state comes from this device's own store: a leaf counts as
/// revoked only once a manifest signed by its identity's root has been
/// verified and recorded ([`crate::client::Client::peer_manifest_accept`]),
/// and only as a member of this group, because a device id alone does not say
/// whose it is. Until then the member refuses the successor's commit and
/// retries after the next manifest refresh, rather than trusting the commit's
/// own claim.
#[derive(Clone, Debug, Default)]
pub struct PolicyRules {
    inner: DefaultMlsRules,
    conn: Option<SharedConn>,
    /// Accept a change by a device known to be revoked.
    from_revoked: bool,
}

/// Is this member of the group recorded as revoked? Rules without a store
/// know of no revocation.
fn revoked(
    conn: &Option<SharedConn>,
    group_id: &[u8],
    device_id: &[u8],
) -> Result<bool, PolicyError> {
    conn.as_ref().map_or(Ok(false), |conn| {
        crate::client::leaf_revoked(&conn.lock(), group_id, device_id).map_err(PolicyError::Storage)
    })
}

fn device_of(m: &Member) -> Vec<u8> {
    m.signing_identity
        .credential
        .as_basic()
        .map(|b| b.identifier.clone())
        .unwrap_or_default()
}

/// Only what the committer decided. What others proposed is left out of a
/// commit of this device, so that nobody keeps it from making one. A commit
/// that arrives is judged as a whole: every member has to do the same with it,
/// and not all of them may have a proposal that it only names.
pub(super) fn decided_by(
    committer: u32,
    direction: CommitDirection,
    mut proposals: ProposalBundle,
) -> Result<ProposalBundle, PolicyError> {
    if direction == CommitDirection::Send {
        proposals.retain(|p| Ok::<_, PolicyError>(p.is_by_value()))?;
        proposals.retain_custom(|p| Ok::<_, PolicyError>(p.is_by_value()))?;
    }
    for p in proposals.iter_proposals() {
        let found = match p.proposal {
            _ if p.is_by_reference() => "a proposal sent apart".into(),
            BorrowedProposal::Add(_) | BorrowedProposal::Remove(_) => continue,
            other => format!(
                "a proposal of type {}",
                *Proposal::from(other).proposal_type()
            ),
        };
        return Err(PolicyError::ForbiddenProposal {
            committer,
            found,
            direction,
        });
    }
    Ok(proposals)
}

impl PolicyRules {
    /// Rules backed by this device's store, so revocations are known.
    pub fn new(conn: SharedConn) -> Self {
        Self {
            inner: DefaultMlsRules::default(),
            conn: Some(conn),
            from_revoked: false,
        }
    }

    /// The same rules for changes that came before the revocation of the
    /// device that made them.
    pub fn before_revocations(conn: SharedConn) -> Self {
        Self {
            from_revoked: true,
            ..Self::new(conn)
        }
    }

    fn policy_of(context: &GroupContext) -> Result<GroupPolicy, PolicyError> {
        let policy = context
            .extensions
            .get_as::<GroupPolicy>()
            .map_err(|e| PolicyError::Extension(e.to_string()))?
            .ok_or(PolicyError::MissingPolicy)?;
        if policy.version != GroupPolicy::VERSION {
            return Err(PolicyError::UnsupportedVersion(policy.version));
        }
        Ok(policy)
    }
}

#[cfg_attr(not(mls_build_async), maybe_async::must_be_sync)]
#[cfg_attr(mls_build_async, maybe_async::must_be_async)]
impl MlsRules for PolicyRules {
    type Error = PolicyError;

    async fn filter_proposals(
        &self,
        direction: CommitDirection,
        source: CommitSource,
        current_roster: &Roster,
        current_context: &GroupContext,
        proposals: ProposalBundle,
    ) -> Result<ProposalBundle, Self::Error> {
        let _policy = Self::policy_of(current_context)?;
        let (committer, device) = match &source {
            CommitSource::ExistingMember(m) => (m.index, device_of(m)),
            CommitSource::NewMember(_) => return Err(PolicyError::ExternalCommit),
        };
        // Before who may commit: a removal that somebody else proposed must not
        // count as one of this committer.
        let proposals = decided_by(committer, direction, proposals)?;
        // Every leaf below the committer must be revoked *and* removed by
        // this very commit. With no lower leaf, the committer is the lowest
        // active one and may commit freely.
        let removed: Vec<u32> = proposals
            .remove_proposals()
            .iter()
            .map(|p| p.proposal.to_remove())
            .collect();
        for member in current_roster
            .members_iter()
            .filter(|m| m.index < committer)
        {
            if !revoked(&self.conn, current_context.group_id(), &device_of(&member))? {
                return Err(PolicyError::UnauthorizedCommitter {
                    committer,
                    blocking: member.index,
                    direction,
                });
            }
            if !removed.contains(&member.index) {
                return Err(PolicyError::RevokedLeafNotRemoved {
                    committer,
                    revoked: member.index,
                    direction,
                });
            }
        }
        if !self.from_revoked && revoked(&self.conn, current_context.group_id(), &device)? {
            return Err(PolicyError::RevokedCommitter {
                committer,
                direction,
            });
        }
        Ok(self
            .inner
            .filter_proposals(
                direction,
                source,
                current_roster,
                current_context,
                proposals,
            )
            .await
            .unwrap_or_else(|never| match never {}))
    }

    fn commit_options(
        &self,
        new_roster: &Roster,
        new_context: &GroupContext,
        proposals: &ProposalBundle,
    ) -> Result<CommitOptions, Self::Error> {
        Ok(self
            .inner
            .commit_options(new_roster, new_context, proposals)
            .unwrap_or_else(|never| match never {}))
    }

    fn encryption_options(
        &self,
        current_roster: &Roster,
        current_context: &GroupContext,
    ) -> Result<EncryptionOptions, Self::Error> {
        Ok(self
            .inner
            .encryption_options(current_roster, current_context)
            .unwrap_or_else(|never| match never {}))
    }
}
