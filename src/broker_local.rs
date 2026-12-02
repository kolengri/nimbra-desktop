//! Device-only choices. Each marker is an independent, atomic directory entry.
//! Only digests go on disk. A mailbox recreated after cloud unlink has a new grant ID.
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use nimbra_core::{accounts, broker, settings::AccountRef};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Connection {
    /// There is a native account for this grant. Remember the link for device removal.
    Direct,
    /// Use the verified grant with the existing native account ID.
    Reconnected,
    /// Mount a new row using the ID derived from the grant.
    Restored,
}

#[derive(Clone)]
pub(super) struct Grant {
    pub mailbox: mail_oauth::Mailbox,
    pub kind: Connection,
}

impl Grant {
    pub(super) fn owner(&self, user: &str) -> nimbra_core::sending::DeliveryOwner {
        nimbra_core::sending::DeliveryOwner {
            project: option_env!("NIMBRA_SUPABASE_URL")
                .unwrap_or_default()
                .into(),
            user: user.into(),
            provider: self.mailbox.provider.clone(),
            grant: self.mailbox.id.clone(),
            subject: self.mailbox.provider_identity().map(str::to_owned),
        }
    }
}

/// Keep the previous explicit pairing across a verified unlink/list/relink gap
/// in the same live workspace. It grants no access while the grant is absent.
pub(super) fn retain_reconnected(
    previous: &HashMap<String, Grant>,
    listed: &mut HashMap<String, Grant>,
    saved: &[AccountRef],
) {
    for (id, grant) in previous {
        if grant.kind == Connection::Reconnected
            && saved
                .iter()
                .any(|row| row.id == *id && matches_direct(row, &grant.mailbox))
        {
            listed.entry(id.clone()).or_insert_with(|| grant.clone());
        }
    }
}

pub(super) fn matches_direct(row: &AccountRef, mailbox: &mail_oauth::Mailbox) -> bool {
    !broker::is_linked(row)
        && row.email.eq_ignore_ascii_case(&mailbox.email)
        && match mailbox.provider.as_str() {
            "google" => row.servers.is_none() && row.oauth.is_none(),
            "microsoft" => accounts::is_microsoft(row),
            _ => false,
        }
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
        previous: Option<&HashMap<String, Grant>>,
    ) -> Result<Option<(AccountRef, Connection)>> {
        let mut account = mailbox.account()?;
        if self.has("removed", "")? {
            return Ok(None);
        }
        let mut matching = saved.iter().filter(|row| matches_direct(row, mailbox));
        if let Some(row) = matching.next() {
            if matching.next().is_some() {
                return Ok(None);
            }
            account.id.clone_from(&row.id);
            if has_registration {
                return Ok(Some((account, Connection::Direct)));
            }
            if !self.has("reconnect", &row.id)? {
                let prior = previous.and_then(|grants| grants.get(&row.id));
                let carry = match prior {
                    Some(grant)
                        if grant.kind == Connection::Reconnected
                            && mailbox.same_provider_identity(&grant.mailbox) =>
                    {
                        let old = Link::new(self.root, self.project, self.user, &grant.mailbox.id);
                        old.has("reconnect", &row.id)? && !old.has("removed", "")?
                    }
                    _ => false,
                };
                if reconnect != Some(row.id.as_str()) && !carry {
                    return Ok(Some((account, Connection::Direct)));
                }
                self.mark("reconnect", &row.id)?;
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
                identity: None,
            };
            let mut row = mailbox.account()?;
            row.id = id.into();
            row.oauth = (provider == "microsoft").then(|| nimbra_core::microsoft::PROVIDER.into());
            row.email.make_ascii_lowercase();
            let saved = &[row];
            let fresh = || Link::new(&root, provider, "owner", grant);
            assert_eq!(
                fresh()
                    .attachment(&mailbox, saved, false, None, None)?
                    .unwrap()
                    .1,
                Connection::Direct
            );
            assert_eq!(
                fresh()
                    .attachment(&mailbox, saved, false, Some("bad"), None)?
                    .unwrap()
                    .1,
                Connection::Direct
            );
            assert_eq!(
                fresh()
                    .attachment(&mailbox, saved, false, Some(id), None)?
                    .unwrap()
                    .0
                    .id,
                id
            );
            assert_eq!(
                fresh()
                    .attachment(&mailbox, saved, false, None, None)?
                    .unwrap()
                    .0
                    .id,
                id
            );
            assert_eq!(
                fresh()
                    .attachment(&mailbox, saved, false, None, None)?
                    .unwrap()
                    .1,
                Connection::Reconnected
            );
            assert_eq!(
                fresh()
                    .attachment(&mailbox, saved, true, None, None)?
                    .unwrap()
                    .1,
                Connection::Direct
            );
            let mut other = mailbox.clone();
            other.email = "different@example.com".into();
            let (distinct, source) = fresh()
                .attachment(&other, saved, false, Some(id), None)?
                .unwrap();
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
                    .attachment(&other, saved, false, Some(id), None)?
                    .unwrap()
                    .1,
                Connection::Restored
            );
            for (project, user) in [("other", "owner"), (provider, "other")] {
                assert_eq!(
                    Link::new(&root, project, user, grant)
                        .attachment(&mailbox, saved, false, None, None)?
                        .unwrap()
                        .1,
                    Connection::Direct
                );
            }
            fresh().suppress()?;
            assert!(
                fresh()
                    .attachment(&mailbox, saved, false, Some(id), None)?
                    .is_none()
            );
            // After local deletion there is no settings row. A new process sees the same cloud list.
            assert!(
                fresh()
                    .attachment(&mailbox, &[], false, None, None)?
                    .is_none()
            );
            assert!(
                Link::new(&root, provider, "other", grant)
                    .attachment(&mailbox, &[], false, None, None)?
                    .is_some()
            );
            let mut relinked = mailbox.clone();
            relinked.id = "051dc9f4-a4f6-4572-9fee-9c70ecd7719c".into();
            assert!(
                Link::new(&root, provider, "owner", &relinked.id)
                    .attachment(&relinked, &[], false, None, None)?
                    .is_some()
            );
        }
        std::fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn broker_relink_requires_the_previously_authorized_identity_and_native_id() -> Result<()> {
        let root = std::env::temp_dir().join(nimbra_core::mail::new_account_id()?);
        for (provider, id) in [("google", ""), ("microsoft", "ab01")] {
            let path = root.join(provider);
            let old = Mailbox {
                id: "b1329e74-4086-463f-854b-bf5d735560e1".into(),
                provider: provider.into(),
                email: "test@example.com".into(),
                identity: Some("A".repeat(43)),
            };
            let mut row = old.account()?;
            row.id = id.into();
            row.oauth = (provider == "microsoft").then(|| nimbra_core::microsoft::PROVIDER.into());
            let saved = [row];
            let fresh = Mailbox {
                id: "051dc9f4-a4f6-4572-9fee-9c70ecd7719c".into(),
                ..old.clone()
            };
            let first = Link::new(&path, "project", "user", &old.id);
            let link = Link::new(&path, "project", "user", &fresh.id);
            let prior = HashMap::from([(
                id.to_owned(),
                Grant {
                    mailbox: old.clone(),
                    kind: Connection::Reconnected,
                },
            )]);
            let attach = |link: &Link,
                          mailbox: &Mailbox,
                          rows: &[AccountRef],
                          grants: &HashMap<String, Grant>|
             -> Result<Connection> {
                Ok(link
                    .attachment(mailbox, rows, false, None, Some(grants))?
                    .unwrap()
                    .1)
            };
            // A prior list entry alone cannot authorize anything.
            assert_eq!(attach(&link, &fresh, &saved, &prior)?, Connection::Direct);
            assert_eq!(
                first
                    .attachment(&old, &saved, false, Some(id), None)?
                    .unwrap()
                    .1,
                Connection::Reconnected
            );
            let mut passive = prior.clone();
            passive.get_mut(id).unwrap().kind = Connection::Direct;
            assert_eq!(attach(&link, &fresh, &saved, &passive)?, Connection::Direct);
            let mut new_row = saved.clone();
            new_row[0].id = "f00002".into();
            assert_eq!(attach(&link, &fresh, &new_row, &prior)?, Connection::Direct);
            for identity in [None, Some("B".repeat(43)), Some("".into())] {
                assert_eq!(
                    attach(
                        &link,
                        &Mailbox {
                            identity,
                            ..fresh.clone()
                        },
                        &saved,
                        &prior
                    )?,
                    Connection::Direct
                );
            }
            for (project, user) in [("project", "another"), ("other", "user")] {
                assert_eq!(
                    attach(
                        &Link::new(&path, project, user, &fresh.id),
                        &fresh,
                        &saved,
                        &prior
                    )?,
                    Connection::Direct
                );
            }
            let mut foreign_provider = prior.clone();
            foreign_provider.get_mut(id).unwrap().mailbox.provider = "different".into();
            assert_eq!(
                attach(&link, &fresh, &saved, &foreign_provider)?,
                Connection::Direct
            );
            let mut gap = HashMap::new();
            retain_reconnected(&prior, &mut gap, &new_row);
            assert!(gap.is_empty());
            retain_reconnected(&passive, &mut gap, &saved);
            assert!(gap.is_empty());
            retain_reconnected(&prior, &mut gap, &saved);
            assert_eq!(gap[id].mailbox.id, old.id);
            let (mounted, kind) = link
                .attachment(&fresh, &saved, false, None, Some(&gap))?
                .unwrap();
            assert_eq!((mounted.id.as_str(), kind), (id, Connection::Reconnected));
            assert_eq!(
                link.attachment(&fresh, &saved, false, None, None)?
                    .unwrap()
                    .1,
                Connection::Reconnected
            );
            let third = Mailbox {
                id: "ffcc3b84-1893-4022-a5c1-c0785d957214".into(),
                ..fresh.clone()
            };
            let legacy: Mailbox = serde_json::from_value(serde_json::json!({
                "id":"48bb3871-8c94-4bfc-a636-f6807320a962", "email":old.email, "provider":provider,
            }))?;
            let legacy_link = Link::new(&path, "project", "user", &legacy.id);
            assert_eq!(
                attach(&legacy_link, &legacy, &saved, &gap)?,
                Connection::Direct
            );
            assert_eq!(
                legacy_link
                    .attachment(&legacy, &saved, false, Some(id), Some(&gap))?
                    .unwrap()
                    .1,
                Connection::Reconnected
            );
            first.suppress()?;
            assert_eq!(
                attach(
                    &Link::new(&path, "project", "user", &third.id),
                    &third,
                    &saved,
                    &prior
                )?,
                Connection::Direct
            );
            link.suppress()?;
            assert!(
                link.attachment(&fresh, &saved, false, Some(id), Some(&prior))?
                    .is_none()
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
