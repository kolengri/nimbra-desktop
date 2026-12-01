use std::sync::Arc;

use nimbra_core::mail;
use nimbra_core::servers::{self, Security, Server, Servers};
use nimbra_core::settings::{AccountRef, Settings};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{MailboxReservation, SyncError};

/// An app-specific IMAP/SMTP password explicitly supplied by the user or restored from
/// Vault. Keep this native. The object has no Debug or serialization implementation.
#[cfg_attr(feature = "uniffi", derive(uniffi::Object))]
pub struct AppPassword(Zeroizing<String>);

#[cfg_attr(feature = "uniffi", uniffi::export)]
impl AppPassword {
    #[cfg_attr(feature = "uniffi", uniffi::constructor)]
    pub fn new(value: String) -> Result<Arc<Self>, SyncError> {
        let value = Zeroizing::new(value);
        if value.len() > 4096 || value.trim().is_empty() || value.chars().any(char::is_control) {
            return Err(SyncError::InvalidInput);
        }
        Ok(Arc::new(Self(value)))
    }

    /// Take a copy for the platform mail engine. Keep it out of logs, preferences and JS.
    pub fn for_mail_engine(&self) -> String {
        self.0.to_string()
    }
}

impl AppPassword {
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
pub enum TransportSecurity {
    Tls,
    StartTls,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct MailServer {
    pub host: String,
    pub port: u16,
    pub security: TransportSecurity,
}

/// One IMAP mailbox profile. Cloud IDs and local nimbra-core IDs live in separate namespaces.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct MailboxConfig {
    pub email: String,
    pub username: String,
    pub imap: MailServer,
    pub smtp: MailServer,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct MailboxProfile {
    pub sync_id: String,
    pub revision: i64,
    /// Removed enrollments have no profile or credential.
    pub config: Option<MailboxConfig>,
}

impl From<&Server> for MailServer {
    fn from(server: &Server) -> Self {
        Self {
            host: server.host.clone(),
            port: server.port,
            security: match server.security {
                Security::Tls => TransportSecurity::Tls,
                Security::StartTls => TransportSecurity::StartTls,
            },
        }
    }
}

impl From<&MailServer> for Server {
    fn from(server: &MailServer) -> Self {
        Server::new(
            &server.host,
            server.port,
            match server.security {
                TransportSecurity::Tls => Security::Tls,
                TransportSecurity::StartTls => Security::StartTls,
            },
        )
    }
}

impl MailboxConfig {
    /// Project metadata from a password account. Does not read the keychain.
    pub fn from_account(account: &AccountRef) -> Result<Self, SyncError> {
        let servers = account
            .servers
            .as_ref()
            .filter(|_| account.oauth.is_none())
            .ok_or(SyncError::UnsupportedCredential)?;
        Self {
            email: account.email.clone(),
            username: servers.username.clone(),
            imap: (&servers.imap).into(),
            smtp: (&servers.smtp).into(),
        }
        .normalized()
    }

    pub fn to_servers(&self) -> Result<Servers, SyncError> {
        let servers = Servers {
            username: self.username.trim().to_owned(),
            imap: (&self.imap).into(),
            smtp: (&self.smtp).into(),
        };
        servers.check().map_err(|_| SyncError::InvalidInput)?;
        Ok(servers)
    }

    pub(crate) fn normalized(&self) -> Result<Self, SyncError> {
        let email = self.email.trim();
        if email.len() > 320 || email.chars().any(char::is_control) || !mail::is_address(email) {
            return Err(SyncError::InvalidInput);
        }
        let servers = self.to_servers()?;
        if servers.username.len() > 512 {
            return Err(SyncError::InvalidInput);
        }
        Ok(Self {
            email: email.to_owned(),
            username: servers.username,
            imap: (&servers.imap).into(),
            smtp: (&servers.smtp).into(),
        })
    }

    /// Desktop restore helper. The platform supplies its active settings and a local ID
    /// only for an explicitly linked mailbox. Save the settings and reconnect as usual.
    /// Android instead uses the existing Engine account APIs on the platform worker.
    pub fn install_in(
        &self,
        settings: &mut Settings,
        app_password: &AppPassword,
        linked_local_id: Option<&str>,
    ) -> Result<String, SyncError> {
        let config = self.normalized()?;
        let servers = config.to_servers()?;

        if let Some(id) = linked_local_id {
            let existing = settings.accounts.iter().find(|account| account.id == id);
            let matches = existing
                .and_then(|account| Self::from_account(account).ok())
                .is_some_and(|existing| existing.same_mailbox(&config));
            if !matches {
                return Err(SyncError::LocalMailboxConflict);
            }
            store_password(id, &servers, app_password)?;
            return Ok(id.to_owned());
        }

        if settings
            .accounts
            .iter()
            .any(|account| account.email.eq_ignore_ascii_case(&config.email))
        {
            return Err(SyncError::LocalMailboxConflict);
        }

        let id = mail::new_account_id().map_err(|_| SyncError::LocalCredentialStore)?;
        if settings.accounts.iter().any(|account| account.id == id) {
            return Err(SyncError::LocalMailboxConflict);
        }
        store_password(&id, &servers, app_password)?;
        settings.accounts.push(AccountRef {
            id: id.clone(),
            email: config.email,
            servers: Some(servers),
            oauth: None,
        });
        Ok(id)
    }

    pub(crate) fn same_mailbox(&self, other: &Self) -> bool {
        self.email.eq_ignore_ascii_case(&other.email)
            && self.username == other.username
            && self.imap == other.imap
            && self.smtp == other.smtp
    }
}

fn store_password(id: &str, servers: &Servers, password: &AppPassword) -> Result<(), SyncError> {
    let password = Zeroizing::new(servers.normalize_password(password.as_str()));
    servers::store_password(id, &password).map_err(|_| SyncError::LocalCredentialStore)
}

impl MailboxReservation {
    pub(crate) fn matches(&self, profile: &MailboxProfile) -> bool {
        self.sync_id == profile.sync_id
            && self.revision > 0
            && self.revision <= profile.revision
            && self.local_id.len() == 12
            && self
                .local_id
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
            && profile
                .config
                .as_ref()
                .and_then(|config| config.normalized().ok())
                .is_some_and(|config| self.config.same_mailbox(&config))
    }

    /// Validate both the reserved ID and every local account claiming the address.
    /// A matching address alone never establishes ownership.
    pub(crate) fn occupied<'a>(
        &self,
        accounts: impl Iterator<Item = (&'a str, &'a str, Option<MailboxConfig>)>,
    ) -> Result<bool, SyncError> {
        let mut occupied = false;
        for (id, email, config) in accounts {
            if id != self.local_id && !email.trim().eq_ignore_ascii_case(&self.config.email) {
                continue;
            }
            if occupied
                || id != self.local_id
                || !email.trim().eq_ignore_ascii_case(&self.config.email)
                || !config.is_some_and(|config| self.config.same_mailbox(&config))
            {
                return Err(SyncError::LocalMailboxConflict);
            }
            occupied = true;
        }
        Ok(occupied)
    }

    pub(crate) fn install_in(
        &self,
        settings: &mut Settings,
        password: &AppPassword,
    ) -> Result<String, SyncError> {
        let occupied = self.occupied(settings.accounts.iter().map(|account| {
            (
                account.id.as_str(),
                account.email.as_str(),
                MailboxConfig::from_account(account).ok(),
            )
        }))?;
        let servers = self.config.to_servers()?;
        store_password(&self.local_id, &servers, password)?;
        if !occupied {
            settings.accounts.push(AccountRef {
                id: self.local_id.clone(),
                email: self.config.email.clone(),
                servers: Some(servers),
                oauth: None,
            });
        }
        Ok(self.local_id.clone())
    }
}
