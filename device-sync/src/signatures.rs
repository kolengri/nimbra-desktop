use std::collections::{BTreeMap, BTreeSet};

use nimbra_core::{
    mail,
    settings::{SIGNATURES_PER_ACCOUNT, Settings},
    signature,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::orchestration::{DeviceDelta, DeviceRequest, ProfileMode, SyncIssue, SyncScope};
use crate::{SyncClient, SyncError, WriteOutcome};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct SignatureItem {
    pub id: String,
    pub name: String,
    pub html: String,
}

/// IDs are local within a DeviceLocal or baseline's local set and cloud UUIDs
/// within a VersionedSignatures.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct SignatureSet {
    pub items: Vec<SignatureItem>,
    pub default_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct VersionedSignatures {
    pub address: String,
    pub bundle: SignatureSet,
    pub revision: i64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct SignatureLink {
    pub cloud_id: String,
    pub local_id: String,
    pub managed: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct SignatureBaseline {
    pub remote: VersionedSignatures,
    pub local_account_id: String,
    pub local: SignatureSet,
    pub links: Vec<SignatureLink>,
}

/// Persisted ownership evidence. Neither snapshot authorizes a cloud upload.
/// The live account may contain the pre-apply or committed contents after restart.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct SignatureRestore {
    pub before: SignatureBaseline,
    pub after: Option<SignatureBaseline>,
    /// True for a same-profile pull. Older journals did not record the intent.
    #[serde(default)]
    #[cfg_attr(feature = "uniffi", uniffi(default = None))]
    pub guarded_pull: Option<bool>,
}

impl SignatureRestore {
    /// Project the linked edits over the original native order. Old journals
    /// stored only those linked items in the after-image.
    fn committed_local(before: &SignatureBaseline, after: &SignatureBaseline) -> SignatureSet {
        let mut local = before.local.clone();
        local.items.retain(|item| {
            !before.links.iter().any(|link| {
                link.managed
                    && link.local_id == item.id
                    && after.remote.bundle.item(&link.cloud_id).is_none()
            })
        });
        for item in &after.local.items {
            if let Some(prior) = local.items.iter_mut().find(|prior| prior.id == item.id) {
                prior.clone_from(item);
            } else {
                local.items.push(item.clone());
            }
        }
        local.default_id.clone_from(&after.local.default_id);
        // Old writers could leave a deleted default ID in the journal. Core
        // falls back to the first visible signature, which may be shared. Only
        // an empty private set makes that old projected default unambiguous.
        if local.items.is_empty() {
            local.default_id = None;
        }
        local
    }

    fn guarded_baseline(&self, local_id: &str, local: &SignatureSet) -> Option<SignatureBaseline> {
        if self.before.local_account_id != local_id {
            return None;
        }
        if let Some(after) = &self.after
            && match self.guarded_pull {
                Some(true) => after.local == *local,
                _ => Self::committed_local(&self.before, after) == *local,
            }
        {
            let mut committed = after.clone();
            committed.local = local.clone();
            return Some(committed);
        }
        (self.before.local == *local).then(|| self.before.clone())
    }

    fn observed(&self, local: &SignatureSet) -> SignatureBaseline {
        let mut observed = self.before.clone();
        observed.links.retain(|link| {
            local
                .item(&link.local_id)
                .is_some_and(|item| Some(item) == self.before.local.item(&link.local_id))
        });
        if let Some(after) = &self.after {
            for link in &after.links {
                if local
                    .item(&link.local_id)
                    .is_some_and(|item| Some(item) == after.local.item(&link.local_id))
                {
                    observed.links.retain(|old| {
                        old.cloud_id != link.cloud_id && old.local_id != link.local_id
                    });
                    observed.links.push(link.clone());
                }
            }
            if local.default_id == after.local.default_id {
                observed
                    .remote
                    .bundle
                    .default_id
                    .clone_from(&after.remote.bundle.default_id);
            }
        }
        observed.local = local.clone();
        observed
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
pub enum SignatureEdit {
    Add {
        item: SignatureItem,
        local_id: String,
    },
    Update {
        local_id: String,
        item: SignatureItem,
    },
    Remove {
        local_id: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
pub struct SignatureDelta {
    /// Resolve the canonical address against the live accounts, after adding any restored mailbox.
    pub remote: VersionedSignatures,
    pub expected_account_id: Option<String>,
    pub expected_local: SignatureSet,
    pub edits: Vec<SignatureEdit>,
    pub links: Vec<SignatureLink>,
    pub set_default: bool,
}

impl SignatureSet {
    fn item(&self, id: &str) -> Option<&SignatureItem> {
        self.items.iter().find(|i| i.id == id)
    }

    pub fn from_settings(settings: &Settings, local_id: &str) -> Self {
        let items: Vec<_> = settings
            .signatures
            .iter()
            .filter(|item| item.account == local_id && !item.shared)
            .map(|item| SignatureItem {
                id: item.id.clone(),
                name: item.name.clone(),
                html: item.html.clone(),
            })
            .collect();
        let default_id = settings
            .default_signature(local_id)
            .filter(|item| items.iter().any(|local| local.id == item.id))
            .map(|item| item.id.clone());
        Self { items, default_id }
    }

    fn validate(&self, cloud: bool) -> Result<(), SyncError> {
        if self.items.len() > SIGNATURES_PER_ACCOUNT {
            return Err(SyncError::InvalidInput);
        }
        let mut ids = BTreeSet::new();
        for item in &self.items {
            if item.id.is_empty()
                || item.id.len() > 128
                || item.name.len() > 256
                || item.html.len() > 32_768
                || !ids.insert(&item.id)
                || cloud && Uuid::parse_str(&item.id).is_err()
            {
                return Err(SyncError::InvalidInput);
            }
        }
        if self.default_id.as_ref().is_some_and(|id| !ids.contains(id)) {
            return Err(SyncError::InvalidInput);
        }
        Ok(())
    }
}

impl VersionedSignatures {
    pub(crate) fn validate(&self) -> Result<(), SyncError> {
        if canonical_address(&self.address).as_deref() != Some(&self.address) || self.revision <= 0
        {
            return Err(SyncError::Protocol);
        }
        self.bundle.validate(true).map_err(|_| SyncError::Protocol)
    }
}

impl SignatureDelta {
    /// Apply to desktop's current settings as a unit. The signature IDs generated
    /// here are local to the account resolved by the canonical address.
    pub fn apply_to(
        &self,
        settings: &mut Settings,
    ) -> Result<Option<SignatureBaseline>, SyncError> {
        let mut accounts = settings.accounts.iter().filter(|account| {
            canonical_address(&account.email).as_deref() == Some(&self.remote.address)
        });
        let Some(account) = accounts.next() else {
            return Ok(None);
        };
        if accounts.next().is_some()
            || self
                .expected_account_id
                .as_ref()
                .is_some_and(|id| *id != account.id)
            || SignatureSet::from_settings(settings, &account.id) != self.expected_local
        {
            return Ok(None);
        }

        let account_id = account.id.clone();
        let mut staged = settings.clone();
        let mut links = self.links.clone();
        for edit in &self.edits {
            match edit {
                SignatureEdit::Remove { local_id } => {
                    if !self
                        .expected_local
                        .items
                        .iter()
                        .any(|local| local.id == *local_id)
                    {
                        return Err(SyncError::LocalMailboxConflict);
                    }
                    staged.delete_signature(local_id);
                }
                SignatureEdit::Update { local_id, item } => {
                    let local = staged
                        .signatures
                        .iter_mut()
                        .find(|local| {
                            local.id == *local_id && local.account == account_id && !local.shared
                        })
                        .ok_or(SyncError::LocalMailboxConflict)?;
                    local.name = signature::clean_name(item.name.trim());
                    local.html = signature::clean(&item.html);
                }
                SignatureEdit::Add { item, local_id } => {
                    if staged.signature(local_id).is_some() {
                        return Ok(None);
                    }
                    staged
                        .add_signature(&account_id)
                        .ok_or(SyncError::InvalidInput)?;
                    let local = staged.signatures.last_mut().ok_or(SyncError::Protocol)?;
                    local.id.clone_from(local_id);
                    local.name = signature::clean_name(item.name.trim());
                    local.html = signature::clean(&item.html);
                    links.push(SignatureLink {
                        cloud_id: item.id.clone(),
                        local_id: local_id.clone(),
                        managed: true,
                    });
                }
            }
        }
        if self.set_default {
            let local_default = self
                .remote
                .bundle
                .default_id
                .as_ref()
                .map(|cloud_id| {
                    links
                        .iter()
                        .find(|link| link.cloud_id == *cloud_id)
                        .map(|link| link.local_id.as_str())
                        .ok_or(SyncError::Protocol)
                })
                .transpose()?;
            staged.set_default_signature(&account_id, local_default);
        }
        let local = SignatureSet::from_settings(&staged, &account_id);
        *settings = staged;
        Ok(Some(SignatureBaseline {
            remote: self.remote.clone(),
            local_account_id: account_id,
            local,
            links,
        }))
    }
}

#[cfg_attr(feature = "uniffi", uniffi::export)]
pub fn canonical_address(address: &str) -> Option<String> {
    let address = address.trim();
    (address.len() <= 320
        && mail::is_address(address)
        && !address.chars().any(|c| c.is_control() || c.is_whitespace()))
    .then(|| address.to_ascii_lowercase())
}

pub(crate) fn plan_signatures(
    client: &SyncClient,
    jwt: &str,
    request: &DeviceRequest,
    remote: &[VersionedSignatures],
    delta: &mut DeviceDelta,
    mode: ProfileMode,
) -> Result<(), SyncError> {
    if mode == ProfileMode::Restore {
        for journal in &mut delta.state.signature_restores {
            // The installation has explicitly changed owners. Keep both images
            // as ownership evidence even if this account is currently absent.
            journal.guarded_pull = Some(false);
        }
        for before in std::mem::take(&mut delta.state.signatures) {
            // An unacknowledged journal can already contain the IDs of a committed
            // write. Keep it even if the global restoring marker survived a crash.
            if !delta
                .state
                .signature_restores
                .iter()
                .any(|r| r.before.remote.address == before.remote.address)
            {
                delta.state.signature_restores.push(SignatureRestore {
                    before,
                    after: None,
                    guarded_pull: Some(false),
                });
            }
        }
    }
    let selected: BTreeSet<_> = request.signature_upload_local_ids.iter().collect();
    let mut accounts = BTreeMap::new();
    let mut ambiguous = BTreeSet::new();
    for account in &request.local.accounts {
        let Some(address) = canonical_address(&account.email) else {
            continue;
        };
        if accounts.insert(address.clone(), account).is_some() {
            ambiguous.insert(address);
        }
    }
    let mut addresses = BTreeSet::new();
    if request.restore_signatures {
        addresses.extend(remote.iter().map(|set| set.address.clone()));
        addresses.extend(
            delta
                .state
                .signature_restores
                .iter()
                .map(|r| r.before.remote.address.clone()),
        );
    }
    for id in &selected {
        let account = request
            .local
            .accounts
            .iter()
            .find(|account| &account.local_id == *id)
            .ok_or(SyncError::InvalidInput)?;
        addresses.insert(canonical_address(&account.email).ok_or(SyncError::InvalidInput)?);
    }

    for address in addresses {
        if ambiguous.contains(&address) {
            delta.issues.push(SyncIssue::SignatureConflict { address });
            continue;
        }
        let account = accounts.get(&address).copied();
        let local = account
            .map(|account| account.signatures.clone())
            .unwrap_or_default();
        local.validate(false)?;
        let server = remote.iter().find(|entry| entry.address == address);
        let local_id = account.map(|a| a.local_id.clone()).or_else(|| {
            delta
                .mailboxes
                .iter()
                .filter_map(|m| m.reservation.as_ref())
                .find(|r| canonical_address(&r.config.email).as_ref() == Some(&address))
                .map(|r| r.local_id.clone())
        });
        let Some(local_id) = local_id else { continue };
        let journal = delta
            .state
            .signature_restores
            .iter()
            .find(|r| r.before.remote.address == address);
        let tracked = delta
            .state
            .signatures
            .iter()
            .find(|s| s.remote.address == address);
        // A suppressed mailbox's pending or acknowledged signature links belong
        // to its native ID. An unrelated same-address re-add must stay local.
        if let Some(prior) = journal.map(|r| &r.before).or(tracked)
            && prior.local_account_id != local_id
            && (request.removed_local_ids.contains(&prior.local_account_id)
                || delta
                    .state
                    .mailboxes
                    .iter()
                    .any(|link| link.suppressed && link.local_id == prior.local_account_id))
        {
            continue;
        }
        // An untagged planned write resumed under a settled profile is ambiguous.
        // Require an exact image. Untagged before-only journals came from switches.
        let guarded_pull = journal.map_or(mode != ProfileMode::Restore, |r| {
            r.guarded_pull.unwrap_or(r.after.is_some())
        });
        let evidence = if let Some(journal) = journal {
            if journal.after.as_ref().is_some_and(|after| {
                server.is_none_or(|current| {
                    current.revision < after.remote.revision
                        || (current.revision == after.remote.revision && current != &after.remote)
                })
            }) {
                delta.issues.push(SyncIssue::SignatureConflict { address });
                continue;
            }
            if guarded_pull {
                let Some(base) = journal.guarded_baseline(&local_id, &local) else {
                    delta.issues.push(SyncIssue::SignatureConflict { address });
                    continue;
                };
                Some(base)
            } else {
                (journal.before.local_account_id == local_id).then(|| journal.observed(&local))
            }
        } else {
            None
        };
        let baseline = evidence
            .as_ref()
            .or(tracked.filter(|s| s.local_account_id == local_id));
        let upload = account.is_some_and(|account| selected.contains(&account.local_id));
        if journal.is_some()
            || (mode != ProfileMode::SingleProfile
                && (mode == ProfileMode::Restore || baseline.is_none()))
        {
            // A signature already present during a switch can belong to the previous
            // user. Only explicit enrollment under a settled profile may seed a set.
            let enrolling = mode == ProfileMode::Track
                && journal.is_none()
                && upload
                && request
                    .mailbox_uploads
                    .iter()
                    .any(|u| u.local_id == local_id && u.expected_revision == 0);
            if let Some(remote) = server {
                let change = signature_delta(Some(local_id.clone()), &local, remote, baseline)?;
                stage_restore(delta, change, baseline.cloned(), local_id, guarded_pull);
                continue;
            }
            if !enrolling {
                delta.state.accept_signatures(SignatureBaseline {
                    remote: VersionedSignatures {
                        address,
                        bundle: SignatureSet::default(),
                        revision: 0,
                    },
                    local_account_id: local_id,
                    local,
                    links: Vec::new(),
                });
                continue;
            }
        }
        match (server, baseline) {
            (Some(remote), Some(base)) if remote.revision != base.remote.revision => {
                if local != base.local {
                    delta.issues.push(SyncIssue::SignatureConflict { address });
                } else {
                    let change =
                        signature_delta(Some(local_id.clone()), &local, remote, Some(base))?;
                    stage_restore(delta, change, Some(base.clone()), local_id, guarded_pull);
                }
            }
            (Some(remote), None) => {
                let change = signature_delta(Some(local_id.clone()), &local, remote, None)?;
                stage_restore(delta, change, None, local_id, guarded_pull);
            }
            (None, Some(base)) if base.remote.revision > 0 => {
                delta.issues.push(SyncIssue::SignatureConflict { address });
            }
            (remote, baseline) if upload => {
                let local_account_id = account.expect("a selected account").local_id.clone();
                let (bundle, links) = upload_bundle(&delta.state.scope, &address, &local, baseline);
                if let Some(remote) = remote.filter(|remote| remote.bundle == bundle) {
                    delta.state.accept_signatures(SignatureBaseline {
                        remote: remote.clone(),
                        local_account_id,
                        local,
                        links,
                    });
                } else if remote.is_some() || !bundle.items.is_empty() {
                    let expected = remote.map_or(0, |remote| remote.revision);
                    let write = client.put_signatures(jwt, &address, &bundle, expected)?;
                    if write.applied {
                        delta.state.accept_signatures(SignatureBaseline {
                            remote: VersionedSignatures {
                                address,
                                bundle,
                                revision: write.revision,
                            },
                            local_account_id,
                            local,
                            links,
                        });
                    } else if let Some(remote) = client
                        .snapshot(jwt)?
                        .signatures
                        .into_iter()
                        .find(|set| set.address == address && set.bundle == bundle)
                    {
                        delta.state.accept_signatures(SignatureBaseline {
                            remote,
                            local_account_id,
                            local,
                            links,
                        });
                    } else {
                        delta.issues.push(SyncIssue::SignatureConflict { address });
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

// Save both possible ownership states before local settings are touched. The
// after-image includes the exact new local IDs and normalized content at those IDs.
fn stage_restore(
    delta: &mut DeviceDelta,
    mut change: SignatureDelta,
    baseline: Option<SignatureBaseline>,
    local_id: String,
    guarded_pull: bool,
) {
    // A same-profile replay must recognize one exact committed default. When
    // deleting the managed default, apply the cloud choice explicitly instead
    // of relying on core's fallback (which can include shared signatures).
    if guarded_pull && change.edits.iter().any(|edit| matches!(edit,
        SignatureEdit::Remove { local_id } if Some(local_id) == change.expected_local.default_id.as_ref()
    )) {
        change.set_default = true;
    }
    let before = baseline.unwrap_or_else(|| SignatureBaseline {
        remote: VersionedSignatures {
            address: change.remote.address.clone(),
            revision: 0,
            bundle: SignatureSet::default(),
        },
        local_account_id: local_id.clone(),
        local: change.expected_local.clone(),
        links: Vec::new(),
    });
    let mut links = change.links.clone();
    for edit in &change.edits {
        if let SignatureEdit::Add { item, local_id } = edit {
            links.push(SignatureLink {
                cloud_id: item.id.clone(),
                local_id: local_id.clone(),
                managed: true,
            });
        }
    }
    let items = links
        .iter()
        .filter_map(|link| {
            let item = change.remote.bundle.item(&link.cloud_id)?;
            Some(SignatureItem {
                id: link.local_id.clone(),
                name: signature::clean_name(item.name.trim()),
                html: signature::clean(&item.html),
            })
        })
        .collect();
    let default_id = if change.set_default {
        change
            .remote
            .bundle
            .default_id
            .as_ref()
            .and_then(|id| links.iter().find(|l| &l.cloud_id == id))
            .map(|l| l.local_id.clone())
    } else {
        change.expected_local.default_id.clone()
    };
    let mut after = SignatureBaseline {
        remote: change.remote.clone(),
        local_account_id: local_id,
        local: SignatureSet { items, default_id },
        links,
    };
    if guarded_pull {
        after.local = SignatureRestore::committed_local(&before, &after);
    }
    delta
        .state
        .signatures
        .retain(|entry| entry.remote.address != change.remote.address);
    delta
        .state
        .signature_restores
        .retain(|entry| entry.before.remote.address != change.remote.address);
    delta.state.signature_restores.push(SignatureRestore {
        before,
        after: Some(after),
        guarded_pull: Some(guarded_pull),
    });
    delta.signatures.push(change);
}

impl SyncClient {
    fn put_signatures(
        &self,
        jwt: &str,
        address: &str,
        bundle: &SignatureSet,
        expected_revision: i64,
    ) -> Result<WriteOutcome, SyncError> {
        bundle.validate(true)?;
        self.rpc(
            jwt,
            "device_sync_put_signatures",
            &json!({
                "p_address": address,
                "p_bundle": bundle,
                "p_expected": expected_revision,
                "p_operation": Uuid::new_v4(),
            }),
        )
    }
}

fn signature_delta(
    local_account_id: Option<String>,
    local: &SignatureSet,
    remote: &VersionedSignatures,
    base: Option<&SignatureBaseline>,
) -> Result<SignatureDelta, SyncError> {
    let mut links = Vec::new();
    let mut edits = Vec::new();
    if let Some(base) = base {
        for link in &base.links {
            if link.managed
                && !remote
                    .bundle
                    .items
                    .iter()
                    .any(|item| item.id == link.cloud_id)
                && local.items.iter().any(|item| item.id == link.local_id)
            {
                edits.push(SignatureEdit::Remove {
                    local_id: link.local_id.clone(),
                });
            }
        }
    }
    for item in &remote.bundle.items {
        let name = signature::clean_name(item.name.trim());
        let html = signature::clean(&item.html);
        let existing = base
            .and_then(|base| base.links.iter().find(|link| link.cloud_id == item.id))
            .and_then(|link| {
                local
                    .items
                    .iter()
                    .find(|local| local.id == link.local_id)
                    .map(|local| (local, link))
            })
            .filter(|(local, link)| link.managed || (local.name == name && local.html == html));
        if let Some((existing, link)) = existing {
            if existing.name != name || existing.html != html {
                edits.push(SignatureEdit::Update {
                    local_id: existing.id.clone(),
                    item: item.clone(),
                });
            }
            links.push(link.clone());
        } else {
            // Recover a completed add after an interrupted baseline save and avoid
            // duplicating identical existing content on first restore.
            let identical = local.items.iter().find(|local| {
                local.name == name
                    && local.html == html
                    && !links.iter().any(|link| link.local_id == local.id)
                    && !base
                        .is_some_and(|base| base.links.iter().any(|link| link.local_id == local.id))
            });
            if let Some(existing) = identical {
                links.push(SignatureLink {
                    cloud_id: item.id.clone(),
                    local_id: existing.id.clone(),
                    managed: false,
                });
            } else {
                edits.push(SignatureEdit::Add {
                    item: item.clone(),
                    local_id: mail::new_account_id().map_err(|_| SyncError::Service)?,
                });
            }
        }
    }
    let set_default = if local.items.is_empty() {
        // An empty-to-empty acknowledgment must leave a shared default alone.
        !remote.bundle.items.is_empty()
    } else if let Some(base) = base {
        base.remote.bundle.default_id != remote.bundle.default_id
            && local.default_id.as_ref().is_none_or(|id| {
                base.links
                    .iter()
                    .any(|link| link.managed && link.local_id == *id)
            })
    } else {
        false
    };
    Ok(SignatureDelta {
        remote: remote.clone(),
        expected_account_id: local_account_id,
        expected_local: local.clone(),
        edits,
        links,
        set_default,
    })
}

fn upload_bundle(
    scope: &SyncScope,
    address: &str,
    local: &SignatureSet,
    base: Option<&SignatureBaseline>,
) -> (SignatureSet, Vec<SignatureLink>) {
    let ids = local.items.iter().filter_map(|item| {
        let name = signature::clean_name(item.name.trim());
        let html = signature::clean(&item.html);
        let linked = base.and_then(|base| base.links.iter().find(|link| link.local_id == item.id));
        // A restore acknowledged these local-only entries without enrolling them.
        // This also keeps an unmanaged copy local after its cloud row is removed.
        if linked.is_none()
            && base.is_some_and(|base| base.local.items.iter().any(|old| old.id == item.id))
        {
            return None;
        }
        let cloud_id = linked.map(|link| link.cloud_id.clone()).unwrap_or_else(|| {
            let identity = json!([scope.project, scope.user_id, address, item.id, name, html]);
            Uuid::new_v5(&Uuid::NAMESPACE_URL, identity.to_string().as_bytes()).to_string()
        });
        Some((
            SignatureItem {
                id: cloud_id.clone(),
                name,
                html,
            },
            SignatureLink {
                cloud_id,
                local_id: item.id.clone(),
                managed: linked.is_none_or(|link| link.managed),
            },
        ))
    });
    let (items, links): (Vec<_>, Vec<_>) = ids.unzip();
    let default_id =
        if let Some(base) = base.filter(|base| base.local.default_id == local.default_id) {
            base.remote
                .bundle
                .default_id
                .as_ref()
                .filter(|id| items.iter().any(|item| item.id == **id))
                .cloned()
        } else {
            local.default_id.as_ref().and_then(|local_id| {
                links
                    .iter()
                    .find(|link| link.local_id == *local_id)
                    .map(|link| link.cloud_id.clone())
            })
        };
    (SignatureSet { items, default_id }, links)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DeviceLocal, DeviceState, SyncConfig};
    use nimbra_core::settings::AccountRef;

    fn local_settings() -> Settings {
        Settings {
            accounts: vec![AccountRef {
                id: "abcdef".into(),
                email: "Sender@Example.Invalid".into(),
                servers: None,
                oauth: None,
            }],
            ..Settings::default()
        }
    }

    fn remote_signature() -> VersionedSignatures {
        let cloud_id = Uuid::new_v4().to_string();
        VersionedSignatures {
            address: "sender@example.invalid".into(),
            bundle: SignatureSet {
                items: vec![SignatureItem {
                    id: cloud_id.clone(),
                    name: "Footer".into(),
                    html: "<b>hello</b>".into(),
                }],
                default_id: Some(cloud_id),
            },
            revision: 1,
        }
    }

    // Exercise the production planner with a supplied snapshot. These histories
    // must not write a cloud row, including when signature uploads are enabled.
    fn plan(
        settings: &Settings,
        state: &DeviceState,
        remote: Option<&VersionedSignatures>,
        mode: ProfileMode,
    ) -> DeviceDelta {
        plan_with_removals(settings, state, remote, mode, &[])
    }

    fn plan_with_removals(
        settings: &Settings,
        state: &DeviceState,
        remote: Option<&VersionedSignatures>,
        mode: ProfileMode,
        removed: &[String],
    ) -> DeviceDelta {
        let client = SyncClient::new(SyncConfig {
            endpoint: "https://127.0.0.1:1".into(),
            publishable_key: "sb_publishable_fixture".into(),
        })
        .unwrap();
        let request = DeviceRequest {
            expected_user_id: state.scope.user_id.clone(),
            state: Some(state.clone()),
            local: DeviceLocal::from_settings(settings),
            setting_keys: vec![],
            restore_mailboxes: false,
            mailbox_uploads: vec![],
            restore_signatures: true,
            signature_upload_local_ids: vec![settings.accounts[0].id.clone()],
            removed_local_ids: removed.to_vec(),
        };
        let mut delta = DeviceDelta {
            state: state.clone(),
            settings: vec![],
            mailboxes: vec![],
            signatures: vec![],
            issues: vec![],
        };
        plan_signatures(
            &client,
            "fixture",
            &request,
            remote.map_or(&[], std::slice::from_ref),
            &mut delta,
            mode,
        )
        .unwrap();
        delta
    }

    fn pending_pull() -> (Settings, String, VersionedSignatures, DeviceDelta) {
        let mut live = local_settings();
        live.add_signature("abcdef").unwrap();
        live.signatures[0].html = "personal".into();
        let mut remote = remote_signature();
        let first = signature_delta(
            Some("abcdef".into()),
            &SignatureSet::from_settings(&live, "abcdef"),
            &remote,
            None,
        )
        .unwrap();
        let base = first.apply_to(&mut live).unwrap().unwrap();
        let managed = base.links[0].local_id.clone();
        let mut state: DeviceState = serde_json::from_value(json!({
            "scope": {"project": "https://127.0.0.1:1", "user_id": "fixture"},
            "settings": [], "mailboxes": [], "signatures": [],
        }))
        .unwrap();
        state.accept_signatures(base);
        remote.revision += 1;
        remote.bundle.items[0].html = "cloud edit".into();
        remote.bundle.items.push(SignatureItem {
            id: Uuid::new_v4().to_string(),
            name: "Second".into(),
            html: "second".into(),
        });
        let pull = plan(&live, &state, Some(&remote), ProfileMode::Track);
        assert!(pull.issues.is_empty());
        assert_eq!(pull.signatures.len(), 1);
        (live, managed, remote, pull)
    }

    fn restart(state: &DeviceState, legacy: bool) -> DeviceState {
        let encoded = crate::encode_device_state(state.clone()).unwrap();
        let mut disk: serde_json::Value = serde_json::from_str(&encoded).unwrap();
        if legacy {
            let journal = &mut disk["signature_restores"][0];
            journal.as_object_mut().unwrap().remove("guarded_pull");
            // The previous writer persisted only linked items, in link order.
            if let Some(after) = state.signature_restores[0].after.as_ref() {
                let linked: Vec<_> = after
                    .links
                    .iter()
                    .map(|link| after.local.item(&link.local_id).unwrap())
                    .collect();
                journal["after"]["local"]["items"] = json!(linked);
            }
        }
        crate::decode_device_state(disk.to_string()).unwrap()
    }

    fn assert_conflict(out: &DeviceDelta, state: &DeviceState) {
        assert!(
            matches!(out.issues.as_slice(), [SyncIssue::SignatureConflict { address }] if address == "sender@example.invalid")
        );
        assert!(out.signatures.is_empty());
        assert_eq!(&out.state, state);
    }

    #[test]
    fn removed_mailbox_signature_ownership_does_not_follow_a_same_address_readd() {
        let (mut original, managed, remote, pull) = pending_pull();
        let mut replacement = local_settings();
        replacement.accounts[0].id = "f00002".into();
        replacement.add_signature("f00002").unwrap();
        replacement.signatures[0].html = "replacement's local signature".into();

        assert_conflict(
            &plan(&replacement, &pull.state, Some(&remote), ProfileMode::Track),
            &pull.state,
        );
        // A signature-only account has no credential link to suppress.
        let mut acknowledged = pull.state.clone();
        acknowledged.accept_signatures(pull.state.signature_restores[0].before.clone());
        for state in [&pull.state, &acknowledged] {
            assert!(state.mailboxes.is_empty() && state.mailbox_reservations.is_empty());
            for mode in [
                ProfileMode::Track,
                ProfileMode::Restore,
                ProfileMode::SingleProfile,
            ] {
                let retry = plan_with_removals(
                    &replacement,
                    state,
                    Some(&remote),
                    mode,
                    std::slice::from_ref(&original.accounts[0].id),
                );
                assert!(retry.issues.is_empty() && retry.signatures.is_empty());
            }
        }
        let mut removed = pull.state;
        removed.accept_mailbox(crate::MailboxLink {
            sync_id: crate::new_mailbox_id(),
            local_id: original.accounts[0].id.clone(),
            revision: 1,
            suppressed: true,
        });
        original.delete_signature(&managed);
        assert_conflict(
            &plan(&original, &removed, Some(&remote), ProfileMode::Track),
            &removed,
        );

        let mut acknowledged = removed.clone();
        acknowledged.accept_signatures(removed.signature_restores[0].before.clone());
        for state in [removed, acknowledged] {
            for mode in [ProfileMode::SingleProfile, ProfileMode::Track] {
                let retry = plan(&replacement, &state, Some(&remote), mode);
                assert!(retry.issues.is_empty() && retry.signatures.is_empty());
                assert_eq!(retry.state, state);
            }
        }
    }

    #[test]
    fn rejected_same_profile_pull_preserves_concurrent_edits_across_cloud_revisions() {
        let (live, managed, remote, pull) = pending_pull();
        let mut edited = live.clone();
        edited
            .signatures
            .iter_mut()
            .find(|s| s.id == managed)
            .unwrap()
            .html = "my edit".into();
        let mut deleted = live.clone();
        deleted.delete_signature(&managed);
        let mut new_default = live.clone();
        new_default.set_default_signature("abcdef", Some(&managed));
        let mut local_only = live.clone();
        local_only.signatures[0].html = "new personal contents".into();
        let mut advanced = remote.clone();
        advanced.revision += 1;
        advanced.bundle.items[0].html = "another cloud edit".into();
        let mut emptied = advanced.clone();
        emptied.bundle = SignatureSet::default();
        for mut concurrent in [deleted, edited, new_default, local_only] {
            assert!(
                pull.signatures[0]
                    .apply_to(&mut concurrent)
                    .unwrap()
                    .is_none()
            );
            for legacy in [false, true] {
                let disk = restart(&pull.state, legacy);
                for server in [Some(&remote), Some(&advanced), Some(&emptied), None] {
                    let retry = plan(&concurrent, &disk, server, ProfileMode::Track);
                    assert_conflict(&retry, &disk);
                }
            }
        }
    }

    #[test]
    fn guarded_recovery_recognizes_exact_commits_and_reconciles_latest_cloud_revision() {
        let (before, managed, remote, pull) = pending_pull();
        let mut committed = before.clone();
        let actual = pull.signatures[0]
            .apply_to(&mut committed)
            .unwrap()
            .unwrap();
        assert_eq!(actual.local.items.len(), 3); // Includes the untouched personal signature.
        assert_eq!(
            pull.state.signature_restores[0].after.as_ref().unwrap(),
            &actual
        );
        let mut advanced = remote.clone();
        advanced.revision += 1;
        advanced.bundle.items.remove(0);
        advanced.bundle.items[0].html = "advanced".into();
        advanced.bundle.default_id = None;
        for legacy in [false, true] {
            let disk = restart(&pull.state, legacy);
            assert_eq!(
                disk.signature_restores[0].guarded_pull,
                (!legacy).then_some(true)
            );
            let mut after_commit_edit = committed.clone();
            after_commit_edit.delete_signature(&actual.links[1].local_id);
            assert_conflict(
                &plan(
                    &after_commit_edit,
                    &disk,
                    Some(&advanced),
                    ProfileMode::Track,
                ),
                &disk,
            );
            let replay = plan(&committed, &disk, Some(&remote), ProfileMode::Track);
            assert!(replay.issues.is_empty());
            assert!(replay.signatures[0].edits.is_empty());
            let mut live = committed.clone();
            let ack = replay.signatures[0].apply_to(&mut live).unwrap().unwrap();
            assert_eq!(ack, actual);
            let mut acked = replay.state;
            acked.accept_signatures(ack);
            assert!(acked.signature_restores.is_empty());
            let settled = plan(&live, &acked, Some(&remote), ProfileMode::Track);
            assert!(settled.issues.is_empty() && settled.signatures.is_empty());

            for initial in [&before, &committed] {
                let mut live = initial.clone();
                let retry = plan(&live, &disk, Some(&advanced), ProfileMode::Track);
                assert!(retry.issues.is_empty());
                retry.signatures[0].apply_to(&mut live).unwrap().unwrap();
                assert!(live.signature(&managed).is_none());
                assert_eq!(live.signatures.len(), 2);
                assert_eq!(live.signatures[0].html, "personal");
                assert_eq!(live.signatures[1].html, "advanced");
                if initial.signature(&actual.links[1].local_id).is_some() {
                    assert!(live.signature(&actual.links[1].local_id).is_some());
                }
                assert_eq!(
                    live.default_signature("abcdef").unwrap().id,
                    before.signatures[0].id
                );
            }
            let mut stale = remote.clone();
            stale.revision -= 1;
            let mut inconsistent = remote.clone();
            inconsistent.bundle = SignatureSet::default();
            for invalid in [None, Some(&stale), Some(&inconsistent)] {
                assert_conflict(&plan(&committed, &disk, invalid, ProfileMode::Track), &disk);
            }
        }
    }

    #[test]
    fn replay_checks_the_effective_default_when_the_selected_signature_was_removed() {
        let (mut live, first_id, mut remote, pull) = pending_pull();
        let mut baseline = pull.signatures[0].apply_to(&mut live).unwrap().unwrap();
        let removed = baseline.links[1].local_id.clone();
        live.set_default_signature("abcdef", Some(&removed));
        baseline.local = SignatureSet::from_settings(&live, "abcdef");
        let mut state = pull.state;
        state.accept_signatures(baseline);
        remote.revision += 1;
        remote.bundle.items.pop();
        // The cloud default still points to the first footer. The locally
        // selected second footer was deleted on the other device.
        let deletion = plan(&live, &state, Some(&remote), ProfileMode::Track);
        assert!(deletion.signatures[0].set_default);
        let applied = deletion.signatures[0].apply_to(&mut live).unwrap().unwrap();
        assert_eq!(applied.local.default_id.as_ref(), Some(&first_id));
        let retry = plan(
            &live,
            &restart(&deletion.state, false),
            Some(&remote),
            ProfileMode::Track,
        );
        assert!(retry.issues.is_empty());
        assert!(retry.signatures[0].edits.is_empty() && !retry.signatures[0].set_default);
        assert_eq!(
            retry.signatures[0].apply_to(&mut live).unwrap().unwrap(),
            applied
        );
        live.set_default_signature("abcdef", None);
        assert_conflict(
            &plan(&live, &deletion.state, Some(&remote), ProfileMode::Track),
            &deletion.state,
        );

        // Legacy after-images sometimes specified the removed local ID. Core's
        // actual fallback could have been private or shared; preserve a conflict.
        let mut legacy = restart(&deletion.state, true);
        legacy.signature_restores[0]
            .after
            .as_mut()
            .unwrap()
            .local
            .default_id = Some(removed);
        assert_conflict(
            &plan(&live, &legacy, Some(&remote), ProfileMode::Track),
            &legacy,
        );
    }

    #[test]
    fn profile_switch_keeps_ownership_evidence_restore_only_after_settlement() {
        let (mut live, managed, remote, pull) = pending_pull();
        live.signatures
            .iter_mut()
            .find(|s| s.id == managed)
            .unwrap()
            .html = "other profile".into();
        let switched = plan(&live, &pull.state, Some(&remote), ProfileMode::Restore);
        assert!(switched.issues.is_empty());
        assert_eq!(
            switched.state.signature_restores[0].guarded_pull,
            Some(false)
        );
        live.signatures
            .iter_mut()
            .find(|s| s.id == managed)
            .unwrap()
            .html = "other local edit".into();
        assert!(
            switched.signatures[0]
                .apply_to(&mut live)
                .unwrap()
                .is_none()
        );
        let retry = plan(
            &live,
            &restart(&switched.state, false),
            Some(&remote),
            ProfileMode::Track,
        );
        assert!(retry.issues.is_empty());
        let applied = retry.signatures[0].apply_to(&mut live).unwrap().unwrap();
        assert_eq!(live.signature(&managed).unwrap().html, "other local edit");
        assert!(live.signatures.iter().any(|s| s.html == "cloud edit"));
        assert!(applied.links.iter().all(|l| l.local_id != managed));
    }

    #[test]
    fn cloud_deletion_preserves_preexisting_identical_local_signature() {
        let mut settings = local_settings();
        let same = settings.add_signature("abcdef").unwrap();
        settings.signatures[0].name = "Footer".into();
        settings.signatures[0].html = "<b>hello</b>".into();
        let original = SignatureSet::from_settings(&settings, "abcdef");
        let mut remote = remote_signature();
        let merge = signature_delta(Some("abcdef".into()), &original, &remote, None).unwrap();
        let mut baseline = merge.apply_to(&mut settings).unwrap().unwrap();
        assert_eq!(baseline.links[0].local_id, same);
        assert!(!baseline.links[0].managed);

        let scope = SyncScope {
            project: "https://fixture.invalid".into(),
            user_id: "fixture-user".into(),
        };
        let (bundle, links) = upload_bundle(&scope, &remote.address, &original, Some(&baseline));
        assert_eq!(bundle, remote.bundle);
        assert!(!links[0].managed);
        // This is the baseline persisted by the next unchanged, upload-enabled pass.
        baseline.links = links;
        remote.bundle.items.clear();
        remote.bundle.default_id = None;
        remote.revision += 1;
        let deletion =
            signature_delta(Some("abcdef".into()), &original, &remote, Some(&baseline)).unwrap();
        let detached = deletion.apply_to(&mut settings).unwrap().unwrap();
        assert_eq!(SignatureSet::from_settings(&settings, "abcdef"), original);
        assert_eq!(
            upload_bundle(&scope, &remote.address, &original, Some(&detached)).0,
            remote.bundle
        );
    }

    #[test]
    fn restore_guards_against_a_local_signature_added_during_sync() {
        let mut settings = local_settings();
        let remote = remote_signature();
        let pending = signature_delta(
            Some("abcdef".into()),
            &SignatureSet::default(),
            &remote,
            None,
        )
        .unwrap();
        let local_id = settings.add_signature("abcdef").unwrap();
        assert!(pending.apply_to(&mut settings).unwrap().is_none());
        assert_eq!(settings.signatures.len(), 1);
        assert_eq!(settings.signatures[0].id, local_id);
    }
}
