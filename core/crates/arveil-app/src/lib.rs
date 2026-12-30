//! Application layer for Arveil conversations.
//!
//! `chat start` claims one KeyPackage per peer, creates a group whose
//! context carries the Arveil policy (creator = committer), adds every peer
//! in one commit, seals the Welcome to each peer and then sends the roster
//! (every member's route, including its own) inside the group.
//! `chat add` (creator only) adds a member later: Welcome to the newcomer,
//! commit to the existing members, updated roster to everyone.
//! `chat send` runs the send unit once (MLS encrypt + persist + event) and
//! enqueues one envelope per routable peer; peers without a route are
//! visible as pending. `chat sync` publishes what is pending, then fetches
//! the mailbox and runs the receive unit per envelope before ACKing.
//!
//! Set `ARVEIL_CRASH_AFTER_COMMIT=1` to make `chat send` exit right after
//! the send unit committed and before anything is published (I-04).

mod archives;
pub use archives::{
    ArchiveEntry, ArchiveExport, ArchiveImport, ArchivePage, ArchiveReceipt, MAX_ARCHIVE_BYTES,
};
mod attachment_ui;
mod branch;
pub mod carrier;
mod invitations;
pub mod links;
pub mod qr;
mod requests;
pub use arveil_core::client::{CardUse, VerifiedHow};
pub use attachment_ui::{AttachmentState, AttachmentSummary, MAX_ATTACHMENT_BYTES};
pub use invitations::{InvitationAction, InvitationOutput, InvitationPolicy, InvitationView};
pub use requests::{CardOffer, CardPreview, Hello, RequestSummary};
mod contacts;
#[cfg(test)]
mod device_tests;
mod devices;
#[cfg(test)]
mod history_tests;
#[cfg(test)]
mod message_tests;
pub use devices::{DeviceInventory, ManagedDevice, RevocationProgress};
mod conversation_ui;
pub use contacts::{ContactDevice, ContactSummary, SavedRecipient};
pub use conversation_ui::{ConversationRoute, RoutePreview};
mod key_packages;
mod notifications;
mod onboarding;
mod receive;
mod recovery;
#[cfg(feature = "tamper")]
mod tamper;
pub mod updates;
pub mod watch;
pub use key_packages::{KeyPackageLevel, KeyPackageSupply};
pub use recovery::{KitExport, RecoveryRequest, RecoveryResult};

pub use arveil_core::client::{DeviceChange, EnrollmentPhase, PairingCompletionPhase, SavedKit};
pub use onboarding::{
    DeviceLinkAuthorization, DeviceLinkRequest, Enrollment, EnrollmentFinish, Identity,
    JoinOutcome, LinkOffer, LinkRequest, LinkedDevice, PairingSession, PairingVerification,
    finish_enrollment,
};

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::{File, OpenOptions, TryLockError};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak, mpsc};

use arveil_core::attachments::{self, FileDescriptor};
use arveil_core::channel::codec::{EnvelopeItem, Payload};
use arveil_core::client::{
    Client, ClientError, Conversation, OwnMailbox, Peer, StoredDevice, StoredRealm,
};
use arveil_core::delivery::{Delivery, EventSender, OutboxRow, PagedEvent};
use arveil_core::envelope::{self, EnvelopeContext, EnvelopeError, KIND_MLS};
use arveil_core::identity::IdentityError;
use arveil_core::mls::{Engine, GROUP_ID_LEN, JoinError};
use arveil_core::storage::{SharedConn, StorageError};
use futures_util::FutureExt;
use futures_util::stream::{FuturesUnordered, StreamExt};
use mls_rs::client_builder::MlsConfig;
use mls_rs::error::MlsError;
use mls_rs::group::{ContentType, Group, Member, ReceivedMessage, Sender};
use mls_rs::{MlsMessage, MlsMessageDescription, WireFormat};
use serde::{Deserialize, Serialize};

use crate::carrier::{Bootstrap, CliError, Connection, FailureKind};
use crate::receive::{
    Failure, Held, MlsContext, PageOutcome, Receiver, RejectReason, Stop, Verdict, WaitReason,
    Waiting, classify_client, classify_join, classify_mls, guarded, process_page,
};

fn storage_error<E: std::error::Error + 'static>(context: &str) -> impl FnOnce(E) -> CliError + '_ {
    move |error| CliError::local(CliError::Storage, context, &error)
}

fn protocol_error<E: std::error::Error + 'static>(
    context: &str,
) -> impl FnOnce(E) -> CliError + '_ {
    move |error| CliError::local(CliError::Protocol, context, &error)
}

fn domain_error<E: std::error::Error + 'static>(context: &str) -> impl FnOnce(E) -> CliError + '_ {
    move |error| CliError::local(CliError::Domain, context, &error)
}

fn filesystem_error(context: &str) -> impl FnOnce(std::io::Error) -> CliError + '_ {
    move |error| CliError::local(CliError::FileSystem, context, &error)
}

/// A business operation exposed to every Arveil front end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Invitations,
    CreateIdentity,
    Enroll,
    CreateLinkRequest,
    AuthorizeLink,
    CompleteLink,
    BeginPairing,
    AwaitPairing,
    ApprovePairing,
    ConfirmPairing,
    CancelPairing,
    QueryPendingPairing,
    OfferLink,
    AwaitLinkRequest,
    AnswerLink,
    JoinLink,
    OfferCard,
    CloseCard,
    QuerySharedCards,
    SetCardName,
    QueryCardName,
    PreviewCard,
    StartFromCard,
    AnswerRequest,
    ExportArchive,
    ImportArchive,
    QueryArchivePage,
    ExportArchiveFile,
    ExportKit,
    ConfirmKitSaved,
    RestoreKit,
    ResumeRecovery,
    QueryOnboarding,
    QueryKeyPackageSupply,
    CheckKeyPackages,
    ReplenishKeyPackages,
    SetNotificationHint,
    RegisterWatchKey,
    ClearWatchKey,
    QueryWatchCredentials,
    QueryDevices,
    QueryContacts,
    SaveContact,
    RenameContact,
    VerifyContact,
    CreateContactConversation,
    QueryOwnRoute,
    PreviewRoutes,
    CreateRouteConversation,
    QueueMessage,
    CreateConversation,
    AddDevice,
    RemoveDevice,
    SendMessage,
    SendFile,
    Sync,
    RevokeDevice,
    QueryConversations,
    QueryPeers,
    QueryHistoryPage,
    SearchHistory,
    MarkRead,
    QueryArchived,
    QueueAttachment,
    ResumeAttachment,
    CancelAttachment,
    ExportAttachment,
}

/// A command accepted by the serial executor for one client profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClientCommand {
    Invitations {
        action: InvitationAction,
    },
    QueueAttachment {
        group: Vec<u8>,
        name: String,
        bytes: Vec<u8>,
    },
    ResumeAttachment {
        bootstrap: String,
        group: Vec<u8>,
        event_id: Vec<u8>,
    },
    CancelAttachment {
        group: Vec<u8>,
        event_id: Vec<u8>,
    },
    ExportAttachment {
        group: Vec<u8>,
        event_id: Vec<u8>,
    },
    CreateIdentity,
    Enroll {
        bootstrap: String,
        invite: String,
    },
    CreateLinkRequest,
    AuthorizeLink {
        bootstrap: String,
        request: String,
    },
    CompleteLink {
        bootstrap: String,
        grant: String,
    },
    BeginPairing {
        bootstrap: String,
    },
    AwaitPairing {
        bootstrap: String,
        session: PairingSession,
    },
    ApprovePairing {
        bootstrap: String,
        code: String,
    },
    ConfirmPairing {
        bootstrap: String,
        session_id: Vec<u8>,
        verification_code: String,
    },
    CancelPairing {
        session_id: Vec<u8>,
    },
    QueryPendingPairing,
    OfferLink,
    AwaitLinkRequest {
        pair_id: Vec<u8>,
    },
    AnswerLink {
        pair_id: Vec<u8>,
        approve: bool,
    },
    JoinLink {
        text: String,
        description: Option<String>,
        scanned: bool,
    },
    OfferCard {
        in_person: bool,
    },
    CloseCard {
        secret: Vec<u8>,
    },
    QuerySharedCards,
    SetCardName {
        name: Option<String>,
    },
    QueryCardName,
    PreviewCard {
        text: String,
    },
    StartFromCard {
        bootstrap: String,
        text: String,
        scanned: bool,
    },
    AnswerRequest {
        group_id: Vec<u8>,
        accept: bool,
    },
    ExportArchive,
    ImportArchive {
        request: ArchiveImport,
    },
    QueryArchivePage {
        before: Option<i64>,
        limit: u32,
    },
    ExportArchiveFile {
        group: Vec<u8>,
        event_id: Vec<u8>,
    },
    ExportKit,
    ConfirmKitSaved,
    RestoreKit {
        request: RecoveryRequest,
    },
    ResumeRecovery,
    QueryOnboarding,
    QueryKeyPackageSupply,
    CheckKeyPackages,
    ReplenishKeyPackages,
    SetNotificationHint {
        endpoint: String,
    },
    RegisterWatchKey,
    ClearWatchKey,
    QueryWatchCredentials,
    QueryDevices,
    QueryContacts,
    SaveContact {
        route: String,
        name: String,
        safety_number: Option<String>,
    },
    RenameContact {
        identity: Vec<u8>,
        name: String,
    },
    VerifyContact {
        identity: Vec<u8>,
        safety_number: String,
    },
    CreateContactConversation {
        bootstrap: String,
        recipients: Vec<SavedRecipient>,
    },
    QueryOwnRoute,
    PreviewRoutes {
        routes: Vec<String>,
    },
    CreateRouteConversation {
        bootstrap: String,
        routes: Vec<ConversationRoute>,
    },
    QueueMessage {
        text: String,
        group: String,
    },
    CreateConversation {
        bootstrap: String,
        peer_routes: Vec<String>,
    },
    AddDevice {
        bootstrap: String,
        peer_route: String,
        group: Option<String>,
    },
    RemoveDevice {
        bootstrap: String,
        device_id: String,
        group: Option<String>,
    },
    SendMessage {
        bootstrap: String,
        text: String,
        group: Option<String>,
    },
    SendFile {
        bootstrap: String,
        path: PathBuf,
        group: Option<String>,
    },
    Sync {
        bootstrap: String,
    },
    RevokeDevice {
        bootstrap: String,
        device_id: String,
    },
    QueryConversations,
    QueryPeers {
        group: Vec<u8>,
    },
    QueryHistoryPage {
        group: Vec<u8>,
        before: Option<i64>,
        limit: usize,
    },
    SearchHistory {
        group: Vec<u8>,
        text: String,
        before: Option<i64>,
        limit: usize,
    },
    MarkRead {
        group: Vec<u8>,
        cursor: i64,
    },
    QueryArchived {
        group: Option<Vec<u8>>,
    },
    /// Panics on purpose, inside a transaction that has already written.
    /// The contract for a panic is only worth what its test proves.
    #[cfg(test)]
    PanicProbe,
}

impl ClientCommand {
    fn operation(&self) -> Operation {
        match self {
            Self::Invitations { .. } => Operation::Invitations,
            Self::CreateIdentity => Operation::CreateIdentity,
            Self::Enroll { .. } => Operation::Enroll,
            Self::CreateLinkRequest => Operation::CreateLinkRequest,
            Self::AuthorizeLink { .. } => Operation::AuthorizeLink,
            Self::CompleteLink { .. } => Operation::CompleteLink,
            Self::BeginPairing { .. } => Operation::BeginPairing,
            Self::AwaitPairing { .. } => Operation::AwaitPairing,
            Self::ApprovePairing { .. } => Operation::ApprovePairing,
            Self::ConfirmPairing { .. } => Operation::ConfirmPairing,
            Self::CancelPairing { .. } => Operation::CancelPairing,
            Self::QueryPendingPairing => Operation::QueryPendingPairing,
            Self::OfferLink => Operation::OfferLink,
            Self::AwaitLinkRequest { .. } => Operation::AwaitLinkRequest,
            Self::AnswerLink { .. } => Operation::AnswerLink,
            Self::JoinLink { .. } => Operation::JoinLink,
            Self::OfferCard { .. } => Operation::OfferCard,
            Self::CloseCard { .. } => Operation::CloseCard,
            Self::QuerySharedCards => Operation::QuerySharedCards,
            Self::SetCardName { .. } => Operation::SetCardName,
            Self::QueryCardName => Operation::QueryCardName,
            Self::PreviewCard { .. } => Operation::PreviewCard,
            Self::StartFromCard { .. } => Operation::StartFromCard,
            Self::AnswerRequest { .. } => Operation::AnswerRequest,
            Self::QueryOnboarding => Operation::QueryOnboarding,
            Self::QueryKeyPackageSupply => Operation::QueryKeyPackageSupply,
            Self::CheckKeyPackages => Operation::CheckKeyPackages,
            Self::ReplenishKeyPackages => Operation::ReplenishKeyPackages,
            Self::SetNotificationHint { .. } => Operation::SetNotificationHint,
            Self::RegisterWatchKey => Operation::RegisterWatchKey,
            Self::ClearWatchKey => Operation::ClearWatchKey,
            Self::QueryWatchCredentials => Operation::QueryWatchCredentials,
            Self::QueueAttachment { .. } => Operation::QueueAttachment,
            Self::ResumeAttachment { .. } => Operation::ResumeAttachment,
            Self::CancelAttachment { .. } => Operation::CancelAttachment,
            Self::ExportAttachment { .. } => Operation::ExportAttachment,
            Self::ExportArchive => Operation::ExportArchive,
            Self::ImportArchive { .. } => Operation::ImportArchive,
            Self::QueryArchivePage { .. } => Operation::QueryArchivePage,
            Self::ExportArchiveFile { .. } => Operation::ExportArchiveFile,
            Self::ExportKit => Operation::ExportKit,
            Self::ConfirmKitSaved => Operation::ConfirmKitSaved,
            Self::RestoreKit { .. } => Operation::RestoreKit,
            Self::ResumeRecovery => Operation::ResumeRecovery,
            Self::QueryDevices => Operation::QueryDevices,
            Self::QueryContacts => Operation::QueryContacts,
            Self::SaveContact { .. } => Operation::SaveContact,
            Self::RenameContact { .. } => Operation::RenameContact,
            Self::VerifyContact { .. } => Operation::VerifyContact,
            Self::CreateContactConversation { .. } => Operation::CreateContactConversation,
            Self::QueryOwnRoute => Operation::QueryOwnRoute,
            Self::PreviewRoutes { .. } => Operation::PreviewRoutes,
            Self::CreateRouteConversation { .. } => Operation::CreateRouteConversation,
            Self::QueueMessage { .. } => Operation::QueueMessage,
            Self::CreateConversation { .. } => Operation::CreateConversation,
            Self::AddDevice { .. } => Operation::AddDevice,
            Self::RemoveDevice { .. } => Operation::RemoveDevice,
            Self::SendMessage { .. } => Operation::SendMessage,
            Self::SendFile { .. } => Operation::SendFile,
            Self::Sync { .. } => Operation::Sync,
            Self::RevokeDevice { .. } => Operation::RevokeDevice,
            Self::QueryConversations => Operation::QueryConversations,
            Self::QueryPeers { .. } => Operation::QueryPeers,
            Self::QueryHistoryPage { .. } => Operation::QueryHistoryPage,
            Self::SearchHistory { .. } => Operation::SearchHistory,
            Self::MarkRead { .. } => Operation::MarkRead,
            Self::QueryArchived { .. } => Operation::QueryArchived,
            #[cfg(test)]
            Self::PanicProbe => Operation::Sync,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageKind {
    Text,
    File,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalAcceptance {
    PersistedToOutbox {
        envelopes: usize,
        peers_without_route: usize,
        revoked_devices: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MessageReceipt {
    pub group_id: Vec<u8>,
    pub event_id: Vec<u8>,
    pub kind: MessageKind,
    pub local_acceptance: LocalAcceptance,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeliveryStatus {
    Queued,
    Accepted { expires_at: u64 },
    Undeliverable { reason: String },
}

/// Structured changes that a GUI can apply directly to its local view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StateChange {
    IdentityCreated {
        identity_id: Vec<u8>,
        created_during_enrollment: bool,
    },
    DevicePrepared {
        device_id: Vec<u8>,
    },
    EnrollmentAccepted {
        identity_id: Vec<u8>,
    },
    EnrollmentEndpointListStored {
        sequence: u64,
    },
    MailboxCreated {
        mailbox_id: Vec<u8>,
    },
    KeyPackagesPublished {
        count: usize,
    },
    RouteAvailable {
        route: String,
    },
    LinkRequestCreated {
        device_id: Vec<u8>,
        request: String,
    },
    DeviceAuthorizationSigned {
        device_id: Vec<u8>,
        manifest_sequence: u64,
    },
    ManifestPublished {
        sequence: u64,
    },
    CredentialPublished,
    LinkGrantCreated {
        grant: String,
    },
    DeviceLinked {
        device_id: Vec<u8>,
        identity_id: Vec<u8>,
    },
    PairingStarted {
        session_id: Vec<u8>,
        device_id: Vec<u8>,
        code: String,
        expires_at: u64,
    },
    PairingVerificationReady {
        session_id: Vec<u8>,
        verification_code: String,
        expires_at: Option<u64>,
        confirmation_required: bool,
    },
    PairingGrantSent {
        session_id: Vec<u8>,
        verification_code: String,
    },
    PairingCancelled {
        session_id: Vec<u8>,
    },
    PairingCancellationRejected {
        session_id: Vec<u8>,
        reason: PairingCancellation,
    },
    PairingCompletionChanged {
        session_id: Vec<u8>,
        phase: PairingCompletionPhase,
    },
    LinkCompletionChanged {
        phase: PairingCompletionPhase,
    },
    PairingExpired {
        session_id: Vec<u8>,
    },
    /// The device that holds the root opened a rendezvous and shows its code.
    LinkOffered {
        pair_id: Vec<u8>,
        expires_at: u64,
    },
    /// A new device answered; both screens show the number.
    LinkRequested {
        pair_id: Vec<u8>,
        verification_code: String,
        device_id: Vec<u8>,
    },
    /// The person answered on the device that holds the root.
    LinkAnswered {
        pair_id: Vec<u8>,
        approved: bool,
    },
    /// A conversation's first event said which card it used, if any.
    HelloReceived {
        group_id: Vec<u8>,
        name: Option<String>,
        card: CardUse,
    },
    /// An in-person code bound to its sender's root: verified in person.
    ContactVerifiedInPerson {
        group_id: Vec<u8>,
        identity_id: Vec<u8>,
    },
    /// The person accepted or declined a request.
    RequestAnswered {
        group_id: Vec<u8>,
        accepted: bool,
    },
    MessageQueued {
        receipt: MessageReceipt,
        epoch: u64,
    },
    DeliveryChanged {
        event_id: Option<Vec<u8>>,
        mailbox_id: Vec<u8>,
        delivery_id: Vec<u8>,
        state: DeliveryStatus,
    },
    EnvelopesPublished {
        count: usize,
        pending: bool,
    },
    RelayUnavailable {
        pending: usize,
        reason: String,
    },
    ConversationCreated {
        group_id: Vec<u8>,
        peers: usize,
        epoch: u64,
    },
    ConversationJoined {
        group_id: Vec<u8>,
        epoch: u64,
    },
    RosterUpdated {
        group_id: Vec<u8>,
        peers: usize,
    },
    DeviceAdded {
        identity_id: Vec<u8>,
        device_id: Vec<u8>,
        epoch: u64,
    },
    DeviceRemoved {
        device_id: Vec<u8>,
        leaf: u32,
        epoch: u64,
    },
    CommitApplied {
        group_id: Vec<u8>,
        committer: u32,
        epoch: u64,
    },
    MessageReceived {
        group_id: Vec<u8>,
        event_id: Vec<u8>,
        body: Vec<u8>,
    },
    FileAnnounced {
        group_id: Vec<u8>,
        event_id: Vec<u8>,
        name: String,
        size: u64,
    },
    DuplicateDelivery {
        delivery_id: Vec<u8>,
    },
    /// An envelope that this sync could not read yet: it stays at the relay
    /// and the next sync tries again.
    DeliveryDeferred {
        delivery_id: Vec<u8>,
        /// Its conversation, if this profile has it.
        group_id: Option<Vec<u8>>,
        reason: String,
    },
    /// An envelope that is of no use. The relay deletes it.
    DeliveryRejected {
        delivery_id: Vec<u8>,
        reason: String,
    },
    /// A mailbox takes nothing for now. What this device has for it waits
    /// here, and goes out in order when it does.
    MailboxBlocked {
        mailbox_id: Vec<u8>,
        /// Its device is not reading what waits for it at the relay.
        full: bool,
        reason: String,
        devices: Vec<BlockedDevice>,
    },
    /// The relay refused one part of a sync, which went on without it. The
    /// next one tries again.
    SyncStepFailed {
        step: SyncStep,
        reason: String,
    },
    /// The totals of every page the sync read.
    SyncCompleted {
        fetched: usize,
        new: usize,
        acked: usize,
        /// It stopped at its limit: more may wait, for another sync to read.
        more: bool,
    },
    EndpointFallback {
        url: String,
    },
    EndpointFailed {
        url: String,
        reason: String,
    },
    EndpointListStored {
        sequence: u64,
        endpoints: usize,
    },
    EndpointListRejected {
        reason: String,
    },
    ManifestUpdated {
        identity_id: Vec<u8>,
        sequence: u64,
        active_devices: usize,
        revoked_devices: usize,
        source: ManifestSource,
        already_known: bool,
    },
    ManifestRejected {
        identity_id: Vec<u8>,
        reason: String,
    },
    DeviceRevoked {
        device_id: Vec<u8>,
        credential_hash: Vec<u8>,
    },
    RealmRevocationPublished,
    ConversationManifestSent {
        group_id: Vec<u8>,
        removal: RemovalOutcome,
    },
    /// Who was revoked could not be said there, or taken out. The next sync
    /// tries again.
    ConversationSkipped {
        group_id: Vec<u8>,
        reason: String,
    },
    /// This device is the one to take a revoked device out, but that one made a
    /// change first, and whoever revoked it has not said whether it counts.
    RemovalWaits {
        group_id: Vec<u8>,
    },
    KeyPackagesReplenished {
        previous: u32,
        published: usize,
    },
    ArchivedConversation {
        group_id: Vec<u8>,
    },
    ArchivedEvent {
        kind: String,
        body: Vec<u8>,
    },
    UploadRestarted {
        name: String,
        reason: UploadRestartReason,
    },
    UploadResumed {
        name: String,
        offset: usize,
        total: usize,
    },
    BlobUploaded {
        blob_id: Vec<u8>,
        ciphertext_size: usize,
        expires_at: u64,
    },
    FileDownloadResumed {
        name: String,
        offset: usize,
    },
    FileSaved {
        name: String,
        path: PathBuf,
    },
    FileUnavailable {
        name: String,
        reason: String,
    },
    MlsMessageProcessed {
        group_id: Vec<u8>,
        description: String,
    },
}

/// Whose mailbox it is, as one conversation says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockedDevice {
    pub group_id: Vec<u8>,
    pub identity_id: Vec<u8>,
    pub device_id: Vec<u8>,
    /// Another device of this identity, and not revoked.
    pub own: bool,
}

/// What a sync does besides reading the mailbox.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncStep {
    /// Tell the relay which devices this one revoked.
    Revocations,
    /// Send what waits in the outbox.
    Messages,
    /// Ask for the newest device list of each person.
    DeviceLists,
    /// Leave enough key packages for others to start conversations with.
    KeyPackages,
}

impl SyncStep {
    pub fn name(self) -> &'static str {
        match self {
            Self::Revocations => "revocations",
            Self::Messages => "messages",
            Self::DeviceLists => "device-lists",
            Self::KeyPackages => "key-packages",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManifestSource {
    Group,
    Realm,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemovalOutcome {
    /// Once it has read its whole mailbox.
    LeftToThisDevice,
    LeftToCommitter,
    NotInGroup,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UploadRestartReason {
    FileChanged,
    RemoteMissing { reason: String },
}

/// Result of a mutating operation, including all state changes it emitted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OperationResult {
    pub changes: Vec<StateChange>,
    pub messages: Vec<MessageReceipt>,
}

impl OperationResult {
    /// Whether a sync stopped at its limit, with more for the next to read.
    pub fn more(&self) -> bool {
        self.changes
            .iter()
            .any(|change| matches!(change, StateChange::SyncCompleted { more: true, .. }))
    }
}

/// Errors are classified by operation, and interruptions used by durability
/// tests remain distinguishable from ordinary failures.
#[derive(Debug, thiserror::Error)]
pub enum ApplicationError {
    #[error("transport failed during {operation:?}: {source}")]
    Transport {
        operation: Operation,
        #[source]
        source: CliError,
        partial: OperationResult,
    },
    #[error("storage failed during {operation:?}: {source}")]
    Storage {
        operation: Operation,
        #[source]
        source: CliError,
        partial: OperationResult,
    },
    #[error("protocol failed during {operation:?}: {source}")]
    Protocol {
        operation: Operation,
        #[source]
        source: CliError,
        partial: OperationResult,
    },
    /// The relay answered that one of its limits was reached. Waiting for
    /// it to clear is the remedy: a retry before then is refused again.
    #[error("relay limit reached during {operation:?}: {source}")]
    Quota {
        operation: Operation,
        #[source]
        source: CliError,
        partial: OperationResult,
    },
    #[error("domain rule failed during {operation:?}: {source}")]
    Domain {
        operation: Operation,
        #[source]
        source: CliError,
        partial: OperationResult,
    },
    #[error("filesystem failed during {operation:?}: {source}")]
    FileSystem {
        operation: Operation,
        #[source]
        source: CliError,
        partial: OperationResult,
    },
    /// The device has no room left: nothing of this operation was saved
    /// after that point, and a retry works once there is space.
    #[error("no space left on the device during {operation:?}: {source}")]
    NoSpace {
        operation: Operation,
        #[source]
        source: CliError,
        partial: OperationResult,
    },
    #[error("internal failure during {operation:?}: {source}")]
    Internal {
        operation: Operation,
        #[source]
        source: CliError,
        partial: OperationResult,
    },
    #[error("{operation:?} refused: {active} operations of its kind are already in flight")]
    Busy { operation: Operation, active: usize },
    #[error(
        "{operation:?} failed and ended this session; the profile is intact, close it and open it again"
    )]
    Panicked { operation: Operation },
    #[error("{message}")]
    Interrupted {
        exit_code: u8,
        message: String,
        partial: OperationResult,
    },
}

impl ApplicationError {
    pub fn operation(&self) -> Option<Operation> {
        match self {
            Self::Transport { operation, .. }
            | Self::Storage { operation, .. }
            | Self::Protocol { operation, .. }
            | Self::Quota { operation, .. }
            | Self::Domain { operation, .. }
            | Self::FileSystem { operation, .. }
            | Self::NoSpace { operation, .. }
            | Self::Internal { operation, .. } => Some(*operation),
            Self::Busy { operation, .. } | Self::Panicked { operation } => Some(*operation),
            Self::Interrupted { .. } => None,
        }
    }

    pub fn exit_code(&self) -> Option<u8> {
        match self {
            Self::Interrupted { exit_code, .. } => Some(*exit_code),
            _ => None,
        }
    }

    pub fn partial_result(&self) -> &OperationResult {
        match self {
            Self::Transport { partial, .. }
            | Self::Storage { partial, .. }
            | Self::Protocol { partial, .. }
            | Self::Quota { partial, .. }
            | Self::Domain { partial, .. }
            | Self::FileSystem { partial, .. }
            | Self::NoSpace { partial, .. }
            | Self::Internal { partial, .. }
            | Self::Interrupted { partial, .. } => partial,
            // A refusal never started, and a panic left nothing a caller
            // should act on: what is durable is on disk.
            Self::Busy { .. } | Self::Panicked { .. } => {
                static NOTHING: OnceLock<OperationResult> = OnceLock::new();
                NOTHING.get_or_init(OperationResult::default)
            }
        }
    }
}

/// What a screen may show while an operation is still running.
///
/// This is a projection, not the internal change set: it carries the few
/// things a user interface can act on, and says nothing about the rest. The
/// durable answer is still `OperationResult`, and a caller that only
/// watches this stream has seen progress, not results.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgressEvent {
    /// Total order across one profile. Numbers only grow; a jump means
    /// events were dropped, and a `Gap` says so explicitly.
    pub sequence: u64,
    pub operation: Operation,
    pub kind: ProgressKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProgressKind {
    MessageQueued {
        group_id: Vec<u8>,
        event_id: Vec<u8>,
    },
    MessageReceived {
        group_id: Vec<u8>,
        event_id: Vec<u8>,
    },
    EnvelopesPublished {
        count: usize,
        pending: bool,
    },
    DeliveryChanged {
        delivery_id: Vec<u8>,
        state: String,
    },
    FileAnnounced {
        group_id: Vec<u8>,
        event_id: Vec<u8>,
        name: String,
        size: u64,
    },
    FileTransfer {
        name: String,
        offset: usize,
        total: Option<usize>,
    },
    FileSaved {
        name: String,
    },
    Synced {
        fetched: usize,
        new: usize,
        acked: usize,
    },
    PairingChanged {
        session_id: Vec<u8>,
        phase: String,
    },
    /// Both screens of a pairing or link now show this number. It arrives
    /// while the operation still waits for the other device, which is when
    /// the person needs to read it.
    PairingVerification {
        session_id: Vec<u8>,
        verification_code: String,
        confirmation_required: bool,
    },
    RelayUnavailable {
        pending: usize,
    },
    /// A step of enrollment or pairing, as it happens.
    Onboarding {
        step: String,
    },
    /// This subscriber fell behind and events were dropped. Read the state
    /// again rather than trusting what came before it.
    Gap {
        dropped: usize,
    },
}

/// How many events one subscriber may fall behind before they are dropped
/// and it is told to read the state again.
pub const WATCH_CAPACITY: usize = 256;

/// A live view of one profile's progress. Dropping it unsubscribes.
#[derive(Debug)]
pub struct Subscription {
    receiver: mpsc::Receiver<ProgressEvent>,
}

/// What waiting on a subscription found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Waited {
    Event(ProgressEvent),
    /// Nothing arrived within the time allowed. The subscription is still
    /// live, which is how a reader stays free to stop watching.
    Idle,
    /// The profile closed and no event will ever arrive.
    Closed,
}

impl Subscription {
    /// Wait for the next event. `None` once the profile is closed.
    pub fn recv(&self) -> Option<ProgressEvent> {
        self.receiver.recv().ok()
    }

    /// Wait, but not forever. A reader that must also watch for its own
    /// cancellation needs to come up for air.
    pub fn wait(&self, timeout: std::time::Duration) -> Waited {
        match self.receiver.recv_timeout(timeout) {
            Ok(event) => Waited::Event(event),
            Err(mpsc::RecvTimeoutError::Timeout) => Waited::Idle,
            Err(mpsc::RecvTimeoutError::Disconnected) => Waited::Closed,
        }
    }

    /// Take an event if one is waiting.
    pub fn try_recv(&self) -> Option<ProgressEvent> {
        self.receiver.try_recv().ok()
    }
}

#[derive(Debug)]
struct Subscriber {
    sender: mpsc::SyncSender<ProgressEvent>,
    dropped: usize,
}

/// The profile's subscribers. Sending never blocks the executor: a
/// subscriber that cannot keep up loses events and is told how many.
#[derive(Debug, Default)]
struct Subscribers {
    inner: Mutex<Vec<Subscriber>>,
    sequence: AtomicU64,
}

impl Subscribers {
    fn subscribe(&self) -> Subscription {
        let (sender, receiver) = mpsc::sync_channel(WATCH_CAPACITY);
        self.inner
            .lock()
            .expect("subscriber registry poisoned")
            .push(Subscriber { sender, dropped: 0 });
        Subscription { receiver }
    }

    fn publish(&self, operation: Operation, change: &StateChange) {
        let Some(kind) = project(change) else {
            return;
        };
        let mut subscribers = self.inner.lock().expect("subscriber registry poisoned");
        if subscribers.is_empty() {
            return;
        }
        let sequence = self.sequence.fetch_add(1, Ordering::Relaxed);
        subscribers.retain_mut(|subscriber| {
            // A subscriber that lost events hears about the gap before it
            // hears anything newer.
            if subscriber.dropped > 0 {
                let gap = ProgressEvent {
                    sequence,
                    operation,
                    kind: ProgressKind::Gap {
                        dropped: subscriber.dropped,
                    },
                };
                match subscriber.sender.try_send(gap) {
                    Ok(()) => subscriber.dropped = 0,
                    Err(mpsc::TrySendError::Full(_)) => {
                        subscriber.dropped += 1;
                        return true;
                    }
                    Err(mpsc::TrySendError::Disconnected(_)) => return false,
                }
            }
            let event = ProgressEvent {
                sequence,
                operation,
                kind: kind.clone(),
            };
            match subscriber.sender.try_send(event) {
                Ok(()) => true,
                Err(mpsc::TrySendError::Full(_)) => {
                    subscriber.dropped += 1;
                    true
                }
                Err(mpsc::TrySendError::Disconnected(_)) => false,
            }
        });
    }
}

/// The projection itself. Everything absent from it is diagnosis, not
/// state: it stays in the durable result, where a caller reads it once the
/// operation answers.
fn project(change: &StateChange) -> Option<ProgressKind> {
    Some(match change {
        StateChange::MessageQueued { receipt, .. } => ProgressKind::MessageQueued {
            group_id: receipt.group_id.clone(),
            event_id: receipt.event_id.clone(),
        },
        StateChange::MessageReceived {
            group_id, event_id, ..
        } => ProgressKind::MessageReceived {
            group_id: group_id.clone(),
            event_id: event_id.clone(),
        },
        StateChange::EnvelopesPublished { count, pending } => ProgressKind::EnvelopesPublished {
            count: *count,
            pending: *pending,
        },
        StateChange::DeliveryChanged {
            delivery_id, state, ..
        } => ProgressKind::DeliveryChanged {
            delivery_id: delivery_id.clone(),
            state: match state {
                DeliveryStatus::Queued => "queued".into(),
                DeliveryStatus::Accepted { .. } => "accepted".into(),
                DeliveryStatus::Undeliverable { .. } => "undeliverable".into(),
            },
        },
        StateChange::FileAnnounced {
            group_id,
            event_id,
            name,
            size,
        } => ProgressKind::FileAnnounced {
            group_id: group_id.clone(),
            event_id: event_id.clone(),
            name: name.clone(),
            size: *size,
        },
        StateChange::UploadResumed {
            name,
            offset,
            total,
        } => ProgressKind::FileTransfer {
            name: name.clone(),
            offset: *offset,
            total: Some(*total),
        },
        StateChange::FileDownloadResumed { name, offset } => ProgressKind::FileTransfer {
            name: name.clone(),
            offset: *offset,
            total: None,
        },
        StateChange::FileSaved { name, .. } => ProgressKind::FileSaved { name: name.clone() },
        StateChange::SyncCompleted {
            fetched,
            new,
            acked,
            ..
        } => ProgressKind::Synced {
            fetched: *fetched,
            new: *new,
            acked: *acked,
        },
        StateChange::PairingCompletionChanged { session_id, phase } => {
            ProgressKind::PairingChanged {
                session_id: session_id.clone(),
                phase: format!("{phase:?}"),
            }
        }
        StateChange::PairingVerificationReady {
            session_id,
            verification_code,
            confirmation_required,
            ..
        } => ProgressKind::PairingVerification {
            session_id: session_id.clone(),
            verification_code: verification_code.clone(),
            confirmation_required: *confirmation_required,
        },
        StateChange::PairingGrantSent { session_id, .. } => ProgressKind::PairingChanged {
            session_id: session_id.clone(),
            phase: "grant-sent".into(),
        },
        StateChange::LinkOffered { pair_id, .. } => ProgressKind::PairingChanged {
            session_id: pair_id.clone(),
            phase: "link-offered".into(),
        },
        StateChange::LinkRequested { pair_id, .. } => ProgressKind::PairingChanged {
            session_id: pair_id.clone(),
            phase: "link-requested".into(),
        },
        StateChange::LinkAnswered { pair_id, approved } => ProgressKind::PairingChanged {
            session_id: pair_id.clone(),
            phase: if *approved {
                "link-approved"
            } else {
                "link-declined"
            }
            .into(),
        },
        StateChange::RelayUnavailable { pending, .. } => {
            ProgressKind::RelayUnavailable { pending: *pending }
        }
        StateChange::IdentityCreated { .. } => ProgressKind::Onboarding {
            step: "identity-created".into(),
        },
        StateChange::DevicePrepared { .. } => ProgressKind::Onboarding {
            step: "device-prepared".into(),
        },
        StateChange::EnrollmentAccepted { .. } => ProgressKind::Onboarding {
            step: "enrolled".into(),
        },
        StateChange::MailboxCreated { .. } => ProgressKind::Onboarding {
            step: "mailbox-created".into(),
        },
        StateChange::KeyPackagesPublished { .. } => ProgressKind::Onboarding {
            step: "key-packages-published".into(),
        },
        StateChange::DeviceLinked { .. } => ProgressKind::Onboarding {
            step: "device-linked".into(),
        },
        _ => return None,
    })
}

tokio::task_local! {
    static CHANGES: RefCell<Vec<StateChange>>;
    static MESSAGES: RefCell<Vec<MessageReceipt>>;
    /// The executor already knows which operation it is running, so one
    /// scope carries both. Every extra scope grows an already deep future.
    static WATCHERS: (Operation, Arc<Subscribers>);
}

fn record_change(change: StateChange) {
    // Progress is told to whoever is watching, and the durable result keeps
    // everything either way: a lost event never loses a fact.
    let _ = WATCHERS.try_with(|(operation, watchers)| watchers.publish(*operation, &change));
    CHANGES.with(|changes| changes.borrow_mut().push(change));
}

fn record_message(receipt: MessageReceipt, epoch: u64) {
    MESSAGES.with(|messages| messages.borrow_mut().push(receipt.clone()));
    record_change(StateChange::MessageQueued { receipt, epoch });
}

fn take_result() -> OperationResult {
    OperationResult {
        changes: CHANGES.with(|changes| std::mem::take(&mut *changes.borrow_mut())),
        messages: MESSAGES.with(|messages| std::mem::take(&mut *messages.borrow_mut())),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationSummary {
    pub group_id: Vec<u8>,
    pub creator: bool,
    pub peer_devices: usize,
    pub peers: Vec<PeerSummary>,
    pub event_count: usize,
    pub last_event: Option<HistoryEvent>,
    /// Events after this device's read marker that another identity wrote.
    pub unread: u32,
    /// Unix seconds of the newest event, or of when this device started
    /// keeping the conversation while it has none. Summaries stay in the
    /// order conversations were started, which the command line lists and
    /// its scripts rely on; a screen orders by this instead.
    pub last_activity: i64,
    /// Present while someone who is not a contact waits for an answer
    /// (ADR-012 §4). Such a conversation stays out of the chat list.
    pub request: Option<RequestSummary>,
}

/// How far a conversation has been read on this device, after marking it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadMarker {
    pub cursor: i64,
    pub unread: u32,
}

/// A local snapshot, read through the profile executor. No invitation or
/// private keys are returned; the bootstrap is reconstructed from the realm
/// already stored in the encrypted profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OnboardingStatus {
    pub identity_id: Option<Vec<u8>>,
    pub bootstrap: Option<String>,
    pub phase: Option<EnrollmentPhase>,
    /// A device-link flow has its own state machine. The enrollment screen
    /// must not offer to create a new identity on top of that device.
    pub linked_device: bool,
    pub ready: bool,
    pub administrator: bool,
    pub recovering: bool,
    pub recovery_warning: bool,
    /// When the user last confirmed saving an identity kit, on the
    /// administration device; `None` if never.
    pub kit_saved_at: Option<u64>,
    /// The saved kit predates the current device manifest: devices changed
    /// after it was made, so a new one should replace it.
    pub kit_stale: bool,
    pub pairing: Option<PairingStatus>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingStatus {
    /// A link this device answered (ADR-012) rather than a code it showed.
    pub link: bool,
    pub session: PairingSession,
    pub verification_code: Option<String>,
    pub committing: bool,
    pub expired: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerSummary {
    pub identity_id: Vec<u8>,
    pub device_id: Vec<u8>,
    pub label: String,
    /// Whether this profile gave the identity a local name; otherwise
    /// `label` is its short identifier.
    pub named: bool,
    pub own: bool,
    pub verified: bool,
    /// How a verified identity was verified.
    pub verified_how: Option<VerifiedHow>,
    /// The number to compare with this identity, over the root this profile
    /// keeps for it; absent for this profile's own devices.
    pub safety_number: Option<String>,
    pub routable: bool,
    pub revoked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeliveryState {
    pub mailbox_id: Vec<u8>,
    pub state: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryEvent {
    /// Where this event sits in its conversation. Identifiers only grow, so
    /// a cursor stays valid however much arrives after it was taken.
    pub cursor: i64,
    pub event_id: Vec<u8>,
    pub kind: String,
    pub body: Vec<u8>,
    pub delivery_states: Vec<DeliveryState>,
    pub attachment: Option<AttachmentSummary>,
    /// Unix seconds when this device recorded the event: arrival for what
    /// it received, creation for what it sent. Not the time the sender
    /// wrote it, which the protocol does not carry.
    pub created_at: i64,
    /// The identity that wrote the event, when this profile knows it.
    pub sender_identity: Option<Vec<u8>>,
    /// What to call that identity: its local contact name or a short
    /// identifier. Absent for this profile's own events and for senders
    /// nobody can name.
    pub sender_label: Option<String>,
    /// Written by this identity, from this device or another of its own.
    pub own: bool,
    /// For a notice, what it says. Notices are local: nobody wrote them to
    /// the conversation.
    pub notice: Option<Notice>,
}

/// What a notice in a conversation says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    /// Somebody linked or removed devices.
    DevicesChanged(DeviceChange),
    /// This device lost messages that will not come back: of the person who
    /// sent the event, if it has one, or of anybody.
    OutOfSync,
}

/// One page of a conversation, newest first. `next` is the cursor for the
/// page before this one; its absence means the conversation starts here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryPage {
    pub group_id: Vec<u8>,
    pub events: Vec<HistoryEvent>,
    pub next: Option<i64>,
}

/// The largest page the application answers with, whatever is asked for. A
/// screen shows tens of rows, and a query that returns everything is how a
/// client ends up holding a whole database in memory.
pub const MAX_HISTORY_PAGE: usize = 200;

/// The most events one search call reads before it answers.
pub const MAX_SEARCH_SCAN: usize = 5_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationHistory {
    pub group_id: Vec<u8>,
    pub creator: Option<bool>,
    pub peers: Vec<PeerSummary>,
    pub events: Vec<HistoryEvent>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceResult<T> {
    pub value: T,
    pub operation: OperationResult,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairingCancellation {
    Cancelled,
    AlreadyCommitted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OnboardingOutput {
    Identity(Identity),
    Enrollment(Enrollment),
    LinkRequest(DeviceLinkRequest),
    LinkAuthorization(DeviceLinkAuthorization),
    LinkedDevice(LinkedDevice),
    PairingSession(PairingSession),
    PairingVerification(PairingVerification),
    PairingCancellation(PairingCancellation),
    LinkOffer(LinkOffer),
    LinkAsked(LinkRequest),
    LinkAnswered,
    Joined(JoinOutcome),
}

/// The typed output produced by a client command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandOutput {
    Invitations(InvitationOutput),
    AttachmentQueued(Vec<u8>),
    AttachmentBytes(Vec<u8>),
    Operation(OperationResult),
    Onboarding {
        value: OnboardingOutput,
        operation: OperationResult,
    },
    PendingPairing(Option<PairingVerification>),
    Archive(ArchiveExport),
    ArchiveReceipt(ArchiveReceipt),
    ArchivePage(ArchivePage),
    Kit(KitExport),
    KitSaved(SavedKit),
    KeyPackageSupply(KeyPackageSupply),
    Recovery(RecoveryResult),
    OnboardingStatus(OnboardingStatus),
    Devices(DeviceInventory),
    Contacts(Vec<ContactSummary>),
    Contact(ContactSummary),
    OwnRoute(String),
    RoutePreviews(Vec<RoutePreview>),
    CardOffer(CardOffer),
    SharedCards(Vec<CardOffer>),
    CardName(Option<String>),
    CardPreview(CardPreview),
    Conversations(Vec<ConversationSummary>),
    Peers(Vec<PeerSummary>),
    HistoryPage(HistoryPage),
    ReadMarker(ReadMarker),
    Archived(Vec<ConversationHistory>),
    Watch(watch::WatchCredentials),
}

/// Everything a profile needs that used to arrive through the process
/// environment: where it lives, the key that opens it, and the transport and
/// expiry policies. A graphical client builds one explicitly and keeps its
/// key in the platform store; the command line translates its own variables
/// into one. This crate reads none of them itself.
#[derive(Clone)]
pub struct ProfileConfig {
    dir: PathBuf,
    key: Option<String>,
    tls_ca: Option<PathBuf>,
    envelope_ttl: Option<u64>,
    blob_ttl: Option<u64>,
    pairing_timeout: Option<u64>,
    manual_attachments: bool,
}

/// The key never reaches a log, an event or a panic message.
impl std::fmt::Debug for ProfileConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProfileConfig")
            .field("dir", &self.dir)
            .field(
                "key",
                if self.key.is_some() {
                    &"<set>"
                } else {
                    &"<none>"
                },
            )
            .field("tls_ca", &self.tls_ca)
            .field("envelope_ttl", &self.envelope_ttl)
            .field("blob_ttl", &self.blob_ttl)
            .field("pairing_timeout", &self.pairing_timeout)
            .finish()
    }
}

impl ProfileConfig {
    /// A profile encrypted at rest, with 32 bytes as 64 hexadecimal
    /// characters. The shape is checked here so a caller hears about a bad
    /// key before anything is created, not from the storage layer after.
    pub fn encrypted(
        dir: impl Into<PathBuf>,
        key: impl Into<String>,
    ) -> Result<Self, ApplicationOpenError> {
        let key = key.into();
        if key.len() != 64 || !key.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(ApplicationOpenError::BadKey);
        }
        let mut config = Self::unencrypted(dir);
        config.key = Some(key);
        Ok(config)
    }

    /// A profile with nothing encrypting it at rest. Explicit on purpose: a
    /// graphical client must never arrive here by forgetting a key.
    pub fn unencrypted(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            key: None,
            tls_ca: None,
            envelope_ttl: None,
            blob_ttl: None,
            pairing_timeout: None,
            manual_attachments: false,
        }
    }

    /// An extra PEM certificate authority for the carrier, beyond WebPKI
    /// roots, which is how a self-signed proxy is trusted in a test.
    pub fn with_tls_ca(mut self, path: impl Into<PathBuf>) -> Self {
        self.tls_ca = Some(path.into());
        self
    }

    /// Requested envelope expiry in seconds; the relay applies its own
    /// default when this is absent.
    pub fn with_envelope_ttl(mut self, seconds: u64) -> Self {
        self.envelope_ttl = Some(seconds);
        self
    }

    /// Requested blob expiry in seconds, on the same terms.
    pub fn with_blob_ttl(mut self, seconds: u64) -> Self {
        self.blob_ttl = Some(seconds);
        self
    }

    /// How long the administration device waits for the new device to
    /// answer (90 seconds by default). It also shortens the new device's
    /// wait, which otherwise lasts until its code expires.
    pub fn with_pairing_timeout(mut self, seconds: u64) -> Self {
        self.pairing_timeout = Some(seconds);
        self
    }

    /// GUI files are downloaded only on request and kept in encrypted storage.
    pub fn with_manual_attachments(mut self) -> Self {
        self.manual_attachments = true;
        self
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn is_encrypted(&self) -> bool {
        self.key.is_some()
    }

    pub(crate) fn key(&self) -> Option<&str> {
        self.key.as_deref()
    }

    pub(crate) fn tls_ca(&self) -> Option<&Path> {
        self.tls_ca.as_deref()
    }

    pub(crate) fn envelope_ttl(&self) -> Option<u64> {
        self.envelope_ttl
    }

    pub(crate) fn blob_ttl(&self) -> Option<u64> {
        self.blob_ttl
    }

    pub(crate) fn pairing_timeout(&self) -> Option<u64> {
        self.pairing_timeout
    }

    /// The registry keys on the canonical directory, so two spellings of one
    /// profile meet the same executor and the same lock.
    fn canonicalized(mut self) -> Result<Self, ApplicationOpenError> {
        self.dir = profile_path(self.dir)?;
        Ok(self)
    }
}

struct Request {
    command: ClientCommand,
    reply: mpsc::SyncSender<Result<CommandOutput, ApplicationError>>,
}

/// How much work one profile will hold at once. A sync in flight and one
/// waiting behind it is enough to keep the relay busy; more only grows a
/// queue nobody watches. Queries are cheap and answer from local state, so
/// they get room of their own and stay responsive while the rest waits.
const MAX_ACTIVE_SYNCS: usize = 2;
const MAX_ACTIVE_MUTATIONS: usize = 32;
const MAX_ACTIVE_QUERIES: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Admission {
    Sync,
    Mutation,
    Query,
}

impl ClientCommand {
    fn admission(&self) -> Admission {
        match self {
            Self::Invitations {
                action: InvitationAction::Pending | InvitationAction::List { refresh: false },
            } => Admission::Query,
            Self::Sync { .. } => Admission::Sync,
            Self::QueryConversations
            | Self::QueryPeers { .. }
            | Self::QueryHistoryPage { .. }
            | Self::SearchHistory { .. }
            | Self::QueryArchived { .. }
            | Self::QueryArchivePage { .. }
            | Self::ExportArchiveFile { .. }
            | Self::QueryOnboarding
            | Self::QueryOwnRoute
            | Self::ExportAttachment { .. }
            | Self::QueryDevices
            | Self::QueryContacts
            | Self::PreviewRoutes { .. }
            | Self::QueryKeyPackageSupply
            | Self::QueryPendingPairing
            | Self::QuerySharedCards
            | Self::QueryCardName
            | Self::PreviewCard { .. } => Admission::Query,
            _ => Admission::Mutation,
        }
    }
}

/// Counts what has been admitted and not yet finished, per kind.
#[derive(Debug, Default)]
struct Active {
    syncs: AtomicUsize,
    mutations: AtomicUsize,
    queries: AtomicUsize,
}

impl Active {
    fn counter(&self, admission: Admission) -> (&AtomicUsize, usize) {
        match admission {
            Admission::Sync => (&self.syncs, MAX_ACTIVE_SYNCS),
            Admission::Mutation => (&self.mutations, MAX_ACTIVE_MUTATIONS),
            Admission::Query => (&self.queries, MAX_ACTIVE_QUERIES),
        }
    }

    /// Take a slot, or report how many are already in flight. The count is
    /// only ever raised by the caller that holds the slot, so two callers
    /// cannot both squeeze past the limit.
    fn admit(&self, admission: Admission) -> Result<(), usize> {
        let (counter, limit) = self.counter(admission);
        let mut current = counter.load(Ordering::Acquire);
        loop {
            if current >= limit {
                return Err(current);
            }
            match counter.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Ok(()),
                Err(observed) => current = observed,
            }
        }
    }

    fn release(&self, admission: Admission) {
        self.counter(admission).0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// One profile's state executor. Admission stops when the sender is taken,
/// and the worker holds the operating-system lock until its loop ends, so
/// the profile is never free while work of its own is still in flight.
#[derive(Debug)]
struct SerialExecutor {
    dir: PathBuf,
    sender: Mutex<Option<tokio::sync::mpsc::UnboundedSender<Request>>>,
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
    active: Arc<Active>,
    watchers: Arc<Subscribers>,
    /// Set once a command has panicked. Nothing else runs on this session
    /// afterwards: its state is only as good as what is durable on disk.
    poisoned: Arc<AtomicBool>,
}

impl SerialExecutor {
    /// Admit one command, or refuse it. The slot is released by the
    /// executor when the command finishes, so a refusal means work is
    /// genuinely in flight and not that a caller walked away.
    fn submit(&self, request: Request) -> Result<(), Refusal> {
        if self.poisoned.load(Ordering::Acquire) {
            return Err(Refusal::Panicked);
        }
        let admission = request.command.admission();
        self.active
            .admit(admission)
            .map_err(|active| Refusal::Saturated { active })?;
        let sent = match self
            .sender
            .lock()
            .expect("executor sender poisoned")
            .as_ref()
        {
            Some(sender) => sender.send(request).map_err(|_| ()),
            None => Err(()),
        };
        if sent.is_err() {
            self.active.release(admission);
            return Err(Refusal::Stopped);
        }
        Ok(())
    }

    /// Stop admission, wait for what is already running, and only then let
    /// the worker drop the lock. Idempotent: a second call finds nothing
    /// left to close.
    fn shutdown(&self) {
        self.sender.lock().expect("executor sender poisoned").take();
        let worker = self.worker.lock().expect("executor worker poisoned").take();
        if let Some(worker) = worker {
            mark_closing(&self.dir);
            let _ = worker.join();
            forget_session(&self.dir);
        }
    }
}

impl Drop for SerialExecutor {
    /// Abandoning the last handle closes the profile on the same terms as
    /// `close`, instead of releasing the lock while the worker still writes.
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Why a command was not accepted.
#[derive(Debug)]
enum Refusal {
    Stopped,
    Saturated {
        active: usize,
    },
    /// A command panicked, so this session is over. The profile is intact
    /// on disk; the way back is to close and open it again.
    Panicked,
}

#[derive(Debug)]
enum SessionSlot {
    Open(Weak<SerialExecutor>),
    Closing,
}

static SESSIONS: OnceLock<Mutex<HashMap<PathBuf, SessionSlot>>> = OnceLock::new();
static PROFILE_LOCKS: OnceLock<Mutex<HashMap<PathBuf, Weak<ProfileLock>>>> = OnceLock::new();

fn sessions() -> &'static Mutex<HashMap<PathBuf, SessionSlot>> {
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn mark_closing(dir: &Path) {
    if let Some(slot) = sessions()
        .lock()
        .expect("session registry poisoned")
        .get_mut(dir)
    {
        *slot = SessionSlot::Closing;
    }
}

fn forget_session(dir: &Path) {
    sessions()
        .lock()
        .expect("session registry poisoned")
        .remove(dir);
}

#[derive(Debug)]
struct ProfileLock {
    _file: File,
}

/// Process-local handle to the operating-system lock for one canonical
/// profile. The CLI uses it around legacy commands that do not yet enter the
/// application executor.
#[derive(Debug)]
pub struct ProfileGuard {
    _lock: Arc<ProfileLock>,
}

#[derive(Debug, thiserror::Error)]
pub enum ApplicationOpenError {
    #[error("client profile {} is already in use by another process", path.display())]
    ProfileInUse { path: PathBuf },
    #[error("client profile {} is already open in this process", path.display())]
    AlreadyOpen { path: PathBuf },
    #[error("client profile {} is closing", path.display())]
    Closing { path: PathBuf },
    #[error("the profile key must be 32 bytes as 64 hexadecimal characters")]
    BadKey,
    /// A newer build wrote this profile. Nothing was changed; a newer app
    /// opens it.
    #[error(
        "client profile {} has schema version {found}, newer than the {supported} this build supports; it was not changed",
        path.display()
    )]
    ProfileTooNew {
        path: PathBuf,
        found: u32,
        supported: u32,
    },
    /// The file was read and is not a profile this key and this build open.
    #[error("cannot open client profile {}: {source}", path.display())]
    Unusable {
        path: PathBuf,
        #[source]
        source: CliError,
    },
    /// The file could not be read or written: no space or permission, a disk
    /// error, or another program holding it. It says nothing of the key.
    #[error("cannot read client profile {}: {source}", path.display())]
    Unreadable {
        path: PathBuf,
        #[source]
        source: CliError,
    },
    #[error("cannot {action} client profile {}: {source}", path.display())]
    Io {
        action: &'static str,
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

impl ProfileGuard {
    pub fn acquire(path: impl Into<PathBuf>) -> Result<Self, ApplicationOpenError> {
        let path = profile_path(path.into())?;
        Ok(Self {
            _lock: profile_lock(path)?,
        })
    }
}

fn profile_path(path: PathBuf) -> Result<PathBuf, ApplicationOpenError> {
    std::fs::create_dir_all(&path).map_err(|source| ApplicationOpenError::Io {
        action: "create",
        path: path.clone(),
        source,
    })?;
    path.canonicalize()
        .map_err(|source| ApplicationOpenError::Io {
            action: "canonicalize",
            path,
            source,
        })
}

fn profile_lock(path: PathBuf) -> Result<Arc<ProfileLock>, ApplicationOpenError> {
    let locks = PROFILE_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut locks = locks.lock().expect("profile lock registry poisoned");
    locks.retain(|_, lock| lock.strong_count() > 0);
    if let Some(lock) = locks.get(&path).and_then(Weak::upgrade) {
        return Ok(lock);
    }

    let lock_path = path.join(".arveil-profile.lock");
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|source| ApplicationOpenError::Io {
            action: "open lock for",
            path: path.clone(),
            source,
        })?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            return Err(ApplicationOpenError::ProfileInUse { path });
        }
        Err(TryLockError::Error(source)) => {
            return Err(ApplicationOpenError::Io {
                action: "lock",
                path,
                source,
            });
        }
    }
    let lock = Arc::new(ProfileLock { _file: file });
    locks.insert(path, Arc::downgrade(&lock));
    Ok(lock)
}

type CommandFuture = Pin<Box<dyn Future<Output = ()> + 'static>>;

/// The exclusions one profile keeps: a single sync, a single enrollment and
/// a single finaliser of a device link.
#[derive(Clone, Default)]
struct Exclusions {
    sync: Rc<tokio::sync::Mutex<()>>,
    enrollment: Rc<tokio::sync::Mutex<()>>,
    link_completion: Rc<tokio::sync::Mutex<()>>,
    pairing_wait: Rc<tokio::sync::Mutex<()>>,
    attachment: Rc<tokio::sync::Mutex<()>>,
}

fn command_future(
    config: Arc<ProfileConfig>,
    exclusions: Exclusions,
    active: Arc<Active>,
    watchers: Arc<Subscribers>,
    poisoned: Arc<AtomicBool>,
    request: Request,
) -> CommandFuture {
    Box::pin(async move {
        let Request { command, reply } = request;
        let admission = command.admission();
        let operation = command.operation();
        // Whatever was queued behind a panic is answered, not dropped: a
        // caller waiting on a reply hears why instead of waiting forever.
        if poisoned.load(Ordering::Acquire) {
            let _ = reply.send(Err(ApplicationError::Panicked { operation }));
            return;
        }
        let watched = WATCHERS.scope((operation, watchers), async move {
            if matches!(&command, ClientCommand::Invitations { action } if !matches!(action, InvitationAction::Pending | InvitationAction::List { refresh: false })) {
                // Prevent simultaneous taps/reopens from claiming another key
                // package or building two groups. Serialize with enrollment and
                // sync as well: both touch this operation's durable progress.
                let _enrollment = exclusions.enrollment.lock().await;
                let _sync = exclusions.sync.lock().await;
                Box::pin(run_command(&config, command)).await
            } else if matches!(
                &command,
                ClientCommand::Sync { .. }
                    | ClientCommand::RevokeDevice { .. }
                    | ClientCommand::RemoveDevice { .. }
                    | ClientCommand::CheckKeyPackages
                    | ClientCommand::ReplenishKeyPackages
                    | ClientCommand::SetNotificationHint { .. }
                    | ClientCommand::RegisterWatchKey
                    | ClientCommand::ClearWatchKey
            ) {
                // A second sync waits cooperatively here: network waits from the
                // active sync still yield to queries and non-sync commands.
                let _single_flight = exclusions.sync.lock().await;
                Box::pin(run_command(&config, command)).await
            } else if matches!(&command, ClientCommand::ResumeAttachment { .. }) {
                // Only one transfer runs; queries and cancellation still interleave.
                let _single_transfer = exclusions.attachment.lock().await;
                Box::pin(run_command(&config, command)).await
            } else if matches!(
                &command,
                ClientCommand::Enroll { .. }
                    | ClientCommand::RestoreKit { .. }
                    | ClientCommand::ResumeRecovery
            ) {
                // Equivalent calls wait and then read what the first one
                // made durable; an incompatible one is refused by the
                // enrollment itself, not by this lock.
                let _single_enrollment = exclusions.enrollment.lock().await;
                Box::pin(run_command(&config, command)).await
            } else if matches!(
                &command,
                ClientCommand::CompleteLink { .. }
                    | ClientCommand::ConfirmPairing { .. }
                    | ClientCommand::BeginPairing { .. }
                    | ClientCommand::JoinLink { .. }
            ) {
                // Linking may wait on the relay between durable local phases.
                // Only one finalizer may cross those phases for this profile;
                // followers resume from the phase written by their predecessor.
                let _single_finalizer = exclusions.link_completion.lock().await;
                Box::pin(run_command(&config, command)).await
            } else if matches!(
                &command,
                ClientCommand::AwaitPairing { .. }
                    | ClientCommand::ApprovePairing { .. }
                    | ClientCommand::AwaitLinkRequest { .. }
            ) {
                let _single_pairing_wait = exclusions.pairing_wait.lock().await;
                Box::pin(run_command(&config, command)).await
            } else {
                Box::pin(run_command(&config, command)).await
            }
        });
        // A panic may leave the connection or the MLS engine in a state
        // nobody described, so the session ends here and the profile is
        // read again from disk the next time it is opened. The reply is
        // sent from out here, where the panic cannot take it with it.
        let result = match std::panic::AssertUnwindSafe(watched).catch_unwind().await {
            Ok(result) => result,
            Err(_) => {
                poisoned.store(true, Ordering::Release);
                Err(ApplicationError::Panicked { operation })
            }
        };
        let _ = reply.send(result);
        // The slot is only free once the work is done, not when a caller
        // stops waiting for it.
        active.release(admission);
    })
}

async fn run_executor(
    config: Arc<ProfileConfig>,
    mut receiver: tokio::sync::mpsc::UnboundedReceiver<Request>,
    active: Arc<Active>,
    watchers: Arc<Subscribers>,
    poisoned: Arc<AtomicBool>,
) {
    let mut running = FuturesUnordered::<CommandFuture>::new();
    // One sync, one enrollment and one link finaliser at a time. A second
    // equivalent call waits and then finds the work durable, instead of
    // racing to redo it.
    let exclusions = Exclusions::default();
    let mut accepting = true;
    while accepting || !running.is_empty() {
        if running.is_empty() {
            match receiver.recv().await {
                Some(request) => running.push(command_future(
                    config.clone(),
                    exclusions.clone(),
                    active.clone(),
                    watchers.clone(),
                    poisoned.clone(),
                    request,
                )),
                None => accepting = false,
            }
        } else if accepting {
            tokio::select! {
                request = receiver.recv() => match request {
                    Some(request) => running.push(command_future(
                        config.clone(),
                        exclusions.clone(),
                        active.clone(),
                        watchers.clone(),
                        poisoned.clone(),
                        request,
                    )),
                    None => accepting = false,
                },
                _ = running.next() => {}
            }
        } else {
            running.next().await;
        }
    }
}

fn executor_for(config: ProfileConfig) -> Result<Arc<SerialExecutor>, ApplicationOpenError> {
    let config = config.canonicalized()?;
    let dir = config.dir().to_path_buf();
    let mut sessions = sessions().lock().expect("session registry poisoned");
    match sessions.get(&dir) {
        Some(SessionSlot::Closing) => return Err(ApplicationOpenError::Closing { path: dir }),
        // Never upgrade the weak handle here: dropping that strong reference
        // under this lock would re-enter the registry through `Drop`.
        Some(SessionSlot::Open(executor)) if executor.strong_count() > 0 => {
            return Err(ApplicationOpenError::AlreadyOpen { path: dir });
        }
        _ => {}
    }

    let profile_lock = profile_lock(dir.clone())?;
    // Opening the database here is what makes a wrong or absent key a failure
    // of `open`, before any handle exists to hand a caller. The same open
    // brings the schema up to date once, before any command runs, and
    // refuses a profile from a newer build without changing it.
    let unusable = |source| ApplicationOpenError::Unusable {
        path: dir.clone(),
        source,
    };
    let conn = SharedConn::open_file_keyed(&config.dir().join("client.db"), config.key()).map_err(
        |error| match error {
            StorageError::SchemaTooNew { found, supported } => {
                ApplicationOpenError::ProfileTooNew {
                    path: dir.clone(),
                    found,
                    supported,
                }
            }
            other if other.is_unreadable() => ApplicationOpenError::Unreadable {
                path: dir.clone(),
                source: storage_error("storage")(other),
            },
            other => unusable(storage_error("storage")(other)),
        },
    )?;
    Client::open(conn)
        .map_err(storage_error("client"))
        .map_err(unusable)?;

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|source| ApplicationOpenError::Io {
            action: "start executor for",
            path: dir.clone(),
            source,
        })?;
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel::<Request>();
    let active = Arc::new(Active::default());
    let worker_active = active.clone();
    let watchers = Arc::new(Subscribers::default());
    let worker_watchers = watchers.clone();
    let poisoned = Arc::new(AtomicBool::new(false));
    let worker_poisoned = poisoned.clone();
    let worker = std::thread::Builder::new()
        .name("arveil-client-state".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            // The lock belongs to the worker, so it outlives every command
            // this executor still has to finish.
            let _profile_lock = profile_lock;
            runtime.block_on(run_executor(
                Arc::new(config),
                receiver,
                worker_active,
                worker_watchers,
                worker_poisoned,
            ));
        })
        .map_err(|source| ApplicationOpenError::Io {
            action: "start executor for",
            path: dir.clone(),
            source,
        })?;
    let executor = Arc::new(SerialExecutor {
        dir: dir.clone(),
        sender: Mutex::new(Some(sender)),
        worker: Mutex::new(Some(worker)),
        active,
        watchers,
        poisoned,
    });
    sessions.insert(dir, SessionSlot::Open(Arc::downgrade(&executor)));
    Ok(executor)
}

/// Reusable application facade. Every handle for the same profile shares one
/// serial executor; only that executor opens and mutates the client, MLS and
/// delivery state. It owns no presentation state. The registry is process
/// local. An operating-system lock rejects a second process before it can
/// open the same profile state.
#[derive(Clone, Debug)]
pub struct Application {
    executor: Arc<SerialExecutor>,
}

impl Application {
    /// Open one session over a profile. A second independent open of the
    /// same canonical directory is refused with `AlreadyOpen`, even when it
    /// carries another key or policy; sharing is explicit, by cloning this
    /// handle.
    pub fn open(config: ProfileConfig) -> Result<Self, ApplicationOpenError> {
        Ok(Self {
            executor: executor_for(config)?,
        })
    }

    /// Watch this profile's progress while operations run. Bounded: a
    /// subscriber that falls behind loses events and is told how many, so
    /// it reads the state again instead of believing it saw everything.
    /// Dropping the subscription unsubscribes.
    pub fn watch(&self) -> Subscription {
        self.executor.watchers.subscribe()
    }

    /// Stop admitting work, wait for what is running and release the
    /// profile. Idempotent, and shared by every clone: afterwards a command
    /// fails with a typed error instead of reopening anything.
    pub fn close(&self) {
        self.executor.shutdown();
    }

    /// Submit a typed command to this profile's serial state executor.
    pub fn execute(&self, command: ClientCommand) -> Result<CommandOutput, ApplicationError> {
        let operation = command.operation();
        let (reply, result) = mpsc::sync_channel(1);
        self.executor
            .submit(Request { command, reply })
            .map_err(|refusal| match refusal {
                Refusal::Stopped => executor_stopped(operation),
                Refusal::Saturated { active } => ApplicationError::Busy { operation, active },
                Refusal::Panicked => ApplicationError::Panicked { operation },
            })?;
        result.recv().map_err(|_| executor_stopped(operation))?
    }

    pub fn create_identity(&self) -> Result<ServiceResult<Identity>, ApplicationError> {
        self.onboarding(ClientCommand::CreateIdentity, |value| match value {
            OnboardingOutput::Identity(identity) => identity,
            _ => unreachable!("identity command returned another output type"),
        })
    }

    pub fn key_package_supply(&self) -> Result<KeyPackageSupply, ApplicationError> {
        match self.execute(ClientCommand::QueryKeyPackageSupply)? {
            CommandOutput::KeyPackageSupply(value) => Ok(value),
            _ => unreachable!("key package output"),
        }
    }

    pub fn check_key_packages(&self) -> Result<KeyPackageSupply, ApplicationError> {
        match self.execute(ClientCommand::CheckKeyPackages)? {
            CommandOutput::KeyPackageSupply(value) => Ok(value),
            _ => unreachable!("key package output"),
        }
    }

    pub fn replenish_key_packages(&self) -> Result<KeyPackageSupply, ApplicationError> {
        match self.execute(ClientCommand::ReplenishKeyPackages)? {
            CommandOutput::KeyPackageSupply(value) => Ok(value),
            _ => unreachable!("key package output"),
        }
    }

    /// Idempotent relay registration through the existing profile executor.
    /// Empty means remove. The platform retains its desired endpoint until ACK.
    pub fn set_notification_hint(
        &self,
        endpoint: &str,
    ) -> Result<OperationResult, ApplicationError> {
        match self.execute(ClientCommand::SetNotificationHint {
            endpoint: endpoint.to_owned(),
        })? {
            CommandOutput::Operation(value) => Ok(value),
            _ => unreachable!("notification hint output"),
        }
    }

    /// Register a fresh watch key for this device (ADR-014) and return the
    /// credentials a platform service waits with. Replaces any earlier key,
    /// which ends the sessions still using it.
    pub fn register_watch_key(&self) -> Result<watch::WatchCredentials, ApplicationError> {
        match self.execute(ClientCommand::RegisterWatchKey)? {
            CommandOutput::Watch(value) => Ok(value),
            _ => unreachable!("watch key output"),
        }
    }

    /// Remove this device's watch key from the realm.
    pub fn clear_watch_key(&self) -> Result<OperationResult, ApplicationError> {
        match self.execute(ClientCommand::ClearWatchKey)? {
            CommandOutput::Operation(value) => Ok(value),
            _ => unreachable!("watch key output"),
        }
    }

    /// Credentials for waiting on a member session with this device's own
    /// key while the profile is open. Registers nothing.
    pub fn watch_credentials(&self) -> Result<watch::WatchCredentials, ApplicationError> {
        match self.execute(ClientCommand::QueryWatchCredentials)? {
            CommandOutput::Watch(value) => Ok(value),
            _ => unreachable!("watch credentials output"),
        }
    }

    pub fn export_archive(&self) -> Result<ArchiveExport, ApplicationError> {
        match self.execute(ClientCommand::ExportArchive)? {
            CommandOutput::Archive(value) => Ok(value),
            _ => unreachable!("archive output"),
        }
    }
    pub fn import_archive(
        &self,
        request: ArchiveImport,
    ) -> Result<ArchiveReceipt, ApplicationError> {
        match self.execute(ClientCommand::ImportArchive { request })? {
            CommandOutput::ArchiveReceipt(value) => Ok(value),
            _ => unreachable!("archive output"),
        }
    }
    pub fn archive_page(
        &self,
        before: Option<i64>,
        limit: u32,
    ) -> Result<ArchivePage, ApplicationError> {
        match self.execute(ClientCommand::QueryArchivePage { before, limit })? {
            CommandOutput::ArchivePage(value) => Ok(value),
            _ => unreachable!("archive output"),
        }
    }
    pub fn archive_file(
        &self,
        group: Vec<u8>,
        event_id: Vec<u8>,
    ) -> Result<Vec<u8>, ApplicationError> {
        match self.execute(ClientCommand::ExportArchiveFile { group, event_id })? {
            CommandOutput::AttachmentBytes(value) => Ok(value),
            _ => unreachable!("archive output"),
        }
    }

    pub fn export_kit(&self) -> Result<KitExport, ApplicationError> {
        match self.execute(ClientCommand::ExportKit)? {
            CommandOutput::Kit(kit) => Ok(kit),
            _ => unreachable!("kit output"),
        }
    }

    /// Record that the user saved the last exported kit and its key. Only
    /// a confirmed kit clears the reminder to save one.
    pub fn confirm_kit_saved(&self) -> Result<SavedKit, ApplicationError> {
        match self.execute(ClientCommand::ConfirmKitSaved)? {
            CommandOutput::KitSaved(kit) => Ok(kit),
            _ => unreachable!("kit confirmation output"),
        }
    }

    pub fn restore_kit(
        &self,
        request: RecoveryRequest,
    ) -> Result<RecoveryResult, ApplicationError> {
        match self.execute(ClientCommand::RestoreKit { request })? {
            CommandOutput::Recovery(result) => Ok(result),
            _ => unreachable!("recovery output"),
        }
    }

    pub fn resume_recovery(&self) -> Result<RecoveryResult, ApplicationError> {
        match self.execute(ClientCommand::ResumeRecovery)? {
            CommandOutput::Recovery(result) => Ok(result),
            _ => unreachable!("recovery output"),
        }
    }

    pub fn onboarding_status(&self) -> Result<OnboardingStatus, ApplicationError> {
        match self.execute(ClientCommand::QueryOnboarding)? {
            CommandOutput::OnboardingStatus(status) => Ok(status),
            _ => unreachable!("onboarding query returned another output type"),
        }
    }

    pub fn enroll(
        &self,
        bootstrap: &str,
        invite: &str,
    ) -> Result<ServiceResult<Enrollment>, ApplicationError> {
        self.onboarding(
            ClientCommand::Enroll {
                bootstrap: bootstrap.into(),
                invite: invite.into(),
            },
            |value| match value {
                OnboardingOutput::Enrollment(enrollment) => enrollment,
                _ => unreachable!("enrollment command returned another output type"),
            },
        )
    }

    pub fn create_link_request(
        &self,
    ) -> Result<ServiceResult<DeviceLinkRequest>, ApplicationError> {
        self.onboarding(ClientCommand::CreateLinkRequest, |value| match value {
            OnboardingOutput::LinkRequest(request) => request,
            _ => unreachable!("link request command returned another output type"),
        })
    }

    pub fn authorize_link(
        &self,
        bootstrap: &str,
        request: &str,
    ) -> Result<ServiceResult<DeviceLinkAuthorization>, ApplicationError> {
        self.onboarding(
            ClientCommand::AuthorizeLink {
                bootstrap: bootstrap.into(),
                request: request.into(),
            },
            |value| match value {
                OnboardingOutput::LinkAuthorization(authorization) => authorization,
                _ => unreachable!("link authorization returned another output type"),
            },
        )
    }

    pub fn complete_link(
        &self,
        bootstrap: &str,
        grant: &str,
    ) -> Result<ServiceResult<LinkedDevice>, ApplicationError> {
        self.onboarding(
            ClientCommand::CompleteLink {
                bootstrap: bootstrap.into(),
                grant: grant.into(),
            },
            |value| match value {
                OnboardingOutput::LinkedDevice(device) => device,
                _ => unreachable!("link completion returned another output type"),
            },
        )
    }

    pub fn begin_pairing(
        &self,
        bootstrap: &str,
    ) -> Result<ServiceResult<PairingSession>, ApplicationError> {
        self.onboarding(
            ClientCommand::BeginPairing {
                bootstrap: bootstrap.into(),
            },
            |value| match value {
                OnboardingOutput::PairingSession(session) => session,
                _ => unreachable!("pairing start returned another output type"),
            },
        )
    }

    pub fn await_pairing(
        &self,
        bootstrap: &str,
        session: PairingSession,
    ) -> Result<ServiceResult<PairingVerification>, ApplicationError> {
        self.onboarding(
            ClientCommand::AwaitPairing {
                bootstrap: bootstrap.into(),
                session,
            },
            |value| match value {
                OnboardingOutput::PairingVerification(verification) => verification,
                _ => unreachable!("pairing wait returned another output type"),
            },
        )
    }

    pub fn approve_pairing(
        &self,
        bootstrap: &str,
        code: &str,
    ) -> Result<ServiceResult<PairingVerification>, ApplicationError> {
        self.onboarding(
            ClientCommand::ApprovePairing {
                bootstrap: bootstrap.into(),
                code: code.into(),
            },
            |value| match value {
                OnboardingOutput::PairingVerification(verification) => verification,
                _ => unreachable!("pairing approval returned another output type"),
            },
        )
    }

    pub fn confirm_pairing(
        &self,
        bootstrap: &str,
        session_id: &[u8],
        verification_code: &str,
    ) -> Result<ServiceResult<LinkedDevice>, ApplicationError> {
        self.onboarding(
            ClientCommand::ConfirmPairing {
                bootstrap: bootstrap.into(),
                session_id: session_id.into(),
                verification_code: verification_code.into(),
            },
            |value| match value {
                OnboardingOutput::LinkedDevice(device) => device,
                _ => unreachable!("pairing confirmation returned another output type"),
            },
        )
    }

    pub fn cancel_pairing(
        &self,
        session_id: &[u8],
    ) -> Result<ServiceResult<PairingCancellation>, ApplicationError> {
        self.onboarding(
            ClientCommand::CancelPairing {
                session_id: session_id.into(),
            },
            |value| match value {
                OnboardingOutput::PairingCancellation(outcome) => outcome,
                _ => unreachable!("pairing cancellation returned another output type"),
            },
        )
    }

    /// Show a code that links another device to this identity (ADR-012 §3).
    pub fn offer_link(&self) -> Result<ServiceResult<LinkOffer>, ApplicationError> {
        self.onboarding(ClientCommand::OfferLink, |value| match value {
            OnboardingOutput::LinkOffer(offer) => offer,
            _ => unreachable!("link offer returned another output type"),
        })
    }

    /// Wait until a new device answers the offer; returns what to confirm.
    pub fn await_link_request(
        &self,
        pair_id: &[u8],
    ) -> Result<ServiceResult<LinkRequest>, ApplicationError> {
        self.onboarding(
            ClientCommand::AwaitLinkRequest {
                pair_id: pair_id.into(),
            },
            |value| match value {
                OnboardingOutput::LinkAsked(request) => request,
                _ => unreachable!("link wait returned another output type"),
            },
        )
    }

    /// The person's answer: only a yes signs and sends the grant.
    pub fn answer_link(
        &self,
        pair_id: &[u8],
        approve: bool,
    ) -> Result<ServiceResult<()>, ApplicationError> {
        self.onboarding(
            ClientCommand::AnswerLink {
                pair_id: pair_id.into(),
                approve,
            },
            |value| match value {
                OnboardingOutput::LinkAnswered => (),
                _ => unreachable!("link answer returned another output type"),
            },
        )
    }

    /// On a new device: answer a link card, scanned or pasted.
    pub fn join_link(
        &self,
        text: &str,
        description: Option<&str>,
        scanned: bool,
    ) -> Result<ServiceResult<JoinOutcome>, ApplicationError> {
        self.onboarding(
            ClientCommand::JoinLink {
                text: text.into(),
                description: description.map(str::to_string),
                scanned,
            },
            |value| match value {
                OnboardingOutput::Joined(outcome) => outcome,
                _ => unreachable!("link join returned another output type"),
            },
        )
    }

    pub fn invitations(
        &self,
        action: InvitationAction,
    ) -> Result<InvitationOutput, ApplicationError> {
        match self.execute(ClientCommand::Invitations { action })? {
            CommandOutput::Invitations(value) => Ok(value),
            _ => unreachable!("invitation output"),
        }
    }

    /// A card of this device: a code to show in person, or a link to share.
    pub fn offer_card(&self, in_person: bool) -> Result<CardOffer, ApplicationError> {
        match self.execute(ClientCommand::OfferCard { in_person })? {
            CommandOutput::CardOffer(card) => Ok(card),
            _ => unreachable!("card output"),
        }
    }

    /// Stop a card from working: its screen closed, or the link is revoked.
    pub fn close_card(&self, secret: &[u8]) -> Result<OperationResult, ApplicationError> {
        self.operation(ClientCommand::CloseCard {
            secret: secret.into(),
        })
    }

    /// Links this device shared that still work.
    pub fn shared_cards(&self) -> Result<Vec<CardOffer>, ApplicationError> {
        match self.execute(ClientCommand::QuerySharedCards)? {
            CommandOutput::SharedCards(cards) => Ok(cards),
            _ => unreachable!("shared cards output"),
        }
    }

    pub fn set_card_name(&self, name: Option<&str>) -> Result<OperationResult, ApplicationError> {
        self.operation(ClientCommand::SetCardName {
            name: name.map(str::to_string),
        })
    }

    pub fn card_name(&self) -> Result<Option<String>, ApplicationError> {
        match self.execute(ClientCommand::QueryCardName)? {
            CommandOutput::CardName(name) => Ok(name),
            _ => unreachable!("card name output"),
        }
    }

    /// Who a contact card names, before talking to them.
    pub fn preview_card(&self, text: &str) -> Result<CardPreview, ApplicationError> {
        match self.execute(ClientCommand::PreviewCard { text: text.into() })? {
            CommandOutput::CardPreview(preview) => Ok(preview),
            _ => unreachable!("card preview output"),
        }
    }

    /// Start talking to the person a card names.
    pub fn start_from_card(
        &self,
        bootstrap: &str,
        text: &str,
        scanned: bool,
    ) -> Result<OperationResult, ApplicationError> {
        self.operation(ClientCommand::StartFromCard {
            bootstrap: bootstrap.into(),
            text: text.into(),
            scanned,
        })
    }

    /// Accept or decline a conversation someone who is not a contact started.
    pub fn answer_request(
        &self,
        group_id: &[u8],
        accept: bool,
    ) -> Result<OperationResult, ApplicationError> {
        self.operation(ClientCommand::AnswerRequest {
            group_id: group_id.into(),
            accept,
        })
    }

    pub fn pending_pairing(&self) -> Result<Option<PairingVerification>, ApplicationError> {
        match self.execute(ClientCommand::QueryPendingPairing)? {
            CommandOutput::PendingPairing(pairing) => Ok(pairing),
            _ => unreachable!("pending pairing query returned another output type"),
        }
    }

    pub fn devices(&self) -> Result<DeviceInventory, ApplicationError> {
        match self.execute(ClientCommand::QueryDevices)? {
            CommandOutput::Devices(value) => Ok(value),
            _ => unreachable!("devices output"),
        }
    }

    pub fn contacts(&self) -> Result<Vec<ContactSummary>, ApplicationError> {
        match self.execute(ClientCommand::QueryContacts)? {
            CommandOutput::Contacts(value) => Ok(value),
            _ => unreachable!("contacts output"),
        }
    }

    pub fn save_contact(
        &self,
        route: String,
        name: String,
        safety_number: Option<String>,
    ) -> Result<ContactSummary, ApplicationError> {
        match self.execute(ClientCommand::SaveContact {
            route,
            name,
            safety_number,
        })? {
            CommandOutput::Contact(value) => Ok(value),
            _ => unreachable!("contact output"),
        }
    }

    pub fn rename_contact(
        &self,
        identity: Vec<u8>,
        name: String,
    ) -> Result<ContactSummary, ApplicationError> {
        match self.execute(ClientCommand::RenameContact { identity, name })? {
            CommandOutput::Contact(value) => Ok(value),
            _ => unreachable!("contact output"),
        }
    }

    pub fn verify_contact(
        &self,
        identity: Vec<u8>,
        safety_number: String,
    ) -> Result<ContactSummary, ApplicationError> {
        match self.execute(ClientCommand::VerifyContact {
            identity,
            safety_number,
        })? {
            CommandOutput::Contact(value) => Ok(value),
            _ => unreachable!("contact output"),
        }
    }

    pub fn create_contact_conversation(
        &self,
        bootstrap: &str,
        recipients: Vec<SavedRecipient>,
    ) -> Result<OperationResult, ApplicationError> {
        self.operation(ClientCommand::CreateContactConversation {
            bootstrap: bootstrap.into(),
            recipients,
        })
    }

    pub fn own_route(&self) -> Result<String, ApplicationError> {
        match self.execute(ClientCommand::QueryOwnRoute)? {
            CommandOutput::OwnRoute(route) => Ok(route),
            _ => unreachable!("own route output"),
        }
    }

    pub fn preview_routes(
        &self,
        routes: Vec<String>,
    ) -> Result<Vec<RoutePreview>, ApplicationError> {
        match self.execute(ClientCommand::PreviewRoutes { routes })? {
            CommandOutput::RoutePreviews(previews) => Ok(previews),
            _ => unreachable!("route preview output"),
        }
    }

    /// Starts a conversation from pasted routes and saves their identities
    /// as contacts. Only the routes that carry a compared safety number are
    /// saved as verified; the rest can be compared later.
    pub fn create_route_conversation(
        &self,
        bootstrap: &str,
        routes: Vec<ConversationRoute>,
    ) -> Result<OperationResult, ApplicationError> {
        self.operation(ClientCommand::CreateRouteConversation {
            bootstrap: bootstrap.into(),
            routes,
        })
    }

    /// Accept locally without waiting for a relay. Sync publishes the same outbox rows.
    pub fn queue_message(
        &self,
        text: &str,
        group: &str,
    ) -> Result<OperationResult, ApplicationError> {
        self.operation(ClientCommand::QueueMessage {
            text: text.into(),
            group: group.into(),
        })
    }

    pub fn create_conversation(
        &self,
        bootstrap: &str,
        peer_routes: &[&str],
    ) -> Result<OperationResult, ApplicationError> {
        self.operation(ClientCommand::CreateConversation {
            bootstrap: bootstrap.into(),
            peer_routes: peer_routes.iter().map(|route| (*route).into()).collect(),
        })
    }

    pub fn add_device(
        &self,
        bootstrap: &str,
        peer_route: &str,
        group: Option<&str>,
    ) -> Result<OperationResult, ApplicationError> {
        self.operation(ClientCommand::AddDevice {
            bootstrap: bootstrap.into(),
            peer_route: peer_route.into(),
            group: group.map(Into::into),
        })
    }

    pub fn remove_device(
        &self,
        bootstrap: &str,
        device_id: &str,
        group: Option<&str>,
    ) -> Result<OperationResult, ApplicationError> {
        self.operation(ClientCommand::RemoveDevice {
            bootstrap: bootstrap.into(),
            device_id: device_id.into(),
            group: group.map(Into::into),
        })
    }

    pub fn send_message(
        &self,
        bootstrap: &str,
        text: &str,
        group: Option<&str>,
    ) -> Result<OperationResult, ApplicationError> {
        self.operation(ClientCommand::SendMessage {
            bootstrap: bootstrap.into(),
            text: text.into(),
            group: group.map(Into::into),
        })
    }

    pub fn queue_attachment(
        &self,
        group: Vec<u8>,
        name: String,
        bytes: Vec<u8>,
    ) -> Result<Vec<u8>, ApplicationError> {
        match self.execute(ClientCommand::QueueAttachment { group, name, bytes })? {
            CommandOutput::AttachmentQueued(id) => Ok(id),
            _ => unreachable!("attachment output"),
        }
    }
    pub fn resume_attachment(
        &self,
        bootstrap: String,
        group: Vec<u8>,
        event_id: Vec<u8>,
    ) -> Result<OperationResult, ApplicationError> {
        self.operation(ClientCommand::ResumeAttachment {
            bootstrap,
            group,
            event_id,
        })
    }
    pub fn cancel_attachment(
        &self,
        group: Vec<u8>,
        event_id: Vec<u8>,
    ) -> Result<OperationResult, ApplicationError> {
        self.operation(ClientCommand::CancelAttachment { group, event_id })
    }
    pub fn export_attachment(
        &self,
        group: Vec<u8>,
        event_id: Vec<u8>,
    ) -> Result<Vec<u8>, ApplicationError> {
        match self.execute(ClientCommand::ExportAttachment { group, event_id })? {
            CommandOutput::AttachmentBytes(bytes) => Ok(bytes),
            _ => unreachable!("attachment output"),
        }
    }
    pub fn send_file(
        &self,
        bootstrap: &str,
        path: &Path,
        group: Option<&str>,
    ) -> Result<OperationResult, ApplicationError> {
        self.operation(ClientCommand::SendFile {
            bootstrap: bootstrap.into(),
            path: path.into(),
            group: group.map(Into::into),
        })
    }

    pub fn sync(&self, bootstrap: &str) -> Result<OperationResult, ApplicationError> {
        self.operation(ClientCommand::Sync {
            bootstrap: bootstrap.into(),
        })
    }

    pub fn revoke_device(
        &self,
        bootstrap: &str,
        device_id: &str,
    ) -> Result<OperationResult, ApplicationError> {
        self.operation(ClientCommand::RevokeDevice {
            bootstrap: bootstrap.into(),
            device_id: device_id.into(),
        })
    }

    pub fn conversations(&self) -> Result<Vec<ConversationSummary>, ApplicationError> {
        match self.execute(ClientCommand::QueryConversations)? {
            CommandOutput::Conversations(conversations) => Ok(conversations),
            _ => unreachable!("conversation command returned another output type"),
        }
    }

    /// The peers of one conversation, with the labels a screen shows.
    pub fn peers(&self, group: &[u8]) -> Result<Vec<PeerSummary>, ApplicationError> {
        match self.execute(ClientCommand::QueryPeers {
            group: group.to_vec(),
        })? {
            CommandOutput::Peers(peers) => Ok(peers),
            _ => unreachable!("peer command returned another output type"),
        }
    }

    /// One page of a conversation, newest first. Pass the previous page's
    /// `next` as `before` to continue backwards.
    pub fn history_page(
        &self,
        group: &[u8],
        before: Option<i64>,
        limit: usize,
    ) -> Result<HistoryPage, ApplicationError> {
        match self.execute(ClientCommand::QueryHistoryPage {
            group: group.to_vec(),
            before,
            limit,
        })? {
            CommandOutput::HistoryPage(page) => Ok(page),
            _ => unreachable!("history command returned another output type"),
        }
    }

    /// Text messages of one conversation that contain `text`, newest first,
    /// ignoring case and accents. Each call reads at most
    /// `MAX_SEARCH_SCAN` events, so a long history answers in bounded time;
    /// pass `next` as `before` to continue where it stopped.
    pub fn search_history(
        &self,
        group: &[u8],
        text: &str,
        before: Option<i64>,
        limit: usize,
    ) -> Result<HistoryPage, ApplicationError> {
        match self.execute(ClientCommand::SearchHistory {
            group: group.to_vec(),
            text: text.to_owned(),
            before,
            limit,
        })? {
            CommandOutput::HistoryPage(page) => Ok(page),
            _ => unreachable!("search command returned another output type"),
        }
    }

    /// Mark a conversation read up to `cursor`, usually the newest event a
    /// screen showed. The marker never moves back and never passes the
    /// newest event, so marking twice or late is harmless.
    pub fn mark_read(&self, group: &[u8], cursor: i64) -> Result<ReadMarker, ApplicationError> {
        match self.execute(ClientCommand::MarkRead {
            group: group.to_vec(),
            cursor,
        })? {
            CommandOutput::ReadMarker(marker) => Ok(marker),
            _ => unreachable!("read marker command returned another output type"),
        }
    }

    /// Imported records. Without a group this is the conversations that
    /// exist only as an import; with one it is that conversation's records,
    /// which may also have a live conversation of its own.
    pub fn archived(
        &self,
        group: Option<&[u8]>,
    ) -> Result<Vec<ConversationHistory>, ApplicationError> {
        match self.execute(ClientCommand::QueryArchived {
            group: group.map(<[u8]>::to_vec),
        })? {
            CommandOutput::Archived(archived) => Ok(archived),
            _ => unreachable!("archive command returned another output type"),
        }
    }

    /// Everything, assembled from bounded pages. The command line wants the
    /// whole history; a screen should page instead of calling this.
    pub fn history(&self) -> Result<Vec<ConversationHistory>, ApplicationError> {
        let mut archived = self.archived(None)?;
        let mut live = Vec::new();
        for conversation in self.conversations()? {
            let peers = self.peers(&conversation.group_id)?;
            // An imported record of a conversation that still exists
            // belongs inside it, ahead of what arrived since.
            let mut events = self
                .archived(Some(&conversation.group_id))?
                .into_iter()
                .flat_map(|entry| entry.events)
                .collect::<Vec<_>>();
            // Imported records stay ahead of everything that follows.
            let imported = events.len();
            let mut before = None;
            loop {
                let page = self.history_page(&conversation.group_id, before, MAX_HISTORY_PAGE)?;
                let empty = page.events.is_empty();
                // Pages arrive newest first, so each one goes ahead of what
                // was read before it and behind the imported records.
                events.splice(imported..imported, page.events);
                before = page.next;
                if before.is_none() || empty {
                    break;
                }
            }
            live.push(ConversationHistory {
                group_id: conversation.group_id,
                creator: Some(conversation.creator),
                peers,
                events,
            });
        }
        // Conversations that exist only as an import keep their own entry.
        archived.extend(live);
        Ok(archived)
    }

    fn operation(&self, command: ClientCommand) -> Result<OperationResult, ApplicationError> {
        match self.execute(command)? {
            CommandOutput::Operation(result) => Ok(result),
            _ => unreachable!("mutation command returned a query output"),
        }
    }

    fn onboarding<T>(
        &self,
        command: ClientCommand,
        extract: impl FnOnce(OnboardingOutput) -> T,
    ) -> Result<ServiceResult<T>, ApplicationError> {
        match self.execute(command)? {
            CommandOutput::Onboarding { value, operation } => Ok(ServiceResult {
                value: extract(value),
                operation,
            }),
            _ => unreachable!("onboarding command returned another output category"),
        }
    }
}

async fn run_command(
    config: &ProfileConfig,
    command: ClientCommand,
) -> Result<CommandOutput, ApplicationError> {
    match command {
        ClientCommand::QueueAttachment { group, name, bytes } => {
            attachment_ui::queue(config, &group, &name, &bytes)
                .map(CommandOutput::AttachmentQueued)
                .map_err(|e| application_error(Operation::QueueAttachment, e))
        }
        ClientCommand::ResumeAttachment {
            bootstrap,
            group,
            event_id,
        } => Box::pin(run_operation(
            Operation::ResumeAttachment,
            attachment_ui::resume(config, &bootstrap, &group, &event_id),
        ))
        .await
        .map(CommandOutput::Operation),
        ClientCommand::CancelAttachment { group, event_id } => {
            run_operation(Operation::CancelAttachment, async {
                attachment_ui::cancel(config, &group, &event_id)
            })
            .await
            .map(CommandOutput::Operation)
        }
        ClientCommand::ExportAttachment { group, event_id } => {
            attachment_ui::export(config, &group, &event_id)
                .map(CommandOutput::AttachmentBytes)
                .map_err(|e| application_error(Operation::ExportAttachment, e))
        }
        ClientCommand::Invitations { action } => Box::pin(run_operation_with_value(
            Operation::Invitations,
            invitations::execute(config, action),
        ))
        .await
        .map(|(value, _)| CommandOutput::Invitations(value)),
        ClientCommand::QueryDevices => devices::inventory(config)
            .map(CommandOutput::Devices)
            .map_err(|e| application_error(Operation::QueryDevices, e)),
        ClientCommand::QueryContacts => contacts::list(config)
            .map(CommandOutput::Contacts)
            .map_err(|e| application_error(Operation::QueryContacts, e)),
        ClientCommand::SaveContact {
            route,
            name,
            safety_number,
        } => contacts::save(config, &route, &name, safety_number.as_deref())
            .map(CommandOutput::Contact)
            .map_err(|e| application_error(Operation::SaveContact, e)),
        ClientCommand::RenameContact { identity, name } => {
            contacts::rename(config, &identity, &name)
                .map(CommandOutput::Contact)
                .map_err(|e| application_error(Operation::RenameContact, e))
        }
        ClientCommand::VerifyContact {
            identity,
            safety_number,
        } => contacts::verify(config, &identity, &safety_number)
            .map(CommandOutput::Contact)
            .map_err(|e| application_error(Operation::VerifyContact, e)),
        ClientCommand::CreateContactConversation {
            bootstrap,
            recipients,
        } => Box::pin(run_operation(Operation::CreateContactConversation, async {
            let saved = contacts::recipient_routes(config, &recipients)?;
            let routes: Vec<&str> = saved.iter().map(String::as_str).collect();
            start(config, &bootstrap, &routes).await
        }))
        .await
        .map(CommandOutput::Operation),
        ClientCommand::OfferCard { in_person } => requests::offer_card(config, in_person)
            .map(CommandOutput::CardOffer)
            .map_err(|e| application_error(Operation::OfferCard, e)),
        ClientCommand::CloseCard { secret } => run_operation(Operation::CloseCard, async {
            open_client(config)?
                .card_revoke(&secret)
                .map_err(storage_error("card"))?;
            Ok(())
        })
        .await
        .map(CommandOutput::Operation),
        ClientCommand::QuerySharedCards => open_client(config)
            .and_then(|client| {
                client
                    .cards_shared(unix_now())
                    .map_err(storage_error("cards"))
            })
            .map(|cards| {
                CommandOutput::SharedCards(
                    cards
                        .into_iter()
                        .map(|c| CardOffer {
                            secret: c.secret,
                            link: String::new(),
                            in_person: false,
                            created_at: c.created_at,
                            expires_at: c.expires_at,
                        })
                        .collect(),
                )
            })
            .map_err(|e| application_error(Operation::QuerySharedCards, e)),
        ClientCommand::SetCardName { name } => run_operation(Operation::SetCardName, async {
            let name = match name.as_deref().map(str::trim) {
                None | Some("") => None,
                Some(n) => Some(
                    crate::links::clean_name(n)
                        .ok_or_else(|| CliError::Domain("that name cannot go on a card".into()))?,
                ),
            };
            open_client(config)?
                .card_name_set(name.as_deref())
                .map_err(storage_error("card name"))
        })
        .await
        .map(CommandOutput::Operation),
        ClientCommand::QueryCardName => open_client(config)
            .and_then(|client| client.card_name().map_err(storage_error("card name")))
            .map(CommandOutput::CardName)
            .map_err(|e| application_error(Operation::QueryCardName, e)),
        ClientCommand::PreviewCard { text } => requests::preview_card(config, &text)
            .map(CommandOutput::CardPreview)
            .map_err(|e| application_error(Operation::PreviewCard, e)),
        ClientCommand::StartFromCard {
            bootstrap,
            text,
            scanned,
        } => Box::pin(run_operation(
            Operation::StartFromCard,
            requests::start_from_card(config, &bootstrap, &text, scanned),
        ))
        .await
        .map(CommandOutput::Operation),
        ClientCommand::AnswerRequest { group_id, accept } => {
            run_operation(Operation::AnswerRequest, async {
                requests::answer(config, &group_id, accept)
            })
            .await
            .map(CommandOutput::Operation)
        }
        ClientCommand::QueryOwnRoute => conversation_ui::own(config)
            .map(CommandOutput::OwnRoute)
            .map_err(|e| application_error(Operation::QueryOwnRoute, e)),
        ClientCommand::PreviewRoutes { routes } => conversation_ui::preview(config, &routes)
            .map(CommandOutput::RoutePreviews)
            .map_err(|e| application_error(Operation::PreviewRoutes, e)),
        ClientCommand::CreateRouteConversation { bootstrap, routes } => {
            Box::pin(run_operation(Operation::CreateRouteConversation, async {
                let saved = conversation_ui::remember(config, &routes)?;
                let routes: Vec<&str> = saved.iter().map(String::as_str).collect();
                start(config, &bootstrap, &routes).await
            }))
            .await
            .map(CommandOutput::Operation)
        }
        ClientCommand::QueueMessage { text, group } => {
            run_operation(Operation::QueueMessage, async {
                if text.trim().is_empty() || text.len() > 32 * 1024 {
                    return Err(CliError::Domain(
                        "message must contain text and fit in 32 KiB".into(),
                    ));
                }
                queue_text(config, &text, Some(&group))
            })
            .await
            .map(CommandOutput::Operation)
        }
        ClientCommand::QueryKeyPackageSupply => key_packages::snapshot(config)
            .map(CommandOutput::KeyPackageSupply)
            .map_err(|e| application_error(Operation::QueryKeyPackageSupply, e)),
        ClientCommand::CheckKeyPackages | ClientCommand::ReplenishKeyPackages => {
            let replenish = matches!(command, ClientCommand::ReplenishKeyPackages);
            Box::pin(run_operation_with_value(
                command.operation(),
                key_packages::update(config, replenish),
            ))
            .await
            .map(|(value, _)| CommandOutput::KeyPackageSupply(value))
        }
        ClientCommand::SetNotificationHint { endpoint } => run_operation(
            Operation::SetNotificationHint,
            notifications::set(config, &endpoint),
        )
        .await
        .map(CommandOutput::Operation),
        ClientCommand::RegisterWatchKey => Box::pin(run_operation_with_value(
            Operation::RegisterWatchKey,
            watch::register(config),
        ))
        .await
        .map(|(value, _)| CommandOutput::Watch(value)),
        ClientCommand::ClearWatchKey => {
            run_operation(Operation::ClearWatchKey, watch::clear(config))
                .await
                .map(CommandOutput::Operation)
        }
        ClientCommand::QueryWatchCredentials => watch::member(config)
            .map(CommandOutput::Watch)
            .map_err(|e| application_error(Operation::QueryWatchCredentials, e)),
        ClientCommand::ExportArchive => archives::export(config)
            .map(CommandOutput::Archive)
            .map_err(|e| application_error(Operation::ExportArchive, e)),
        ClientCommand::ImportArchive { request } => archives::import(config, request)
            .map(CommandOutput::ArchiveReceipt)
            .map_err(|e| application_error(Operation::ImportArchive, e)),
        ClientCommand::QueryArchivePage { before, limit } => archives::page(config, before, limit)
            .map(CommandOutput::ArchivePage)
            .map_err(|e| application_error(Operation::QueryArchivePage, e)),
        ClientCommand::ExportArchiveFile { group, event_id } => {
            archives::file(config, &group, &event_id)
                .map(CommandOutput::AttachmentBytes)
                .map_err(|e| application_error(Operation::ExportArchiveFile, e))
        }
        ClientCommand::ExportKit => recovery::export(config)
            .map(CommandOutput::Kit)
            .map_err(|e| application_error(Operation::ExportKit, e)),
        ClientCommand::ConfirmKitSaved => recovery::confirm_saved(config)
            .map(CommandOutput::KitSaved)
            .map_err(|e| application_error(Operation::ConfirmKitSaved, e)),
        ClientCommand::RestoreKit { request } => Box::pin(run_operation_with_value(
            Operation::RestoreKit,
            recovery::restore(config, request),
        ))
        .await
        .map(|(value, _)| CommandOutput::Recovery(value)),
        ClientCommand::ResumeRecovery => Box::pin(run_operation_with_value(
            Operation::ResumeRecovery,
            recovery::resume(config),
        ))
        .await
        .map(|(value, _)| CommandOutput::Recovery(value)),
        ClientCommand::CreateIdentity => {
            onboarding_command(
                Operation::CreateIdentity,
                onboarding::create_identity(config),
                OnboardingOutput::Identity,
            )
            .await
        }
        ClientCommand::Enroll { bootstrap, invite } => {
            onboarding_command(
                Operation::Enroll,
                onboarding::enroll(config, &bootstrap, &invite),
                OnboardingOutput::Enrollment,
            )
            .await
        }
        ClientCommand::CreateLinkRequest => {
            onboarding_command(
                Operation::CreateLinkRequest,
                onboarding::create_link_request(config),
                OnboardingOutput::LinkRequest,
            )
            .await
        }
        ClientCommand::AuthorizeLink { bootstrap, request } => {
            onboarding_command(
                Operation::AuthorizeLink,
                onboarding::authorize_link(config, &bootstrap, &request),
                OnboardingOutput::LinkAuthorization,
            )
            .await
        }
        ClientCommand::CompleteLink { bootstrap, grant } => {
            onboarding_command(
                Operation::CompleteLink,
                onboarding::complete_link(config, &bootstrap, &grant),
                OnboardingOutput::LinkedDevice,
            )
            .await
        }
        ClientCommand::BeginPairing { bootstrap } => {
            onboarding_command(
                Operation::BeginPairing,
                onboarding::begin_pairing(config, &bootstrap),
                OnboardingOutput::PairingSession,
            )
            .await
        }
        ClientCommand::AwaitPairing { bootstrap, session } => {
            onboarding_command(
                Operation::AwaitPairing,
                onboarding::await_pairing(config, &bootstrap, session),
                OnboardingOutput::PairingVerification,
            )
            .await
        }
        ClientCommand::ApprovePairing { bootstrap, code } => {
            onboarding_command(
                Operation::ApprovePairing,
                Box::pin(onboarding::approve_pairing(config, &bootstrap, &code)),
                OnboardingOutput::PairingVerification,
            )
            .await
        }
        ClientCommand::ConfirmPairing {
            bootstrap,
            session_id,
            verification_code,
        } => {
            onboarding_command(
                Operation::ConfirmPairing,
                onboarding::confirm_pairing(config, &bootstrap, &session_id, &verification_code),
                OnboardingOutput::LinkedDevice,
            )
            .await
        }
        ClientCommand::CancelPairing { session_id } => {
            onboarding_command(
                Operation::CancelPairing,
                onboarding::cancel_pairing(config, &session_id),
                OnboardingOutput::PairingCancellation,
            )
            .await
        }
        ClientCommand::OfferLink => {
            onboarding_command(
                Operation::OfferLink,
                Box::pin(onboarding::offer_link(config)),
                OnboardingOutput::LinkOffer,
            )
            .await
        }
        ClientCommand::AwaitLinkRequest { pair_id } => {
            onboarding_command(
                Operation::AwaitLinkRequest,
                Box::pin(onboarding::await_link_request(config, &pair_id)),
                OnboardingOutput::LinkAsked,
            )
            .await
        }
        ClientCommand::AnswerLink { pair_id, approve } => {
            onboarding_command(
                Operation::AnswerLink,
                Box::pin(onboarding::answer_link(config, &pair_id, approve)),
                |()| OnboardingOutput::LinkAnswered,
            )
            .await
        }
        ClientCommand::JoinLink {
            text,
            description,
            scanned,
        } => {
            onboarding_command(
                Operation::JoinLink,
                Box::pin(onboarding::join_link(
                    config,
                    &text,
                    description.as_deref(),
                    scanned,
                )),
                OnboardingOutput::Joined,
            )
            .await
        }
        ClientCommand::QueryPendingPairing => onboarding::pending_pairing(config)
            .map(CommandOutput::PendingPairing)
            .map_err(|source| application_error(Operation::QueryPendingPairing, source)),
        ClientCommand::CreateConversation {
            bootstrap,
            peer_routes,
        } => {
            let routes = peer_routes.iter().map(String::as_str).collect::<Vec<_>>();
            run_operation(
                Operation::CreateConversation,
                start(config, &bootstrap, &routes),
            )
            .await
            .map(CommandOutput::Operation)
        }
        ClientCommand::AddDevice {
            bootstrap,
            peer_route,
            group,
        } => run_operation(
            Operation::AddDevice,
            add(config, &bootstrap, &peer_route, group.as_deref()),
        )
        .await
        .map(CommandOutput::Operation),
        ClientCommand::RemoveDevice {
            bootstrap,
            device_id,
            group,
        } => run_operation(
            Operation::RemoveDevice,
            Box::pin(remove(config, &bootstrap, &device_id, group.as_deref())),
        )
        .await
        .map(CommandOutput::Operation),
        ClientCommand::SendMessage {
            bootstrap,
            text,
            group,
        } => run_operation(
            Operation::SendMessage,
            send(config, &bootstrap, &text, group.as_deref()),
        )
        .await
        .map(CommandOutput::Operation),
        ClientCommand::SendFile {
            bootstrap,
            path,
            group,
        } => run_operation(
            Operation::SendFile,
            send_file(config, &bootstrap, &path, group.as_deref()),
        )
        .await
        .map(CommandOutput::Operation),
        ClientCommand::Sync { bootstrap } => {
            run_operation(Operation::Sync, Box::pin(sync(config, &bootstrap)))
                .await
                .map(CommandOutput::Operation)
        }
        ClientCommand::RevokeDevice {
            bootstrap,
            device_id,
        } => run_operation(
            Operation::RevokeDevice,
            Box::pin(devices::revoke(config, &bootstrap, &device_id)),
        )
        .await
        .map(CommandOutput::Operation),
        ClientCommand::QueryConversations => conversation_summaries(config)
            .map(CommandOutput::Conversations)
            .map_err(|source| application_error(Operation::QueryConversations, source)),
        ClientCommand::QueryOnboarding => onboarding::status(config)
            .map(CommandOutput::OnboardingStatus)
            .map_err(|source| application_error(Operation::QueryOnboarding, source)),
        ClientCommand::QueryPeers { group } => conversation_peers(config, &group)
            .map(CommandOutput::Peers)
            .map_err(|source| application_error(Operation::QueryPeers, source)),
        ClientCommand::QueryHistoryPage {
            group,
            before,
            limit,
        } => history_page(config, &group, before, limit)
            .map(CommandOutput::HistoryPage)
            .map_err(|source| application_error(Operation::QueryHistoryPage, source)),
        ClientCommand::SearchHistory {
            group,
            text,
            before,
            limit,
        } => search_history(config, &group, &text, before, limit)
            .map(CommandOutput::HistoryPage)
            .map_err(|source| application_error(Operation::SearchHistory, source)),
        ClientCommand::MarkRead { group, cursor } => mark_read(config, &group, cursor)
            .map(CommandOutput::ReadMarker)
            .map_err(|source| application_error(Operation::MarkRead, source)),
        #[cfg(test)]
        ClientCommand::PanicProbe => {
            let conn = SharedConn::open_file_keyed(&config.dir().join("client.db"), config.key())
                .expect("the probe opens the profile");
            let _: Result<(), rusqlite::Error> = conn.unit_of_work(|c| {
                c.lock().execute(
                    "INSERT INTO events (group_id, event_id, kind, body)
                     VALUES (x'70', x'71', 'message', x'72')",
                    [],
                )?;
                panic!("a command gave up half way");
            });
            unreachable!("the probe always panics")
        }
        ClientCommand::QueryArchived { group } => archived_conversations(config, group.as_deref())
            .map(CommandOutput::Archived)
            .map_err(|source| application_error(Operation::QueryArchived, source)),
    }
}

async fn onboarding_command<T>(
    operation: Operation,
    action: impl Future<Output = Result<T, CliError>>,
    output: impl FnOnce(T) -> OnboardingOutput,
) -> Result<CommandOutput, ApplicationError> {
    run_operation_with_value(operation, action)
        .await
        .map(|(value, operation)| CommandOutput::Onboarding {
            value: output(value),
            operation,
        })
}

async fn run_operation<T>(
    operation: Operation,
    action: impl Future<Output = Result<T, CliError>>,
) -> Result<OperationResult, ApplicationError> {
    run_operation_with_value(operation, action)
        .await
        .map(|(_, result)| result)
}

async fn run_operation_with_value<T>(
    operation: Operation,
    action: impl Future<Output = Result<T, CliError>>,
) -> Result<(T, OperationResult), ApplicationError> {
    CHANGES
        .scope(RefCell::new(Vec::new()), async move {
            MESSAGES
                .scope(RefCell::new(Vec::new()), async move {
                    match action.await {
                        Ok(value) => Ok((value, take_result())),
                        Err(source) => {
                            let partial = take_result();
                            let source = match source {
                                CliError::Interrupted { exit_code, message } => {
                                    return Err(ApplicationError::Interrupted {
                                        exit_code,
                                        message,
                                        partial,
                                    });
                                }
                                source => source,
                            };
                            Err(classified_error(operation, source, partial))
                        }
                    }
                })
                .await
        })
        .await
}

fn executor_stopped(operation: Operation) -> ApplicationError {
    ApplicationError::Internal {
        operation,
        source: CliError::Internal("client state executor stopped".into()),
        partial: OperationResult::default(),
    }
}

fn application_error(operation: Operation, source: CliError) -> ApplicationError {
    classified_error(operation, source, OperationResult::default())
}

fn classified_error(
    operation: Operation,
    source: CliError,
    partial: OperationResult,
) -> ApplicationError {
    match source.kind() {
        FailureKind::Transport => ApplicationError::Transport {
            operation,
            source,
            partial,
        },
        FailureKind::Storage => ApplicationError::Storage {
            operation,
            source,
            partial,
        },
        FailureKind::Protocol => ApplicationError::Protocol {
            operation,
            source,
            partial,
        },
        FailureKind::Quota => ApplicationError::Quota {
            operation,
            source,
            partial,
        },
        FailureKind::Domain => ApplicationError::Domain {
            operation,
            source,
            partial,
        },
        FailureKind::FileSystem => ApplicationError::FileSystem {
            operation,
            source,
            partial,
        },
        FailureKind::NoSpace => ApplicationError::NoSpace {
            operation,
            source,
            partial,
        },
        FailureKind::Internal => ApplicationError::Internal {
            operation,
            source,
            partial,
        },
    }
}

fn conversation_summaries(config: &ProfileConfig) -> Result<Vec<ConversationSummary>, CliError> {
    let session = local(config)?;
    let now = unix_now();
    session
        .client
        .conversations()
        .map_err(storage_error("conversations"))?
        .into_iter()
        .filter_map(|conversation| {
            // A declined request is gone from every list.
            match session.client.request(&conversation.group_id) {
                Ok(Some(r)) if r.status == arveil_core::client::RequestStatus::Declined => None,
                Ok(request) => Some((conversation, request.map(RequestSummary::from))),
                Err(_) => Some((conversation, None)),
            }
        })
        .map(|(conversation, request)| {
            // A summary needs the count and the newest row, not every body
            // in the conversation.
            let event_count = session
                .delivery
                .events_count(&conversation.group_id)
                .map_err(storage_error("events"))?;
            let last_event = session
                .delivery
                .events_page(&conversation.group_id, None, 1)
                .map_err(storage_error("events"))?
                .into_iter()
                .next()
                .map(|row| history_event(&session, &conversation.group_id, row, now))
                .transpose()?;
            let unread = session
                .delivery
                .unread_count(&conversation.group_id, session.identity_id.as_deref())
                .map_err(storage_error("unread"))?;
            let last_activity = match &last_event {
                Some(event) => event.created_at,
                None => session
                    .client
                    .conversation_started_at(&conversation.group_id)
                    .map_err(storage_error("conversation"))?
                    .unwrap_or(0),
            };
            Ok(ConversationSummary {
                peers: conversation
                    .peers
                    .iter()
                    .map(|peer| peer_summary(&session, peer))
                    .collect::<Result<_, _>>()?,
                group_id: conversation.group_id,
                creator: conversation.creator,
                peer_devices: conversation.peers.len(),
                event_count,
                last_event,
                unread,
                last_activity,
                request,
            })
        })
        .collect()
}

/// What a query needs: the local store, and the identity if this profile
/// has one yet. Reading history does not require an enrolled realm.
struct LocalRead {
    client: Client,
    delivery: Delivery,
    identity_id: Option<Vec<u8>>,
    root_public: Option<Vec<u8>>,
}

fn local(config: &ProfileConfig) -> Result<LocalRead, CliError> {
    let client = open_client(config)?;
    let delivery = client.delivery().map_err(storage_error("delivery"))?;
    let identity_id = client.identity_id().map_err(storage_error("identity"))?;
    let root_public = client
        .root_public()
        .map_err(storage_error("identity"))?
        .map(|key| key.as_bytes().to_vec());
    Ok(LocalRead {
        client,
        delivery,
        identity_id,
        root_public,
    })
}

/// The peers of one conversation, with the label a screen shows.
fn conversation_peers(config: &ProfileConfig, group: &[u8]) -> Result<Vec<PeerSummary>, CliError> {
    let session = local(config)?;
    let conversation = session
        .client
        .conversations()
        .map_err(storage_error("conversations"))?
        .into_iter()
        .find(|conversation| conversation.group_id == group)
        .ok_or_else(|| CliError::Domain("no such conversation".into()))?;
    conversation
        .peers
        .iter()
        .map(|peer| peer_summary(&session, peer))
        .collect()
}

fn peer_summary(session: &LocalRead, peer: &Peer) -> Result<PeerSummary, CliError> {
    let contact = session
        .client
        .contact(&peer.identity)
        .map_err(storage_error("contact"))?;
    let own = Some(&peer.identity) == session.identity_id.as_ref();
    // Verification checks the root kept for the contact; someone known only
    // from a roster is compared over the root that roster named.
    let root = contact
        .as_ref()
        .map_or(peer.root_public.as_slice(), |c| c.root_public.as_slice());
    let safety_number = match &session.root_public {
        Some(mine) if !own && !root.is_empty() => {
            Some(arveil_core::client::safety_number(mine, root))
        }
        _ => None,
    };
    Ok(PeerSummary {
        identity_id: peer.identity.clone(),
        device_id: peer.device_id.clone(),
        label: contact
            .as_ref()
            .map_or_else(|| short_hex(&peer.identity, 4), |c| c.label()),
        named: contact.as_ref().is_some_and(|c| c.name.is_some()),
        own,
        verified: contact.as_ref().is_some_and(|c| c.verified),
        verified_how: contact.and_then(|c| c.verified_how),
        safety_number,
        routable: peer.routable(),
        revoked: peer.revoked,
    })
}

/// One page of a conversation, newest first and never larger than
/// `MAX_HISTORY_PAGE`, whatever the caller asked for.
fn history_page(
    config: &ProfileConfig,
    group: &[u8],
    before: Option<i64>,
    limit: usize,
) -> Result<HistoryPage, CliError> {
    let session = local(config)?;
    let now = unix_now();
    let limit = limit.clamp(1, MAX_HISTORY_PAGE);
    // One row beyond the page tells us whether an older one exists without
    // a second query, and without claiming there is more when there is not.
    let mut rows = session
        .delivery
        .events_page(group, before, limit + 1)
        .map_err(storage_error("events"))?;
    let next = if rows.len() > limit {
        rows.truncate(limit);
        rows.last().map(|row| row.cursor)
    } else {
        None
    };

    let events = rows
        .into_iter()
        .rev()
        .map(|row| history_event(&session, group, row, now))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(HistoryPage {
        group_id: group.to_vec(),
        events,
        next,
    })
}

/// Lower case without accents, so "lucia" finds "Lucía".
fn fold_for_search(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .filter(|c| !('\u{0300}'..='\u{036f}').contains(c))
        .map(|c| match c {
            'á' | 'à' | 'ä' | 'â' | 'ã' | 'å' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' | 'õ' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            other => other,
        })
        .collect()
}

/// Matching text messages, newest first, reading at most `MAX_SEARCH_SCAN`
/// events. `next` is where the reading stopped, or `None` once it reached
/// the conversation's start.
fn search_history(
    config: &ProfileConfig,
    group: &[u8],
    text: &str,
    before: Option<i64>,
    limit: usize,
) -> Result<HistoryPage, CliError> {
    let needle = fold_for_search(text.trim());
    let mut page = HistoryPage {
        group_id: group.to_vec(),
        events: Vec::new(),
        next: None,
    };
    if needle.is_empty() {
        return Ok(page);
    }
    let session = local(config)?;
    let now = unix_now();
    let limit = limit.clamp(1, MAX_HISTORY_PAGE);
    let mut cursor = before;
    let mut scanned = 0;
    'scan: while scanned < MAX_SEARCH_SCAN {
        let batch = (MAX_SEARCH_SCAN - scanned).min(MAX_HISTORY_PAGE);
        let rows = session
            .delivery
            .events_page(group, cursor, batch)
            .map_err(storage_error("events"))?;
        let short = rows.len() < batch;
        for row in rows {
            scanned += 1;
            cursor = Some(row.cursor);
            let is_text = row.kind == "sent" || row.kind == "received";
            if is_text && fold_for_search(&String::from_utf8_lossy(&row.body)).contains(&needle) {
                page.events.push(history_event(&session, group, row, now)?);
                if page.events.len() == limit {
                    page.next = cursor;
                    break 'scan;
                }
            }
        }
        if short {
            return Ok(page);
        }
    }
    if page.next.is_none() {
        page.next = cursor;
    }
    Ok(page)
}

fn mark_read(config: &ProfileConfig, group: &[u8], cursor: i64) -> Result<ReadMarker, CliError> {
    let session = local(config)?;
    let cursor = session
        .delivery
        .mark_read(group, cursor)
        .map_err(storage_error("read marker"))?;
    let unread = session
        .delivery
        .unread_count(group, session.identity_id.as_deref())
        .map_err(storage_error("unread"))?;
    Ok(ReadMarker { cursor, unread })
}

/// What to call an identity: its local contact name, or a short identifier.
fn identity_label(client: &Client, identity: &[u8]) -> Result<String, CliError> {
    Ok(client
        .contact(identity)
        .map_err(storage_error("contact"))?
        .map_or_else(|| short_hex(identity, 4), |c| c.label()))
}

/// Kinds of event this device wrote itself.
fn sent_here(kind: &str) -> bool {
    arveil_core::delivery::OWN_KINDS.contains(&kind)
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

/// One stored event as a screen reads it: its delivery states when this
/// device sent it, its attachment, and who wrote it.
fn history_event(
    session: &LocalRead,
    group: &[u8],
    row: PagedEvent,
    now: i64,
) -> Result<HistoryEvent, CliError> {
    let copies = if row.kind == "sent" || row.kind == "sent-file" {
        session
            .delivery
            .states_for_event(&row.event_id, now)
            .map_err(storage_error("states"))?
    } else {
        Vec::new()
    };
    let delivery_states = delivery_states(session, group, copies)?;
    let by = attribution(session, group, &row)?;
    let notice = match row.kind.as_str() {
        arveil_core::delivery::DEVICES_CHANGED => {
            DeviceChange::decode(&row.body).map(Notice::DevicesChanged)
        }
        arveil_core::delivery::OUT_OF_SYNC => Some(Notice::OutOfSync),
        _ => None,
    };
    Ok(HistoryEvent {
        attachment: attachment_ui::summary(&session.delivery, &row.event_id, &row.kind, &row.body)?,
        cursor: row.cursor,
        event_id: row.event_id,
        kind: row.kind,
        body: row.body,
        delivery_states,
        created_at: row.created_at,
        sender_identity: by.identity,
        sender_label: by.label,
        own: by.own,
        notice,
    })
}

/// How each copy of an event stands, and whose it is when that explains it: a
/// device that was revoked, or another one of this person. Neither tells
/// whether the message reached the others.
fn delivery_states(
    session: &LocalRead,
    group: &[u8],
    copies: Vec<(Vec<u8>, String)>,
) -> Result<Vec<DeliveryState>, CliError> {
    let went_out = |state: &str| state.starts_with("accepted");
    // Nothing to explain, as in almost every event.
    if copies.iter().all(|(_, state)| went_out(state)) {
        let states = copies.into_iter();
        return Ok(states
            .map(|(mailbox_id, state)| DeliveryState { mailbox_id, state })
            .collect());
    }
    let conversation = session.client.conversation(group);
    let peers = conversation
        .map_err(storage_error("conversation"))?
        .map_or_else(Vec::new, |conversation| conversation.peers);
    let states = copies.into_iter().map(|(mailbox_id, mut state)| {
        // Any member may write a route, so one is not enough to say whose a
        // mailbox is if another one says something else.
        let all = |says: &dyn Fn(&Peer) -> bool| {
            let mut devices = peers
                .iter()
                .filter(|peer| peer.mailbox.as_ref() == Some(&mailbox_id))
                .peekable();
            devices.peek().is_some() && devices.all(says)
        };
        let waits = state == "queued" || state.starts_with("undeliverable");
        if waits && all(&|peer| peer.revoked) {
            state = "undeliverable (device revoked)".into();
        } else if all(&|peer| session.identity_id.as_ref() == Some(&peer.identity)) {
            state.push_str(" (own device)");
        }
        DeliveryState { mailbox_id, state }
    });
    Ok(states.collect())
}

/// Who wrote a stored event, as a screen needs it.
struct Attribution {
    identity: Option<Vec<u8>>,
    label: Option<String>,
    own: bool,
}

/// Events recorded before senders were kept, and events whose device this
/// profile learned only later, are resolved from the conversation roster
/// now. What cannot be resolved stays unknown rather than guessed.
fn attribution(
    session: &LocalRead,
    group: &[u8],
    row: &PagedEvent,
) -> Result<Attribution, CliError> {
    let identity = match (&row.sender_identity, &row.sender_device) {
        (Some(identity), _) => Some(identity.clone()),
        (None, Some(device)) => session
            .client
            .device_identity(group, device)
            .map_err(storage_error("sender"))?,
        (None, None) if sent_here(&row.kind) => session.identity_id.clone(),
        (None, None) => None,
    };
    let own = sent_here(&row.kind) || (identity.is_some() && identity == session.identity_id);
    let label = match &identity {
        Some(identity) if !own => Some(identity_label(&session.client, identity)?),
        _ => None,
    };
    Ok(Attribution {
        identity,
        label,
        own,
    })
}

/// Imported conversations. They carry no MLS state and cannot grow, so
/// they are read whole rather than paged.
fn archived_conversations(
    config: &ProfileConfig,
    group: Option<&[u8]>,
) -> Result<Vec<ConversationHistory>, CliError> {
    let session = local(config)?;
    let groups = match group {
        Some(group) => vec![group.to_vec()],
        // Without a group, only the conversations that exist as an import;
        // a live one carries its records inside itself.
        None => session
            .client
            .archived_groups()
            .map_err(storage_error("archived"))?,
    };
    groups
        .into_iter()
        .map(|group_id| {
            let events = session
                .client
                .archived(&group_id)
                .map_err(storage_error("archived"))?
                .into_iter()
                .map(|row| {
                    // The author an archive names is the exporter's claim,
                    // shown as such: imported history, not proof.
                    let own = sent_here(&row.kind)
                        || (row.sender_identity.is_some()
                            && row.sender_identity == session.identity_id);
                    let sender_label = match &row.sender_identity {
                        Some(identity) if !own => Some(identity_label(&session.client, identity)?),
                        _ => None,
                    };
                    Ok(HistoryEvent {
                        attachment: None,
                        cursor: 0,
                        event_id: Vec::new(),
                        own,
                        kind: format!("archived-{}", row.kind),
                        body: row.body,
                        delivery_states: Vec::new(),
                        created_at: row.created_at,
                        sender_identity: row.sender_identity,
                        sender_label,
                        notice: None,
                    })
                })
                .collect::<Result<_, CliError>>()?;
            Ok(ConversationHistory {
                group_id,
                creator: None,
                peers: Vec::new(),
                events,
            })
        })
        .collect()
}

fn open_client(config: &ProfileConfig) -> Result<Client, CliError> {
    std::fs::create_dir_all(config.dir()).map_err(filesystem_error("data dir"))?;
    let conn = SharedConn::open_file_keyed(&config.dir().join("client.db"), config.key())
        .map_err(|error| opening_error(error, || lacks_room(config.dir())))?;
    Client::open(conn).map_err(storage_error("client"))
}

/// SQLite needs files of its own beside the database, and when they do not fit
/// it only says that it cannot open the database or that a write failed.
fn opening_error(error: StorageError, lacks_room: impl FnOnce() -> bool) -> CliError {
    if error.is_unreadable() && lacks_room() {
        CliError::NoSpace(format!("storage: {error}"))
    } else {
        storage_error("storage")(error)
    }
}

/// Whether a small file no longer fits in `dir`. The free space a system
/// reports counts room that it does not give, so this writes one.
fn lacks_room(dir: &Path) -> bool {
    use std::io::Write;
    let probe = dir.join("client.db-room");
    let written = std::fs::File::create(&probe).and_then(|mut file| {
        file.write_all(&vec![0; 1 << 20])?;
        file.sync_all()
    });
    std::fs::remove_file(&probe).ok();
    written.is_err_and(|error| filesystem_error("room")(error).kind() == FailureKind::NoSpace)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Route {
    pub identity_id: Vec<u8>,
    pub device_id: Vec<u8>,
    pub credential_hash: Vec<u8>,
    pub root_public: Vec<u8>,
    pub mailbox_id: Vec<u8>,
    pub write_capability: Vec<u8>,
    pub hpke_public: Vec<u8>,
}

/// Every field has one length, the identity derives from the root key, and an
/// envelope can be sealed for the HPKE key.
pub fn parse_route(value: &str) -> Result<Route, CliError> {
    let parts: Vec<&str> = value.split(':').collect();
    if parts.len() != 9 || parts[0] != "arveil-route" || parts[1] != "v1" {
        return Err(CliError::Domain("not an arveil-route:v1 string".into()));
    }
    let field = |i: usize, name: &str, len: usize| {
        let bytes = hex::decode(parts[i]).map_err(domain_error(name))?;
        if bytes.len() != len {
            return Err(CliError::Domain(format!("route: {name} length")));
        }
        Ok(bytes)
    };
    let route = Route {
        identity_id: field(2, "identity id", 32)?,
        device_id: field(3, "device id", 16)?,
        credential_hash: field(4, "credential hash", 32)?,
        root_public: field(5, "root key", 32)?,
        mailbox_id: field(6, "mailbox id", 16)?,
        write_capability: field(7, "write capability", 32)?,
        hpke_public: field(8, "hpke key", 32)?,
    };
    let verifying = route_root(&route)?;
    if arveil_core::identity::identity_id(&verifying) != route.identity_id {
        return Err(CliError::Domain(
            "route: identity id does not derive from its root key".into(),
        ));
    }
    if !envelope::can_seal_for(&route.hpke_public) {
        return Err(CliError::Domain("route: hpke key of no use".into()));
    }
    Ok(route)
}

fn route_string(
    client: &Client,
    device: &StoredDevice,
    mailbox: &OwnMailbox,
) -> Result<String, CliError> {
    let identity_id = client
        .identity_id()
        .map_err(storage_error("identity"))?
        .ok_or_else(|| CliError::Domain("no identity".into()))?;
    let root_public = client
        .root_public()
        .map_err(storage_error("identity"))?
        .ok_or_else(|| CliError::Domain("no identity".into()))?;
    Ok(format!(
        "arveil-route:v1:{}:{}:{}:{}:{}:{}:{}",
        hex::encode(identity_id),
        hex::encode(device.keys.device_id),
        hex::encode(&device.credential_hash),
        hex::encode(root_public.as_bytes()),
        hex::encode(&mailbox.mailbox_id),
        hex::encode(&mailbox.write_capability),
        hex::encode(&device.keys.envelope_hpke.public)
    ))
}

fn enrolled(config: &ProfileConfig) -> Result<(Client, StoredDevice, StoredRealm), CliError> {
    let client = open_client(config)?;
    if client
        .recovery_progress()
        .map_err(storage_error("recovery"))?
        .is_some_and(|p| !p.complete)
    {
        return Err(CliError::Domain(
            "finish recovery before starting other operations".into(),
        ));
    }
    let device = client
        .device()
        .map_err(storage_error("device"))?
        .ok_or_else(|| CliError::Domain("no enrolled device in this data dir".into()))?;
    let realm = client
        .realm()
        .map_err(storage_error("realm"))?
        .filter(|realm| realm.enrolled)
        .ok_or_else(|| CliError::Domain("not enrolled in a realm".into()))?;
    Ok((client, device, realm))
}

/// A uniformly random permutation of `0..n` (Fisher-Yates). The modulo bias
/// of a 64-bit draw over a roster of a few dozen devices is negligible.
fn shuffled_order(n: usize) -> Result<Vec<usize>, getrandom::Error> {
    let mut order: Vec<usize> = (0..n).collect();
    for i in (1..n).rev() {
        let mut draw = [0_u8; 8];
        getrandom::fill(&mut draw)?;
        let j = (u64::from_le_bytes(draw) % (i as u64 + 1)) as usize;
        order.swap(i, j);
    }
    Ok(order)
}

/// The first `bytes` of an identifier in hex, or all of it if it is shorter.
pub fn short_hex(id: &[u8], bytes: usize) -> String {
    hex::encode(&id[..bytes.min(id.len())])
}

fn random_delivery_id() -> Result<Vec<u8>, CliError> {
    let mut id = [0_u8; 16];
    getrandom::fill(&mut id).map_err(domain_error("random"))?;
    Ok(id.to_vec())
}

/// Application event inside MLS (PROTOCOL §2, `ApplicationEvent`).
#[derive(Debug, Serialize, Deserialize)]
struct AppEvent {
    kind: String,
    #[serde(with = "serde_bytes")]
    body: Vec<u8>,
}

fn encode_event(kind: &str, body: &[u8]) -> Result<Vec<u8>, CliError> {
    arveil_core::signed::canonical(&AppEvent {
        kind: kind.into(),
        body: body.to_vec(),
    })
    .map_err(protocol_error("event"))
}

fn decode_event(bytes: &[u8]) -> Result<AppEvent, CliError> {
    ciborium::from_reader(bytes).map_err(protocol_error("event"))
}

struct Session {
    client: Client,
    device: StoredDevice,
    realm: StoredRealm,
    delivery: Delivery,
    identity_id: Vec<u8>,
}

fn session(config: &ProfileConfig) -> Result<(Session, Engine<impl MlsConfig>), CliError> {
    let (client, device, realm) = enrolled(config)?;
    let delivery = client.delivery().map_err(storage_error("delivery"))?;
    let identity_id = client
        .identity_id()
        .map_err(storage_error("identity"))?
        .ok_or_else(|| CliError::Domain("no identity".into()))?;
    let engine = client.mls_engine(device.mls_identity());
    Ok((
        Session {
            client,
            device,
            realm,
            delivery,
            identity_id,
        },
        engine,
    ))
}

fn own_route(s: &Session) -> Result<String, CliError> {
    let m = s
        .client
        .mailbox_own()
        .map_err(storage_error("mailbox"))?
        .ok_or_else(|| CliError::Domain("no mailbox; run `mailbox create` first".into()))?;
    route_string(&s.client, &s.device, &m)
}

fn peer_from_route(r: &Route) -> Peer {
    Peer {
        identity: r.identity_id.clone(),
        device_id: r.device_id.clone(),
        credential_hash: r.credential_hash.clone(),
        root_public: r.root_public.clone(),
        mailbox: Some(r.mailbox_id.clone()),
        write_cap: Some(r.write_capability.clone()),
        hpke: Some(r.hpke_public.clone()),
        revoked: false,
    }
}

fn route_of_peer(p: &Peer) -> Option<String> {
    match (&p.mailbox, &p.write_cap, &p.hpke) {
        (Some(m), Some(w), Some(h)) => Some(format!(
            "arveil-route:v1:{}:{}:{}:{}:{}:{}:{}",
            hex::encode(&p.identity),
            hex::encode(&p.device_id),
            hex::encode(&p.credential_hash),
            hex::encode(&p.root_public),
            hex::encode(m),
            hex::encode(w),
            hex::encode(h)
        )),
        _ => None,
    }
}

/// Seal `mls_bytes` for one peer and enqueue it. Inside the unit of work.
/// A peer without a route is skipped here and visible in `history`. One whose
/// stored route has a key of no use is skipped too, and the message reaches the
/// others: only the result of the operation counts it.
fn enqueue_for(
    s: &Session,
    peer: &Peer,
    event_id: Option<&[u8]>,
    mls_bytes: &[u8],
) -> Result<Option<QueuedDelivery>, CliError> {
    let (Some(mailbox), Some(hpke)) = (&peer.mailbox, &peer.hpke) else {
        return Ok(None);
    };
    let delivery_id = random_delivery_id()?;
    #[cfg(feature = "tamper")]
    let delivery_id = tamper::delivery_id(delivery_id)?;
    #[cfg(feature = "tamper")]
    let unreadable = tamper::unreadable()?;
    #[cfg(feature = "tamper")]
    let mls_bytes = unreadable.as_deref().unwrap_or(mls_bytes);
    let ctx = EnvelopeContext::new(&s.realm.realm_id, mailbox, &delivery_id);
    let sealed = match envelope::seal(hpke, &ctx, KIND_MLS, mls_bytes) {
        Ok(sealed) => sealed,
        Err(EnvelopeError::Hpke(_)) if !envelope::can_seal_for(hpke) => return Ok(None),
        Err(error @ EnvelopeError::TooLarge(_)) => {
            return Err(CliError::Domain(error.to_string()));
        }
        Err(error) => return Err(CliError::Protocol(error.to_string())),
    };
    s.delivery.enqueue(
        mailbox,
        &delivery_id,
        event_id,
        &sealed.enc,
        &sealed.ciphertext,
    )?;
    Ok(Some(QueuedDelivery {
        mailbox_id: mailbox.clone(),
        delivery_id,
    }))
}

/// What one fan-out did, so the CLI can report it without guessing.
#[derive(Clone, Debug)]
struct QueuedDelivery {
    mailbox_id: Vec<u8>,
    delivery_id: Vec<u8>,
}

#[derive(Default, Clone, Debug)]
struct FanOut {
    deliveries: Vec<QueuedDelivery>,
    no_route: usize,
    revoked: usize,
}

impl FanOut {
    fn local_acceptance(&self) -> LocalAcceptance {
        LocalAcceptance::PersistedToOutbox {
            envelopes: self.deliveries.len(),
            peers_without_route: self.no_route,
            revoked_devices: self.revoked,
        }
    }

    fn record_queued_deliveries(&self, event_id: &[u8]) {
        for delivery in &self.deliveries {
            record_change(StateChange::DeliveryChanged {
                event_id: Some(event_id.to_vec()),
                mailbox_id: delivery.mailbox_id.clone(),
                delivery_id: delivery.delivery_id.clone(),
                state: DeliveryStatus::Queued,
            });
        }
    }
}

/// Fan-out: one envelope per routable, non-revoked peer device. The outbox
/// sends in the order envelopes are queued, so they are queued in a random
/// order: the copies of one message do not reach the relay in roster order,
/// with the sender's own devices always first or last (ADR-015 part 1).
fn enqueue_for_all(
    s: &Session,
    peers: &[Peer],
    event_id: Option<&[u8]>,
    mls_bytes: &[u8],
) -> Result<FanOut, CliError> {
    let mut out = FanOut::default();
    let order = shuffled_order(peers.len()).map_err(domain_error("random"))?;
    for p in order.into_iter().map(|i| &peers[i]) {
        // A device known to be revoked receives nothing more.
        if p.revoked {
            out.revoked += 1;
            continue;
        }
        match enqueue_for(s, p, event_id, mls_bytes)? {
            Some(delivery) => out.deliveries.push(delivery),
            None => out.no_route += 1,
        }
    }
    Ok(out)
}

/// Requested envelope expiry: the configured seconds from now, or 0 to
/// accept the relay's default. The relay may shorten it and reports the
/// effective value, which the outbox records.
fn requested_expiry(config: &ProfileConfig) -> u64 {
    config
        .envelope_ttl()
        .map(|ttl| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0)
                + ttl
        })
        .unwrap_or(0)
}

/// Sends the outbox during one operation, which may do it several times.
#[derive(Default)]
struct Outgoing {
    accepted: usize,
    /// The mailboxes that take nothing for now, and why.
    blocked: HashMap<Vec<u8>, CliError>,
    /// What the relay said of each write capability it rejected, by mailbox
    /// and capability. It is not asked about them again.
    rejected: HashMap<(Vec<u8>, Vec<u8>), String>,
}

impl Outgoing {
    /// Send every pending envelope, the oldest first. Retransmissions reuse
    /// the stored bytes.
    ///
    /// When a mailbox takes nothing for now, what goes after for it waits too:
    /// a message must not arrive before the group change it needs. The other
    /// mailboxes go on, and that one is not tried again in this operation.
    async fn publish(
        &mut self,
        config: &ProfileConfig,
        s: &Session,
        conn: &mut Connection,
    ) -> Result<(), CliError> {
        #[cfg(feature = "tamper")]
        tamper::before_publishing(s)?;
        let pending = s.delivery.pending_ids().map_err(storage_error("outbox"))?;
        // Meanwhile a route may have arrived for the ones that had none, and
        // another operation may have sent what waited for the others.
        let waiting: HashSet<_> = pending.iter().map(|(_, mailbox)| mailbox).collect();
        self.blocked
            .retain(|mailbox, why| why.relay_code().is_some() && waiting.contains(mailbox));
        if pending.is_empty() {
            return Ok(());
        }
        let capabilities = write_capabilities(config, s)?;
        for (id, mailbox) in pending {
            if self.blocked.contains_key(&mailbox) {
                continue;
            }
            let row = s.delivery.sealed(id).map_err(storage_error("outbox"))?;
            let Some(row) = row else {
                continue;
            };
            match capabilities.get(&mailbox).map(Vec::as_slice) {
                // A device known to be revoked receives nothing more, whether
                // or not the relay knows it too.
                Some([]) => undeliverable(s, &row, "its device was revoked".into()).await?,
                known => {
                    let known = known.unwrap_or_default();
                    self.send(config, s, conn, &row, known).await?;
                }
            }
        }
        Ok(())
    }

    /// Send one envelope with the first of the known capabilities that the
    /// relay takes. Any member may write a route for anybody in the
    /// conversations they share, so one of them may be wrong.
    async fn send(
        &mut self,
        config: &ProfileConfig,
        s: &Session,
        conn: &mut Connection,
        row: &OutboxRow,
        capabilities: &[Vec<u8>],
    ) -> Result<(), CliError> {
        let mut refusal = None;
        for capability in capabilities {
            let key = (row.mailbox_id.clone(), capability.clone());
            if let Some(reason) = self.rejected.get(&key) {
                refusal = Some(reason.clone());
                continue;
            }
            s.delivery
                .mark_attempt(row.id)
                .map_err(storage_error("outbox"))?;
            let reply = conn
                .request(Payload::EnvelopePut {
                    mailbox_id: row.mailbox_id.clone(),
                    write_capability: capability.clone(),
                    delivery_id: row.delivery_id.clone(),
                    requested_expiry: requested_expiry(config),
                    hpke_enc: row.hpke_enc.clone(),
                    ciphertext: row.ciphertext.clone(),
                })
                .await;
            let error = match reply {
                Ok(Payload::EnvelopeAccepted { effective_expiry }) => {
                    s.delivery
                        .mark_accepted(row.id, Some(effective_expiry as i64))
                        .map_err(storage_error("outbox"))?;
                    let expires_at = effective_expiry;
                    record_delivery(row, DeliveryStatus::Accepted { expires_at });
                    self.accepted += 1;
                    return Ok(());
                }
                Ok(other) => {
                    return Err(CliError::Protocol(format!("unexpected reply: {other:?}")));
                }
                Err(error) => error,
            };
            match error.relay_code() {
                // Nothing more can be sent on this connection.
                None | Some(401) => return Err(error),
                Some(403) => {
                    refusal = Some(error.to_string());
                    self.rejected.insert(key, error.to_string());
                }
                // The same envelope would get the same answer.
                Some(409 | 410 | 413) => return undeliverable(s, row, error.to_string()).await,
                Some(_) => {
                    self.blocked.insert(row.mailbox_id.clone(), error);
                    return Ok(());
                }
            }
        }
        match refusal {
            // The mailbox of a revoked device takes none.
            Some(reason) => undeliverable(s, row, reason).await,
            None => {
                let why = CliError::Domain("no write capability for its mailbox".into());
                self.blocked.insert(row.mailbox_id.clone(), why);
                Ok(())
            }
        }
    }

    /// Say which mailboxes took nothing, and whose they are.
    fn report(&self, config: &ProfileConfig, s: &Session) -> Result<(), CliError> {
        if self.blocked.is_empty() {
            return Ok(());
        }
        let conversations = conversations_now(config, s)?;
        let pending = requests::pending(s)?;
        for (mailbox, why) in &self.blocked {
            let mut devices = Vec::new();
            for conversation in &conversations {
                // One that waits for an answer says whose it is only if no
                // other does.
                if !devices.is_empty() && pending.contains(&conversation.group_id) {
                    break;
                }
                for peer in &conversation.peers {
                    let own = peer.identity == s.identity_id;
                    if peer.mailbox.as_ref() == Some(mailbox)
                        && !peer.revoked
                        && (!own || is_own_device(s, peer)?)
                    {
                        devices.push(BlockedDevice {
                            group_id: conversation.group_id.clone(),
                            identity_id: peer.identity.clone(),
                            device_id: peer.device_id.clone(),
                            own,
                        });
                    }
                }
            }
            record_change(StateChange::MailboxBlocked {
                mailbox_id: mailbox.clone(),
                full: why.kind() == FailureKind::Quota,
                reason: why.to_string(),
                devices,
            });
        }
        Ok(())
    }
}

/// Every write capability that the conversations of this profile give for each
/// mailbox: none for one that only revoked devices have. Those of whoever is in
/// a conversation go first, then those of a conversation that waits for an
/// answer. Any other is used only if none of them works.
fn write_capabilities(
    config: &ProfileConfig,
    s: &Session,
) -> Result<HashMap<Vec<u8>, Vec<Vec<u8>>>, CliError> {
    let conversations = s.client.conversations();
    let conversations = conversations.map_err(storage_error("conversations"))?;
    let known = capabilities_in(&conversations);
    // Who is there now only matters if there is something to choose.
    if known.values().all(|capabilities| capabilities.len() < 2) {
        return Ok(known);
    }
    let mut present_first = conversations_now(config, s)?;
    present_first.extend(conversations);
    Ok(capabilities_in(&present_first))
}

fn capabilities_in(conversations: &[Conversation]) -> HashMap<Vec<u8>, Vec<Vec<u8>>> {
    let mut known: HashMap<_, Vec<_>> = HashMap::new();
    for peer in conversations.iter().flat_map(|c| &c.peers) {
        if let (Some(mailbox), Some(capability)) = (&peer.mailbox, &peer.write_cap) {
            let capabilities = known.entry(mailbox.clone()).or_default();
            if !peer.revoked && !capabilities.contains(capability) {
                capabilities.push(capability.clone());
            }
        }
    }
    known
}

/// Whether the list this identity signed has the device that a route gives as
/// one of its own. Only the device that holds the root knows each one by name.
fn is_own_device(s: &Session, peer: &Peer) -> Result<bool, CliError> {
    let list = s.client.latest_manifest_body();
    let list = list.map_err(storage_error("manifest"))?;
    let known = s.client.own_devices().map_err(storage_error("devices"))?;
    let mut known = known.iter();
    Ok(list.is_some_and(|list| {
        let mut active = list.active_credential_hashes.iter();
        active.any(|hash| **hash == peer.credential_hash)
    }) && known
        .find(|device| device.credential_hash == peer.credential_hash)
        .is_none_or(|device| device.device_id == peer.device_id))
}

fn record_delivery(row: &OutboxRow, state: DeliveryStatus) {
    record_change(StateChange::DeliveryChanged {
        event_id: row.event_id.clone(),
        mailbox_id: row.mailbox_id.clone(),
        delivery_id: row.delivery_id.clone(),
        state,
    });
}

/// The relay will never accept this envelope: say so once and stop retrying
/// it. The next ones for that mailbox go on.
async fn undeliverable(s: &Session, row: &OutboxRow, reason: String) -> Result<(), CliError> {
    s.delivery
        .mark_undeliverable(row.id)
        .map_err(storage_error("outbox"))?;
    record_delivery(row, DeliveryStatus::Undeliverable { reason });
    // Thousands may go this way without asking the relay, and what the screen
    // reads meanwhile takes turns with this.
    tokio::task::yield_now().await;
    Ok(())
}

/// Send what waits, and say how much went out and what did not.
async fn publish_pending(
    config: &ProfileConfig,
    s: &Session,
    conn: &mut Connection,
) -> Result<Outgoing, CliError> {
    let mut outgoing = Outgoing::default();
    outgoing.publish(config, s, conn).await?;
    record_change(StateChange::EnvelopesPublished {
        count: outgoing.accepted,
        pending: false,
    });
    outgoing.report(config, s)?;
    Ok(outgoing)
}

/// The members of a conversation whose routes this device has. The profile may
/// have others: it keeps those of who left, for what they wrote.
fn members_of(conversation: &Conversation, members: &[Vec<u8>]) -> Vec<Peer> {
    let peers = conversation.peers.iter();
    let peers = peers.filter(|peer| members.contains(&peer.device_id));
    peers.cloned().collect()
}

/// The conversations of this profile, each with only its members of now. One
/// that was declined, or that this device cannot use, is left with nobody.
/// Those that wait for an answer go last.
///
/// It reads their state through a connection of its own. One that finds a
/// damaged page reads nothing more, and the page may be of one conversation.
fn conversations_now(config: &ProfileConfig, s: &Session) -> Result<Vec<Conversation>, CliError> {
    let apart = || open_client(config).map(|client| client.mls_engine(s.device.mls_identity()));
    let mut engine = apart()?;
    let mut conversations = s
        .client
        .conversations()
        .map_err(storage_error("conversations"))?;
    for conversation in &mut conversations {
        let mut members = Vec::new();
        if !requests::declined(s, &conversation.group_id)? {
            match load_usable(&engine, &conversation.group_id) {
                Ok(group) => members = group.map_or(members, |group| roster_device_ids(&group)),
                Err(_) => engine = apart()?,
            }
        }
        conversation.peers = members_of(conversation, &members);
    }
    let pending = requests::pending(s)?;
    conversations.sort_by_key(|conversation| pending.contains(&conversation.group_id));
    Ok(conversations)
}

/// A conversation, if this device is in it and can use it.
fn load_usable<C: MlsConfig>(
    engine: &Engine<C>,
    group: &[u8],
) -> Result<Option<Group<C>>, CliError> {
    match engine.load_group(group) {
        Ok(group) => Ok(Some(group)),
        Err(error) if receive::is_local(&error) => Err(storage_error("mls load")(error)),
        Err(_) => Ok(None),
    }
}

/// Device ids currently holding a leaf in the group, from the MLS roster.
fn roster_device_ids<C: MlsConfig>(group: &Group<C>) -> Vec<Vec<u8>> {
    group
        .roster()
        .members()
        .into_iter()
        .filter_map(|m| {
            m.signing_identity
                .credential
                .as_basic()
                .map(|b| b.identifier.clone())
        })
        .collect()
}

/// The leaf this device holds, and whether it is the authorized committer:
/// the lowest leaf that is not known to be revoked (policy v2).
fn committer_leaf<C: MlsConfig>(s: &Session, group: &Group<C>) -> Option<u32> {
    let mut members: Vec<_> = group.roster().members();
    members.sort_by_key(|m| m.index);
    members
        .into_iter()
        .find(|m| {
            let device = m
                .signing_identity
                .credential
                .as_basic()
                .map(|c| c.identifier.clone())
                .unwrap_or_default();
            !s.client
                .leaf_revoked(group.group_id(), &device)
                .unwrap_or(false)
        })
        .map(|m| m.index)
}

fn i_am_committer<C: MlsConfig>(s: &Session, group: &Group<C>) -> bool {
    committer_leaf(s, group) == Some(group.current_member_index())
}

/// Revoked devices that still hold a leaf. While any exists, this device
/// refuses to send: the epoch still lets them read (PROTOCOL §8).
fn revoked_leaves<C: MlsConfig>(conv: &Conversation, group: &Group<C>) -> Vec<Vec<u8>> {
    let leaves = roster_device_ids(group);
    conv.peers
        .iter()
        .filter(|p| p.revoked && leaves.contains(&p.device_id))
        .map(|p| p.device_id.clone())
        .collect()
}

/// Refuse to send while a revoked device is still a member.
fn guard_revoked<C: MlsConfig>(conv: &Conversation, group: &Group<C>) -> Result<(), CliError> {
    let stuck = revoked_leaves(conv, group);
    if stuck.is_empty() {
        return Ok(());
    }
    Err(CliError::Domain(format!(
        "paused: {} revoked device(s) still in the group ({}); waiting for the committer to remove them",
        stuck.len(),
        stuck
            .iter()
            .map(|d| short_hex(d, 4))
            .collect::<Vec<_>>()
            .join(", ")
    )))
}

/// Encrypt a signed manifest as a `manifest` event for the group.
fn manifest_message<C: MlsConfig>(
    group: &mut Group<C>,
    manifest: &[u8],
) -> Result<Vec<u8>, CliError> {
    group
        .encrypt_application_message(&encode_event("manifest", manifest)?, Default::default())
        .map_err(protocol_error("mls encrypt"))?
        .to_bytes()
        .map_err(protocol_error("mls encode"))
}

/// Connect through the first endpoint that completes the handshake, in
/// priority order from the stored signed list, with the bootstrap URL as
/// the last resort. A dead or hostile endpoint costs one failed attempt.
/// After connecting, the list is refreshed; a lower sequence is refused.
async fn connect(
    config: &ProfileConfig,
    s: &Session,
    b: &Bootstrap,
) -> Result<Connection, CliError> {
    let candidates = endpoint_candidates(s, b);
    let mut last = CliError::Transport("no endpoints".into());
    for url in &candidates {
        match Connection::open(
            url,
            &b.realm_id,
            &s.realm.noise_public,
            &s.device.keys.transport_noise,
            config.tls_ca(),
        )
        .await
        {
            Ok(mut conn) => {
                if candidates.first() != Some(url) {
                    record_change(StateChange::EndpointFallback { url: url.clone() });
                }
                if let Ok(Payload::EndpointList { signed }) =
                    conn.request(Payload::EndpointListGet).await
                {
                    match s.client.realm_accept_endpoint_list(&b.realm_id, &signed) {
                        Ok(list) => {
                            if s.realm.endpoint_list.as_ref().map(|l| l.sequence)
                                != Some(list.sequence)
                            {
                                record_change(StateChange::EndpointListStored {
                                    sequence: list.sequence,
                                    endpoints: list.endpoints.len(),
                                });
                            }
                        }
                        Err(error) => record_change(StateChange::EndpointListRejected {
                            reason: error.to_string(),
                        }),
                    }
                }
                return Ok(conn);
            }
            Err(e) => {
                record_change(StateChange::EndpointFailed {
                    url: url.clone(),
                    reason: e.to_string(),
                });
                last = e;
            }
        }
    }
    Err(last)
}

/// Channel URLs to try, in priority order from the stored signed list, with
/// the bootstrap URL last. Administrative endpoints are never used.
fn endpoint_candidates(s: &Session, b: &Bootstrap) -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();
    if let Some(list) = &s.realm.endpoint_list {
        let mut eps = list.endpoints.clone();
        eps.sort_by_key(|e| e.priority);
        candidates.extend(eps.into_iter().filter(|e| e.kind != "admin").map(|e| e.url));
    }
    if !candidates.contains(&b.url) {
        candidates.push(b.url.clone());
    }
    candidates
}

/// Claim a KeyPackage for a route only after the route is bound to its
/// root (ADR-012 §4): the realm's copy of the device credential must be
/// signed by the route's root, name the route's device and envelope key,
/// hash to the route's credential hash and be active in the root's newest
/// manifest. The claimed KeyPackage must then be signed with the MLS key of
/// that same credential, under the route's device id.
async fn claim_key_package(conn: &mut Connection, r: &Route) -> Result<MlsMessage, CliError> {
    let credential = verified_route_credential(conn, r).await?;
    let key_package = match conn
        .request(Payload::KeyPackagesClaim {
            identity_id: r.identity_id.clone(),
            device_id: r.device_id.clone(),
        })
        .await?
    {
        Payload::KeyPackageClaimed { key_package } => {
            MlsMessage::from_bytes(&key_package).map_err(protocol_error("key package"))?
        }
        other => return Err(CliError::Protocol(format!("unexpected reply: {other:?}"))),
    };
    check_key_package_binding(&key_package, &credential)?;
    Ok(key_package)
}

async fn verified_route_credential(
    conn: &mut Connection,
    r: &Route,
) -> Result<arveil_core::identity::DeviceCredential, CliError> {
    let signed_credential = match conn
        .request(Payload::CredentialGet {
            identity_id: r.identity_id.clone(),
            credential_hash: r.credential_hash.clone(),
        })
        .await
    {
        Ok(Payload::CredentialFound { credential }) => credential,
        // A relay from before ADR-012 does not know the frame. The check is
        // not skipped for it: a relay that pretended not to know it would
        // otherwise switch the check off.
        Err(CliError::Relay { code: 400, message }) if message == "unsupported frame" => {
            return Err(CliError::Domain(
                "route: this server is too old to check routes; update the relay first".into(),
            ));
        }
        Ok(other) => return Err(CliError::Protocol(format!("unexpected reply: {other:?}"))),
        Err(e) => return Err(e),
    };
    if signed_credential.is_empty() {
        return Err(CliError::Domain(
            "route: the server holds no credential for this device; ask for a new route".into(),
        ));
    }
    let signed_manifest = match conn
        .request(Payload::ManifestGet {
            identity_id: r.identity_id.clone(),
        })
        .await?
    {
        Payload::ManifestLatest { manifest } => manifest,
        other => return Err(CliError::Protocol(format!("unexpected reply: {other:?}"))),
    };
    if signed_manifest.is_empty() {
        return Err(CliError::Domain(
            "route: the server holds no device list for this person".into(),
        ));
    }
    let root = route_root(r)?;
    let now = u64::try_from(unix_now()).unwrap_or(0);
    arveil_core::identity::verify_claimed_device(
        arveil_core::identity::ClaimedDevice {
            root: &root,
            device_id: &r.device_id,
            credential_hash: &r.credential_hash,
            envelope_hpke_public_key: &r.hpke_public,
        },
        &signed_credential,
        &signed_manifest,
        now,
    )
    .map_err(|e| CliError::Domain(format!("route: {e}; nothing was sent")))
}

fn route_root(r: &Route) -> Result<ed25519_dalek::VerifyingKey, CliError> {
    let public: [u8; 32] = r
        .root_public
        .as_slice()
        .try_into()
        .map_err(|_| CliError::Domain("route: root key length".into()))?;
    ed25519_dalek::VerifyingKey::from_bytes(&public).map_err(domain_error("route: root key"))
}

/// A KeyPackage belongs to a credential when its leaf carries that
/// credential's device id and is signed with its MLS key.
fn check_key_package_binding(
    key_package: &MlsMessage,
    credential: &arveil_core::identity::DeviceCredential,
) -> Result<(), CliError> {
    let identity = key_package
        .as_key_package()
        .ok_or_else(|| CliError::Protocol("the claimed object is not a key package".into()))?
        .signing_identity();
    if identity.signature_key.as_bytes() != credential.mls_signature_public_key.as_slice() {
        return Err(CliError::Domain(
            "route: the server handed out a key package this person's root did not sign; nothing was sent".into(),
        ));
    }
    if identity.credential.as_basic().map(|b| b.identifier())
        != Some(credential.device_id.as_slice())
    {
        return Err(CliError::Domain(
            "route: the key package names another device; nothing was sent".into(),
        ));
    }
    Ok(())
}

/// The roster event: every member's route, this device's first. One that this
/// device would refuse is left out: the others may have the right one.
fn roster_message<C: MlsConfig>(
    s: &Session,
    group: &mut Group<C>,
    peers: &[Peer],
) -> Result<Vec<u8>, CliError> {
    let mut routes = vec![own_route(s)?];
    let known = peers.iter().filter_map(route_of_peer);
    routes.extend(known.filter(|route| parse_route(route).is_ok()));
    #[cfg(feature = "tamper")]
    routes.extend(tamper::roster_line()?);
    group
        .encrypt_application_message(
            &encode_event("roster", routes.join("\n").as_bytes())?,
            Default::default(),
        )
        .map_err(protocol_error("mls encrypt"))?
        .to_bytes()
        .map_err(protocol_error("mls encode"))
}

/// Pick the conversation a command acts on (M4.7).
///
/// With one conversation nothing has to be said. With several, a complete
/// group id in hex or a prefix of it selects one. A complete id wins over a
/// longer one that starts the same, and anything ambiguous is refused with
/// the candidates rather than guessed.
fn select_conversation(s: &Session, prefix: Option<&str>) -> Result<Conversation, CliError> {
    let all = s
        .client
        .conversations()
        .map_err(storage_error("conversations"))?;
    if all.is_empty() {
        return Err(CliError::Domain(
            "no conversation; run `chat start` or `chat sync` first".into(),
        ));
    }
    let describe = |list: &[Conversation]| {
        list.iter()
            .map(|c| short_hex(&c.group_id, 6))
            .collect::<Vec<_>>()
            .join(", ")
    };
    match prefix {
        None if all.len() == 1 => Ok(all.into_iter().next().expect("one conversation")),
        None => Err(CliError::Domain(format!(
            "{} conversations here; choose one with --group <prefix>: {}",
            all.len(),
            describe(&all)
        ))),
        Some(p) => {
            let p = p.trim().to_ascii_lowercase();
            if let Some(exact) = all.iter().find(|c| hex::encode(&c.group_id) == p) {
                return Ok(exact.clone());
            }
            let matches: Vec<Conversation> = all
                .into_iter()
                .filter(|c| hex::encode(&c.group_id).starts_with(&p))
                .collect();
            match matches.len() {
                1 => Ok(matches.into_iter().next().expect("one match")),
                0 => Err(CliError::Domain(format!("no conversation starts with {p}"))),
                _ => Err(CliError::Domain(format!(
                    "{p} matches {} conversations: {}",
                    matches.len(),
                    describe(&matches)
                ))),
            }
        }
    }
}

async fn start(
    config: &ProfileConfig,
    bootstrap: &str,
    peer_routes: &[&str],
) -> Result<(), CliError> {
    let hello = requests::plain_hello(&open_client(config)?)?;
    Box::pin(start_with(config, bootstrap, peer_routes, hello)).await
}

/// Create a conversation. Its first event after the roster is `hello`
/// (ADR-012 §4) when there is something to say: the secret of the card it
/// came from, and the name this device puts on its cards.
async fn start_with(
    config: &ProfileConfig,
    bootstrap: &str,
    peer_routes: &[&str],
    hello: Option<requests::Hello>,
) -> Result<(), CliError> {
    Box::pin(start_with_operation(
        config,
        bootstrap,
        peer_routes,
        hello,
        None,
    ))
    .await?;
    Ok(())
}

async fn start_with_operation(
    config: &ProfileConfig,
    bootstrap: &str,
    peer_routes: &[&str],
    hello: Option<requests::Hello>,
    mut invitation: Option<arveil_core::client::InvitationOperation>,
) -> Result<Outgoing, CliError> {
    let b = Bootstrap::parse(bootstrap)?;
    let peers: Vec<Route> = peer_routes
        .iter()
        .map(|r| parse_route(r))
        .collect::<Result<_, _>>()?;
    if peers.is_empty() {
        return Err(CliError::Domain(
            "chat start needs at least one peer route".into(),
        ));
    }
    let (s, engine) = session(config)?;

    let mut conn = connect(config, &s, &b).await?;
    if invitation
        .as_ref()
        .is_some_and(|op| !op.group_id.is_empty())
    {
        let outgoing = publish_pending(config, &s, &mut conn).await?;
        conn.close().await;
        return Ok(outgoing);
    }
    let mut kps = Vec::new();
    for p in &peers {
        let kp = if let Some(op) = &mut invitation {
            let credential = verified_route_credential(&mut conn, p).await?;
            if op.key_package.is_empty() {
                let reply = conn
                    .request(Payload::KeyPackagesClaimOnce {
                        request_key: op.claim_key.clone(),
                        identity_id: p.identity_id.clone(),
                        device_id: p.device_id.clone(),
                    })
                    .await?;
                let Payload::KeyPackageClaimed { key_package } = reply else {
                    return Err(CliError::Protocol("invalid key package reply".into()));
                };
                let kp =
                    MlsMessage::from_bytes(&key_package).map_err(protocol_error("key package"))?;
                check_key_package_binding(&kp, &credential)?;
                op.key_package = key_package;
                s.client
                    .invitation_operation_save(op)
                    .map_err(storage_error("invitation"))?;
            }
            let kp =
                MlsMessage::from_bytes(&op.key_package).map_err(protocol_error("key package"))?;
            check_key_package_binding(&kp, &credential)?;
            kp
        } else {
            claim_key_package(&mut conn, p).await?
        };
        kps.push(kp);
    }

    #[cfg(not(feature = "tamper"))]
    let created = engine.create_group();
    #[cfg(feature = "tamper")]
    let created = tamper::create_group(&engine)?;
    let mut group = created.map_err(protocol_error("mls"))?;
    let mut cb = group.commit_builder();
    for kp in kps {
        cb = cb.add_member(kp).map_err(domain_error("mls add"))?;
    }
    let commit = cb.build().map_err(domain_error("mls commit"))?;
    group
        .apply_pending_commit()
        .map_err(protocol_error("mls apply"))?;
    let conv = Conversation {
        group_id: group.group_id().to_vec(),
        creator: true,
        peers: peers.iter().map(peer_from_route).collect(),
    };
    let welcome = commit
        .welcome_messages
        .first()
        .ok_or_else(|| CliError::Protocol("no welcome produced".into()))?
        .to_bytes()
        .map_err(protocol_error("welcome"))?;
    let roster = roster_message(&s, &mut group, &conv.peers)?;
    let hello = hello
        .map(|hello| {
            group
                .encrypt_application_message(&requests::encode_hello(&hello)?, Default::default())
                .map_err(protocol_error("mls encrypt"))?
                .to_bytes()
                .map_err(protocol_error("mls encode"))
        })
        .transpose()?;

    s.client.unit_of_work(|| {
        group
            .write_to_storage()
            .map_err(storage_error("mls persist"))?;
        s.client
            .conversation_save(&conv)
            .map_err(storage_error("conversation"))?;
        let invitation_event = invitation.as_ref().map(|o| o.id.as_slice());
        enqueue_for_all(&s, &conv.peers, invitation_event, &welcome)?;
        enqueue_for_all(&s, &conv.peers, invitation_event, &roster)?;
        if let Some(hello) = &hello {
            enqueue_for_all(&s, &conv.peers, invitation_event, hello)?;
        }
        if let Some(op) = &mut invitation {
            op.group_id = conv.group_id.clone();
            op.state = "prepared".into();
            // The mapping, MLS state, and immutable encrypted outbox are a
            // single commit. A retry can only publish these same bytes.
            s.client
                .invitation_operation_save(op)
                .map_err(storage_error("invitation"))?;
        }
        Ok::<_, CliError>(())
    })?;
    record_change(StateChange::ConversationCreated {
        group_id: conv.group_id.clone(),
        peers: conv.peers.len(),
        epoch: group.current_epoch(),
    });
    let outgoing = publish_pending(config, &s, &mut conn).await?;
    conn.close().await;
    Ok(outgoing)
}

/// `arveil chat add --data-dir D <bootstrap> <peer-route>` (creator only)
async fn add(
    config: &ProfileConfig,
    bootstrap: &str,
    peer_route: &str,
    group: Option<&str>,
) -> Result<(), CliError> {
    let b = Bootstrap::parse(bootstrap)?;
    let newcomer = parse_route(peer_route)?;
    let (s, engine) = session(config)?;
    let mut conn = connect(config, &s, &b).await?;
    let kp = claim_key_package(&mut conn, &newcomer).await?;
    let conv = select_conversation(&s, group)?;
    let mut group = engine
        .load_group(&conv.group_id)
        .map_err(storage_error("mls load"))?;
    // On a device that is not the lowest active leaf, the policy
    // refuses this before anything is produced.
    let members = roster_device_ids(&group);
    let present = members_of(&conv, &members);
    // Whoever does not get this change could read nothing that comes later, and
    // the newcomer has to know whose every device is, to know who is revoked.
    let routes = present.iter().filter_map(route_of_peer);
    let routes: Vec<_> = routes
        .filter_map(|route| parse_route(&route).ok())
        .collect();
    let without_route = members.iter().find(|device| {
        **device != s.device.keys.device_id && routes.iter().all(|r| r.device_id != **device)
    });
    if let Some(device) = without_route {
        let revoked = s.client.leaf_revoked(&conv.group_id, device);
        let what = match revoked.map_err(storage_error("revocations"))? {
            true => "is revoked and has to be taken out first",
            false => "cannot be told of the change",
        };
        return Err(CliError::Domain(format!(
            "nobody was added: there is no route of use for device {}, which {what}",
            short_hex(device, 4)
        )));
    }
    let commit = group
        .commit_builder()
        .add_member(kp)
        .map_err(domain_error("mls add"))?
        .build()
        .map_err(domain_error("mls commit"))?;
    group
        .apply_pending_commit()
        .map_err(protocol_error("mls apply"))?;
    let new_peer = peer_from_route(&newcomer);
    let mut all = conv;
    all.peers = [&*present, std::slice::from_ref(&new_peer)].concat();
    let welcome = commit
        .welcome_messages
        .first()
        .ok_or_else(|| CliError::Protocol("no welcome produced".into()))?
        .to_bytes()
        .map_err(protocol_error("welcome"))?;
    let commit_bytes = commit
        .commit_message
        .to_bytes()
        .map_err(protocol_error("commit"))?;
    let roster = roster_message(&s, &mut group, &all.peers)?;

    s.client.unit_of_work(|| {
        group
            .write_to_storage()
            .map_err(storage_error("mls persist"))?;
        s.client
            .conversation_save(&all)
            .map_err(storage_error("conversation"))?;
        enqueue_for_all(&s, &present, None, &commit_bytes)?;
        enqueue_for(&s, &new_peer, None, &welcome)?;
        enqueue_for_all(&s, &all.peers, None, &roster)?;
        Ok::<_, CliError>(())
    })?;
    record_change(StateChange::DeviceAdded {
        identity_id: newcomer.identity_id.clone(),
        device_id: newcomer.device_id.clone(),
        epoch: group.current_epoch(),
    });
    publish_pending(config, &s, &mut conn).await?;
    conn.close().await;
    Ok(())
}

/// `arveil chat remove --data-dir D <bootstrap> <device-id>` (committer only)
///
/// Removes a leaf whose credential this device knows to be revoked, from a
/// manifest it verified under that identity's root, and any other such leaf
/// with it. A device that is not revoked is never removed this way: revocation
/// is the authority, the commit only enacts it.
///
/// It reads the mailbox first, like any other removal, but does not wait for
/// whoever revoked the device to say if what it changed before counts.
async fn remove(
    config: &ProfileConfig,
    bootstrap: &str,
    device_hex: &str,
    group: Option<&str>,
) -> Result<(), CliError> {
    let b = Bootstrap::parse(bootstrap)?;
    let device_id = hex::decode(device_hex).map_err(domain_error("device id"))?;
    let (s, engine) = session(config)?;
    let group_id = select_conversation(&s, group)?.group_id;
    let load = || {
        let group = engine.load_group(&group_id);
        group.map_err(storage_error("mls load"))
    };
    let was_there = roster_device_ids(&load()?).contains(&device_id);
    // It also sends what an earlier attempt could not.
    let reading = config.clone().with_manual_attachments();
    let left = loop {
        let left = Box::pin(sync(&reading, bootstrap)).await?;
        if !left.more {
            break left;
        }
    };
    let mut group = load()?;
    let members = roster_device_ids(&group);
    if !members.contains(&device_id) {
        return if was_there {
            Ok(())
        } else {
            Err(CliError::Domain(
                "that device holds no leaf in this conversation".into(),
            ))
        };
    }
    if left.unjudged.contains(&group_id) {
        let reason = unjudged();
        return Err(CliError::Domain(format!(
            "nothing was removed: {reason}; try again"
        )));
    }
    let conv = select_conversation(&s, Some(&hex::encode(&group_id)))?;
    let known_revoked = |peer: &&Peer| peer.device_id == device_id && peer.revoked;
    let Some(target) = conv.peers.iter().find(known_revoked) else {
        return Err(CliError::Domain(
            "that device is not known to be revoked here; a verified manifest must say so first"
                .into(),
        ));
    };
    // The others go with it only if the sync checked their lists. Newer ones
    // could revoke somebody whose last changes it did not read.
    let mut sure = left.sure;
    let mut conn = connect(config, &s, &b).await?;
    if requests::declined(&s, &group_id)? {
        // It asks for none about this one, and drops what arrives for it.
        let mut others = conv.clone();
        others
            .peers
            .retain(|peer| peer.revoked && members.contains(&peer.device_id));
        let others: Vec<_> = devices_of([others]).collect();
        match refresh_manifests(&s, &mut conn, &others, &mut sure).await {
            Err(error) if !sync_goes_on(&error) => return Err(error),
            _ => (),
        }
    }
    sure.insert(target.identity.clone());
    devices::take_out_revoked(&s, &mut group, &conv, &sure, true)?;
    publish_pending(config, &s, &mut conn).await?;
    conn.close().await;
    Ok(())
}

/// Persist text, MLS state and outgoing envelopes in one local transaction.
fn queue_text(config: &ProfileConfig, text: &str, group: Option<&str>) -> Result<(), CliError> {
    let (s, engine) = session(config)?;
    let conv = select_conversation(&s, group)?;
    let mut group = engine
        .load_group(&conv.group_id)
        .map_err(storage_error("mls load"))?;
    guard_revoked(&conv, &group)?;
    let event_id = random_delivery_id()?;

    // Send unit: nothing leaves the device before this commits.
    let fan = s.client.unit_of_work(|| {
        let msg = group
            .encrypt_application_message(
                &encode_event("text", text.as_bytes())?,
                Default::default(),
            )
            .map_err(protocol_error("mls encrypt"))?;
        #[cfg(feature = "tamper")]
        let msg = tamper::proposal(&mut group)?.unwrap_or(msg);
        group
            .write_to_storage()
            .map_err(storage_error("mls persist"))?;
        s.delivery.record_event_by(
            &conv.group_id,
            &event_id,
            "sent",
            text.as_bytes(),
            Some(&own_sender(&s)),
        )?;
        let bytes = msg.to_bytes().map_err(protocol_error("mls encode"))?;
        let peers = members_of(&conv, &roster_device_ids(&group));
        enqueue_for_all(&s, &peers, Some(&event_id), &bytes)
    })?;
    record_message(
        MessageReceipt {
            group_id: conv.group_id.clone(),
            event_id: event_id.clone(),
            kind: MessageKind::Text,
            local_acceptance: fan.local_acceptance(),
        },
        group.current_epoch(),
    );
    fan.record_queued_deliveries(&event_id);

    Ok(())
}

async fn send(
    config: &ProfileConfig,
    bootstrap: &str,
    text: &str,
    group: Option<&str>,
) -> Result<(), CliError> {
    let b = Bootstrap::parse(bootstrap)?;
    queue_text(config, text, group)?;
    let (s, _) = session(config)?;

    if std::env::var_os("ARVEIL_CRASH_AFTER_COMMIT").is_some() {
        return Err(CliError::Interrupted {
            exit_code: 3,
            message: "simulated crash after commit, before publishing".into(),
        });
    }

    // Publishing is best effort: the message is already durable. A relay
    // that cannot be reached leaves it queued for the next send or sync.
    let outcome: Result<(), CliError> = async {
        let mut conn = connect(config, &s, &b).await?;
        publish_pending(config, &s, &mut conn).await?;
        conn.close().await;
        Ok(())
    }
    .await;
    match outcome {
        Ok(()) => {}
        Err(e) if e.kind() == FailureKind::Transport => {
            let pending = s.delivery.pending_ids().map_err(storage_error("outbox"))?;
            let pending = pending.len();
            record_change(StateChange::RelayUnavailable {
                pending,
                reason: e.to_string(),
            });
        }
        Err(e) => return Err(e),
    }
    Ok(())
}

/// Who wrote an application message: the device behind the MLS leaf that
/// sent it, which MLS has just authenticated, and the identity this profile
/// knows for that device. `None` only if the leaf has no basic credential,
/// which no Arveil device produces; the event is still recorded.
fn event_sender<C: MlsConfig>(
    s: &Session,
    group: &Group<C>,
    gid: &[u8],
    leaf: u32,
) -> Result<Option<EventSender>, CliError> {
    let Some(device_id) = group.member_at_index(leaf).and_then(|m| {
        m.signing_identity
            .credential
            .as_basic()
            .map(|b| b.identifier.clone())
    }) else {
        return Ok(None);
    };
    let identity_id = s
        .client
        .device_identity(gid, &device_id)
        .map_err(storage_error("sender"))?;
    Ok(Some(EventSender {
        device_id: Some(device_id),
        identity_id,
    }))
}

/// A contact's accepted manifest changed its devices: say so in every
/// conversation shared with that identity, not only the one that carried
/// it, as a local notice that counts devices and names none of them.
fn record_device_notices(
    s: &Session,
    identity: &[u8],
    change: arveil_core::client::DeviceChange,
    carrier: Option<Vec<u8>>,
) -> Result<(), arveil_core::client::ClientError> {
    if change.is_empty() {
        return Ok(());
    }
    let sender = EventSender {
        device_id: carrier,
        identity_id: Some(identity.to_vec()),
    };
    for group in s.client.groups_with_identity(identity)? {
        let mut event_id = [0_u8; 16];
        getrandom::fill(&mut event_id).map_err(|_| IdentityError::Random)?;
        s.delivery.record_event_by(
            &group,
            &event_id,
            arveil_core::delivery::DEVICES_CHANGED,
            &change.encode(),
            Some(&sender),
        )?;
    }
    Ok(())
}

/// What this device writes is its own, from its own identity.
fn own_sender(s: &Session) -> EventSender {
    EventSender {
        device_id: Some(s.device.keys.device_id.to_vec()),
        identity_id: Some(s.identity_id.clone()),
    }
}

/// Process one decrypted MLS message inside the receive unit. `event_id` is
/// the one of the event it may leave in the history. `checked` has whose
/// newest device lists this device has. `followed` says that, if it is a change
/// by a revoked device, it still counts.
fn handle_mls<C: MlsConfig>(
    s: &Session,
    engine: &Engine<C>,
    msg: MlsMessage,
    event_id: &[u8],
    checked: &HashSet<Vec<u8>>,
    followed: bool,
) -> Result<StateChange, Failure> {
    match msg.wire_format() {
        WireFormat::Welcome => {
            let joined = guarded(|| {
                #[cfg(test)]
                receive::tests::give_up_on(event_id);
                engine.join(&msg)
            })?;
            let mut group = joined.map_err(classify_join)?;
            if s.client
                .conversation(group.group_id())
                .map_err(storage_error("conversation"))?
                .is_some()
            {
                return Err(classify_join(JoinError::KnownGroup));
            }
            group
                .write_to_storage()
                .map_err(storage_error("mls persist"))?;
            s.client
                .conversation_save(&Conversation {
                    group_id: group.group_id().to_vec(),
                    creator: false,
                    peers: Vec::new(),
                })
                .map_err(storage_error("conversation"))?;
            // Until the roster of whoever started it arrives (ADR-012 §4).
            s.client
                .request_open(group.group_id())
                .map_err(storage_error("request"))?;
            Ok(StateChange::ConversationJoined {
                group_id: group.group_id().to_vec(),
                epoch: group.current_epoch(),
            })
        }
        // Commits travel as PublicMessage; the HPKE envelope already hides
        // them from the relay, so both wire formats are handled alike.
        WireFormat::PrivateMessage | WireFormat::PublicMessage => {
            let gid = msg
                .group_id()
                .ok_or_else(|| CliError::Protocol("message without group id".into()))?
                .to_vec();
            if requests::declined(s, &gid)? {
                return Ok(StateChange::MlsMessageProcessed {
                    group_id: gid,
                    description: "declined conversation: dropped".into(),
                });
            }
            let loaded = if followed {
                engine.load_group_before_revocations(&gid)
            } else {
                engine.load_group(&gid)
            };
            let mut group = loaded.map_err(|error| match error {
                // No invitation to it can be accepted.
                MlsError::GroupNotFound if gid.len() != GROUP_ID_LEN => {
                    classify_join(JoinError::GroupIdLength(gid.len()))
                }
                MlsError::GroupNotFound => Failure::Wait(WaitReason::UnknownGroup),
                error if receive::is_local(&error) => {
                    Failure::Local(storage_error("mls load")(error))
                }
                // It concerns no other conversation.
                _ => Failure::Wait(WaitReason::Unusable),
            })?;
            let message_epoch = msg.epoch();
            let made_by = claimed_committer(&msg);
            let processed = guarded(|| {
                #[cfg(test)]
                receive::tests::give_up_on(event_id);
                group.process_incoming_message(msg)
            })?;
            let received = match processed {
                Ok(received) => received,
                Err(error) => {
                    let context = MlsContext {
                        message_epoch,
                        group_epoch: group.current_epoch(),
                        own_leaf: group.current_member_index(),
                        manifests_fresh: lists_checked(s, &group, checked)?,
                        divided: match made_by {
                            Some(leaf) => branch::was_left(s, &group, leaf)?,
                            None => false,
                        },
                    };
                    return Err(classify_mls(error, &context));
                }
            };
            group
                .write_to_storage()
                .map_err(storage_error("mls persist"))?;
            match received {
                ReceivedMessage::ApplicationMessage(app) => {
                    let ev = decode_event(app.data())?;
                    match ev.kind.as_str() {
                        "roster" => {
                            let text = String::from_utf8_lossy(&ev.body);
                            let members = roster_device_ids(&group);
                            // One route for each member. Own other devices are
                            // peers; only this device itself is left out.
                            // Nobody can say whose a device is before it is a
                            // member, so the rest of its line is not read.
                            let mut routes = BTreeMap::new();
                            for line in text.lines() {
                                let device = line.split(':').nth(3);
                                let device = device.and_then(|id| hex::decode(id).ok());
                                if let Some(id) = device
                                    && id != s.device.keys.device_id
                                    && members.contains(&id)
                                {
                                    routes.insert(id, line);
                                }
                            }
                            // One route this device cannot use does not hide
                            // the others, or what comes after them.
                            let routes = routes.into_values();
                            let routes = routes.filter_map(|line| parse_route(line).ok());
                            let peers: Vec<_> = routes.map(|r| peer_from_route(&r)).collect();
                            let n = peers.len();
                            s.client
                                .conversation_save(&Conversation {
                                    group_id: gid.clone(),
                                    creator: false,
                                    peers: peers.clone(),
                                })
                                .map_err(classify_client("roster", RejectReason::Content))?;
                            // Whoever invited this device comes first there,
                            // but for the devices that it added at once, all of
                            // one person. The routes also come from others, and
                            // another device of the same person is as good.
                            let whose = |leaf| {
                                let device = event_sender(s, &group, &gid, leaf);
                                device.map(|device| device.and_then(|d| d.identity_id))
                            };
                            let sender = whose(app.sender_index)?;
                            let mut invited = true;
                            for member in group.roster().members_iter() {
                                if member.index < app.sender_index {
                                    let first = whose(member.index)?;
                                    invited &=
                                        first.as_ref() == Some(&s.identity_id) || first == sender;
                                }
                            }
                            if invited {
                                requests::classify(s, &gid, sender.as_deref(), &peers)?;
                            }
                            Ok(StateChange::RosterUpdated {
                                group_id: gid,
                                peers: n,
                            })
                        }
                        "manifest" => {
                            // A manifest is accepted only under the root
                            // this device already stored for that identity,
                            // and only if it advances the known sequence.
                            let claimed =
                                arveil_core::identity::manifest_identity_unverified(&ev.body);
                            let accepted = match &claimed {
                                Some(id) if *id != s.identity_id => {
                                    s.client.peer_manifest_accept(id, &ev.body)
                                }
                                _ => s
                                    .client
                                    .manifest_accept_own(&ev.body)
                                    .map(|(body, new)| (body, new, DeviceChange::default())),
                            };
                            let (body, new, change) = match accepted {
                                // The right root signed it, and this device
                                // already knows a newer one, from the relay or
                                // from another conversation. It is read and
                                // changes nothing.
                                Err(ClientError::Identity(IdentityError::ManifestRollback {
                                    got,
                                    ..
                                })) => {
                                    hear(s, &group, app.sender_index, &ev.body)?;
                                    return Ok(StateChange::MlsMessageProcessed {
                                        group_id: gid,
                                        description: format!("manifest {got} already superseded"),
                                    });
                                }
                                accepted => accepted
                                    .map_err(classify_client("manifest", RejectReason::Manifest))?,
                            };
                            hear(s, &group, app.sender_index, &ev.body)?;
                            if !change.is_empty() {
                                // Inside the receive unit: the notices commit
                                // with the manifest.
                                let carrier = event_sender(s, &group, &gid, app.sender_index)?
                                    .and_then(|sender| sender.device_id);
                                record_device_notices(s, &body.identity_id, change, carrier)
                                    .map_err(storage_error("notice"))?;
                            }
                            Ok(StateChange::ManifestUpdated {
                                identity_id: body.identity_id,
                                sequence: body.manifest_sequence,
                                active_devices: body.active_credential_hashes.len(),
                                revoked_devices: body.revoked_credential_hashes.len(),
                                source: ManifestSource::Group,
                                already_known: !new,
                            })
                        }
                        "text" => {
                            let sender = event_sender(s, &group, &gid, app.sender_index)?;
                            s.delivery
                                .record_event_by(
                                    &gid,
                                    event_id,
                                    "received",
                                    &ev.body,
                                    sender.as_ref(),
                                )
                                .map_err(storage_error("event"))?;
                            Ok(StateChange::MessageReceived {
                                group_id: gid,
                                event_id: event_id.to_vec(),
                                body: ev.body,
                            })
                        }
                        "file" => {
                            let d =
                                FileDescriptor::decode(&ev.body).map_err(protocol_error("file"))?;
                            let sender = event_sender(s, &group, &gid, app.sender_index)?;
                            s.delivery
                                .record_event_by(
                                    &gid,
                                    event_id,
                                    "file-pending",
                                    &ev.body,
                                    sender.as_ref(),
                                )
                                .map_err(storage_error("event"))?;
                            Ok(StateChange::FileAnnounced {
                                group_id: gid,
                                event_id: event_id.to_vec(),
                                name: d.safe_name(),
                                size: d.size,
                            })
                        }
                        "hello" => {
                            let sender = event_sender(s, &group, &gid, app.sender_index)?
                                .and_then(|sender| sender.identity_id);
                            Ok(requests::receive_hello(
                                s,
                                &gid,
                                sender.as_deref(),
                                &ev.body,
                            )?)
                        }
                        other => Ok(StateChange::MlsMessageProcessed {
                            group_id: gid,
                            description: format!("event of kind {other} ignored"),
                        }),
                    }
                }
                ReceivedMessage::Commit(c) => {
                    // What this device said of whoever it revoked was before
                    // this change, as if it did not count.
                    for member in roster_device_ids(&group).iter().filter(|_| followed) {
                        let forgotten = s.client.revocation_group_forget(member, &gid);
                        forgotten.map_err(storage_error("revocation journal"))?;
                    }
                    Ok(StateChange::CommitApplied {
                        group_id: gid,
                        committer: c.committer,
                        epoch: group.current_epoch(),
                    })
                }
                // Undone with the rest: nothing else changes a conversation.
                _ => Err(Failure::Reject(RejectReason::Policy(
                    "neither a message nor a change".into(),
                ))),
            }
        }
        other => Err(Failure::Reject(RejectReason::Envelope(format!(
            "unexpected MLS wire format {other:?}"
        )))),
    }
}

/// Keep which devices a list, already verified, says in a conversation that are
/// revoked, if whoever sent it is another device of the same person and is not
/// revoked. Anybody else can repeat a list.
///
/// Also those that are not members: the change that adds one may be waiting,
/// and the list is read only once.
fn hear<C: MlsConfig>(
    s: &Session,
    group: &Group<C>,
    sender: u32,
    list: &[u8],
) -> Result<(), CliError> {
    let gid = group.group_id();
    let Some(list) = arveil_core::identity::manifest_unverified(list) else {
        return Ok(());
    };
    let sender = event_sender(s, group, gid, sender)?;
    let sender = sender.filter(|sender| sender.identity_id.as_ref() == Some(&list.identity_id));
    let Some(device) = sender.and_then(|sender| sender.device_id) else {
        return Ok(());
    };
    let revoked = s.client.leaf_revoked(gid, &device);
    if revoked.map_err(storage_error("revocations"))? {
        return Ok(());
    }
    for hash in &list.revoked_credential_hashes {
        let kept = s.delivery.record_told(gid, &list.identity_id, hash);
        kept.map_err(storage_error("revocations"))?;
    }
    Ok(())
}

/// Whether this device has the newest device lists of everybody in a
/// conversation, as far as the relay said in this sync. Those of whoever is no
/// longer there do not matter.
fn lists_checked<C: MlsConfig>(
    s: &Session,
    group: &Group<C>,
    checked: &HashSet<Vec<u8>>,
) -> Result<bool, CliError> {
    let conversation = s
        .client
        .conversation(group.group_id())
        .map_err(storage_error("conversation"))?;
    let members = roster_device_ids(group);
    let done = |p: &Peer| checked.contains(&p.identity) || !members.contains(&p.device_id);
    Ok(checked.contains(&s.identity_id)
        && conversation.is_some_and(|c| !c.peers.is_empty() && c.peers.iter().all(done)))
}

/// Envelopes asked for at once.
const PAGE: u16 = 50;
/// As many of the largest envelopes as always fit in one frame.
const SMALL_PAGE: u16 = 3;
/// Envelopes named in one acknowledgement.
const MAX_ACK: usize = 100;
/// One sync stops when it is done with this many envelopes, so that whatever
/// waits for it, such as revoking a device or closing the profile, does not
/// wait for a mailbox of thousands.
const MAX_SYNC_ENVELOPES: usize = 500;
/// And when it has read the mailbox again this many times because of what it
/// learned at its end.
const MAX_AGAIN: usize = 16;

/// What a sync read from the mailbox.
#[derive(Default)]
struct Mail {
    fetched: usize,
    new: usize,
    acked: usize,
    /// It stopped at its limit: more may wait, for another sync to read.
    more: bool,
}

/// Read the mailbox until a page comes empty. A short page does not mean the
/// end, since the relay also limits them by size. Each page is acknowledged
/// before the next is asked for, so the last read finds whatever arrived
/// meanwhile, and what was read stays read if the connection is lost.
///
/// Then it asks for the lists of whoever has the devices that it met. If it did,
/// then or before, it tries again what waits and reads until another page comes
/// empty: whoever those lists revoke may have written until the relay had them,
/// and nobody goes out of a conversation before all of it is read and judged.
///
/// It always starts at the beginning: what is there is what this device did
/// not acknowledge, because it still waits for something or because the relay
/// went back to an earlier copy.
async fn read_mailbox<C: MlsConfig>(
    config: &ProfileConfig,
    s: &Session,
    b: &Bootstrap,
    conn: &mut Connection,
    receiver: &mut MailReceiver<'_, C>,
    outgoing: &mut Outgoing,
) -> Result<Mail, CliError> {
    let m = receiver.mailbox;
    // What earlier syncs kept and could not acknowledge.
    let unacked = s
        .delivery
        .unacked(&m.mailbox_id)
        .map_err(storage_error("inbox"))?;
    acknowledge(s, conn, m, &unacked).await?;
    let mut mail = Mail {
        acked: unacked.len(),
        ..Mail::default()
    };
    let mut held = Held::default();
    let mut asked = receiver.asked.len();
    let mut again = 0;
    let mut cursor = 0;
    let mut small_until = 0;
    // What waits does not count: it is read again in every sync.
    while mail.fetched < held.len() + MAX_SYNC_ENVELOPES && again <= MAX_AGAIN {
        let page = if mail.fetched < small_until {
            SMALL_PAGE
        } else {
            PAGE
        };
        let reply = conn
            .request(Payload::EnvelopeFetch {
                mailbox_id: m.mailbox_id.clone(),
                read_capability: m.read_capability.clone(),
                cursor,
                limit: page,
            })
            .await;
        let items = match reply {
            Ok(Payload::Envelopes { items, .. }) => items,
            Ok(other) => return Err(CliError::Protocol(format!("unexpected reply: {other:?}"))),
            // Earlier relays do not limit a page by size, and close the
            // connection when it does not fit in a frame: read as many as
            // this page had in small ones.
            Err(e) if e.kind() == FailureKind::Transport && page == PAGE => {
                *conn = connect(config, s, b).await?;
                small_until = mail.fetched + usize::from(PAGE);
                continue;
            }
            Err(e) => return Err(e),
        };
        mail.fetched += items.len();
        let last = items.iter().map(|item| item.seq).max().unwrap_or(0);

        let mut outcome = PageOutcome::default();
        let processed = read_page(conn, items, &mut held, receiver, &mut outcome).await;
        mail.new += outcome.applied;
        outcome.changes.into_iter().for_each(record_change);
        processed?;
        acknowledge(s, conn, m, &outcome.ack).await?;
        mail.acked += outcome.ack.len();
        // Only a page that goes further can lead to another one, or something
        // that what waits was not tried with.
        if last <= cursor {
            receiver.ask_about_the_rest(conn).await?;
            let new_lists = receiver.asked.len() > asked;
            if held.try_again(new_lists) || new_lists {
                asked = receiver.asked.len();
                again += 1;
                continue;
            }
            for (delivery_id, waiting) in held.waiting() {
                record_change(StateChange::DeliveryDeferred {
                    delivery_id: delivery_id.to_vec(),
                    group_id: waiting.known.then(|| waiting.group.clone()),
                    reason: waiting.reason.to_string(),
                });
            }
            return Ok(mail);
        }
        cursor = last;
        // What was written meanwhile does not wait for the whole mailbox. A
        // failure is told when the sync publishes at its end.
        let _ = outgoing.publish(config, s, conn).await;
    }
    mail.more = true;
    Ok(mail)
}

/// Process a page. If it makes devices known, it asks for the lists of whoever
/// has them before the next change of their conversation.
async fn read_page<C: MlsConfig>(
    conn: &mut Connection,
    items: Vec<EnvelopeItem>,
    held: &mut Held,
    receiver: &mut MailReceiver<'_, C>,
    outcome: &mut PageOutcome,
) -> Result<(), CliError> {
    let mut page = VecDeque::from(items);
    loop {
        // Another operation may have changed a conversation meanwhile.
        receiver.epochs.clear();
        match process_page(&mut page, held, receiver, outcome) {
            Ok(()) => return Ok(()),
            Err(Stop::Failed(error)) => return Err(error),
            Err(Stop::NewDevices) => {}
        }
        outcome.changes.drain(..).for_each(record_change);
        let devices = receiver.new_devices(held)?;
        receiver.ask_about(conn, devices).await?;
    }
}

/// Puts what arrives in the profile.
struct MailReceiver<'a, C: MlsConfig> {
    s: &'a Session,
    engine: &'a Engine<C>,
    mailbox: &'a OwnMailbox,
    /// Whose newest device lists this device has, as far as the relay said in
    /// this sync.
    checked: HashSet<Vec<u8>>,
    /// Those, and the ones whose newest list it had before it asked again without
    /// an answer: whoever that list revoked still is.
    sure: HashSet<Vec<u8>>,
    /// The devices that this one knew of when it asked for the lists of whoever
    /// has them, with or without an answer. A list says nothing of a device
    /// that is learned of later.
    asked: HashSet<Device>,
    /// The conversations of which something was applied.
    read: HashSet<Vec<u8>>,
    /// The changes by revoked devices that count, and those that come between
    /// them, by delivery id.
    followed: HashSet<Vec<u8>>,
    /// The revoked devices whose changes may count yet, by conversation.
    undecided: HashMap<Vec<u8>, Undecided>,
    /// The epoch of the conversations for which something waits, so that a page
    /// does not load them for each message of a later epoch or that is refused.
    epochs: HashMap<Vec<u8>, u64>,
}

#[derive(PartialEq, Eq)]
enum Undecided {
    /// Without the lists of everybody, nobody's word can be believed.
    WithoutLists,
    By(Vec<Vec<u8>>),
}

fn unjudged() -> CliError {
    CliError::Domain(
        "a revoked device changed this conversation before, and the device lists of its members \
         could not be checked"
            .into(),
    )
}

/// What a sync leaves for another one.
#[derive(Default)]
struct Left {
    /// There may be more to read.
    more: bool,
    /// The conversations where a change by a revoked device waits, and the
    /// lists that say if it counts could not be checked.
    unjudged: HashSet<Vec<u8>>,
    /// Whose device lists it checked.
    sure: HashSet<Vec<u8>>,
}

impl<C: MlsConfig> MailReceiver<'_, C> {
    fn open(&self, item: &EnvelopeItem) -> Result<MlsMessage, RejectReason> {
        let ctx = EnvelopeContext::new(
            &self.s.realm.realm_id,
            &self.mailbox.mailbox_id,
            &item.delivery_id,
        );
        let sealed = envelope::Sealed {
            enc: item.hpke_enc.clone(),
            ciphertext: item.ciphertext.clone(),
        };
        let key = &self.s.device.keys.envelope_hpke.private;
        let inner = envelope::open(key, &ctx, &sealed)
            .map_err(|error| RejectReason::Envelope(error.to_string()))?;
        MlsMessage::from_bytes(&inner.payload)
            .map_err(|error| RejectReason::Envelope(error.to_string()))
    }

    fn record(&self, item: &EnvelopeItem) -> Result<bool, CliError> {
        self.s
            .delivery
            .record_incoming(&self.mailbox.mailbox_id, &item.delivery_id, item.seq as i64)
            .map_err(storage_error("inbox"))
    }

    fn load(&self, group: &[u8]) -> Result<Option<Group<C>>, CliError> {
        load_usable(self.engine, group)
    }

    fn epoch(&self, group: &[u8]) -> Result<Option<u64>, CliError> {
        if let Some(epoch) = self.epochs.get(group) {
            return Ok(Some(*epoch));
        }
        Ok(self.load(group)?.map(|group| group.current_epoch()))
    }

    /// The members of a conversation that this device has learned of after
    /// asking for the lists.
    fn not_asked(&self, group: &[u8]) -> Result<Vec<Device>, CliError> {
        let conversation = self.s.client.conversation(group);
        let Some(mut conversation) = conversation.map_err(storage_error("conversation"))? else {
            return Ok(Vec::new());
        };
        conversation.peers.retain(|peer| {
            let device = (peer.identity.clone(), peer.credential_hash.clone());
            !self.asked.contains(&device)
        });
        if conversation.peers.is_empty() || requests::declined(self.s, group)? {
            return Ok(Vec::new());
        }
        let members = self.load(group)?;
        let members = members.map_or_else(Vec::new, |group| roster_device_ids(&group));
        conversation.peers = members_of(&conversation, &members);
        Ok(devices_of([conversation]).collect())
    }

    /// Ask for the lists of whoever has these devices. An earlier answer said
    /// nothing of them.
    async fn ask_about(
        &mut self,
        conn: &mut Connection,
        devices: Vec<Device>,
    ) -> Result<(), CliError> {
        for (identity, _) in &devices {
            self.checked.remove(identity);
        }
        let lists = refresh_manifests(self.s, conn, &devices, &mut self.checked).await;
        self.sure.extend(self.checked.iter().cloned());
        self.asked.extend(devices);
        step(SyncStep::DeviceLists, lists)
    }

    /// Ask about the devices that this sync met and that no change made it ask
    /// about: whoever was revoked does not write, nor is written to.
    async fn ask_about_the_rest(&mut self, conn: &mut Connection) -> Result<(), CliError> {
        let mut devices = Vec::new();
        for group in &self.read {
            devices.extend(self.not_asked(group)?);
        }
        self.ask_about(conn, devices).await
    }

    /// Whether this device has the newest lists of everybody in a conversation:
    /// who is revoked there may still change otherwise.
    fn knows_everybody(&self, group: &[u8]) -> Result<bool, CliError> {
        let Some(there) = self.load(group)? else {
            return Ok(false);
        };
        Ok(lists_checked(self.s, &there, &self.checked)? && self.not_asked(group)?.is_empty())
    }

    /// Whether a change by a revoked device may count yet, once the mailbox is
    /// read. Whoever revoked it says so in the conversation, and that counts as
    /// its word for the change if it had followed it: from then on, that is
    /// known. If it was this device, that is known already.
    fn may_count_yet(&self, conversation: &Conversation) -> Result<bool, CliError> {
        let s = self.s;
        let authors = match self.undecided.get(&conversation.group_id) {
            None => return Ok(false),
            Some(Undecided::WithoutLists) => return Err(unjudged()),
            Some(Undecided::By(authors)) => authors,
        };
        let revocations = s.client.revocations();
        let revocations = revocations.map_err(storage_error("revocations"))?;
        let own = s.client.own_devices().map_err(storage_error("devices"))?;
        let own = own.iter();
        let own = own.map(|d| (&d.device_id, &s.identity_id, &d.credential_hash));
        let peers = conversation.peers.iter();
        let peers = peers.map(|p| (&p.device_id, &p.identity, &p.credential_hash));
        let known: Vec<_> = own.chain(peers).collect();
        for author in authors {
            let mut said = revocations.iter().any(|r| r.device_id == *author);
            for (_, identity, hash) in known.iter().filter(|(device, ..)| *device == author) {
                let told = s.delivery.was_told(&conversation.group_id, identity, hash);
                said |= told.map_err(storage_error("revocations"))?;
            }
            if !said {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Those of the conversation whose change stopped the page.
    fn new_devices(&self, held: &Held) -> Result<Vec<Device>, CliError> {
        let mut waiting = held.waiting().map(|(_, waiting)| waiting);
        let stopped = waiting.find(|waiting| waiting.reason == WaitReason::NewDevices);
        stopped.map_or(Ok(Vec::new()), |waiting| self.not_asked(&waiting.group))
    }

    /// The only other person in a conversation, if every device in it but this
    /// one is known to be theirs.
    fn only_other(&self, gid: &[u8]) -> Result<Option<Vec<u8>>, CliError> {
        let Some(group) = self.load(gid)? else {
            return Ok(None);
        };
        let mut people = HashSet::new();
        for member in group.roster().members_iter() {
            if member.index != group.current_member_index() {
                let device = event_sender(self.s, &group, gid, member.index)?;
                people.insert(device.and_then(|device| device.identity_id));
            }
        }
        let mut people = people.into_iter();
        Ok(match (people.next(), people.next()) {
            (Some(only), None) => only.filter(|who| *who != self.s.identity_id),
            _ => None,
        })
    }

    /// Say in a conversation that messages of it were lost, naming who wrote
    /// them only if it can be nobody else.
    fn notice_loss(&self, group: &[u8], reason: &RejectReason) -> Result<(), CliError> {
        let s = self.s;
        let lost = matches!(
            reason,
            RejectReason::TooFarAhead { .. } | RejectReason::OverLimit | RejectReason::Divided(_)
        );
        if !lost || requests::declined(s, group)? {
            return Ok(());
        }
        let conversation = s.client.conversation(group);
        let conversation = conversation.map_err(storage_error("conversation"))?;
        let (Some(_), Some(now)) = (conversation, self.epoch(group)?) else {
            return Ok(());
        };
        // Nothing says who wrote what this device did not open. Of what it
        // opened, only the present members can have written in this epoch.
        let (epoch, only) = match reason {
            RejectReason::TooFarAhead { epoch } if *epoch == now => (now, self.only_other(group)?),
            RejectReason::TooFarAhead { epoch } => (*epoch, None),
            _ => (now, None),
        };
        s.delivery
            .record_out_of_sync(group, epoch, only)
            .map_err(storage_error("notice"))
    }
}

impl<C: MlsConfig> Receiver for MailReceiver<'_, C> {
    fn receive(&mut self, item: &EnvelopeItem) -> Result<Verdict, CliError> {
        let s = self.s;
        let mut group = None;
        let mut change = false;
        let kept = s.client.unit_of_work(|| {
            if !self.record(item)? {
                return Ok(None);
            }
            let msg = self.open(item).map_err(Failure::Reject)?;
            group = msg.group_id().map(<[u8]>::to_vec);
            let content = content_type(&msg);
            change = content == Some(ContentType::Commit);
            // Whoever changes a conversation decides alone what changes. Kept,
            // it would end up in that change, and until then MLS would let
            // this device write nothing.
            if content == Some(ContentType::Proposal) {
                let reason = "a proposal on its own changes nothing".into();
                return Err(Failure::Reject(RejectReason::Policy(reason)));
            }
            let now = group.as_ref().and_then(|group| self.epochs.get(group));
            if let (Some(now), Some(epoch)) = (now, msg.epoch())
                && epoch > *now
                && matches!(
                    msg.wire_format(),
                    WireFormat::PrivateMessage | WireFormat::PublicMessage
                )
            {
                return Err(Failure::Wait(WaitReason::FutureEpoch(epoch)));
            }
            let event_id = s
                .delivery
                .event_id_for(&self.mailbox.mailbox_id, &item.delivery_id)
                .map_err(storage_error("event"))?;
            let followed = self.followed.contains(&item.delivery_id);
            if let Some(group) = group.as_ref().filter(|_| change && !followed)
                && !self.not_asked(group)?.is_empty()
            {
                return Err(Failure::Wait(WaitReason::NewDevices));
            }
            handle_mls(s, self.engine, msg, &event_id, &self.checked, followed).map(Some)
        });
        Ok(match kept {
            Ok(Some(change)) => {
                self.read.extend(group);
                if let StateChange::CommitApplied {
                    group_id, epoch, ..
                } = &change
                {
                    self.epochs.insert(group_id.clone(), *epoch);
                    self.undecided.remove(group_id);
                }
                Verdict::Applied(change)
            }
            Ok(None) => Verdict::Duplicate,
            Err(Failure::Reject(reason)) => Verdict::Rejected { group, reason },
            Err(Failure::Wait(reason)) => {
                let group = group.unwrap_or_default();
                if let Some(epoch) = self.epoch(&group)? {
                    self.epochs.insert(group.clone(), epoch);
                }
                let known = s
                    .client
                    .conversation(&group)
                    .map_err(storage_error("conversation"))?
                    .is_some();
                Verdict::Waiting(Waiting {
                    group,
                    known,
                    change,
                    reason,
                })
            }
            Err(Failure::Local(error)) => return Err(error),
        })
    }

    fn discard(
        &mut self,
        item: &EnvelopeItem,
        group: Option<&[u8]>,
        reason: &RejectReason,
    ) -> Result<(), CliError> {
        self.s.client.unit_of_work(|| {
            self.record(item)?;
            group.map_or(Ok(()), |group| self.notice_loss(group, reason))
        })
    }

    fn to_follow(
        &mut self,
        group: &[u8],
        waiting: &[&EnvelopeItem],
    ) -> Result<Vec<Vec<u8>>, CliError> {
        // Those whose word counts could be revoked too.
        if !self.knows_everybody(group)? {
            let group = group.to_vec();
            self.undecided.insert(group, Undecided::WithoutLists);
            return Ok(Vec::new());
        }
        let messages = waiting.iter();
        let messages =
            messages.filter_map(|item| Some((&*item.delivery_id, self.open(item).ok()?)));
        let messages: Vec<_> = messages.collect();
        let search = branch::to_follow(self.s, self.engine, group, &messages)?;
        let undecided = Undecided::By(search.undecided);
        self.undecided.insert(group.to_vec(), undecided);
        self.followed.extend(search.follow.iter().cloned());
        Ok(search.follow)
    }
}

/// What a message says of itself, before it is checked.
fn content_type(msg: &MlsMessage) -> Option<ContentType> {
    match msg.description() {
        MlsMessageDescription::PrivateProtocolMessage { content_type, .. }
        | MlsMessageDescription::PublicProtocolMessage { content_type, .. } => Some(content_type),
        _ => None,
    }
}

/// The leaf that a change of a conversation says it is from. Nothing has
/// checked it.
fn claimed_committer(msg: &MlsMessage) -> Option<u32> {
    match msg.description() {
        MlsMessageDescription::PublicProtocolMessage {
            content_type: ContentType::Commit,
            sender: Sender::Member(leaf),
            ..
        } => Some(leaf),
        _ => None,
    }
}

/// Tell the relay what this device is done with, which it can then delete.
async fn acknowledge(
    s: &Session,
    conn: &mut Connection,
    m: &OwnMailbox,
    delivery_ids: &[Vec<u8>],
) -> Result<(), CliError> {
    for group in delivery_ids.chunks(MAX_ACK) {
        let ids = group.iter().cloned().map(serde_bytes::ByteBuf::from);
        let reply = conn
            .request(Payload::EnvelopeAck {
                mailbox_id: m.mailbox_id.clone(),
                read_capability: m.read_capability.clone(),
                delivery_ids: ids.collect(),
            })
            .await?;
        if reply != Payload::Ack {
            return Err(CliError::Protocol(format!("unexpected reply: {reply:?}")));
        }
        s.delivery
            .mark_acked(&m.mailbox_id, group)
            .map_err(storage_error("inbox"))?;
    }
    Ok(())
}

/// Whether the sync can still read the mailbox after this failure. A lost
/// connection, a store that fails and a relay that does not take this device
/// for a member end it.
fn sync_goes_on(error: &CliError) -> bool {
    let kind = error.kind();
    error.relay_code() != Some(401)
        && matches!(
            kind,
            FailureKind::Protocol | FailureKind::Quota | FailureKind::Domain
        )
}

/// Go on without a step of the sync that the relay refused, and say so.
fn step(step: SyncStep, outcome: Result<(), CliError>) -> Result<(), CliError> {
    match outcome {
        Err(error) if sync_goes_on(&error) => {
            record_change(StateChange::SyncStepFailed {
                step,
                reason: error.to_string(),
            });
            Ok(())
        }
        outcome => outcome,
    }
}

/// `arveil chat sync --data-dir D <bootstrap>`
async fn sync(config: &ProfileConfig, bootstrap: &str) -> Result<Left, CliError> {
    let b = Bootstrap::parse(bootstrap)?;
    let (s, engine) = session(config)?;
    let mut conn = connect(config, &s, &b).await?;
    step(SyncStep::Revocations, devices::publish(&s, &mut conn).await)?;
    exchange(config, &s, &engine, &b, conn).await
}

/// Send what waits here and read what waits at the relay, which already knows
/// which devices this one revoked, or refused to.
async fn exchange<C: MlsConfig>(
    config: &ProfileConfig,
    s: &Session,
    engine: &Engine<C>,
    b: &Bootstrap,
    mut conn: Connection,
) -> Result<Left, CliError> {
    let m = s
        .client
        .mailbox_own()
        .map_err(storage_error("mailbox"))?
        .ok_or_else(|| CliError::Domain("no mailbox".into()))?;
    let mut outgoing = Outgoing::default();
    let sent = outgoing.publish(config, s, &mut conn).await;
    if outgoing.accepted > 0 {
        record_change(StateChange::EnvelopesPublished {
            count: outgoing.accepted,
            pending: true,
        });
    }
    // The end of the sync sends again, and says what is still refused.
    if let Err(error) = sent
        && !sync_goes_on(&error)
    {
        return Err(error);
    }
    // Revocations first: a commit that removes a revoked leaf is only
    // acceptable once this device has verified the manifest that
    // revoked it. Without the lists, such a change waits.
    let mut checked = HashSet::new();
    let known = known_devices(config, s)?;
    step(
        SyncStep::DeviceLists,
        refresh_manifests(s, &mut conn, &known, &mut checked).await,
    )?;
    step(
        SyncStep::KeyPackages,
        replenish_key_packages(s, &mut conn).await,
    )?;
    let mut receiver = MailReceiver {
        s,
        engine,
        mailbox: &m,
        sure: checked.clone(),
        checked,
        asked: known.into_iter().collect(),
        read: HashSet::new(),
        followed: HashSet::new(),
        undecided: HashMap::new(),
        epochs: HashMap::new(),
    };
    let mail = read_mailbox(config, s, b, &mut conn, &mut receiver, &mut outgoing).await;
    // Whatever became of the reading, the conversations hear who was revoked.
    let read_whole = mail.as_ref().is_ok_and(|mail| !mail.more);
    let settled = devices::settle(&receiver, read_whole);
    let mail = mail?;
    settled?;
    let undecided = receiver.undecided.into_iter();
    let unjudged = undecided.filter(|(_, why)| *why == Undecided::WithoutLists);
    let left = Left {
        more: mail.more,
        unjudged: unjudged.map(|(group, _)| group).collect(),
        sure: receiver.sure,
    };
    // Nobody writes in a conversation until that change arrives. What follows
    // may take long, and the end of the sync says what is refused.
    let _ = outgoing.publish(config, s, &mut conn).await;
    // An in-person code is believed once its sender binds to a signed
    // credential; a network failure here waits for the next sync.
    let _ = requests::settle_in_person(s, engine, &mut conn).await;
    let _ = invitations::settle(s, engine, &mut conn).await;
    // Files wait for the sync that finishes the mailbox. One that this device
    // cannot write stays pending, and is reported at the end.
    let downloaded = if config.manual_attachments || mail.more {
        Ok(())
    } else {
        download_pending(s, &mut conn, config).await
    };
    if downloaded
        .as_ref()
        .is_err_and(|error| !matches!(error.kind(), FailureKind::NoSpace | FailureKind::FileSystem))
    {
        return downloaded.map(|()| left);
    }
    record_change(StateChange::SyncCompleted {
        fetched: mail.fetched,
        new: mail.new,
        acked: mail.acked,
        more: mail.more,
    });
    let sent = outgoing.publish(config, s, &mut conn).await;
    // A full mailbox is the affair of its device. Any other refusal is not.
    let refused = outgoing
        .blocked
        .values()
        .find(|why| why.relay_code().is_some() && why.kind() != FailureKind::Quota);
    let sent = sent.and_then(|()| match refused {
        Some(why) => Err(CliError::Protocol(why.to_string())),
        None => Ok(()),
    });
    step(SyncStep::Messages, sent)?;
    outgoing.report(config, s)?;
    conn.close().await;
    downloaded.map(|()| left)
}

/// The identity of a device and the hash of its credential, which is how a list
/// names it.
type Device = (Vec<u8>, Vec<u8>);

fn devices_of(
    conversations: impl IntoIterator<Item = Conversation>,
) -> impl Iterator<Item = Device> {
    let peers = conversations.into_iter().flat_map(|c| c.peers);
    peers.map(|peer| (peer.identity, peer.credential_hash))
}

/// This device and those that are in its conversations.
fn known_devices(config: &ProfileConfig, s: &Session) -> Result<Vec<Device>, CliError> {
    let mut devices = vec![(s.identity_id.clone(), s.device.credential_hash.clone())];
    devices.extend(devices_of(conversations_now(config, s)?));
    Ok(devices)
}

/// Ask the relay for the newest manifest of whoever has some devices. The
/// in-group copy catches a relay that hides versions; this catches a group that
/// has not carried the manifest yet. Both are verified under the root already
/// stored.
///
/// Adds to `checked` the identities whose newest list this device now has, as
/// far as the relay says. An older list counts, since that of this device is
/// newer, and so does none at all. So does one that contradicts it, which only
/// whoever signed both can cause: no newer one can be believed. One that the
/// relay refuses to give, or that is not valid, does not.
async fn refresh_manifests(
    s: &Session,
    conn: &mut Connection,
    devices: &[Device],
    checked: &mut HashSet<Vec<u8>>,
) -> Result<(), CliError> {
    let mut identities = Vec::new();
    for (identity, _) in devices {
        if !identities.contains(identity) {
            identities.push(identity.clone());
        }
    }
    let mut refused = None;
    for id in identities {
        let signed = match conn
            .request(Payload::ManifestGet {
                identity_id: id.clone(),
            })
            .await
        {
            Ok(Payload::ManifestLatest { manifest }) => manifest,
            Ok(other) => return Err(CliError::Protocol(format!("unexpected reply: {other:?}"))),
            // The relay answered, and may still answer about the others.
            Err(error @ CliError::Relay { .. }) if error.kind() == FailureKind::Protocol => {
                record_change(StateChange::ManifestRejected {
                    identity_id: id,
                    reason: error.to_string(),
                });
                refused = Some(error);
                continue;
            }
            Err(error) => return Err(error),
        };
        if signed.is_empty() {
            checked.insert(id);
            continue;
        }
        let accepted = if id == s.identity_id {
            s.client.manifest_accept_own(&signed)
        } else {
            // The manifest and its notices commit together, or neither does.
            s.client.unit_of_work(|| {
                let (body, new, change) = s.client.peer_manifest_accept(&id, &signed)?;
                if new {
                    record_device_notices(s, &id, change, None)?;
                }
                Ok((body, new))
            })
        };
        match accepted {
            Ok((body, new)) => {
                if new {
                    record_change(StateChange::ManifestUpdated {
                        identity_id: id.clone(),
                        sequence: body.manifest_sequence,
                        active_devices: body.active_credential_hashes.len(),
                        revoked_devices: body.revoked_credential_hashes.len(),
                        source: ManifestSource::Realm,
                        already_known: false,
                    });
                }
                checked.insert(id);
            }
            Err(error @ ClientError::Sqlite(_)) => return Err(storage_error("manifest")(error)),
            // A relay that serves an older or forked manifest is reported,
            // never applied (I-08).
            Err(error) => {
                record_change(StateChange::ManifestRejected {
                    identity_id: id.clone(),
                    reason: error.to_string(),
                });
                let nothing_newer = matches!(
                    error,
                    ClientError::Identity(
                        IdentityError::ManifestRollback { .. }
                            | IdentityError::ManifestConflict(_)
                            | IdentityError::ChainBroken
                    )
                );
                if nothing_newer {
                    checked.insert(id);
                }
            }
        }
    }
    refused.map_or(Ok(()), Err)
}

/// CLI sync and GUI replenishment use the same persisted retry batch.
async fn replenish_key_packages(s: &Session, conn: &mut Connection) -> Result<(), CliError> {
    key_packages::maintain(&s.client, &s.device, conn, true).await?;
    Ok(())
}

const BLOB_CHUNK: usize = 60 * 1024;

/// Test hook: stop an upload after this many chunks, as a network would.
fn crash_after_chunks() -> Option<usize> {
    std::env::var("ARVEIL_CRASH_AFTER_CHUNKS")
        .ok()
        .and_then(|v| v.parse().ok())
}

/// Test hook: stop a download after this many chunks.
fn crash_after_download_chunks() -> Option<usize> {
    std::env::var("ARVEIL_CRASH_AFTER_DOWNLOAD_CHUNKS")
        .ok()
        .and_then(|v| v.parse().ok())
}

/// Open a new blob on the realm and report where to start writing.
async fn begin_upload(
    conn: &mut Connection,
    size: usize,
) -> Result<(Vec<u8>, Vec<u8>, usize), CliError> {
    match conn
        .request(Payload::BlobUploadBegin { size: size as u64 })
        .await?
    {
        Payload::BlobUploadStarted {
            blob_id,
            read_capability,
        } => Ok((blob_id, read_capability, 0)),
        other => Err(CliError::Protocol(format!("unexpected reply: {other:?}"))),
    }
}

fn blob_expiry(config: &ProfileConfig) -> u64 {
    config
        .blob_ttl()
        .map(|ttl| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0)
                + ttl
        })
        .unwrap_or(0)
}

/// `arveil chat send-file --data-dir D <bootstrap> <path>`
///
/// Encrypts the whole file with a fresh FileKey, uploads the ciphertext in
/// chunks, commits it with its hash, then sends the descriptor inside MLS
/// exactly like a text message (same send unit, same fan-out).
async fn send_file(
    config: &ProfileConfig,
    bootstrap: &str,
    path: &Path,
    group: Option<&str>,
) -> Result<(), CliError> {
    let b = Bootstrap::parse(bootstrap)?;
    let (s, engine) = session(config)?;
    select_conversation(&s, group)?;
    let plaintext = std::fs::read(path).map_err(filesystem_error("read file"))?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".into());
    let key = path.to_string_lossy().to_string();

    // An upload interrupted earlier is continued with the same key, nonce
    // and blob id, so the bytes the realm already holds stay valid; only if
    // the file itself changed does it start again (M3.3).
    let pending = s
        .client
        .upload_pending(&key)
        .map_err(storage_error("uploads"))?;
    let enc = match &pending {
        Some(u) => {
            let again = attachments::encrypt_with(&u.file_key, &u.nonce, &plaintext)
                .map_err(protocol_error("encrypt"))?;
            if again.ciphertext_hash == u.ciphertext_hash {
                Some(again)
            } else {
                record_change(StateChange::UploadRestarted {
                    name: name.clone(),
                    reason: UploadRestartReason::FileChanged,
                });
                s.client
                    .upload_clear(&key)
                    .map_err(storage_error("uploads"))?;
                None
            }
        }
        None => None,
    };
    let (enc, pending) = match enc {
        Some(e) => (e, pending),
        None => (
            attachments::encrypt(&plaintext).map_err(protocol_error("encrypt"))?,
            None,
        ),
    };

    let (blob_id, read_capability, expiry) = async {
        let mut conn = connect(config, &s, &b).await?;
        // Where to continue: what the realm says it holds, or a new blob.
        let (blob_id, read_capability, mut offset) = match &pending {
            Some(u) => {
                match conn
                    .request(Payload::BlobResume {
                        blob_id: u.blob_id.clone(),
                    })
                    .await
                {
                    Ok(Payload::BlobOffset { offset }) => {
                        record_change(StateChange::UploadResumed {
                            name: name.clone(),
                            offset: offset as usize,
                            total: enc.ciphertext.len(),
                        });
                        (
                            u.blob_id.clone(),
                            u.read_capability.clone(),
                            offset as usize,
                        )
                    }
                    Ok(other) => {
                        return Err(CliError::Protocol(format!("unexpected reply: {other:?}")));
                    }
                    // The realm dropped it (expired, swept, committed):
                    // start a fresh upload rather than guess.
                    Err(e) => {
                        record_change(StateChange::UploadRestarted {
                            name: name.clone(),
                            reason: UploadRestartReason::RemoteMissing {
                                reason: e.to_string(),
                            },
                        });
                        begin_upload(&mut conn, enc.ciphertext.len()).await?
                    }
                }
            }
            None => begin_upload(&mut conn, enc.ciphertext.len()).await?,
        };
        s.client
            .upload_save(
                &key,
                &arveil_core::client::PendingUpload {
                    blob_id: blob_id.clone(),
                    read_capability: read_capability.clone(),
                    file_key: enc.file_key.clone(),
                    nonce: enc.nonce.clone(),
                    ciphertext_hash: enc.ciphertext_hash.clone(),
                    size: enc.ciphertext.len() as u64,
                },
            )
            .map_err(storage_error("uploads"))?;

        let mut sent = 0usize;
        while offset < enc.ciphertext.len() {
            let end = (offset + BLOB_CHUNK).min(enc.ciphertext.len());
            match conn
                .request(Payload::BlobChunk {
                    blob_id: blob_id.clone(),
                    offset: offset as u64,
                    data: enc.ciphertext[offset..end].to_vec(),
                })
                .await?
            {
                Payload::Ack => {}
                other => return Err(CliError::Protocol(format!("unexpected reply: {other:?}"))),
            }
            offset = end;
            sent += 1;
            if let Some(limit) = crash_after_chunks()
                && sent >= limit
            {
                return Err(CliError::Interrupted {
                    exit_code: 4,
                    message: format!(
                        "simulated interruption after {sent} chunk(s), at offset {offset}"
                    ),
                });
            }
        }
        let expiry = match conn
            .request(Payload::BlobCommit {
                blob_id: blob_id.clone(),
                ciphertext_hash: enc.ciphertext_hash.clone(),
                requested_expiry: blob_expiry(config),
            })
            .await?
        {
            Payload::BlobCommitted { effective_expiry } => effective_expiry,
            other => return Err(CliError::Protocol(format!("unexpected reply: {other:?}"))),
        };
        conn.close().await;
        Ok((blob_id, read_capability, expiry))
    }
    .await?;
    s.client
        .upload_clear(&key)
        .map_err(storage_error("uploads"))?;
    record_change(StateChange::BlobUploaded {
        blob_id: blob_id.clone(),
        ciphertext_size: enc.ciphertext.len(),
        expires_at: expiry,
    });

    let descriptor = FileDescriptor {
        version: attachments::VERSION,
        blob_id,
        read_capability,
        file_key: enc.file_key,
        nonce: enc.nonce,
        ciphertext_hash: enc.ciphertext_hash,
        size: plaintext.len() as u64,
        name: name.clone(),
        mime: "application/octet-stream".into(),
    };
    let body = descriptor.encode().map_err(protocol_error("descriptor"))?;
    // The transfer yielded to other commands; reload the conversation and
    // MLS group before applying the descriptor to avoid committing stale state.
    let conv = select_conversation(&s, group)?;
    let mut group = engine
        .load_group(&conv.group_id)
        .map_err(storage_error("mls load"))?;
    guard_revoked(&conv, &group)?;
    let event_id = random_delivery_id()?;
    let fan = s.client.unit_of_work(|| {
        let msg = group
            .encrypt_application_message(&encode_event("file", &body)?, Default::default())
            .map_err(protocol_error("mls encrypt"))?;
        group
            .write_to_storage()
            .map_err(storage_error("mls persist"))?;
        s.delivery.record_event(
            &conv.group_id,
            &event_id,
            "sent-file",
            format!("{name} ({} bytes)", plaintext.len()).as_bytes(),
        )?;
        let bytes = msg.to_bytes().map_err(protocol_error("mls encode"))?;
        let peers = members_of(&conv, &roster_device_ids(&group));
        enqueue_for_all(&s, &peers, Some(&event_id), &bytes)
    })?;
    record_message(
        MessageReceipt {
            group_id: conv.group_id.clone(),
            event_id: event_id.clone(),
            kind: MessageKind::File,
            local_acceptance: fan.local_acceptance(),
        },
        group.current_epoch(),
    );
    fan.record_queued_deliveries(&event_id);
    let mut conn = connect(config, &s, &b).await?;
    publish_pending(config, &s, &mut conn).await?;
    conn.close().await;
    Ok(())
}

/// Download every announced file, verify hash and AEAD, write it under
/// `<data-dir>/downloads`, and record the outcome as an event. An expired
/// or unknown blob becomes a visible `file-unavailable` event, never a
/// silent skip.
async fn download_pending(
    s: &Session,
    conn: &mut Connection,
    config: &ProfileConfig,
) -> Result<(), CliError> {
    let pending = s
        .delivery
        .events_of_kind("file-pending")
        .map_err(storage_error("events"))?;
    if pending.is_empty() {
        return Ok(());
    }
    let dir = config.dir().join("downloads");
    std::fs::create_dir_all(&dir).map_err(filesystem_error("downloads dir"))?;
    for (event_id, _, body) in pending {
        // Managed GUI transfers keep their data and state in encrypted storage.
        if s.delivery.attachment(&event_id)?.is_some() {
            continue;
        }
        let d = match FileDescriptor::decode(&body) {
            Ok(d) => d,
            Err(e) => {
                s.delivery
                    .update_event(
                        &event_id,
                        "file-unavailable",
                        format!("bad descriptor: {e}").as_bytes(),
                    )
                    .map_err(storage_error("event"))?;
                continue;
            }
        };
        // Ciphertext accumulates in a `.part` file, so a download that was
        // interrupted continues where it stopped instead of starting over.
        let part = dir.join(format!("{}.part", d.safe_name()));
        let mut ciphertext = std::fs::read(&part).unwrap_or_default();
        if !ciphertext.is_empty() {
            if ciphertext.len() as u64 > d.size + 16 {
                // Not ours, or corrupt: start again rather than guess.
                ciphertext.clear();
            } else {
                record_change(StateChange::FileDownloadResumed {
                    name: d.safe_name(),
                    offset: ciphertext.len(),
                });
            }
        }
        let mut failure: Option<String> = None;
        let mut chunks = 0usize;
        loop {
            match conn
                .request(Payload::BlobFetch {
                    blob_id: d.blob_id.clone(),
                    read_capability: d.read_capability.clone(),
                    offset: ciphertext.len() as u64,
                    length: BLOB_CHUNK as u32,
                })
                .await
            {
                Ok(Payload::BlobData { total_size, data }) => {
                    if data.is_empty() {
                        break;
                    }
                    ciphertext.extend_from_slice(&data);
                    std::fs::write(&part, &ciphertext).map_err(filesystem_error("partial file"))?;
                    chunks += 1;
                    if let Some(limit) = crash_after_download_chunks()
                        && chunks >= limit
                    {
                        return Err(CliError::Interrupted {
                            exit_code: 4,
                            message: format!(
                                "simulated interruption after {chunks} chunk(s), at {} bytes",
                                ciphertext.len()
                            ),
                        });
                    }
                    if ciphertext.len() as u64 >= total_size {
                        break;
                    }
                }
                Ok(other) => {
                    failure = Some(format!("unexpected reply {other:?}"));
                    break;
                }
                Err(e) if e.kind() == FailureKind::Transport => {
                    // A request timeout invalidates the carrier. Keep both
                    // the pending event and any verified partial bytes so a
                    // later sync can reconnect and resume the download.
                    return Err(e);
                }
                Err(e) => {
                    failure = Some(e.to_string());
                    break;
                }
            }
        }
        let outcome = match failure {
            Some(reason) => Err(reason),
            None => match attachments::decrypt(&d, &ciphertext) {
                Ok(plain) => {
                    let target = dir.join(d.safe_name());
                    // Beside its target, which may be on another disk than
                    // the profile, and hidden, as no received name is.
                    let unfinished = dir.join(".download.new");
                    let written = std::fs::write(&unfinished, &plain)
                        .and_then(|_| std::fs::rename(&unfinished, &target));
                    match written {
                        Ok(()) => {
                            // The whole file is verified and written: the
                            // partial copy has no further use.
                            let _ = std::fs::remove_file(&part);
                            Ok(target)
                        }
                        Err(e) => {
                            let _ = std::fs::remove_file(&unfinished);
                            let reason = e.to_string();
                            // Without room the file stays pending, with what
                            // was downloaded, for a later sync.
                            let error = filesystem_error("file")(e);
                            if error.kind() == FailureKind::NoSpace {
                                return Err(error);
                            }
                            Err(reason)
                        }
                    }
                }
                Err(e) => Err(e.to_string()),
            },
        };
        match outcome {
            Ok(target) => {
                s.delivery
                    .update_event(
                        &event_id,
                        "received-file",
                        target.to_string_lossy().as_bytes(),
                    )
                    .map_err(storage_error("event"))?;
                record_change(StateChange::FileSaved {
                    name: d.safe_name(),
                    path: target,
                });
            }
            Err(reason) => {
                s.delivery
                    .update_event(
                        &event_id,
                        "file-unavailable",
                        format!("{} ({reason})", d.safe_name()).as_bytes(),
                    )
                    .map_err(storage_error("event"))?;
                record_change(StateChange::FileUnavailable {
                    name: d.safe_name(),
                    reason,
                });
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::SinkExt;
    use std::sync::atomic::Ordering;

    #[test]
    fn fan_out_order_is_a_permutation_that_varies() {
        assert!(shuffled_order(0).unwrap().is_empty());
        assert_eq!(shuffled_order(1).unwrap(), vec![0]);
        let mut seen = std::collections::HashSet::new();
        for _ in 0..200 {
            let mut order = shuffled_order(6).unwrap();
            seen.insert(order.clone());
            order.sort_unstable();
            assert_eq!(order, (0..6).collect::<Vec<_>>());
        }
        // 720 orders exist; 200 draws landing on very few would mean the
        // roster order survived.
        assert!(seen.len() > 100, "only {} distinct orders", seen.len());
    }

    fn enrolled_test_application(label: &str, url: &str) -> (PathBuf, String, Application) {
        let profile = std::env::temp_dir().join(format!(
            "arveil-{label}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&profile).unwrap();
        let realm_id = vec![7; 32];
        let realm_noise = vec![8; 32];
        let conn = SharedConn::open_file(&profile.join("client.db")).unwrap();
        let client = Client::open(conn).unwrap();
        let root = client.identity_new().unwrap();
        client.device_new(1_800_000_000).unwrap();
        client
            .realm_save(&realm_id, &root.public(), &realm_noise, url)
            .unwrap();
        client.realm_mark_enrolled(&realm_id).unwrap();
        client
            .mailbox_save(&OwnMailbox {
                mailbox_id: vec![9; 16],
                read_capability: vec![10; 32],
                write_capability: vec![11; 32],
            })
            .unwrap();
        drop(client);
        let bootstrap = format!(
            "arveil-bootstrap:v0:{}:{}:{}:{url}",
            hex::encode(&realm_id),
            hex::encode(root.public().as_bytes()),
            hex::encode(&realm_noise)
        );
        let app = Application::open(ProfileConfig::unencrypted(&profile)).unwrap();
        (profile, bootstrap, app)
    }

    #[test]
    fn saved_contacts_survive_reopen_and_are_verified_only_explicitly() {
        let (dir, bootstrap, app) = enrolled_test_application("contacts-a", "ws://127.0.0.1:1");
        let (peer_dir, _, peer) = enrolled_test_application("contacts-b", "ws://127.0.0.1:1");
        let route = peer.own_route().unwrap();
        let parsed = parse_route(&route).unwrap();
        let contact = app
            .save_contact(route.clone(), "  Ana  ".into(), None)
            .unwrap();
        assert_eq!(contact.name.as_deref(), Some("Ana"));
        assert!(!contact.verified, "a name is not verification");
        let recipient = SavedRecipient {
            identity_id: contact.identity_id.clone(),
            device_id: parsed.device_id.clone(),
        };
        // An unverified contact can be talked to: choosing it gets as far
        // as the relay, which this test does not have.
        assert_eq!(
            contacts::recipient_routes(
                &ProfileConfig::unencrypted(&dir),
                std::slice::from_ref(&recipient)
            )
            .unwrap(),
            vec![route.clone()]
        );
        assert!(matches!(
            app.create_contact_conversation(&bootstrap, vec![recipient.clone()]),
            Err(ApplicationError::Transport { .. })
        ));
        assert!(
            !app.contacts().unwrap()[0].verified,
            "talking is not verifying"
        );
        assert!(
            app.verify_contact(contact.identity_id.clone(), "00000".into())
                .is_err()
        );
        assert!(!app.contacts().unwrap()[0].verified);
        app.verify_contact(contact.identity_id.clone(), contact.safety_number.clone())
            .unwrap();
        app.close();
        let config = ProfileConfig::unencrypted(&dir);
        let reopened = Application::open(config.clone()).unwrap();
        let saved = reopened.contacts().unwrap().remove(0);
        assert!(saved.verified);
        assert_eq!(saved.label, "Ana");
        assert_eq!(saved.devices[0].device_id, parsed.device_id);
        assert_eq!(
            contacts::recipient_routes(&config, std::slice::from_ref(&recipient)).unwrap(),
            vec![route.clone()]
        );
        assert!(
            contacts::recipient_routes(&config, &[recipient.clone(), recipient.clone()]).is_err()
        );
        assert!(
            reopened
                .rename_contact(saved.identity_id.clone(), "x".repeat(129))
                .is_err()
        );
        assert!(
            reopened
                .rename_contact(saved.identity_id.clone(), "one\ntwo".into())
                .is_err()
        );
        assert_eq!(reopened.contacts().unwrap()[0].label, "Ana");
        let renamed = reopened
            .rename_contact(saved.identity_id.clone(), "Ana trabajo".into())
            .unwrap();
        assert!(renamed.verified);
        assert_eq!(renamed.label, "Ana trabajo");
        assert_eq!(
            reopened
                .save_contact(route.clone(), "".into(), None)
                .unwrap()
                .label,
            "Ana trabajo",
            "another route import preserves the local alias"
        );
        assert!(
            reopened
                .save_contact(route, "incorrect".into(), Some("wrong".into()))
                .is_err()
        );
        assert_eq!(
            reopened.contacts().unwrap()[0].label,
            "Ana trabajo",
            "failed save is atomic"
        );
        let cleared = reopened
            .rename_contact(saved.identity_id, "  ".into())
            .unwrap();
        assert!(cleared.name.is_none());
        assert!(cleared.verified);
        reopened.close();
        peer.close();
        std::fs::remove_dir_all(dir).unwrap();
        std::fs::remove_dir_all(peer_dir).unwrap();
    }

    #[test]
    fn saved_recipient_rejects_mismatched_routes_and_known_revocation() {
        let (dir, _, app) = enrolled_test_application("contacts-guard-a", "ws://127.0.0.1:1");
        let (peer_dir, _, peer) = enrolled_test_application("contacts-guard-b", "ws://127.0.0.1:1");
        let route = peer.own_route().unwrap();
        let preview = app.preview_routes(vec![route.clone()]).unwrap().remove(0);
        let saved = app
            .save_contact(route.clone(), "Peer".into(), Some(preview.safety_number))
            .unwrap();
        assert!(
            app.save_contact(app.own_route().unwrap(), "Self".into(), None)
                .is_err()
        );
        assert!(
            app.save_contact("invalid".into(), "Bad".into(), None)
                .is_err()
        );
        assert_eq!(app.contacts().unwrap().len(), 1);
        let config = ProfileConfig::unencrypted(&dir);
        let recipient = SavedRecipient {
            identity_id: saved.identity_id.clone(),
            device_id: saved.devices[0].device_id.clone(),
        };
        let client = open_client(&config).unwrap();
        // Even corrupt/stale local route data cannot silently choose a different device.
        client
            .contact_route_save(
                &saved.identity_id,
                &recipient.device_id,
                &app.own_route().unwrap(),
            )
            .unwrap();
        assert!(contacts::recipient_routes(&config, std::slice::from_ref(&recipient)).is_err());
        client
            .contact_route_save(&saved.identity_id, &recipient.device_id, &route)
            .unwrap();
        let line = peer_from_route(&parse_route(&route).unwrap());
        let save = |id: u8, line: Peer| {
            client
                .conversation_save(&Conversation {
                    group_id: vec![id; 32],
                    creator: true,
                    peers: vec![Peer {
                        revoked: true,
                        ..line
                    }],
                })
                .unwrap();
        };
        let revoked = || {
            let contacts = app.contacts().unwrap();
            let contact = contacts
                .iter()
                .find(|c| c.identity_id == saved.identity_id)
                .unwrap();
            contact.devices[0].revoked
        };
        // A line that names this device with another credential does not
        // revoke it, and neither does somebody else's with the same one.
        save(
            1,
            Peer {
                credential_hash: vec![0; 32],
                ..line.clone()
            },
        );
        let other = arveil_core::identity::RootKey::generate().unwrap();
        save(
            2,
            Peer {
                identity: other.identity_id(),
                root_public: other.public().as_bytes().to_vec(),
                ..line.clone()
            },
        );
        assert!(!revoked());
        assert_eq!(
            contacts::recipient_routes(&config, std::slice::from_ref(&recipient)).unwrap(),
            [route]
        );
        save(3, line);
        assert!(revoked());
        let refused = contacts::recipient_routes(&config, &[recipient]).unwrap_err();
        assert!(refused.to_string().contains("revoked"), "{refused}");
        drop(client);
        app.close();
        peer.close();
        std::fs::remove_dir_all(dir).unwrap();
        std::fs::remove_dir_all(peer_dir).unwrap();
    }

    #[test]
    fn route_comparison_is_symmetric_and_rejects_invalid_confirmation_atomically() {
        let (a_dir, _, a) = enrolled_test_application("route-a", "ws://127.0.0.1:1");
        let (b_dir, _, b) = enrolled_test_application("route-b", "ws://127.0.0.1:1");
        let (c_dir, _, c) = enrolled_test_application("route-c", "ws://127.0.0.1:1");
        let a_route = a.own_route().unwrap();
        let b_route = b.own_route().unwrap();
        let c_route = c.own_route().unwrap();
        let previews = a
            .preview_routes(vec![b_route.clone(), c_route.clone()])
            .unwrap();
        assert_eq!(
            previews[0].safety_number,
            b.preview_routes(vec![a_route.clone()]).unwrap()[0].safety_number
        );
        assert!(a.preview_routes(vec![a_route]).is_err());
        assert!(
            a.preview_routes(vec![b_route.clone(), b_route.clone()])
                .is_err()
        );
        assert!(a.preview_routes(vec!["invalid".into()]).is_err());
        assert!(a.preview_routes(vec!["x".repeat(4097)]).is_err());
        let config = ProfileConfig::unencrypted(&a_dir);
        let mut routes = vec![
            ConversationRoute {
                route: b_route.clone(),
                safety_number: Some(previews[0].safety_number.clone()),
            },
            ConversationRoute {
                route: c_route.clone(),
                safety_number: Some("wrong".into()),
            },
        ];
        assert!(conversation_ui::remember(&config, &routes).is_err());
        let client = open_client(&config).unwrap();
        assert!(client.contacts().unwrap().is_empty());
        // Comparing is optional: only the compared route is pinned.
        routes[1].safety_number = None;
        assert_eq!(
            conversation_ui::remember(&config, &routes).unwrap(),
            vec![b_route.clone(), c_route.clone()]
        );
        let saved = client.contacts().unwrap();
        assert_eq!(saved.len(), 2);
        let b_id = parse_route(&b_route).unwrap().identity_id;
        let c_id = parse_route(&c_route).unwrap().identity_id;
        let verified = |id: &[u8]| saved.iter().find(|s| s.identity_id == id).unwrap().verified;
        assert!(verified(&b_id));
        assert!(!verified(&c_id));
        assert_eq!(client.contact_routes(&c_id).unwrap().len(), 1);
        // Leaving a verified contact uncompared does not unverify it.
        routes[0].safety_number = None;
        conversation_ui::remember(&config, &routes).unwrap();
        assert!(client.contact(&b_id).unwrap().unwrap().verified);
        drop(client);
        a.close();
        b.close();
        c.close();
        for dir in [a_dir, b_dir, c_dir] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_route_for_an_identity_verified_under_another_root_is_refused() {
        let (a_dir, _, a) = enrolled_test_application("pinned-a", "ws://127.0.0.1:1");
        let (b_dir, _, b) = enrolled_test_application("pinned-b", "ws://127.0.0.1:1");
        let (c_dir, _, c) = enrolled_test_application("pinned-c", "ws://127.0.0.1:1");
        let b_route = b.own_route().unwrap();
        let c_route = c.own_route().unwrap();
        let number = a.preview_routes(vec![b_route.clone()]).unwrap()[0]
            .safety_number
            .clone();
        let saved = a
            .save_contact(b_route.clone(), "Bea".into(), Some(number))
            .unwrap();
        assert!(saved.verified);
        // A route cannot name another root for the same identity, so the
        // stored one stands in for the root the contact was verified under.
        let conn = SharedConn::open_file(&a_dir.join("client.db")).unwrap();
        conn.lock()
            .execute(
                "UPDATE contacts SET root_public = ?2 WHERE identity_id = ?1",
                rusqlite::params![saved.identity_id, vec![42u8; 32]],
            )
            .unwrap();
        drop(conn);
        let config = ProfileConfig::unencrypted(&a_dir);
        for compared in [None, Some(saved.safety_number.clone())] {
            let routes = vec![
                ConversationRoute {
                    route: c_route.clone(),
                    safety_number: None,
                },
                ConversationRoute {
                    route: b_route.clone(),
                    safety_number: compared,
                },
            ];
            assert!(conversation_ui::remember(&config, &routes).is_err());
        }
        let contacts = a.contacts().unwrap();
        assert_eq!(contacts.len(), 1, "a refused route saves nobody");
        assert!(contacts[0].verified);
        a.close();
        b.close();
        c.close();
        for dir in [a_dir, b_dir, c_dir] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_member_met_in_a_conversation_is_verified_from_its_details() {
        let (dir, _, app) = enrolled_test_application("member-a", "ws://127.0.0.1:1");
        let (peer_dir, _, peer) = enrolled_test_application("member-b", "ws://127.0.0.1:1");
        let config = ProfileConfig::unencrypted(&dir);
        let own_route = app.own_route().unwrap();
        let route = parse_route(&peer.own_route().unwrap()).unwrap();
        // What a received roster leaves: the member, with no saved route.
        let (s, _) = session(&config).unwrap();
        let id = vec![5; 16];
        s.client
            .conversation_save(&Conversation {
                group_id: id.clone(),
                creator: false,
                peers: vec![peer_from_route(&route)],
            })
            .unwrap();
        drop(s);
        let expected = peer.preview_routes(vec![own_route]).unwrap()[0]
            .safety_number
            .clone();
        let member = app.peers(&id).unwrap().remove(0);
        assert!(!member.verified);
        assert_eq!(member.safety_number.as_deref(), Some(expected.as_str()));
        assert!(
            app.verify_contact(route.identity_id.clone(), "00000".into())
                .is_err()
        );
        app.verify_contact(route.identity_id.clone(), expected.clone())
            .unwrap();
        assert!(app.peers(&id).unwrap()[0].verified);

        // Known only from the roster, without a contact row: the number
        // comes from the roster's root, and comparing it pins that root.
        let conn = SharedConn::open_file(&dir.join("client.db")).unwrap();
        conn.lock()
            .execute(
                "DELETE FROM contacts WHERE identity_id = ?1",
                rusqlite::params![route.identity_id],
            )
            .unwrap();
        drop(conn);
        let member = app.peers(&id).unwrap().remove(0);
        assert!(!member.verified);
        assert_eq!(member.safety_number.as_deref(), Some(expected.as_str()));
        let contact = app
            .verify_contact(route.identity_id.clone(), expected)
            .unwrap();
        assert!(contact.verified);
        assert!(contact.devices.is_empty(), "no route was saved");
        assert!(app.peers(&id).unwrap()[0].verified);
        app.close();
        peer.close();
        std::fs::remove_dir_all(dir).unwrap();
        std::fs::remove_dir_all(peer_dir).unwrap();
    }

    #[test]
    fn local_queue_commits_without_a_relay_and_survives_reopen() {
        let (dir, _, app) = enrolled_test_application("queue-local", "ws://127.0.0.1:1");
        let (peer_dir, _, peer) = enrolled_test_application("queue-peer", "ws://127.0.0.1:1");
        let config = ProfileConfig::unencrypted(&dir);
        let (s, engine) = session(&config).unwrap();
        let peer_config = ProfileConfig::unencrypted(&peer_dir);
        let (_, other) = session(&peer_config).unwrap();
        let mut group = engine.create_group().unwrap();
        let commit = group.commit_builder();
        let commit = commit.add_member(other.key_package().unwrap()).unwrap();
        commit.build().unwrap();
        group.apply_pending_commit().unwrap();
        group.write_to_storage().unwrap();
        let id = group.group_id().to_vec();
        let route = parse_route(&peer.own_route().unwrap()).unwrap();
        s.client
            .conversation_save(&Conversation {
                group_id: id.clone(),
                creator: true,
                peers: vec![peer_from_route(&route)],
            })
            .unwrap();
        drop(group);
        drop((engine, other));
        drop(s);
        assert!(app.queue_message("  ", &hex::encode(&id)).is_err());
        assert!(
            app.queue_message(&"é".repeat(16385), &hex::encode(&id))
                .is_err()
        );
        assert_eq!(app.history_page(&id, None, 50).unwrap().events.len(), 0);
        let result = app
            .queue_message("offline message", &hex::encode(&id))
            .unwrap();
        assert_eq!(result.messages.len(), 1);
        let receipt = &result.messages[0];
        assert!(matches!(
            receipt.local_acceptance,
            LocalAcceptance::PersistedToOutbox { envelopes: 1, .. }
        ));
        app.close();
        let reopened = Application::open(config).unwrap();
        let history = reopened.history_page(&id, None, 50).unwrap();
        assert_eq!(history.events.len(), 1);
        assert_eq!(history.events[0].event_id, receipt.event_id);
        assert_eq!(history.events[0].body, b"offline message");
        assert_eq!(history.events[0].delivery_states[0].state, "queued");
        reopened.close();
        peer.close();
        std::fs::remove_dir_all(dir).unwrap();
        std::fs::remove_dir_all(peer_dir).unwrap();
    }

    #[test]
    fn onboarding_snapshot_survives_failure_and_reopen() {
        let profile = std::env::temp_dir().join(format!(
            "arveil-setup-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let config = ProfileConfig::encrypted(&profile, "ab".repeat(32)).unwrap();
        let app = Application::open(config.clone()).unwrap();
        assert_eq!(
            app.onboarding_status().unwrap(),
            OnboardingStatus {
                identity_id: None,
                bootstrap: None,
                phase: None,
                linked_device: false,
                ready: false,
                administrator: false,
                recovering: false,
                recovery_warning: false,
                kit_saved_at: None,
                kit_stale: false,
                pairing: None,
            }
        );
        // A local peer drops the connection before the WebSocket handshake.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = port.local_addr().unwrap();
        let peer = std::thread::spawn(move || drop(port.accept().unwrap()));
        let realm = PairingTestRealm::new(format!("ws://{address}/v1/channel"));
        let bootstrap = realm.bootstrap();
        // Malformed input must not create identity or pin a broken enrollment.
        for (relay, invite) in [
            ("bad-bootstrap".to_string(), "aa".repeat(32)),
            (bootstrap.clone(), "aa".to_string()),
            (bootstrap.replace("ws://", "file://"), "aa".repeat(32)),
        ] {
            assert!(matches!(
                app.enroll(&relay, &invite),
                Err(ApplicationError::Domain { .. })
            ));
            assert!(app.onboarding_status().unwrap().identity_id.is_none());
        }
        assert!(matches!(
            app.enroll(&bootstrap, &"aa".repeat(32)),
            Err(ApplicationError::Transport { .. })
        ));
        peer.join().unwrap();
        let saved = app.onboarding_status().unwrap();
        assert!(saved.identity_id.is_some());
        assert_eq!(saved.phase, Some(EnrollmentPhase::Redeeming));
        assert_eq!(saved.bootstrap.as_deref(), Some(bootstrap.as_str()));
        app.close();
        let reopened = Application::open(config.clone()).unwrap();
        assert_eq!(reopened.onboarding_status().unwrap(), saved);
        assert!(matches!(
            reopened.enroll(&bootstrap, &"bb".repeat(32)),
            Err(ApplicationError::Domain { .. })
        ));
        assert_eq!(reopened.onboarding_status().unwrap(), saved);
        reopened.close();
        // The GUI query reflects durable phases, including an already
        // completed profile, rather than persisting its own setup flag.
        let client = open_client(&config).unwrap();
        let mut progress = client.enrollment().unwrap().unwrap();
        progress.phase = EnrollmentPhase::Complete;
        client.enrollment_save(&progress).unwrap();
        drop(client);
        let reopened = Application::open(config).unwrap();
        let complete = reopened.onboarding_status().unwrap();
        assert_eq!(complete.phase, Some(EnrollmentPhase::Complete));
        assert_eq!(complete.identity_id, saved.identity_id);
        reopened.close();
        std::fs::remove_dir_all(profile).unwrap();
    }

    #[test]
    fn application_errors_identify_the_failed_operation() {
        let profile = std::env::temp_dir().join(format!(
            "arveil-errors-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let app = Application::open(ProfileConfig::unencrypted(&profile)).unwrap();
        let error = app
            .create_conversation("not-a-bootstrap", &["not-a-route"])
            .expect_err("invalid input must fail");
        assert_eq!(error.operation(), Some(Operation::CreateConversation));
        assert!(matches!(error, ApplicationError::Domain { .. }));
        assert_eq!(error.exit_code(), None);
        assert!(error.partial_result().changes.is_empty());
        assert!(error.partial_result().messages.is_empty());
    }

    #[tokio::test]
    async fn partial_results_keep_a_locally_accepted_message() {
        let receipt = MessageReceipt {
            group_id: vec![1],
            event_id: vec![2],
            kind: MessageKind::Text,
            local_acceptance: LocalAcceptance::PersistedToOutbox {
                envelopes: 1,
                peers_without_route: 0,
                revoked_devices: 0,
            },
        };
        let error = run_operation(Operation::SendMessage, async {
            // This is the boundary immediately after the atomic send
            // unit commits and immediately before publication.
            record_message(receipt.clone(), 7);
            Err::<(), _>(CliError::Transport("publication failed".into()))
        })
        .await
        .expect_err("publication must fail");
        let partial = error.partial_result();
        assert_eq!(partial.messages, vec![receipt.clone()]);
        assert_eq!(
            partial.changes,
            vec![StateChange::MessageQueued { receipt, epoch: 7 }]
        );
        assert!(matches!(error, ApplicationError::Transport { .. }));
    }

    #[test]
    fn a_second_session_over_one_profile_is_refused_and_sharing_is_explicit() {
        let profile = std::env::temp_dir().join(format!(
            "arveil-executor-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let first = Application::open(ProfileConfig::unencrypted(&profile)).unwrap();
        // Another spelling of the same directory is the same profile, and a
        // second configuration must not silently inherit the first one.
        let again = Application::open(ProfileConfig::unencrypted(profile.join("child").join("..")));
        assert!(matches!(
            again,
            Err(ApplicationOpenError::AlreadyOpen { .. })
        ));
        let shared = first.clone();
        assert!(Arc::ptr_eq(&first.executor, &shared.executor));

        // Closing releases the profile, and reopening validates again.
        first.close();
        let reopened = Application::open(ProfileConfig::unencrypted(&profile))
            .expect("a closed profile opens again");
        reopened.close();
        std::fs::remove_dir_all(profile).ok();
    }

    #[test]
    fn a_key_of_the_wrong_shape_never_reaches_storage() {
        let profile = std::env::temp_dir().join("arveil-key-shape");
        assert!(matches!(
            ProfileConfig::encrypted(&profile, "not-hexadecimal"),
            Err(ApplicationOpenError::BadKey)
        ));
        assert!(matches!(
            ProfileConfig::encrypted(&profile, "a".repeat(63)),
            Err(ApplicationOpenError::BadKey)
        ));
        assert!(!profile.exists(), "a rejected key creates nothing");
        let config = ProfileConfig::encrypted(&profile, "a".repeat(64)).expect("64 hex characters");
        assert!(config.is_encrypted());
        // The key stays out of anything that can be printed.
        let shown = format!("{config:?}");
        assert!(shown.contains("<set>") && !shown.contains(&"a".repeat(64)));
    }

    #[test]
    fn the_wrong_key_fails_when_the_profile_opens() {
        let profile = std::env::temp_dir().join(format!(
            "arveil-wrong-key-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::remove_dir_all(&profile).ok();
        let key = "b".repeat(64);
        let created = Application::open(ProfileConfig::encrypted(&profile, &key).unwrap())
            .expect("a new encrypted profile opens");
        created.close();

        let other = Application::open(ProfileConfig::encrypted(&profile, "c".repeat(64)).unwrap());
        assert!(
            matches!(other, Err(ApplicationOpenError::Unusable { .. })),
            "the wrong key must fail at open, not at the first command"
        );
        // The profile is still free, and its own key still opens it.
        Application::open(ProfileConfig::encrypted(&profile, &key).unwrap())
            .expect("the right key still opens the profile")
            .close();
        std::fs::remove_dir_all(profile).ok();
    }

    #[test]
    fn a_profile_from_a_newer_build_is_refused_at_open_and_left_free() {
        use arveil_core::schema::PROFILE_SCHEMA_VERSION;

        let profile = std::env::temp_dir().join(format!(
            "arveil-newer-schema-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::remove_dir_all(&profile).ok();
        Application::open(ProfileConfig::unencrypted(&profile))
            .expect("a new profile opens")
            .close();
        let set_version = |version: u32| {
            rusqlite::Connection::open(profile.join("client.db"))
                .unwrap()
                .pragma_update(None, "user_version", version)
                .unwrap();
        };
        set_version(PROFILE_SCHEMA_VERSION + 1);

        match Application::open(ProfileConfig::unencrypted(&profile)) {
            Err(ApplicationOpenError::ProfileTooNew {
                found, supported, ..
            }) => assert_eq!(
                (found, supported),
                (PROFILE_SCHEMA_VERSION + 1, PROFILE_SCHEMA_VERSION)
            ),
            Err(other) => panic!("expected a newer-profile refusal, got {other}"),
            Ok(_) => panic!("a newer profile must not open"),
        }
        // The refusal released the profile: once readable again it opens.
        set_version(PROFILE_SCHEMA_VERSION);
        Application::open(ProfileConfig::unencrypted(&profile))
            .expect("the profile is free after the refusal")
            .close();
        std::fs::remove_dir_all(profile).ok();
    }

    #[test]
    fn work_after_close_fails_instead_of_reopening_the_profile() {
        let profile = std::env::temp_dir().join(format!(
            "arveil-closed-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let app = Application::open(ProfileConfig::unencrypted(&profile)).unwrap();
        let clone = app.clone();
        app.close();
        // Idempotent, and a clone is closed too.
        app.close();
        let error = clone
            .conversations()
            .expect_err("a closed session accepts no work");
        assert!(matches!(error, ApplicationError::Internal { .. }));
        std::fs::remove_dir_all(profile).ok();
    }

    #[cfg(unix)]
    #[test]
    fn nonexistent_profile_below_a_symlink_has_one_canonical_executor() {
        use std::os::unix::fs::symlink;

        let root = std::env::temp_dir().join(format!(
            "arveil-symlink-executor-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let real_parent = root.join("real");
        let linked_parent = root.join("linked");
        std::fs::create_dir_all(&real_parent).unwrap();
        symlink(&real_parent, &linked_parent).unwrap();

        let through_link =
            Application::open(ProfileConfig::unencrypted(linked_parent.join("profile"))).unwrap();
        let through_real =
            Application::open(ProfileConfig::unencrypted(real_parent.join("profile")));
        assert!(matches!(
            through_real,
            Err(ApplicationOpenError::AlreadyOpen { .. })
        ));

        through_link.close();
        std::fs::remove_dir_all(root).ok();
    }

    /// Writes `count` events straight into a profile's event log, the way
    /// a conversation would, so paging can be exercised without a relay.
    fn record_events(profile: &Path, group: &[u8], kinds: &[(&str, &str)]) {
        let conn = SharedConn::open_file(&profile.join("client.db")).unwrap();
        let client = Client::open(conn).unwrap();
        let delivery = client.delivery().unwrap();
        for (kind, body) in kinds {
            let event_id = format!("{}-{body}", String::from_utf8_lossy(group)).into_bytes();
            delivery
                .record_event(group, &event_id, kind, body.as_bytes())
                .unwrap();
        }
    }

    #[tokio::test]
    async fn progress_reaches_a_subscriber_while_the_operation_still_runs() {
        let watchers = Arc::new(Subscribers::default());
        let subscription = watchers.subscribe();
        let seen = std::cell::RefCell::new(Vec::new());
        let result = WATCHERS
            .scope(
                (Operation::Sync, watchers.clone()),
                run_operation(Operation::Sync, async {
                    record_change(StateChange::EnvelopesPublished {
                        count: 2,
                        pending: false,
                    });
                    // Already delivered, with the operation still running.
                    seen.borrow_mut().push(subscription.try_recv());
                    record_change(StateChange::SyncCompleted {
                        fetched: 2,
                        new: 1,
                        acked: 2,
                        more: false,
                    });
                    seen.borrow_mut().push(subscription.try_recv());
                    Ok(())
                }),
            )
            .await
            .expect("the operation succeeds");

        let seen = seen.into_inner();
        assert!(matches!(
            seen[0],
            Some(ProgressEvent {
                sequence: 0,
                operation: Operation::Sync,
                kind: ProgressKind::EnvelopesPublished {
                    count: 2,
                    pending: false
                },
            })
        ));
        assert!(matches!(
            seen[1],
            Some(ProgressEvent {
                sequence: 1,
                kind: ProgressKind::Synced {
                    fetched: 2,
                    new: 1,
                    acked: 2
                },
                ..
            })
        ));
        // Progress does not replace the durable answer.
        assert_eq!(result.changes.len(), 2);
        assert!(subscription.try_recv().is_none());
    }

    #[tokio::test]
    async fn a_subscriber_that_falls_behind_is_told_what_it_lost() {
        let watchers = Arc::new(Subscribers::default());
        let subscription = watchers.subscribe();
        let overflow = 5;
        let result = WATCHERS
            .scope(
                (Operation::Sync, watchers.clone()),
                run_operation(Operation::Sync, async {
                    for count in 0..WATCH_CAPACITY + overflow {
                        record_change(StateChange::EnvelopesPublished {
                            count,
                            pending: false,
                        });
                    }
                    Ok(())
                }),
            )
            .await
            .expect("the operation succeeds");

        // Nothing was lost from the durable result, whatever the subscriber
        // managed to keep up with.
        assert_eq!(result.changes.len(), WATCH_CAPACITY + overflow);

        let mut received = Vec::new();
        while let Some(event) = subscription.try_recv() {
            received.push(event);
        }
        assert_eq!(received.len(), WATCH_CAPACITY);
        // Draining made room, so the next publication carries the gap.
        WATCHERS
            .scope(
                (Operation::Sync, watchers.clone()),
                run_operation(Operation::Sync, async {
                    record_change(StateChange::SyncCompleted {
                        fetched: 0,
                        new: 0,
                        acked: 0,
                        more: false,
                    });
                    Ok(())
                }),
            )
            .await
            .expect("the operation succeeds");
        let gap = subscription.try_recv().expect("a gap is reported");
        assert!(
            matches!(gap.kind, ProgressKind::Gap { dropped } if dropped == overflow),
            "expected {overflow} dropped events, got {:?}",
            gap.kind
        );
        assert!(matches!(
            subscription.try_recv().map(|event| event.kind),
            Some(ProgressKind::Synced { .. })
        ));
    }

    #[tokio::test]
    async fn dropping_a_subscription_unsubscribes() {
        let watchers = Arc::new(Subscribers::default());
        let subscription = watchers.subscribe();
        assert_eq!(watchers.inner.lock().unwrap().len(), 1);
        drop(subscription);
        WATCHERS
            .scope(
                (Operation::Sync, watchers.clone()),
                run_operation(Operation::Sync, async {
                    record_change(StateChange::SyncCompleted {
                        fetched: 0,
                        new: 0,
                        acked: 0,
                        more: false,
                    });
                    Ok(())
                }),
            )
            .await
            .expect("the operation succeeds");
        assert!(
            watchers.inner.lock().unwrap().is_empty(),
            "a gone subscriber is forgotten at the next publication"
        );
    }

    #[test]
    fn history_pages_do_not_shift_when_events_arrive_between_them() {
        let profile = std::env::temp_dir().join(format!(
            "arveil-paging-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::remove_dir_all(&profile).ok();
        std::fs::create_dir_all(&profile).unwrap();
        let group = b"g".to_vec();
        record_events(
            &profile,
            &group,
            &[
                ("message", "one"),
                ("message", "two"),
                ("message", "three"),
                ("message", "four"),
            ],
        );

        let app = Application::open(ProfileConfig::unencrypted(&profile)).unwrap();
        let newest = app.history_page(&group, None, 2).unwrap();
        let bodies = |page: &HistoryPage| {
            page.events
                .iter()
                .map(|event| String::from_utf8_lossy(&event.body).into_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(bodies(&newest), vec!["three", "four"]);
        let next = newest.next.expect("an older page exists");

        // Two more events land while the caller is still reading backwards.
        record_events(&profile, &group, &[("message", "five"), ("message", "six")]);

        let older = app.history_page(&group, Some(next), 2).unwrap();
        assert_eq!(
            bodies(&older),
            vec!["one", "two"],
            "a page shifted under the reader"
        );
        assert!(older.next.is_none(), "the conversation starts here");

        // The new events are where a fresh read from the top finds them.
        let fresh = app.history_page(&group, None, 2).unwrap();
        assert_eq!(bodies(&fresh), vec!["five", "six"]);

        // The cap holds whatever the caller asks for.
        let capped = app
            .history_page(&group, None, MAX_HISTORY_PAGE * 10)
            .unwrap();
        assert_eq!(capped.events.len(), 6);
        assert!(capped.next.is_none());

        app.close();
        std::fs::remove_dir_all(profile).ok();
    }

    fn search_profile(name: &str) -> PathBuf {
        let profile = std::env::temp_dir().join(format!(
            "arveil-search-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::remove_dir_all(&profile).ok();
        std::fs::create_dir_all(&profile).unwrap();
        profile
    }

    fn texts(page: &HistoryPage) -> Vec<String> {
        page.events
            .iter()
            .map(|event| String::from_utf8_lossy(&event.body).into_owned())
            .collect()
    }

    #[test]
    fn search_finds_text_newest_first_ignoring_case_and_accents() {
        let profile = search_profile("match");
        let group = b"g".to_vec();
        record_events(
            &profile,
            &group,
            &[
                ("received", "¿Quién trae el POSTRE?"),
                ("sent", "yo llevo el postre de Lucía"),
                ("received", "vale"),
                ("devices-changed", "postre"),
                ("sent-file", "postre.pdf"),
                ("received", "¿y el póstre para Lucia?"),
            ],
        );
        record_events(&profile, b"other", &[("received", "postre en otro grupo")]);
        let app = Application::open(ProfileConfig::unencrypted(&profile)).unwrap();

        let found = app.search_history(&group, "  Postre ", None, 10).unwrap();
        assert_eq!(
            texts(&found),
            vec![
                "¿y el póstre para Lucia?",
                "yo llevo el postre de Lucía",
                "¿Quién trae el POSTRE?",
            ],
            "text messages of this conversation only, newest first"
        );
        assert!(found.next.is_none(), "the whole conversation was read");

        let lucia = app.search_history(&group, "lucia", None, 10).unwrap();
        assert_eq!(lucia.events.len(), 2, "accents fold both ways");

        // A limit stops early and says where to continue.
        let first = app.search_history(&group, "postre", None, 1).unwrap();
        assert_eq!(texts(&first), vec!["¿y el póstre para Lucia?"]);
        let rest = app
            .search_history(&group, "postre", first.next, 10)
            .unwrap();
        assert_eq!(rest.events.len(), 2);

        assert!(
            app.search_history(&group, "   ", None, 10)
                .unwrap()
                .events
                .is_empty()
        );
        app.close();
        std::fs::remove_dir_all(profile).ok();
    }

    #[test]
    fn a_search_reads_a_bounded_number_of_events_per_call() {
        let profile = search_profile("bounded");
        let group = b"g".to_vec();
        let filler: Vec<String> = (0..MAX_SEARCH_SCAN + 10)
            .map(|i| format!("filler {i}"))
            .collect();
        let mut events = vec![("received", "the needle is here")];
        events.extend(filler.iter().map(|body| ("received", body.as_str())));
        record_events(&profile, &group, &events);
        let app = Application::open(ProfileConfig::unencrypted(&profile)).unwrap();

        let first = app.search_history(&group, "needle", None, 10).unwrap();
        assert!(
            first.events.is_empty(),
            "the match lies beyond one call's reach"
        );
        let next = first.next.expect("the search says where it stopped");
        let second = app
            .search_history(&group, "needle", Some(next), 10)
            .unwrap();
        assert_eq!(texts(&second), vec!["the needle is here"]);
        assert!(second.next.is_none());
        app.close();
        std::fs::remove_dir_all(profile).ok();
    }

    #[test]
    fn a_panic_ends_the_session_and_leaves_the_profile_openable() {
        let profile = std::env::temp_dir().join(format!(
            "arveil-panic-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::remove_dir_all(&profile).ok();
        std::fs::create_dir_all(&profile).unwrap();

        let app = Application::open(ProfileConfig::unencrypted(&profile)).unwrap();
        // The probe writes inside a transaction and then panics.
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let failed = app
            .execute(ClientCommand::PanicProbe)
            .expect_err("the probe always fails");
        std::panic::set_hook(previous);
        assert!(
            matches!(failed, ApplicationError::Panicked { .. }),
            "expected a recognizable failure, got {failed:?}"
        );

        // The session is over: nothing else runs on it, and it says so
        // rather than answering from state nobody described.
        let after = app
            .conversations()
            .expect_err("a poisoned session accepts no work");
        assert!(matches!(after, ApplicationError::Panicked { .. }));

        // Closing releases the profile, and what the panic was writing is
        // not there: the transaction rolled back on the way out.
        app.close();
        let reopened = Application::open(ProfileConfig::unencrypted(&profile))
            .expect("the profile opens again");
        assert!(reopened.conversations().unwrap().is_empty());
        let conn = SharedConn::open_file(&profile.join("client.db")).unwrap();
        assert_eq!(
            conn.count("events").unwrap(),
            0,
            "a half written row survived"
        );
        reopened.close();
        std::fs::remove_dir_all(profile).ok();
    }

    #[test]
    fn work_queued_behind_a_panic_is_answered() {
        let profile = std::env::temp_dir().join(format!(
            "arveil-panic-queue-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::remove_dir_all(&profile).ok();
        std::fs::create_dir_all(&profile).unwrap();
        let app = Application::open(ProfileConfig::unencrypted(&profile)).unwrap();

        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let panicking = app.clone();
        let probe = std::thread::spawn(move || panicking.execute(ClientCommand::PanicProbe));
        assert!(matches!(
            probe.join().unwrap(),
            Err(ApplicationError::Panicked { .. })
        ));
        std::panic::set_hook(previous);

        // Everything that follows is answered, not left waiting.
        for _ in 0..4 {
            assert!(matches!(
                app.conversations(),
                Err(ApplicationError::Panicked { .. })
            ));
        }
        app.close();
        std::fs::remove_dir_all(profile).ok();
    }

    #[test]
    fn a_saturated_profile_refuses_work_and_still_answers_queries() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let (profile, bootstrap, app) = enrolled_test_application("saturated", &url);
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let relay = std::thread::spawn(move || {
            // Accept and answer nothing, so the syncs stay in flight.
            let mut held = Vec::new();
            while release_rx.try_recv().is_err() {
                listener.set_nonblocking(true).unwrap();
                if let Ok((socket, _)) = listener.accept() {
                    held.push(socket);
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        });

        let syncs: Vec<_> = (0..MAX_ACTIVE_SYNCS)
            .map(|_| {
                let syncing = app.clone();
                let bootstrap = bootstrap.clone();
                std::thread::spawn(move || syncing.sync(&bootstrap))
            })
            .collect();

        // Wait for both to be admitted rather than for a clock to pass.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.executor.active.syncs.load(Ordering::Acquire) < MAX_ACTIVE_SYNCS {
            assert!(std::time::Instant::now() < deadline, "syncs never started");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        let refused = app
            .sync(&bootstrap)
            .expect_err("a third sync must not be admitted");
        assert!(
            matches!(
                refused,
                ApplicationError::Busy {
                    operation: Operation::Sync,
                    active
                } if active == MAX_ACTIVE_SYNCS
            ),
            "expected a typed refusal, got {refused:?}"
        );
        assert!(refused.partial_result().changes.is_empty());

        // A local query is not held behind the saturated kind.
        let before = std::time::Instant::now();
        assert!(app.conversations().unwrap().is_empty());
        assert!(
            before.elapsed() < std::time::Duration::from_secs(1),
            "a query waited behind saturated syncs"
        );

        release_tx.send(()).unwrap();
        relay.join().unwrap();
        for sync in syncs {
            assert!(sync.join().unwrap().is_err());
        }
        // Slots come back when the work finishes, not when a caller leaves.
        // The reply wakes the caller just before the executor releases its
        // admission. Joining callers does not join that executor future.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.executor.active.syncs.load(Ordering::Acquire) != 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "sync slots never freed"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(app.executor.active.syncs.load(Ordering::Acquire), 0);
        app.close();
        std::fs::remove_dir_all(profile).ok();
    }

    #[test]
    fn silent_relay_does_not_block_local_history() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let (profile, bootstrap, app) = enrolled_test_application("silent-relay", &url);
        let syncing = app.clone();
        let (accepted_tx, accepted_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let silent_peer = std::thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            accepted_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            drop(socket);
        });
        let sync = std::thread::spawn(move || syncing.sync(&bootstrap));
        accepted_rx.recv().unwrap();

        let before = std::time::Instant::now();
        assert!(app.history().unwrap().is_empty());
        assert!(
            before.elapsed() < std::time::Duration::from_secs(1),
            "local history waited behind a silent relay"
        );

        release_tx.send(()).unwrap();
        silent_peer.join().unwrap();
        assert!(matches!(
            sync.join().unwrap(),
            Err(ApplicationError::Transport { .. })
        ));
        drop(app);
        std::fs::remove_dir_all(profile).ok();
    }

    #[test]
    fn overlapping_sync_requests_never_run_together() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let (profile, bootstrap, app) = enrolled_test_application("sync-single-flight", &url);
        let (accepted_tx, accepted_rx) = mpsc::channel();
        let (inspect_tx, inspect_rx) = mpsc::channel();
        let (overlap_tx, overlap_rx) = mpsc::channel();
        let server = std::thread::spawn(move || {
            let (first, _) = listener.accept().unwrap();
            accepted_tx.send(()).unwrap();
            inspect_rx.recv().unwrap();
            listener.set_nonblocking(true).unwrap();
            let overlapping = match listener.accept() {
                Ok((second, _)) => {
                    drop(second);
                    true
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => false,
                Err(error) => panic!("second accept failed: {error}"),
            };
            overlap_tx.send(overlapping).unwrap();
            drop(first);
            if !overlapping {
                listener.set_nonblocking(false).unwrap();
                let (second, _) = listener.accept().unwrap();
                drop(second);
            }
        });

        let submit_sync = || {
            let (reply, result) = mpsc::sync_channel(1);
            app.executor
                .submit(Request {
                    command: ClientCommand::Sync {
                        bootstrap: bootstrap.clone(),
                    },
                    reply,
                })
                .expect("executor accepts work");
            result
        };
        let first = submit_sync();
        accepted_rx.recv().unwrap();
        let second = submit_sync();
        // FIFO delivery guarantees the executor has observed the second sync
        // before it services this later local query.
        assert!(app.history().unwrap().is_empty());
        inspect_tx.send(()).unwrap();
        assert!(!overlap_rx.recv().unwrap(), "two syncs opened concurrently");

        assert!(matches!(
            first.recv().unwrap(),
            Err(ApplicationError::Transport { .. })
        ));
        assert!(matches!(
            second.recv().unwrap(),
            Err(ApplicationError::Transport { .. })
        ));
        server.join().unwrap();
        drop(app);
        std::fs::remove_dir_all(profile).ok();
    }

    fn pairing_test_profile(label: &str, expires_at: u64) -> (PathBuf, Application, Vec<u8>) {
        let profile = std::env::temp_dir().join(format!(
            "arveil-{label}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let client = open_client(&ProfileConfig::unencrypted(&profile)).unwrap();
        client.device_pending_new().unwrap();
        let session_id = label.as_bytes().to_vec();
        client
            .pairing_session_start(&session_id, "test-code", expires_at)
            .unwrap();
        client
            .pairing_session_ready(
                &session_id,
                "1234-5678",
                b"credential",
                b"manifest",
                b"root",
            )
            .unwrap();
        drop(client);
        let app = Application::open(ProfileConfig::unencrypted(&profile)).unwrap();
        (profile, app, session_id)
    }

    #[test]
    fn pairing_cancellation_clears_only_the_named_session() {
        let (profile, app, session_id) = pairing_test_profile("pair-cancel", u64::MAX);
        let wrong = app.cancel_pairing(b"another-session").unwrap_err();
        assert!(matches!(wrong, ApplicationError::Domain { .. }));
        assert!(
            open_client(&ProfileConfig::unencrypted(&profile))
                .unwrap()
                .pairing_session(&session_id)
                .unwrap()
                .is_some()
        );

        let cancelled = app.cancel_pairing(&session_id).unwrap();
        assert!(cancelled.operation.changes.iter().any(|change| matches!(
            change,
            StateChange::PairingCancelled { session_id: cancelled } if cancelled == &session_id
        )));
        assert!(
            open_client(&ProfileConfig::unencrypted(&profile))
                .unwrap()
                .pairing_session(&session_id)
                .unwrap()
                .is_none()
        );
        drop(app);
        std::fs::remove_dir_all(profile).ok();
    }

    #[test]
    fn expired_pairing_is_removed_before_a_grant_can_be_applied() {
        let (profile, app, session_id) = pairing_test_profile("pair-expired", 1);
        let error = app
            .confirm_pairing("not-even-a-bootstrap", &session_id, "1234-5678")
            .unwrap_err();
        let partial = error.partial_result();
        assert!(matches!(error, ApplicationError::Domain { .. }));
        assert!(partial.changes.iter().any(|change| matches!(
            change,
            StateChange::PairingExpired { session_id: expired } if expired == &session_id
        )));
        assert!(
            open_client(&ProfileConfig::unencrypted(&profile))
                .unwrap()
                .pairing_session(&session_id)
                .unwrap()
                .is_none()
        );
        drop(app);
        std::fs::remove_dir_all(profile).ok();
    }

    #[test]
    fn incorrect_pairing_confirmation_is_rejected_for_the_exact_session() {
        let (profile, app, session_id) = pairing_test_profile("pair-wrong-code", u64::MAX);
        let wrong_session = app
            .confirm_pairing("not-even-a-bootstrap", b"another-session", "1234-5678")
            .unwrap_err();
        assert!(matches!(wrong_session, ApplicationError::Domain { .. }));

        let wrong_code = app
            .confirm_pairing("not-even-a-bootstrap", &session_id, "9999-9999")
            .unwrap_err();
        assert!(matches!(wrong_code, ApplicationError::Domain { .. }));
        assert!(
            open_client(&ProfileConfig::unencrypted(&profile))
                .unwrap()
                .pairing_session(&session_id)
                .unwrap()
                .is_some()
        );
        drop(app);
        std::fs::remove_dir_all(profile).ok();
    }

    struct PairingTestRealm {
        realm_id: Vec<u8>,
        noise: arveil_core::channel::StaticKeypair,
        signing: ed25519_dalek::SigningKey,
        url: String,
    }

    impl PairingTestRealm {
        fn new(url: String) -> Self {
            Self {
                realm_id: vec![7; 32],
                noise: arveil_core::channel::StaticKeypair::generate().unwrap(),
                signing: ed25519_dalek::SigningKey::from_bytes(&[9; 32]),
                url,
            }
        }

        fn bootstrap(&self) -> String {
            format!(
                "arveil-bootstrap:v0:{}:{}:{}:{}",
                hex::encode(&self.realm_id),
                hex::encode(self.signing.verifying_key().as_bytes()),
                hex::encode(&self.noise.public),
                self.url,
            )
        }

        fn signed_endpoints(&self) -> Vec<u8> {
            let list = arveil_core::channel::endpoints::RealmEndpointList {
                version: arveil_core::channel::endpoints::VERSION,
                realm_id: self.realm_id.clone(),
                sequence: 1,
                realm_noise_public_key: self.noise.public.clone(),
                endpoints: vec![arveil_core::channel::endpoints::Endpoint {
                    kind: "test".into(),
                    url: self.url.clone(),
                    priority: 0,
                }],
            };
            arveil_core::signed::sign_value(
                arveil_core::channel::endpoints::CONTEXT,
                &list,
                &self.signing,
            )
            .unwrap()
        }
    }

    #[derive(Default)]
    struct PublicationProbe {
        batches: std::sync::Mutex<Vec<Vec<Vec<u8>>>>,
        lose_first_ack: AtomicBool,
        inventory: std::sync::Mutex<std::collections::HashSet<Vec<u8>>>,
        consumed: AtomicUsize,
    }

    async fn serve_completion_connection(
        socket: tokio::net::TcpStream,
        realm: arveil_core::channel::StaticKeypair,
        realm_id: Vec<u8>,
        signed_endpoints: Vec<u8>,
        mailbox_creates: Arc<AtomicUsize>,
        publication: Option<Arc<PublicationProbe>>,
    ) {
        use arveil_core::channel::codec::{Frame, Payload};
        use tokio_tungstenite::tungstenite::Message;

        let mut websocket = tokio_tungstenite::accept_async(socket).await.unwrap();
        let message_1 = loop {
            match websocket.next().await.unwrap().unwrap() {
                Message::Binary(bytes) => break bytes,
                _ => continue,
            }
        };
        let mut responder = arveil_core::channel::Responder::new(
            &realm,
            &arveil_core::channel::prologue(&realm_id),
        )
        .unwrap();
        responder.read_message_1(&message_1).unwrap();
        let (message_2, transport) = responder.write_message_2().unwrap();
        websocket
            .send(Message::Binary(message_2.into()))
            .await
            .unwrap();
        let mut channel = arveil_core::channel::Channel::new(transport);

        while let Some(message) = websocket.next().await {
            let Ok(Message::Binary(bytes)) = message else {
                continue;
            };
            let Some(request) = channel.open(&bytes).unwrap() else {
                continue;
            };
            let reply = match request.payload {
                Payload::EndpointListGet => Payload::EndpointList {
                    signed: signed_endpoints.clone(),
                },
                Payload::MailboxCreate { .. } => {
                    let number = mailbox_creates.fetch_add(1, Ordering::SeqCst) + 1;
                    // Keep the network step open long enough for a second
                    // confirmation to reach the executor and wait behind it.
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    Payload::MailboxCreated {
                        mailbox_id: vec![number as u8; 16],
                        read_capability: vec![number as u8 + 10; 32],
                        write_capability: vec![number as u8 + 20; 32],
                    }
                }
                Payload::KeyPackagesStatus => Payload::KeyPackagesAvailable {
                    count: publication.as_ref().map_or(0, |probe| {
                        probe
                            .inventory
                            .lock()
                            .unwrap()
                            .len()
                            .saturating_sub(probe.consumed.load(Ordering::SeqCst))
                            as u32
                    }),
                },
                Payload::KeyPackagesPublish { key_packages } => {
                    if let Some(probe) = &publication {
                        probe
                            .inventory
                            .lock()
                            .unwrap()
                            .extend(key_packages.iter().map(|p| p.to_vec()));
                        probe
                            .batches
                            .lock()
                            .unwrap()
                            .push(key_packages.into_iter().map(|p| p.into_vec()).collect());
                        if probe.lose_first_ack.swap(false, Ordering::SeqCst) {
                            return;
                        }
                    }
                    Payload::Ack
                }
                other => panic!("unexpected completion request: {other:?}"),
            };
            let response = Frame {
                id: request.id,
                payload: reply,
            };
            for bytes in channel.seal(&response).unwrap() {
                if websocket.send(Message::Binary(bytes.into())).await.is_err() {
                    return;
                }
            }
        }
    }

    fn start_completion_relay(
        listener: std::net::TcpListener,
        realm: &PairingTestRealm,
        drop_first: usize,
    ) -> (
        Arc<AtomicUsize>,
        tokio::sync::oneshot::Sender<()>,
        std::thread::JoinHandle<()>,
    ) {
        start_completion_relay_with_publication(listener, realm, drop_first, None)
    }

    fn start_completion_relay_with_publication(
        listener: std::net::TcpListener,
        realm: &PairingTestRealm,
        drop_first: usize,
        publication: Option<Arc<PublicationProbe>>,
    ) -> (
        Arc<AtomicUsize>,
        tokio::sync::oneshot::Sender<()>,
        std::thread::JoinHandle<()>,
    ) {
        listener.set_nonblocking(true).unwrap();
        let realm_noise = realm.noise.clone();
        let realm_id = realm.realm_id.clone();
        let signed_endpoints = realm.signed_endpoints();
        let mailbox_creates = Arc::new(AtomicUsize::new(0));
        let server_count = mailbox_creates.clone();
        let (shutdown_tx, mut shutdown_rx) = tokio::sync::oneshot::channel();
        let server = std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async move {
                    let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                    let mut connections = Vec::new();
                    let mut accepted = 0usize;
                    loop {
                        tokio::select! {
                            _ = &mut shutdown_rx => break,
                            incoming = listener.accept() => {
                                let (socket, _) = incoming.unwrap();
                                accepted += 1;
                                if accepted <= drop_first {
                                    drop(socket);
                                    continue;
                                }
                                connections.push(tokio::spawn(serve_completion_connection(
                                    socket,
                                    realm_noise.clone(),
                                    realm_id.clone(),
                                    signed_endpoints.clone(),
                                    server_count.clone(),
                                    publication.clone(),
                                )));
                            }
                        }
                    }
                    for connection in connections {
                        connection.await.unwrap();
                    }
                });
        });
        (mailbox_creates, shutdown_tx, server)
    }

    #[derive(Serialize)]
    struct TestLinkGrant {
        #[serde(with = "serde_bytes")]
        credential: Vec<u8>,
        #[serde(with = "serde_bytes")]
        manifest: Vec<u8>,
        #[serde(with = "serde_bytes")]
        root_public: Vec<u8>,
    }

    fn valid_pairing_test_profile(
        label: &str,
        realm: &PairingTestRealm,
    ) -> (PathBuf, Application, Vec<u8>, String, String, String) {
        let profile = std::env::temp_dir().join(format!(
            "arveil-{label}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let new_client = open_client(&ProfileConfig::unencrypted(&profile)).unwrap();
        let new_device = new_client.device_pending_new().unwrap();

        let admin = Client::open(SharedConn::open_in_memory().unwrap()).unwrap();
        let root = admin.identity_new().unwrap();
        let test_now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        admin.device_new(test_now).unwrap();
        let (credential, manifest) = admin
            .device_authorize(&new_device.keys.public(), test_now)
            .unwrap();
        let bootstrap = realm.bootstrap();
        let mut session_id = label.as_bytes().to_vec();
        session_id.resize(16, 0);
        let code = arveil_core::pairing::PairingCode {
            realm_id: realm.realm_id.clone(),
            pair_id: session_id.clone(),
            capability: vec![8; 32],
            static_public: new_device.keys.transport_noise.public,
        }
        .to_string_code();
        new_client
            .pairing_session_start(&session_id, &code, u64::MAX)
            .unwrap();
        new_client
            .pairing_session_ready(
                &session_id,
                "1234-5678",
                &credential,
                &manifest,
                root.public().as_bytes(),
            )
            .unwrap();
        drop(new_client);
        let encoded_grant = arveil_core::signed::canonical(&TestLinkGrant {
            credential,
            manifest,
            root_public: root.public().as_bytes().to_vec(),
        })
        .unwrap();
        (
            profile.clone(),
            Application::open(ProfileConfig::unencrypted(&profile)).unwrap(),
            session_id,
            bootstrap,
            "1234-5678".into(),
            format!("arveil-link-grant:v0:{}", hex::encode(encoded_grant)),
        )
    }

    #[test]
    fn pairing_confirmation_resumes_after_network_failure_without_reapplying_the_grant() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let realm = PairingTestRealm::new(url);
        let (mailbox_creates, shutdown, server) = start_completion_relay(listener, &realm, 1);
        let (profile, app, session_id, bootstrap, sas, _) =
            valid_pairing_test_profile("pair-resume", &realm);

        let first = app
            .confirm_pairing(&bootstrap, &session_id, &sas)
            .unwrap_err();
        assert!(
            matches!(first, ApplicationError::Transport { .. }),
            "unexpected first result: {first:?}"
        );
        let client = open_client(&ProfileConfig::unencrypted(&profile)).unwrap();
        let identity_id = client.identity_id().unwrap().unwrap();
        assert_eq!(
            client.pairing_completion_phase(&session_id).unwrap(),
            Some(PairingCompletionPhase::RealmSaved)
        );
        drop(client);

        let second = app.confirm_pairing(&bootstrap, &session_id, &sas).unwrap();
        assert!(
            second
                .operation
                .changes
                .iter()
                .all(|change| !matches!(change, StateChange::DeviceLinked { .. }))
        );
        assert_eq!(
            open_client(&ProfileConfig::unencrypted(&profile))
                .unwrap()
                .identity_id()
                .unwrap(),
            Some(identity_id)
        );
        let client = open_client(&ProfileConfig::unencrypted(&profile)).unwrap();
        assert_eq!(
            client.pairing_completion_phase(&session_id).unwrap(),
            Some(PairingCompletionPhase::Complete)
        );
        assert_eq!(
            client.mailbox_own().unwrap().unwrap().mailbox_id,
            second.value.mailbox_id
        );
        assert_eq!(mailbox_creates.load(Ordering::SeqCst), 1);
        assert!(!second.value.route.is_empty());
        shutdown.send(()).unwrap();
        server.join().unwrap();
        drop(app);
        std::fs::remove_dir_all(profile).ok();
    }

    #[test]
    fn overlapping_pairing_confirmations_share_one_mailbox_and_route() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let realm = PairingTestRealm::new(url);
        let (mailbox_creates, shutdown, server) = start_completion_relay(listener, &realm, 0);
        let (profile, app, session_id, bootstrap, sas, _) =
            valid_pairing_test_profile("pair-single-finalizer", &realm);
        let barrier = Arc::new(std::sync::Barrier::new(3));
        let confirm = |application: Application, barrier: Arc<std::sync::Barrier>| {
            let bootstrap = bootstrap.clone();
            let session_id = session_id.clone();
            let sas = sas.clone();
            std::thread::spawn(move || {
                barrier.wait();
                application.confirm_pairing(&bootstrap, &session_id, &sas)
            })
        };
        let first = confirm(app.clone(), barrier.clone());
        let second = confirm(app.clone(), barrier.clone());
        barrier.wait();

        let first = first.join().unwrap().unwrap().value;
        let second = second.join().unwrap().unwrap().value;
        assert_eq!(first.mailbox_id, second.mailbox_id);
        assert_eq!(first.route, second.route);
        assert_eq!(first.endpoint_sequence, second.endpoint_sequence);
        assert_eq!(mailbox_creates.load(Ordering::SeqCst), 1);
        let client = open_client(&ProfileConfig::unencrypted(&profile)).unwrap();
        assert_eq!(
            client.pairing_completion_phase(&session_id).unwrap(),
            Some(PairingCompletionPhase::Complete)
        );
        assert_eq!(
            client.mailbox_own().unwrap().unwrap().mailbox_id,
            first.mailbox_id
        );

        shutdown.send(()).unwrap();
        server.join().unwrap();
        drop(app);
        std::fs::remove_dir_all(profile).ok();
    }

    #[test]
    fn replenishment_retries_after_restart_without_reviving_consumed_packages() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let realm = PairingTestRealm::new(format!(
            "ws://{}/v1/channel",
            listener.local_addr().unwrap()
        ));
        let probe = Arc::new(PublicationProbe::default());
        let (_, stop, server) =
            start_completion_relay_with_publication(listener, &realm, 0, Some(probe.clone()));
        let (directory, app, _, bootstrap, _, grant) =
            valid_pairing_test_profile("replenish-retry", &realm);
        app.complete_link(&bootstrap, &grant).unwrap();
        assert_eq!(
            app.key_package_supply().unwrap().level,
            KeyPackageLevel::Unknown
        );
        assert_eq!(app.check_key_packages().unwrap().available, Some(5));
        probe.consumed.store(5, Ordering::SeqCst);
        assert_eq!(
            app.check_key_packages().unwrap().level,
            KeyPackageLevel::Empty
        );
        probe.lose_first_ack.store(true, Ordering::SeqCst);
        assert!(matches!(
            app.replenish_key_packages(),
            Err(ApplicationError::Transport { .. })
        ));
        assert!(app.key_package_supply().unwrap().publication_pending);
        assert_eq!(probe.inventory.lock().unwrap().len(), 15);
        // Every package of the lost-ACK batch is claimed before retry.
        probe.consumed.store(15, Ordering::SeqCst);
        app.close();
        let app = Application::open(ProfileConfig::unencrypted(&directory)).unwrap();
        assert!(app.key_package_supply().unwrap().publication_pending);
        let retried = app.replenish_key_packages().unwrap();
        assert_eq!(retried.level, KeyPackageLevel::Empty);
        assert!(!retried.publication_pending);
        let batches = probe.batches.lock().unwrap();
        assert_eq!(batches[1], batches[2]);
        drop(batches);
        assert_eq!(probe.inventory.lock().unwrap().len(), 15);
        // A new operation can now replenish with fresh keys. Equivalent
        // overlapping calls serialize and do not publish twice.
        let other = app.clone();
        let concurrent = std::thread::spawn(move || other.replenish_key_packages().unwrap());
        assert_eq!(app.replenish_key_packages().unwrap().available, Some(10));
        assert_eq!(concurrent.join().unwrap().available, Some(10));
        assert_eq!(probe.inventory.lock().unwrap().len(), 25);
        assert_eq!(probe.batches.lock().unwrap().len(), 4);
        app.close();
        let _ = stop.send(());
        server.join().unwrap();
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn lost_key_package_ack_reuses_the_batch_after_profile_restart() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let realm = PairingTestRealm::new(format!("ws://{}", listener.local_addr().unwrap()));
        let probe = Arc::new(PublicationProbe::default());
        probe.lose_first_ack.store(true, Ordering::SeqCst);
        let (_, shutdown, server) =
            start_completion_relay_with_publication(listener, &realm, 0, Some(probe.clone()));
        let (profile, app, _, bootstrap, _, grant) =
            valid_pairing_test_profile("key-package-ack", &realm);
        assert!(matches!(
            app.complete_link(&bootstrap, &grant),
            Err(ApplicationError::Transport { .. })
        ));
        // All five keys are claimed before the lost ACK is retried.
        probe.consumed.store(5, Ordering::SeqCst);
        app.close();
        let app = Application::open(ProfileConfig::unencrypted(&profile)).unwrap();
        app.complete_link(&bootstrap, &grant).unwrap();
        // Direct-grant completion reports AlreadyLinked after success;
        // it must still leave the initial batch untouched.
        assert!(matches!(
            app.complete_link(&bootstrap, &grant),
            Err(ApplicationError::Domain { .. })
        ));
        let batches = probe.batches.lock().unwrap();
        assert_eq!(batches.len(), 2, "a completed retry publishes nothing");
        assert_eq!(batches[0].len(), 5);
        assert_eq!(
            batches[0], batches[1],
            "a lost ACK must not generate new keys"
        );
        drop(batches);
        app.close();
        shutdown.send(()).unwrap();
        server.join().unwrap();
        std::fs::remove_dir_all(profile).unwrap();
    }

    #[test]
    fn direct_grant_completion_resumes_after_network_failure() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let realm = PairingTestRealm::new(url);
        let (mailbox_creates, shutdown, server) = start_completion_relay(listener, &realm, 1);
        let (profile, app, _, bootstrap, _, grant) =
            valid_pairing_test_profile("grant-resume", &realm);

        let first = app.complete_link(&bootstrap, &grant).unwrap_err();
        assert!(matches!(first, ApplicationError::Transport { .. }));
        assert_eq!(
            open_client(&ProfileConfig::unencrypted(&profile))
                .unwrap()
                .link_completion_phase()
                .unwrap(),
            Some(PairingCompletionPhase::RealmSaved)
        );

        let completed = app.complete_link(&bootstrap, &grant).unwrap().value;
        let client = open_client(&ProfileConfig::unencrypted(&profile)).unwrap();
        assert_eq!(
            client.link_completion_phase().unwrap(),
            Some(PairingCompletionPhase::Complete)
        );
        assert_eq!(
            client.mailbox_own().unwrap().unwrap().mailbox_id,
            completed.mailbox_id
        );
        assert_eq!(mailbox_creates.load(Ordering::SeqCst), 1);
        assert!(!completed.route.is_empty());

        shutdown.send(()).unwrap();
        server.join().unwrap();
        drop(app);
        std::fs::remove_dir_all(profile).ok();
    }

    #[test]
    fn cancellation_loses_atomically_once_valid_pairing_confirmation_commits() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let realm = PairingTestRealm::new(url);
        let (profile, app, session_id, bootstrap, sas, _) =
            valid_pairing_test_profile("pair-cancel-race", &realm);
        let (accepted_tx, accepted_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let server = std::thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            accepted_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            drop(socket);
        });
        let confirming = app.clone();
        let confirm_session = session_id.clone();
        let confirmation = std::thread::spawn(move || {
            confirming.confirm_pairing(&bootstrap, &confirm_session, &sas)
        });
        accepted_rx.recv().unwrap();

        let cancellation = app.cancel_pairing(&session_id).unwrap();
        assert_eq!(cancellation.value, PairingCancellation::AlreadyCommitted);
        assert!(cancellation.operation.changes.iter().any(|change| matches!(
            change,
            StateChange::PairingCancellationRejected { session_id: rejected, reason: PairingCancellation::AlreadyCommitted }
                if rejected == &session_id
        )));
        assert!(
            open_client(&ProfileConfig::unencrypted(&profile))
                .unwrap()
                .pairing_session(&session_id)
                .unwrap()
                .is_some()
        );

        release_tx.send(()).unwrap();
        assert!(matches!(
            confirmation.join().unwrap(),
            Err(ApplicationError::Transport { .. })
        ));
        server.join().unwrap();
        drop(app);
        std::fs::remove_dir_all(profile).ok();
    }

    #[test]
    fn connection_end_remains_a_transport_error_without_text_classification() {
        let error = application_error(
            Operation::Sync,
            CliError::Transport("connection ended".into()),
        );
        assert!(matches!(error, ApplicationError::Transport { .. }));
    }

    #[test]
    fn a_relay_limit_on_pairing_is_a_quota_error_for_that_operation() {
        let error = application_error(
            Operation::BeginPairing,
            CliError::Relay {
                code: 429,
                message: "too many pairings from this address; wait and try again".into(),
            },
        );
        assert!(matches!(error, ApplicationError::Quota { .. }));
        assert_eq!(error.operation(), Some(Operation::BeginPairing));
        let other = application_error(
            Operation::BeginPairing,
            CliError::Relay {
                code: 400,
                message: "bad request".into(),
            },
        );
        assert!(matches!(other, ApplicationError::Protocol { .. }));
    }
}
