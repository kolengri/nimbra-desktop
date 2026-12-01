//! Reconcile one authenticated device profile with the main window's live settings.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::path::PathBuf;
use std::sync::Arc;

use device_sync::{
    AppPassword, DeviceLocal, DeviceRequest, DeviceState, EnrollmentCredentials, MailboxLink,
    MailboxUpload, SettingKey, SignatureDelta, SyncClient, SyncConfig, SyncError, SyncIssue,
    SyncScope,
};
use gpui::{AsyncApp, Entity};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::Nimbra;
use crate::mcp::calendar::{Identity, identity_from_storage};

#[derive(Deserialize)]
pub(super) struct Enrollment {
    id: String,
    password: String,
}

struct Passwords(BTreeMap<String, (crate::servers::Servers, Arc<AppPassword>)>);

impl EnrollmentCredentials for Passwords {
    fn app_password(&self, id: String) -> Result<Option<Arc<AppPassword>>, SyncError> {
        let Some((servers, password)) = self.0.get(&id) else {
            return Ok(None);
        };
        nimbra_core::accounts::check_password(servers, &password.for_mail_engine())
            .map_err(|_| SyncError::CredentialRejected)?;
        Ok(Some(password.clone()))
    }
}

fn state_key(project: &str, user_id: &str) -> String {
    Sha256::digest(format!("{project}\n{user_id}"))
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(crate) fn workspace_store_name() -> String {
    project_store_name(option_env!("NIMBRA_SUPABASE_URL").unwrap_or_default())
}

fn project_store_name(endpoint: &str) -> String {
    // Core permits 16 lowercase ASCII letters in shared store names.
    let digest = Sha256::digest(endpoint.as_bytes());
    let mut tag = u128::from_be_bytes(digest[..16].try_into().expect("SHA256 prefix"));
    (0..16)
        .map(|_| {
            let letter = b'a' + (tag % 26) as u8;
            tag /= 26;
            char::from(letter)
        })
        .collect()
}

const INSTALLATION_STORE: &str = "deviceprofile";
const OWNER_KEY: &str = "portable-owner";

#[derive(Deserialize, Serialize)]
enum ProfileOwner {
    Restoring(SyncScope),
    Settled(SyncScope),
}

fn settled_owner(store: &crate::store::Store) -> Option<SyncScope> {
    match store.load(OWNER_KEY) {
        Some(ProfileOwner::Settled(scope)) => Some(scope),
        _ => None,
    }
}

fn current_session(store: &crate::store::Store) -> Option<Identity> {
    store
        .load::<String>("nimbra-auth")
        .and_then(|raw| identity_from_storage(&raw))
}

/// Independent of the workspace or session. Only an opaque native ID is recorded.
struct MailboxRemovals(PathBuf);

impl MailboxRemovals {
    fn installation() -> anyhow::Result<Self> {
        crate::system::data_file("sync-mailbox-removals")
            .map(Self)
            .ok_or_else(|| anyhow::anyhow!("Missing mailbox data folder."))
    }

    fn lock(&self) -> anyhow::Result<File> {
        std::fs::create_dir_all(&self.0)?;
        let file = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.0.join("mutation.lock"))?;
        file.lock()?;
        Ok(file)
    }

    fn marker(&self, id: &str) -> PathBuf {
        self.0.join(state_key("native-mailbox", id))
    }

    fn record(&self, id: &str) -> anyhow::Result<()> {
        let _lock = self.lock()?;
        File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.marker(id))?
            .sync_all()?;
        #[cfg(unix)]
        File::open(&self.0)?.sync_all()?;
        Ok(())
    }

    fn contains(&self, id: &str) -> anyhow::Result<bool> {
        Ok(self.marker(id).try_exists()?)
    }

    fn project(
        &self,
        state: &mut DeviceState,
        pending: &HashMap<String, String>,
    ) -> anyhow::Result<Vec<String>> {
        let mut removed = Vec::new();
        for id in state
            .mailbox_reservations
            .iter()
            .map(|r| &r.local_id)
            .chain(
                state
                    .mailboxes
                    .iter()
                    .filter(|l| !l.suppressed)
                    .map(|l| &l.local_id),
            )
            .chain(state.signatures.iter().map(|s| &s.local_account_id))
            .chain(
                state
                    .signature_restores
                    .iter()
                    .map(|r| &r.before.local_account_id),
            )
            .chain(pending.keys())
        {
            if self.contains(id)? {
                removed.push(id.clone());
            }
        }
        state.project_mailbox_removals(removed.clone(), pending);
        Ok(removed)
    }

    fn filter_plan(
        &self,
        delta: &mut device_sync::DeviceDelta,
        pending: &HashMap<String, String>,
    ) -> anyhow::Result<()> {
        self.project(&mut delta.state, pending)?;
        delta.mailboxes.retain(|change| {
            !delta
                .state
                .mailboxes
                .iter()
                .any(|l| l.suppressed && l.sync_id == change.profile.sync_id)
        });
        Ok(())
    }
}

pub(super) fn record_mailbox_removal(id: &str) -> anyhow::Result<()> {
    MailboxRemovals::installation()?.record(id)
}

fn live_signature_ids(local: &DeviceLocal, mut selected: HashSet<String>) -> Vec<String> {
    selected.retain(|id| local.accounts.iter().any(|account| &account.local_id == id));
    selected.into_iter().collect()
}

pub(super) async fn sync(
    owner: &Entity<Nimbra>,
    cx: &mut AsyncApp,
    action: &str,
    enrollments: Vec<Enrollment>,
    user_id: String,
    token: String,
) -> Result<serde_json::Value, String> {
    let resolve = action == "restorePreferences";
    if !matches!(action, "enroll" | "sync" | "restorePreferences")
        || enrollments.len() > 32
        || (action == "enroll") == enrollments.is_empty()
        || user_id.len() > 64
    {
        return Err("Invalid device sync request.".into());
    }
    let endpoint = option_env!("NIMBRA_SUPABASE_URL").unwrap_or_default();
    let client = SyncClient::new(SyncConfig {
        endpoint: endpoint.into(),
        publishable_key: option_env!("NIMBRA_SUPABASE_PUBLISHABLE_KEY")
            .unwrap_or_default()
            .into(),
    })
    .map_err(|e| e.to_string())?;
    let key = state_key(endpoint, &user_id);
    // Fork builds sharing live settings also share this lock and the encrypted owner.
    // The OS releases it on process exit. Acquire before reading the native snapshot.
    let profile_lock = cx
        .background_executor()
        .spawn(async {
            let path = crate::system::data_file("workspace-sync.lock")
                .ok_or("Missing workspace data folder.")?;
            let lock = std::fs::File::options()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(path)
                .map_err(|_| "Could not open the workspace sync lock.")?;
            lock.try_lock()
                .map_err(|_| "Another device sync is in progress. Try again.")?;
            Ok::<_, &str>(lock)
        })
        .await?;
    let (before, broker_signature_ids) = owner
        .read_with(cx, |n, _| {
            let ids = if n.broker_user.as_deref() == Some(user_id.as_str()) {
                n.broker_accounts.keys().cloned().collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            (n.settings.clone(), ids)
        })
        .map_err(|_| "The mail window is closed.")?;

    let expected_session = identity_from_storage(
        &serde_json::json!({"user": {"id": &user_id}, "access_token": &token}).to_string(),
    )
    .ok_or("Sign in to device sync again.")?;
    let prepare_session = expected_session.clone();
    let prepared = cx
        .background_executor()
        .spawn(async move {
            let store = crate::store::Store::open_shared(&workspace_store_name())?;
            anyhow::ensure!(
                current_session(&store).as_ref() == Some(&prepare_session),
                "Your signed-in profile changed during sync."
            );
            let installation = crate::store::Store::open_shared(INSTALLATION_STORE)?;
            let applied_profile = settled_owner(&installation);
            let removals = MailboxRemovals::installation()?;
            // The journal can be the only durable record of a committed enrollment.
            let pending_key = state_key(&key, "enrollment");
            let mut pending = store
                .load::<HashMap<String, String>>(&pending_key)
                .unwrap_or_default();
            let scope = SyncScope {
                project: endpoint.into(),
                user_id: user_id.clone(),
            };
            let mut state: DeviceState = store
                .load(&key)
                .unwrap_or_else(|| DeviceState::empty(scope.clone()));
            anyhow::ensure!(
                state.scope == scope,
                "Your saved sync profile does not match."
            );
            let removed_local_ids = removals.project(&mut state, &pending)?;
            let local = DeviceLocal::from_settings(&before);
            let mut uploads = Vec::new();
            let mut passwords = BTreeMap::new();
            for entry in enrollments {
                anyhow::ensure!(!removals.contains(&entry.id)?, "This mailbox was removed.");
                let config = local
                    .accounts
                    .iter()
                    .find(|a| a.local_id == entry.id)
                    .and_then(|a| a.password_mailbox.as_ref())
                    .ok_or(SyncError::UnsupportedCredential)?;
                let servers = config.to_servers()?;
                let password = servers.normalize_password(&entry.password);
                let link = state
                    .mailboxes
                    .iter()
                    .find(|l| l.local_id == entry.id && !l.suppressed);
                let (sync_id, expected_revision) = match link {
                    Some(link) => (link.sync_id.clone(), link.revision),
                    None => (
                        pending
                            .entry(entry.id.clone())
                            .or_insert_with(device_sync::new_mailbox_id)
                            .clone(),
                        0,
                    ),
                };
                anyhow::ensure!(
                    !passwords.contains_key(&entry.id),
                    "Duplicate mailbox selection."
                );
                uploads.push(MailboxUpload {
                    local_id: entry.id.clone(),
                    sync_id,
                    expected_revision,
                });
                passwords.insert(entry.id, (servers, AppPassword::new(password)?));
            }
            let mut signature_ids = state
                .mailboxes
                .iter()
                .filter(|l| !l.suppressed)
                .map(|l| l.local_id.clone())
                .collect::<HashSet<_>>();
            signature_ids.extend(passwords.keys().cloned());
            signature_ids.extend(broker_signature_ids);
            let signature_upload_local_ids = live_signature_ids(&local, signature_ids);
            if !uploads.is_empty() {
                store.save(&pending_key, &pending)?;
            }
            let rotations: HashSet<_> = uploads
                .iter()
                .filter(|u| u.expected_revision > 0)
                .map(|u| u.sync_id.clone())
                .collect();
            let request = DeviceRequest {
                expected_user_id: user_id,
                state: Some(state),
                local,
                setting_keys: SettingKey::ALL.to_vec(),
                restore_mailboxes: true,
                mailbox_uploads: uploads,
                restore_signatures: true,
                signature_upload_local_ids,
                removed_local_ids,
            };
            let mut delta = if resolve {
                client.resolve_workspace_settings(token, request, applied_profile.clone())?
            } else {
                client.reconcile_device(
                    token,
                    request,
                    Some(Arc::new(Passwords(passwords))),
                    applied_profile.clone(),
                )?
            };
            let switching = applied_profile.as_ref() != Some(&delta.state.scope);
            anyhow::ensure!(
                current_session(&store).as_ref() == Some(&prepare_session),
                "Your signed-in profile changed during sync."
            );
            if switching {
                installation.save(
                    OWNER_KEY,
                    &ProfileOwner::Restoring(delta.state.scope.clone()),
                )?;
            }
            // Write-ahead reservations and expected preference values survive a
            // process exit between a keychain/settings write and its acknowledgment.
            removals.filter_plan(&mut delta, &pending)?;
            store.save(&key, &delta.state)?;
            delta.mailboxes.retain(|change| {
                // This device's rotation already passed the credential callback.
                if rotations.contains(&change.profile.sync_id) {
                    return true;
                }
                let verified = change
                    .profile
                    .config
                    .as_ref()
                    .and_then(|config| config.to_servers().ok())
                    .is_some_and(|servers| {
                        let password =
                            servers.normalize_password(&change.app_password.for_mail_engine());
                        nimbra_core::accounts::check_password(&servers, &password).is_ok()
                    });
                if !verified {
                    delta.issues.push(SyncIssue::MailboxUnavailable {
                        sync_id: change.profile.sync_id.clone(),
                    });
                }
                verified
            });
            Ok::<_, anyhow::Error>((
                delta,
                store,
                installation,
                switching,
                key,
                pending_key,
                pending,
                profile_lock,
                removals,
            ))
        })
        .await
        .map_err(|e| e.to_string())?;

    let (
        mut delta,
        store,
        installation,
        switching,
        key,
        pending_key,
        mut pending,
        profile_lock,
        removals,
    ) = prepared;
    let mut conflicts = delta.issues.len();
    let mut restored = 0;
    let mut signature_failures = 0;
    let (mutation_lock, state) = owner
        .update(cx, |n, cx| {
            if current_session(&store).as_ref() != Some(&expected_session) {
                return Err("Your signed-in profile changed during sync.".to_owned());
            }
            // Serialize the last removal check and native installation with offline
            // removal in this or another build sharing the same settings.
            let mutation_lock = if delta.mailboxes.is_empty() {
                None
            } else {
                let lock = removals.lock().map_err(|e| e.to_string())?;
                removals
                    .filter_plan(&mut delta, &pending)
                    .map_err(|e| e.to_string())?;
                Some(lock)
            };
            let old_theme = n.settings.theme;
            for change in delta.mailboxes {
                let was_empty = n.settings.accounts.is_empty();
                // install_in validates the current account and its servers before writing
                // the credential. Keep that check and write in the same live update.
                match change.apply_to(&mut n.settings) {
                    Ok(id) => {
                        let account = n
                            .settings
                            .accounts
                            .iter()
                            .find(|a| a.id == id)
                            .ok_or("Missing restored mailbox.")?;
                        let servers = account
                            .servers
                            .as_ref()
                            .ok_or("Missing restored mailbox servers.")?;
                        let password =
                            servers.normalize_password(&change.app_password.for_mail_engine());
                        let client = nimbra_core::accounts::imap_connection(
                            account,
                            Some(crate::imap_mail::Credential::Password(password)),
                        )
                        .ok_or("Missing restored mailbox connection.")?;
                        if was_empty || n.account_id == id {
                            // Bump account_gen and retire the selected client, including
                            // pending keychain and fetch completions for its old password.
                            n.reset_account(id.clone(), cx);
                            n.connection = Some(client);
                            n.open_store(cx);
                        } else {
                            // Install immediately. Earlier background credential reads
                            // check others.contains_key before installing their client.
                            n.others.insert(id.clone(), client);
                            n.open_other_store(id.clone(), cx);
                        }
                        delta.state.accept_mailbox(MailboxLink {
                            sync_id: change.profile.sync_id,
                            local_id: id,
                            revision: change.profile.revision,
                            suppressed: false,
                        });
                        restored += 1;
                    }
                    Err(SyncError::LocalMailboxConflict) => conflicts += 1,
                    Err(error) => return Err(error.to_string()),
                }
            }
            for change in delta.settings {
                if change
                    .apply_to(&mut n.settings)
                    .map_err(|e| e.to_string())?
                {
                    delta.state.accept_setting(change.next);
                } else {
                    delta.state.reject_setting(change.expected.key);
                    conflicts += 1;
                }
            }
            signature_failures =
                apply_signatures(&mut n.settings, &mut delta.state, delta.signatures);
            conflicts += signature_failures;
            if n.settings.theme != old_theme {
                n.set_theme(n.settings.theme, cx);
            }
            crate::settings::save(&n.settings)
                .map_err(|_| "Could not save mail settings.".to_owned())?;
            cx.notify();
            Ok::<_, String>((mutation_lock, delta.state))
        })
        .map_err(|_| "The mail window is closed.")??;

    let preference_conflicts: Vec<_> = state
        .setting_guards
        .iter()
        .filter(|g| g.blocked)
        .map(|g| g.expected.key)
        .collect();
    cx.background_executor()
        .spawn(async move {
            let _lock = profile_lock;
            anyhow::ensure!(
                crate::settings::flush(),
                "Could not persist device settings."
            );
            drop(mutation_lock);
            store.save(&key, &state)?;
            // Every rejected field now has a durable guard; other fields can track
            // same-profile edits without repeating an installation-wide restore.
            if switching {
                installation.save(OWNER_KEY, &ProfileOwner::Settled(state.scope.clone()))?;
            }
            pending.retain(|local, cloud| {
                !state
                    .mailboxes
                    .iter()
                    .any(|link| link.local_id == *local && link.sync_id == *cloud)
            });
            store.save(&pending_key, &pending)?;
            Ok::<(), anyhow::Error>(())
        })
        .await
        .map_err(|e| e.to_string())?;
    let mut summary = if conflicts > 0 {
        format!("Sync finished with {conflicts} unresolved changes. Local edits were kept.")
    } else if restored > 0 {
        format!("Restored {restored} mailbox connections and synchronized preferences.")
    } else {
        "Your device is up to date.".into()
    };
    if signature_failures > 0 {
        summary.push_str(&format!(
            " Signatures for {signature_failures} account(s) could not be applied."
        ));
    }
    Ok(serde_json::json!({"summary": summary, "preferenceConflicts": preference_conflicts}))
}

fn apply_signatures(
    settings: &mut crate::settings::Settings,
    state: &mut DeviceState,
    changes: Vec<SignatureDelta>,
) -> usize {
    let mut failed = 0;
    for change in changes {
        // apply_to stages one entire account. Its limit or stale snapshot cannot
        // prevent another account's changes or a restored mailbox from committing.
        match change.apply_to(settings) {
            Ok(Some(baseline)) => state.accept_signatures(baseline),
            Ok(None) | Err(_) => failed += 1,
        }
    }
    failed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_removal_filters_an_already_prepared_install_by_exact_native_id() -> anyhow::Result<()>
    {
        verify_offline_removal("a00000000001", "a00000000001")
    }

    #[test]
    fn original_enrollment_removal_filters_a_grant_for_a_fresh_local_id() -> anyhow::Result<()> {
        verify_offline_removal("a00000000001", "f00000000009")
    }

    fn verify_offline_removal(removed: &str, reserved: &str) -> anyhow::Result<()> {
        use device_sync::{
            DeviceDelta, MailServer, MailboxConfig, MailboxDelta, MailboxProfile,
            MailboxReservation, TransportSecurity,
        };
        let root = std::env::temp_dir().join(device_sync::new_mailbox_id());
        let removals = MailboxRemovals(root.clone());
        let mut state = device_sync::decode_device_state(
            r#"{"scope":{"project":"https://fixture.invalid","user_id":"user"},"mailboxes":[],"settings":[],"signatures":[]}"#.into()
        )?;
        let sync_id = device_sync::new_mailbox_id();
        let journal = if removed == reserved {
            HashMap::new()
        } else {
            // Previous desktop versions persisted this JSON object before enrollment.
            serde_json::from_value(serde_json::json!({ removed: sync_id }))?
        };
        let server = MailServer {
            host: "mail.example.net".into(),
            port: 993,
            security: TransportSecurity::Tls,
        };
        let config = MailboxConfig {
            email: "sender@example.net".into(),
            username: "sender".into(),
            imap: server.clone(),
            smtp: server,
        };
        let reservation = MailboxReservation {
            sync_id: sync_id.clone(),
            local_id: reserved.into(),
            config: config.clone(),
            revision: 1,
        };
        state.mailbox_reservations.push(reservation.clone());
        let other = MailboxLink {
            sync_id: device_sync::new_mailbox_id(),
            local_id: "b00000000002".into(),
            revision: 1,
            suppressed: false,
        };
        state.accept_mailbox(other.clone());
        let mut prepared = DeviceDelta {
            state,
            mailboxes: vec![MailboxDelta {
                profile: MailboxProfile {
                    sync_id,
                    config: Some(config),
                    revision: 1,
                },
                local_id: None,
                reservation: Some(reservation),
                app_password: AppPassword::new("synthetic-fixture".into())?,
            }],
            settings: vec![],
            signatures: vec![],
            issues: vec![],
        };
        removals.filter_plan(&mut prepared, &journal)?;
        assert_eq!(prepared.mailboxes.len(), 1);
        // Both actual and already-absent deletes record the same durable intent.
        removals.record(removed)?;
        removals.record(removed)?;
        let reopened = MailboxRemovals(root.clone());
        let guard = reopened.lock()?;
        let contender = File::options()
            .read(true)
            .write(true)
            .open(root.join("mutation.lock"))?;
        assert!(contender.try_lock().is_err());
        reopened.filter_plan(&mut prepared, &journal)?;
        assert!(prepared.mailboxes.is_empty());
        assert!(prepared.state.mailbox_reservations.is_empty());
        assert!(prepared.state.mailboxes.contains(&other));
        assert!(
            prepared
                .state
                .mailboxes
                .iter()
                .any(|l| l.local_id == removed && l.suppressed)
        );
        drop(guard);
        drop(contender);
        std::fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn full_signature_account_keeps_its_baseline_and_allows_independent_commits() {
        use crate::settings::{AccountRef, SIGNATURES_PER_ACCOUNT, Settings};
        use device_sync::{SignatureEdit, SignatureItem, SignatureSet, VersionedSignatures};
        // Also exercise state saved before reservations and setting guards existed.
        let mut state = device_sync::decode_device_state(
            r#"{"scope":{"project":"https://fixture.invalid","user_id":"user"},"mailboxes":[],"settings":[],"signatures":[]}"#.into()
        ).unwrap();
        let mut live = Settings::default();
        for id in ["a0", "b0"] {
            live.accounts.push(AccountRef {
                id: id.into(),
                email: format!("{id}@example.invalid"),
                servers: None,
                oauth: None,
            });
        }
        for _ in 0..SIGNATURES_PER_ACCOUNT {
            live.add_signature("a0").unwrap();
        }
        let add = |id: &str| {
            let item = SignatureItem {
                id: device_sync::new_mailbox_id(),
                name: "Cloud footer".into(),
                html: "From the cloud".into(),
            };
            SignatureDelta {
                remote: VersionedSignatures {
                    address: format!("{id}@example.invalid"),
                    bundle: SignatureSet {
                        items: vec![item.clone()],
                        default_id: None,
                    },
                    revision: 1,
                },
                expected_account_id: Some(id.into()),
                expected_local: SignatureSet::from_settings(&live, id),
                edits: vec![SignatureEdit::Add {
                    item,
                    local_id: nimbra_core::mail::new_account_id().unwrap(),
                }],
                links: vec![],
                set_default: false,
            }
        };
        let mut full = add("a0");
        full.remote.revision = 2;
        let other = add("b0");
        let original = full.expected_local.clone();
        let prior = device_sync::SignatureBaseline {
            remote: VersionedSignatures {
                address: full.remote.address.clone(),
                revision: 1,
                bundle: SignatureSet::default(),
            },
            local_account_id: "a0".into(),
            local: original.clone(),
            links: vec![],
        };
        state.accept_signatures(prior.clone());
        // Mailbox installation succeeded earlier in this same desktop apply pass.
        let link = MailboxLink {
            sync_id: device_sync::new_mailbox_id(),
            local_id: "b0".into(),
            revision: 1,
            suppressed: false,
        };
        state.accept_mailbox(link.clone());
        assert_eq!(
            apply_signatures(&mut live, &mut state, vec![full, other]),
            1
        );
        assert_eq!(SignatureSet::from_settings(&live, "a0"), original);
        let store = crate::store::Store::temp();
        store.save("state", &state).unwrap();
        let saved: DeviceState = store.load("state").unwrap();
        assert_eq!(saved.mailboxes, [link]);
        assert_eq!(saved.signatures.len(), 2);
        assert!(saved.signatures.contains(&prior));
        let applied = saved
            .signatures
            .iter()
            .find(|s| s.local_account_id == "b0")
            .unwrap();
        assert_eq!(SignatureSet::from_settings(&live, "b0"), applied.local);
    }

    #[test]
    fn marker_remains_unsettled_across_an_interrupted_switch() {
        let installation = crate::store::Store::temp();
        let a = SyncScope {
            project: "https://a.example".into(),
            user_id: "user".into(),
        };
        let b = SyncScope {
            project: "https://b.example".into(),
            user_id: "user".into(),
        };
        assert!(settled_owner(&installation).is_none());
        installation
            .save(OWNER_KEY, &ProfileOwner::Settled(a.clone()))
            .unwrap();
        assert_eq!(settled_owner(&installation), Some(a.clone()));
        installation
            .save(OWNER_KEY, &ProfileOwner::Restoring(b.clone()))
            .unwrap();
        assert!(settled_owner(&installation).is_none());
        installation
            .save(OWNER_KEY, &ProfileOwner::Settled(b.clone()))
            .unwrap();
        assert_eq!(settled_owner(&installation), Some(b.clone()));
        let first = project_store_name(&a.project);
        assert!(first.len() <= 16 && first.bytes().all(|c| c.is_ascii_lowercase()));
        assert_ne!(first, project_store_name(&b.project));
    }

    #[test]
    fn a_removed_mailbox_link_cannot_select_a_signature_upload() {
        let local = DeviceLocal {
            settings: vec![],
            accounts: vec![device_sync::LocalAccount {
                local_id: "live".into(),
                email: "sender@example.invalid".into(),
                password_mailbox: None,
                signatures: Default::default(),
            }],
        };
        assert_eq!(
            live_signature_ids(&local, ["live".into(), "removed".into()].into()),
            vec!["live"]
        );
    }
}
