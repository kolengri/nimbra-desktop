//! Device-only choices. Each marker is an independent, atomic directory entry.
//! Only digests go on disk. A mailbox recreated after cloud unlink has a new grant ID.
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use nimbra_core::{accounts, broker, settings::AccountRef};
use sha2::{Digest, Sha256};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Connection {
    /// There is a native account for this grant. Remember the link for device removal.
    Direct,
    /// Use the verified grant with the existing native account ID.
    Reconnected,
    /// Mount a new row using the ID derived from the grant.
    Restored,
}

pub(super) struct Link<'a> {
    root: &'a Path,
    project: &'a str,
    user: &'a str,
    grant: &'a str,
}

impl<'a> Link<'a> {
    pub fn new(root: &'a Path, project: &'a str, user: &'a str, grant: &'a str) -> Self {
        Self {
            root,
            project,
            user,
            grant,
        }
    }

    fn marker(&self, choice: &str, id: &str) -> PathBuf {
        let mut hash = Sha256::new();
        for part in [self.project, self.user, self.grant, choice, id] {
            hash.update((part.len() as u64).to_be_bytes());
            hash.update(part.as_bytes());
        }
        let name = hash
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        self.root.join(name)
    }

    fn has(&self, choice: &str, id: &str) -> Result<bool> {
        Ok(self.marker(choice, id).try_exists()?)
    }

    fn mark(&self, choice: &str, id: &str) -> Result<()> {
        std::fs::create_dir_all(self.marker(choice, id))
            .context("Could not save this device’s mailbox preference")
    }

    pub fn suppress(&self) -> Result<()> {
        self.mark("removed", "")
    }

    /// The caller obtained this mailbox from an owner-checked provider list.
    /// Keep a direct row's identity, store and queued mail when explicitly reconnecting it.
    pub fn attachment(
        &self,
        mailbox: &mail_oauth::Mailbox,
        saved: &[AccountRef],
        has_registration: bool,
        reconnect: Option<&str>,
    ) -> Result<Option<(AccountRef, Connection)>> {
        let mut account = mailbox.account()?;
        if self.has("removed", "")? {
            return Ok(None);
        }
        let mut matching = saved.iter().filter(|row| {
            !broker::is_linked(row)
                && row.email.eq_ignore_ascii_case(&account.email)
                && match mailbox.provider.as_str() {
                    "google" => row.servers.is_none(),
                    "microsoft" => accounts::is_microsoft(row),
                    _ => false,
                }
        });
        if let Some(row) = matching.next() {
            if matching.next().is_some() {
                return Ok(None);
            }
            account.id.clone_from(&row.id);
            if has_registration {
                return Ok(Some((account, Connection::Direct)));
            }
            if reconnect == Some(row.id.as_str()) {
                self.mark("reconnect", &row.id)?;
            } else if !self.has("reconnect", &row.id)? {
                return Ok(Some((account, Connection::Direct)));
            }
            return Ok(Some((account, Connection::Reconnected)));
        }
        anyhow::ensure!(
            !saved.iter().any(|row| row.id == account.id
                && (!broker::is_linked(row) || row.oauth != account.oauth)),
            "A linked mailbox conflicts with a local account ID."
        );
        Ok(Some((account, Connection::Restored)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mail_oauth::Mailbox;

    #[test]
    fn direct_reconnect_preserves_the_store_and_removal_survives_reconciliation() -> Result<()> {
        let root = std::env::temp_dir().join(format!(
            "nimbra-mail-{}",
            nimbra_core::mail::new_account_id()?
        ));
        let grant = "b1329e74-4086-463f-854b-bf5d735560e1";
        for (provider, id) in [("google", ""), ("microsoft", "ab01")] {
            let email = "Owner@example.com";
            let mailbox = Mailbox {
                id: grant.into(),
                provider: provider.into(),
                email: email.into(),
            };
            let mut row = mailbox.account()?;
            row.id = id.into();
            row.oauth = (provider == "microsoft").then(|| nimbra_core::microsoft::PROVIDER.into());
            row.email.make_ascii_lowercase();
            let saved = &[row];
            let fresh = || Link::new(&root, provider, "owner", grant);
            assert_eq!(
                fresh().attachment(&mailbox, saved, false, None)?.unwrap().1,
                Connection::Direct
            );
            assert_eq!(
                fresh()
                    .attachment(&mailbox, saved, false, Some("bad"))?
                    .unwrap()
                    .1,
                Connection::Direct
            );
            assert_eq!(
                fresh()
                    .attachment(&mailbox, saved, false, Some(id))?
                    .unwrap()
                    .0
                    .id,
                id
            );
            assert_eq!(
                fresh()
                    .attachment(&mailbox, saved, false, None)?
                    .unwrap()
                    .0
                    .id,
                id
            );
            assert_eq!(
                fresh().attachment(&mailbox, saved, false, None)?.unwrap().1,
                Connection::Reconnected
            );
            assert_eq!(
                fresh().attachment(&mailbox, saved, true, None)?.unwrap().1,
                Connection::Direct
            );
            let mut other = mailbox.clone();
            other.email = "different@example.com".into();
            let (distinct, source) = fresh().attachment(&other, saved, false, Some(id))?.unwrap();
            assert_ne!(distinct.id, id);
            assert_eq!(source, Connection::Restored);
            other.email = email.into();
            other.provider = if provider == "google" {
                "microsoft"
            } else {
                "google"
            }
            .into();
            assert_eq!(
                fresh()
                    .attachment(&other, saved, false, Some(id))?
                    .unwrap()
                    .1,
                Connection::Restored
            );
            for (project, user) in [("other", "owner"), (provider, "other")] {
                assert_eq!(
                    Link::new(&root, project, user, grant)
                        .attachment(&mailbox, saved, false, None)?
                        .unwrap()
                        .1,
                    Connection::Direct
                );
            }
            fresh().suppress()?;
            assert!(
                fresh()
                    .attachment(&mailbox, saved, false, Some(id))?
                    .is_none()
            );
            // After local deletion there is no settings row. A new process sees the same cloud list.
            assert!(fresh().attachment(&mailbox, &[], false, None)?.is_none());
            assert!(
                Link::new(&root, provider, "other", grant)
                    .attachment(&mailbox, &[], false, None)?
                    .is_some()
            );
            let mut relinked = mailbox.clone();
            relinked.id = "051dc9f4-a4f6-4572-9fee-9c70ecd7719c".into();
            assert!(
                Link::new(&root, provider, "owner", &relinked.id)
                    .attachment(&relinked, &[], false, None)?
                    .is_some()
            );
        }
        std::fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn existing_mailboxes_require_an_explicit_request_for_demo() {
        for workspace in [false, true] {
            for registration in [false, true] {
                assert!(!super::super::sample_mail(
                    false,
                    true,
                    workspace,
                    registration
                ));
                assert!(super::super::sample_mail(
                    true,
                    true,
                    workspace,
                    registration
                ));
            }
        }
        assert!(super::super::sample_mail(false, false, false, false));
        assert!(!super::super::sample_mail(false, false, true, false));
    }
}
