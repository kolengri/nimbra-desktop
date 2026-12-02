//! Caller-scoped Nimbra mailbox and preference sync for an existing Supabase session.

mod client;
mod mailbox;
mod orchestration;
mod preferences;
mod signatures;

pub use client::{SyncClient, SyncConfig, SyncOperation, SyncResult, SyncSnapshot, WriteOutcome};
pub use mailbox::{AppPassword, MailServer, MailboxConfig, MailboxProfile, TransportSecurity};
pub use orchestration::*;
pub use preferences::{PortableSetting, SettingKey, VersionedSetting};
pub use signatures::*;

#[cfg(feature = "uniffi")]
uniffi::setup_scaffolding!();

/// A safe error category for the platform or its local portal.
/// Backend messages, HTTP bodies, JWTs and mailbox credentials are never included.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Error))]
pub enum SyncError {
    #[error("The device sync project configuration is invalid.")]
    InvalidConfiguration,
    #[error("Sign in to device sync again.")]
    SignInRequired,
    #[error("The verified project or user differs from the requested sync scope.")]
    ScopeMismatch,
    #[error("This session cannot access device sync.")]
    Forbidden,
    #[error("The device sync request is invalid.")]
    InvalidInput,
    #[error("This mailbox uses a sign-in that does not support device sync.")]
    UnsupportedCredential,
    #[error("The mail provider could not verify the supplied app password.")]
    CredentialRejected,
    #[error("This email address is already enrolled for device sync.")]
    DuplicateMailbox,
    #[error("The mailbox settings differ from the enrolled server configuration.")]
    MailboxConfigurationChanged,
    #[error("The synchronized mailbox has changed. Refresh and try again.")]
    MailboxChanged,
    #[error("This synchronized mailbox is unavailable.")]
    MailboxUnavailable,
    #[error("A local mailbox already exists or its settings have changed.")]
    LocalMailboxConflict,
    #[error("The mailbox sign-in could not be saved to the platform's secure store.")]
    LocalCredentialStore,
    #[error("Could not reach the device sync server.")]
    Transport,
    #[error("The device sync server is temporarily unavailable.")]
    Service,
    #[error("The server returned an invalid device sync response.")]
    Protocol,
}

/// Generate a cloud mailbox ID before enrollment. Keep it with a pending enrollment
/// across retries. The local mail engine allocates its own unrelated account ID.
#[cfg_attr(feature = "uniffi", uniffi::export)]
pub fn new_mailbox_id() -> String {
    uuid::Uuid::new_v4().to_string()
}
